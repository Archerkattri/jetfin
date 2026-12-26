//! A loopback-only, same-origin relay for authenticated Jellyfin media.
//!
//! The relay accepts only a source request that is already bound to the
//! caller-supplied server origin, disables HTTP proxies and redirects, and
//! exposes upstream resources only through a per-session capability and
//! opaque random aliases.

pub mod cast_listener;

use std::{
    collections::{BTreeMap, HashMap, HashSet},
    fmt,
    hash::{Hash, Hasher},
    io,
    net::{IpAddr, Ipv4Addr, SocketAddr, SocketAddrV4, TcpListener as StdTcpListener},
    ops::Range,
    sync::{Arc, Mutex, OnceLock, mpsc},
    thread,
    time::Duration,
};

use axum::{
    Router,
    body::Body,
    extract::{ConnectInfo, Path, Request as ExtractedRequest, State},
    http::{
        HeaderMap, Method, Request, Response, StatusCode,
        header::{self, HeaderName, HeaderValue},
    },
    middleware::{self, Next},
    routing::any,
};
use futures_util::{Stream, StreamExt, stream};
use jellyfin_api::{PlaybackSourceHeader, PlaybackSourceRequest};
pub use reqwest::Client as HttpClient;
use reqwest::redirect::Policy;
use thiserror::Error;
use tokio::{
    runtime::{Builder as RuntimeBuilder, Handle as RuntimeHandle},
    sync::watch,
    time::timeout,
};
use url::Url;
use zeroize::Zeroizing;

const CAPABILITY_BYTES: usize = 32;
const RESOURCE_ID_BYTES: usize = 16;
const MAX_MANIFEST_BYTES: usize = 2 * 1024 * 1024;
/// A byte cap alone would let a 2 MiB body of one-byte lines allocate a million parsed lines.
/// Real HLS playlists are a few hundred lines; live windows are larger but far below this.
const MAX_MANIFEST_LINES: usize = 32_768;
const MAX_ALIAS_COUNT: usize = 4096;
const MAX_URI_REFERENCES: usize = 8192;
const MAX_UPSTREAM_URL_BYTES: usize = 64 * 1024;
const MAX_SOURCE_HEADER_COUNT: usize = 64;
const MAX_SOURCE_HEADER_BYTES: usize = 64 * 1024;

#[derive(Clone, Copy)]
struct TimeoutPolicy {
    response_start: Duration,
    read_idle: Duration,
}

impl TimeoutPolicy {
    const DEFAULT: Self = Self {
        response_start: Duration::from_secs(30),
        read_idle: Duration::from_secs(30),
    };
}

/// Start one isolated relay for a negotiated source.
///
/// `allowed_server_origin` must be an origin only, such as
/// `https://media.example:8920/`. The source URL and every URI in every HLS
/// manifest must resolve to that exact HTTP(S) origin. Plain HTTP origins are
/// accepted only for loopback, private, and link-local hosts. The returned URL is
/// intentionally usable by a local media engine; its `Debug` representation
/// is redacted and its storage is zeroized on drop.
pub fn build_relay_http_client() -> Result<HttpClient, RelayError> {
    shared_relay_http_client(TimeoutPolicy::DEFAULT.read_idle, None, None)
}

/// Build a relay client carrying the configured private CA and client identity for mTLS
/// servers. The client is cached by TLS material so switching servers cannot reuse the old
/// trust configuration.
pub fn build_relay_http_client_with_tls(
    custom_ca_pem: Option<&[u8]>,
    client_identity_pem: Option<&[u8]>,
) -> Result<HttpClient, RelayError> {
    shared_relay_http_client(
        TimeoutPolicy::DEFAULT.read_idle,
        custom_ca_pem,
        client_identity_pem,
    )
}

fn pem_has_label(pem: &[u8], label: &[u8]) -> bool {
    pem.windows(label.len()).any(|window| window == label)
}

fn build_relay_http_client_with_timeout(
    read_idle: Duration,
    custom_ca_pem: Option<&[u8]>,
    client_identity_pem: Option<&[u8]>,
) -> Result<HttpClient, RelayError> {
    let mut builder = HttpClient::builder()
        .redirect(Policy::none())
        .no_proxy()
        .connect_timeout(Duration::from_secs(10))
        .read_timeout(read_idle);
    if let Some(pem) = custom_ca_pem {
        if !pem_has_label(pem, b"BEGIN CERTIFICATE") {
            return Err(RelayError::ClientInitialization);
        }
        let certificate =
            reqwest::Certificate::from_pem(pem).map_err(|_| RelayError::ClientInitialization)?;
        builder = builder.add_root_certificate(certificate);
    }
    if let Some(pem) = client_identity_pem {
        if !pem_has_label(pem, b"BEGIN CERTIFICATE") || !pem_has_label(pem, b"PRIVATE KEY") {
            return Err(RelayError::ClientInitialization);
        }
        let identity =
            reqwest::Identity::from_pem(pem).map_err(|_| RelayError::ClientInitialization)?;
        builder = builder.identity(identity);
    }
    builder
        .build()
        .map_err(|_| RelayError::ClientInitialization)
}

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
struct RelayClientKey {
    read_idle: Duration,
    ca_hash: u64,
    identity_hash: u64,
}

fn pem_hash(pem: Option<&[u8]>) -> u64 {
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    pem.hash(&mut hasher);
    hasher.finish()
}

/// One long-lived runtime hosts every relay session and its pooled HTTP client.
/// Rebuilding a runtime per playback discarded pooled connections and could reuse
/// connections whose driver task belonged to a dead runtime.
struct SharedRelayRuntime {
    handle: RuntimeHandle,
    clients: Mutex<HashMap<RelayClientKey, HttpClient>>,
}

fn shared_relay_runtime() -> Result<&'static SharedRelayRuntime, RelayError> {
    static SHARED_RUNTIME: OnceLock<Result<SharedRelayRuntime, RelayError>> = OnceLock::new();
    let runtime = SHARED_RUNTIME.get_or_init(|| {
        let (ready_sender, ready_receiver) = mpsc::sync_channel(1);
        let _runtime_thread = thread::Builder::new()
            .name("jellyfin-playback-relay-runtime".to_owned())
            .spawn(move || {
                let runtime = match RuntimeBuilder::new_current_thread().enable_all().build() {
                    Ok(runtime) => runtime,
                    Err(_) => {
                        let _ = ready_sender.send(Err(RelayError::RuntimeInitialization));
                        return;
                    }
                };
                let handle = runtime.handle().clone();
                if ready_sender.send(Ok(handle)).is_err() {
                    return;
                }
                runtime.block_on(std::future::pending::<()>());
            })
            .map_err(|_| RelayError::ThreadStartFailed)?;
        match ready_receiver.recv() {
            Ok(Ok(handle)) => Ok(SharedRelayRuntime {
                handle,
                clients: Mutex::new(HashMap::new()),
            }),
            Ok(Err(error)) => Err(error),
            Err(_) => Err(RelayError::ServerFailed),
        }
    });
    match runtime {
        Ok(runtime) => Ok(runtime),
        Err(RelayError::RuntimeInitialization) => Err(RelayError::RuntimeInitialization),
        Err(RelayError::ThreadStartFailed) => Err(RelayError::ThreadStartFailed),
        Err(_) => Err(RelayError::ServerFailed),
    }
}

fn shared_relay_http_client(
    read_idle: Duration,
    custom_ca_pem: Option<&[u8]>,
    client_identity_pem: Option<&[u8]>,
) -> Result<HttpClient, RelayError> {
    let runtime = shared_relay_runtime()?;
    let key = RelayClientKey {
        read_idle,
        ca_hash: pem_hash(custom_ca_pem),
        identity_hash: pem_hash(client_identity_pem),
    };
    if let Ok(clients) = runtime.clients.lock()
        && let Some(client) = clients.get(&key)
    {
        return Ok(client.clone());
    }
    let client = {
        let _entered = runtime.handle.enter();
        build_relay_http_client_with_timeout(read_idle, custom_ca_pem, client_identity_pem)?
    };
    let mut clients = runtime
        .clients
        .lock()
        .map_err(|_| RelayError::ClientInitialization)?;
    Ok(clients.entry(key).or_insert(client).clone())
}

/// Start one isolated relay for a negotiated source.
///
/// `allowed_server_origin` must be an origin only, such as
/// `https://media.example:8920/`. The source URL and every URI in every HLS
/// manifest must resolve to that exact HTTP(S) origin. Plain HTTP origins are
/// accepted only for loopback, private, and link-local hosts. The returned URL is
/// intentionally usable by a local media engine; its `Debug` representation
/// is redacted and its storage is zeroized on drop.
pub fn start_relay(
    allowed_server_origin: &str,
    source_request: PlaybackSourceRequest,
) -> Result<(RelayPlaybackUrl, RelayHandle), RelayError> {
    start_relay_with_client(allowed_server_origin, source_request, None)
}

/// Start one isolated relay for an external (non-Jellyfin) playback source.
///
/// Enforces the same origin binding, header sanitization, forbidden-header
/// refusal, and loopback capability URL as [`start_relay`], but does not
/// require a Jellyfin `Authorization` header. Never pass Jellyfin session
/// credentials to this entry point.
pub fn start_external_relay(
    allowed_source_origin: &str,
    source_request: PlaybackSourceRequest,
) -> Result<(RelayPlaybackUrl, RelayHandle), RelayError> {
    start_relay_inner(allowed_source_origin, source_request, None, false)
}

/// Start one isolated relay, optionally reusing a pre-built [`HttpClient`].
pub fn start_relay_with_client(
    allowed_server_origin: &str,
    source_request: PlaybackSourceRequest,
    http: Option<HttpClient>,
) -> Result<(RelayPlaybackUrl, RelayHandle), RelayError> {
    start_relay_inner(allowed_server_origin, source_request, http, true)
}

fn start_relay_inner(
    allowed_server_origin: &str,
    source_request: PlaybackSourceRequest,
    http: Option<HttpClient>,
    require_authorization: bool,
) -> Result<(RelayPlaybackUrl, RelayHandle), RelayError> {
    let allowed_origin = parse_allowed_origin(allowed_server_origin)?;

    let (source_url, source_headers) = source_request.into_parts();
    let parsed_source_url =
        Url::parse(source_url.as_str()).map_err(|_| RelayError::InvalidSource)?;
    validate_upstream_url(&parsed_source_url, &allowed_origin)
        .map_err(|_| RelayError::InvalidSource)?;
    let secret_source_url = SecretUrl::from_url(parsed_source_url);
    let secret_headers = validate_source_headers(source_headers, require_authorization)?;

    let mut aliases = AliasTable::default();
    let initial_resource_id = aliases.insert_initial(secret_source_url)?;
    let capability = random_hex(CAPABILITY_BYTES)?;

    let listener = StdTcpListener::bind(SocketAddr::V4(SocketAddrV4::new(Ipv4Addr::LOCALHOST, 0)))
        .map_err(|_| RelayError::BindFailed)?;
    let port = listener
        .local_addr()
        .map_err(|_| RelayError::BindFailed)?
        .port();

    let server_capability = capability.clone();
    let router_factory = move |client| {
        let state = Arc::new(RelayState {
            allowed_origin,
            capability: server_capability,
            aliases: Mutex::new(aliases),
            source_headers: secret_headers,
            client,
            timeout_policy: TimeoutPolicy::DEFAULT,
        });
        Router::new()
            .route("/r/{capability}/{resource_id}", any(relay_handler))
            .with_state(state)
    };
    let handle = spawn_server_thread_with_policy_and_client(
        listener,
        TimeoutPolicy::DEFAULT,
        http,
        router_factory,
    )?;

    let url = Zeroizing::new(format!(
        "http://127.0.0.1:{port}/r/{}/{initial_resource_id}",
        capability.as_str()
    ));
    Ok((RelayPlaybackUrl(url), handle))
}

fn spawn_server_thread_with_policy<F>(
    listener: StdTcpListener,
    timeout_policy: TimeoutPolicy,
    router_factory: F,
) -> Result<RelayHandle, RelayError>
where
    F: FnOnce(HttpClient) -> Router + Send + 'static,
{
    spawn_server_thread_with_policy_and_client(listener, timeout_policy, None, router_factory)
}

async fn wait_for_shutdown(cancel: &mut watch::Receiver<bool>) {
    loop {
        if *cancel.borrow() {
            return;
        }
        if cancel.changed().await.is_err() {
            return;
        }
    }
}

async fn cancel_on_shutdown(
    State(cancel): State<watch::Receiver<bool>>,
    request: ExtractedRequest,
    next: Next,
) -> Response<Body> {
    let mut cancel = cancel;
    let response = tokio::select! {
        response = next.run(request) => response,
        _ = wait_for_shutdown(&mut cancel) => {
            return empty_response(StatusCode::SERVICE_UNAVAILABLE);
        }
    };
    let (parts, body) = response.into_parts();
    let body_stream = body.into_data_stream();
    let cancel_stream = stream::unfold(
        (body_stream, cancel, false),
        |(mut body_stream, mut cancel, cancelled)| async move {
            if cancelled {
                return None;
            }
            let item = tokio::select! {
                item = body_stream.next() => item.map(|result| {
                    result.map_err(|_| io::Error::other("relay response stream failed"))
                }),
                _ = wait_for_shutdown(&mut cancel) => {
                    return Some((
                        Err(io::Error::other("relay is shutting down")),
                        (body_stream, cancel, true),
                    ));
                }
            };
            item.map(|item| (item, (body_stream, cancel, false)))
        },
    );
    Response::from_parts(parts, Body::from_stream(cancel_stream))
}

fn spawn_server_thread_with_policy_and_client<F>(
    listener: StdTcpListener,
    timeout_policy: TimeoutPolicy,
    http: Option<HttpClient>,
    router_factory: F,
) -> Result<RelayHandle, RelayError>
where
    F: FnOnce(HttpClient) -> Router + Send + 'static,
{
    listener
        .set_nonblocking(true)
        .map_err(|_| RelayError::BindFailed)?;
    let runtime = shared_relay_runtime()?;
    let client = match http {
        Some(client) => client,
        None => shared_relay_http_client(timeout_policy.read_idle, None, None)?,
    };
    let (shutdown_sender, _) = watch::channel(false);
    let (ready_sender, ready_receiver) = mpsc::sync_channel(1);
    let (completion_sender, completion_receiver) = mpsc::sync_channel(1);
    let cancel_receiver = shutdown_sender.subscribe();
    let shutdown_receiver = shutdown_sender.subscribe();
    let relay_task = runtime.handle.spawn(async move {
        let listener = match tokio::net::TcpListener::from_std(listener) {
            Ok(listener) => listener,
            Err(_) => {
                let _ = ready_sender.send(Err(RelayError::BindFailed));
                let _ = completion_sender.send(Err(RelayError::BindFailed));
                return;
            }
        };
        let router = router_factory(client).layer(middleware::from_fn_with_state(
            cancel_receiver,
            cancel_on_shutdown,
        ));
        let mut shutdown_receiver = shutdown_receiver;
        let shutdown_signal = async move {
            wait_for_shutdown(&mut shutdown_receiver).await;
        };
        let server = axum::serve(
            listener,
            router.into_make_service_with_connect_info::<SocketAddr>(),
        )
        .with_graceful_shutdown(shutdown_signal);
        if ready_sender.send(Ok(())).is_err() {
            let _ = completion_sender.send(Ok(()));
            return;
        }
        let result = server.await.map_err(|_| RelayError::ServerFailed);
        let _ = completion_sender.send(result);
    });

    match ready_receiver.recv() {
        Ok(Ok(())) => Ok(RelayHandle {
            shutdown_sender: Some(shutdown_sender),
            completion: Some(completion_receiver),
            task: Some(relay_task),
            upstream: None,
        }),
        Ok(Err(error)) => {
            let _ = completion_receiver.recv();
            Err(error)
        }
        Err(_) => {
            let _ = completion_receiver.recv();
            Err(RelayError::ServerFailed)
        }
    }
}

/// An authenticated loopback playback URL. Treat the value returned by
/// [`RelayPlaybackUrl::as_str`] as a bearer capability and do not log it.
pub struct RelayPlaybackUrl(Zeroizing<String>);

impl RelayPlaybackUrl {
    /// Borrow the URL for handoff to the local media engine.
    pub fn as_str(&self) -> &str {
        self.0.as_str()
    }

    /// Test-only constructor for a synthetic capability URL.
    #[cfg(any(test, feature = "test-support"))]
    pub fn for_test(url: impl Into<String>) -> Self {
        Self(Zeroizing::new(url.into()))
    }
}

impl fmt::Debug for RelayPlaybackUrl {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("RelayPlaybackUrl([REDACTED])")
    }
}

/// Owns one relay session task on the shared relay runtime. Dropping the handle
/// requests shutdown; call [`RelayHandle::shutdown`] to stop it and wait for the
/// listener and outstanding requests to be cancelled.
pub struct RelayHandle {
    shutdown_sender: Option<watch::Sender<bool>>,
    completion: Option<mpsc::Receiver<Result<(), RelayError>>>,
    task: Option<tokio::task::JoinHandle<()>>,
    upstream: Option<Box<dyn Send>>,
}

impl RelayHandle {
    /// Tie the lifetime of a local upstream to this playback, including stale
    /// ready events, failed loads, and normal relay shutdown.
    pub fn with_upstream(mut self, owner: impl Send + 'static) -> Self {
        self.upstream = Some(Box::new(owner));
        self
    }

    /// Stop the local listener and cancel outstanding relay requests. If a downstream client
    /// stops reading and blocks graceful connection shutdown, force-cancel the server task so
    /// the listener and sockets are released promptly instead of hanging for the full timeout.
    pub fn shutdown(mut self) -> Result<(), RelayError> {
        if let Some(sender) = self.shutdown_sender.take() {
            let _ = sender.send(true);
        }
        let Some(completion) = self.completion.take() else {
            return Ok(());
        };
        match completion.recv_timeout(Duration::from_secs(2)) {
            Ok(Ok(())) => Ok(()),
            Ok(Err(error)) => Err(error),
            Err(mpsc::RecvTimeoutError::Disconnected) => Ok(()),
            Err(mpsc::RecvTimeoutError::Timeout) => {
                if let Some(task) = self.task.take() {
                    task.abort();
                }
                // Wait for cancellation to drop the task and its sockets; a disconnected
                // channel confirms that outcome.
                let _ = completion.recv_timeout(Duration::from_secs(1));
                Ok(())
            }
        }
    }

    /// Test-only inert handle with no backing relay session.
    #[cfg(any(test, feature = "test-support"))]
    pub fn for_test() -> Self {
        Self {
            shutdown_sender: None,
            completion: None,
            task: None,
            upstream: None,
        }
    }
}

impl Drop for RelayHandle {
    fn drop(&mut self) {
        if let Some(sender) = self.shutdown_sender.take() {
            let _ = sender.send(true);
        }
    }
}

impl fmt::Debug for RelayHandle {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("RelayHandle([REDACTED])")
    }
}

/// Errors intentionally contain no source URL, response body, header, or
/// transport-library error text.
#[derive(Debug, Error, PartialEq, Eq)]
pub enum RelayError {
    #[error("invalid allowed server origin")]
    InvalidOrigin,
    #[error("source request is not safe for this relay")]
    InvalidSource,
    #[error("source request contains an unsupported header")]
    InvalidSourceHeader,
    #[error("secure random data is unavailable")]
    RandomUnavailable,
    #[error("could not bind the loopback relay")]
    BindFailed,
    #[error("could not initialize the relay HTTP client")]
    ClientInitialization,
    #[error("could not initialize the relay runtime")]
    RuntimeInitialization,
    #[error("could not start the relay thread")]
    ThreadStartFailed,
    #[error("the relay server stopped unexpectedly")]
    ServerFailed,
    #[error("the upstream server could not be reached")]
    UpstreamUnavailable,
    #[error("the upstream response timed out")]
    UpstreamTimeout,
    #[error("the upstream server returned a redirect")]
    RedirectRejected,
    #[error("the upstream manifest is invalid or unsafe")]
    InvalidManifest,
    #[error("the upstream manifest uses an unsupported URL-bearing attribute")]
    UnsupportedManifestReference,
    #[error("the upstream manifest exceeds the relay limit")]
    ManifestTooLarge,
    #[error("the manifest references another origin")]
    CrossOriginResource,
    #[error("the manifest contains too many URI references")]
    TooManyReferences,
    #[error("the relay resource alias limit was reached")]
    AliasLimitReached,
    #[error("the relay could not shut down cleanly")]
    ShutdownFailed,
}

struct RelayState {
    allowed_origin: Url,
    capability: Zeroizing<String>,
    aliases: Mutex<AliasTable>,
    source_headers: Vec<SecretHeader>,
    client: HttpClient,
    timeout_policy: TimeoutPolicy,
}

struct SecretHeader {
    name: HeaderName,
    value: Zeroizing<String>,
}

impl fmt::Debug for SecretHeader {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("SecretHeader([REDACTED])")
    }
}

#[derive(Clone)]
struct SecretUrl(Zeroizing<String>);

impl SecretUrl {
    fn from_url(url: Url) -> Self {
        Self(Zeroizing::new(url.into()))
    }

    fn as_str(&self) -> &str {
        self.0.as_str()
    }
}

impl PartialEq for SecretUrl {
    fn eq(&self, other: &Self) -> bool {
        self.as_str() == other.as_str()
    }
}

impl Eq for SecretUrl {}

impl Hash for SecretUrl {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.as_str().hash(state);
    }
}

impl fmt::Debug for SecretUrl {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("SecretUrl([REDACTED])")
    }
}

/// Aliases for one relay session, bounded at `MAX_ALIAS_COUNT`.
///
/// Rolling HLS playlists add new segment URLs on every refresh, so a full table
/// evicts the least recently used aliases instead of refusing. The source alias
/// is pinned. Every alias in the batch being registered is touched before any
/// eviction, and fetching an alias touches it too, so live variant playlists
/// and the current window's segments stay mapped.
#[derive(Default)]
struct AliasTable {
    by_id: HashMap<String, SecretUrl>,
    by_url: HashMap<SecretUrl, String>,
    stamps: HashMap<String, u64>,
    recency: BTreeMap<u64, String>,
    next_stamp: u64,
    pinned: HashSet<String>,
}

impl AliasTable {
    fn insert_initial(&mut self, url: SecretUrl) -> Result<String, RelayError> {
        let id = unique_resource_id(&self.by_id, &HashSet::new())?;
        self.by_url.insert(url.clone(), id.clone());
        self.by_id.insert(id.clone(), url);
        self.pinned.insert(id.clone());
        Ok(id)
    }

    fn get(&mut self, id: &str) -> Option<SecretUrl> {
        let url = self.by_id.get(id).cloned()?;
        self.touch(id);
        Some(url)
    }

    fn touch(&mut self, id: &str) {
        if self.pinned.contains(id) {
            return;
        }
        let stamp = self.next_stamp;
        self.next_stamp += 1;
        if let Some(previous) = self.stamps.insert(id.to_owned(), stamp) {
            self.recency.remove(&previous);
        }
        self.recency.insert(stamp, id.to_owned());
    }

    fn evict_oldest(&mut self) {
        if let Some((_, id)) = self.recency.pop_first() {
            self.stamps.remove(&id);
            if let Some(url) = self.by_id.remove(&id) {
                self.by_url.remove(&url);
            }
        }
    }

    fn register_batch(&mut self, urls: &[SecretUrl]) -> Result<Vec<String>, RelayError> {
        let mut known_ids = Vec::new();
        let mut seen_known = HashSet::new();
        let mut new_ids: HashMap<SecretUrl, String> = HashMap::new();
        let mut additions = Vec::new();
        let mut reserved_ids = HashSet::new();

        for url in urls {
            if let Some(id) = self.by_url.get(url) {
                if seen_known.insert(id.clone()) {
                    known_ids.push(id.clone());
                }
                continue;
            }
            if new_ids.contains_key(url) {
                continue;
            }
            // Stop generating random IDs once the batch alone cannot fit.
            if additions.len() >= MAX_ALIAS_COUNT {
                return Err(RelayError::AliasLimitReached);
            }
            let id = unique_resource_id(&self.by_id, &reserved_ids)?;
            reserved_ids.insert(id.clone());
            new_ids.insert(url.clone(), id.clone());
            additions.push((url.clone(), id));
        }
        // The pinned aliases and every alias this batch refers to must fit together;
        // only aliases outside the batch can be evicted. Nothing has been mutated
        // yet, so failure is atomic.
        let retained = self.pinned.len()
            + known_ids
                .iter()
                .filter(|id| !self.pinned.contains(*id))
                .count();
        if retained.saturating_add(additions.len()) > MAX_ALIAS_COUNT {
            return Err(RelayError::AliasLimitReached);
        }

        for id in &known_ids {
            self.touch(id);
        }
        while self.by_id.len().saturating_add(additions.len()) > MAX_ALIAS_COUNT {
            self.evict_oldest();
        }
        for (url, id) in additions {
            self.by_url.insert(url.clone(), id.clone());
            self.by_id.insert(id.clone(), url);
            self.touch(&id);
        }
        Ok(urls
            .iter()
            .map(|url| self.by_url.get(url).cloned().unwrap_or_default())
            .collect())
    }
}

async fn relay_handler(
    State(state): State<Arc<RelayState>>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    Path((capability, resource_id)): Path<(String, String)>,
    request: Request<Body>,
) -> Response<Body> {
    let capability = Zeroizing::new(capability);
    if !peer.ip().is_loopback()
        || !constant_time_equal(capability.as_str(), state.capability.as_str())
    {
        return empty_response(StatusCode::NOT_FOUND);
    }
    let method = request.method().clone();
    if method != Method::GET && method != Method::HEAD {
        let mut response = empty_response(StatusCode::METHOD_NOT_ALLOWED);
        response
            .headers_mut()
            .insert(header::ALLOW, HeaderValue::from_static("GET, HEAD"));
        return response;
    }

    let Some(resource_url) = state
        .aliases
        .lock()
        .ok()
        .and_then(|mut aliases| aliases.get(&resource_id))
    else {
        return empty_response(StatusCode::NOT_FOUND);
    };
    let Ok(upstream_url) = Url::parse(resource_url.as_str()) else {
        return empty_response(StatusCode::BAD_GATEWAY);
    };
    if validate_upstream_url(&upstream_url, &state.allowed_origin).is_err() {
        return empty_response(StatusCode::BAD_GATEWAY);
    }
    let Ok(headers) = upstream_request_headers(request.headers(), &state.source_headers) else {
        return empty_response(StatusCode::BAD_GATEWAY);
    };

    let upstream = match timeout(
        state.timeout_policy.response_start,
        state
            .client
            .request(method.clone(), upstream_url.clone())
            .headers(headers)
            .send(),
    )
    .await
    {
        Ok(Ok(response)) => response,
        Ok(Err(error)) if error.is_timeout() => {
            return response_for_error(RelayError::UpstreamTimeout);
        }
        Ok(Err(_)) => return response_for_error(RelayError::UpstreamUnavailable),
        Err(_) => return response_for_error(RelayError::UpstreamTimeout),
    };
    let status = upstream.status();
    if status.is_redirection() {
        return response_for_error(RelayError::RedirectRejected);
    }
    if upstream
        .headers()
        .get(header::CONTENT_ENCODING)
        .is_some_and(|value| !value.as_bytes().eq_ignore_ascii_case(b"identity"))
    {
        return empty_response(StatusCode::BAD_GATEWAY);
    }

    // Classify playlists by URL and content type, not by status: a 206, or a 2xx with an odd
    // content type at a playlist URL, must never be streamed unrewritten because its segment
    // URLs would bypass the relay's origin binding.
    let playlist_request = is_manifest_url(&upstream_url) || is_playlist_content_type(&upstream);
    #[cfg(debug_assertions)]
    if status.is_client_error() || status.is_server_error() {
        // URL paths, query keys, and error bodies are untrusted and can contain secrets.
        debug_note(&format!(
            "{method} upstream status={} resource={}",
            status.as_u16(),
            if playlist_request {
                "playlist"
            } else {
                "media"
            }
        ));
    }
    if playlist_request && status != StatusCode::OK {
        return response_for_error(RelayError::UpstreamUnavailable);
    }
    if status.is_client_error() || status.is_server_error() {
        // Error documents may echo private upstream URLs. Keep the status and
        // the range metadata a media client needs, without forwarding the body.
        let mut response = empty_response(status);
        if status == StatusCode::RANGE_NOT_SATISFIABLE
            && let Some(value) = upstream.headers().get(header::CONTENT_RANGE)
        {
            response
                .headers_mut()
                .insert(header::CONTENT_RANGE, value.clone());
        }
        return response;
    }
    let is_manifest = playlist_request;
    if is_manifest && method == Method::HEAD {
        let selected_headers = selected_response_headers(upstream.headers());
        let mut response = empty_response(status);
        copy_selected_headers(response.headers_mut(), &selected_headers, true);
        if !response.headers().contains_key(header::CONTENT_TYPE) {
            response.headers_mut().insert(
                header::CONTENT_TYPE,
                HeaderValue::from_static("application/vnd.apple.mpegurl"),
            );
        }
        return response;
    }
    if method == Method::HEAD {
        let selected_headers = selected_response_headers(upstream.headers());
        let mut response = empty_response(status);
        copy_selected_headers(response.headers_mut(), &selected_headers, false);
        return response;
    }
    let selected_headers = selected_response_headers(upstream.headers());
    let upstream_stream = upstream.bytes_stream();
    if is_manifest {
        let content_type = selected_headers.get(header::CONTENT_TYPE).cloned();
        let body = match read_limited_manifest(upstream_stream).await {
            Ok(body) => body,
            Err(error) => return response_for_error(error),
        };
        let rewritten = {
            let Ok(mut aliases) = state.aliases.lock() else {
                return empty_response(StatusCode::BAD_GATEWAY);
            };
            match rewrite_manifest(&body, &resource_url, &state.allowed_origin, &mut aliases) {
                Ok(rewritten) => rewritten,
                Err(error) => return response_for_error(error),
            }
        };
        drop(body);

        let mut response = empty_response(status);
        copy_selected_headers(response.headers_mut(), &selected_headers, true);
        if let Some(value) = content_type {
            response.headers_mut().insert(header::CONTENT_TYPE, value);
        } else {
            response.headers_mut().insert(
                header::CONTENT_TYPE,
                HeaderValue::from_static("application/vnd.apple.mpegurl"),
            );
        }
        if let Ok(length) = HeaderValue::from_str(&rewritten.len().to_string()) {
            response
                .headers_mut()
                .insert(header::CONTENT_LENGTH, length);
        }
        *response.body_mut() = Body::from(rewritten.to_vec());
        return response;
    }

    let mut response = empty_response(status);
    copy_selected_headers(response.headers_mut(), &selected_headers, false);
    let stream = upstream_stream
        .map(|chunk| chunk.map_err(|_| io::Error::other("upstream media stream failed")));
    *response.body_mut() = Body::from_stream(stream);
    response
}

/// Debug builds only: appends a line to `relay.log` in `KATTRI_DEBUG_DIR`, when that is set.
#[cfg(debug_assertions)]
fn debug_note(line: &str) {
    use std::io::Write;
    let Some(dir) = std::env::var_os("KATTRI_DEBUG_DIR") else {
        return;
    };
    if let Ok(mut file) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(std::path::Path::new(&dir).join("relay.log"))
    {
        let _ = writeln!(file, "{line}");
    }
}

fn selected_response_headers(source: &HeaderMap) -> HeaderMap {
    let mut selected = HeaderMap::new();
    for name in [
        header::ACCEPT_RANGES,
        header::CONTENT_RANGE,
        header::CONTENT_TYPE,
        header::CONTENT_LENGTH,
    ] {
        if let Some(value) = source.get(&name) {
            selected.insert(name, value.clone());
        }
    }
    selected
}

fn response_for_error(_error: RelayError) -> Response<Body> {
    empty_response(StatusCode::BAD_GATEWAY)
}

fn empty_response(status: StatusCode) -> Response<Body> {
    let mut response = Response::new(Body::empty());
    *response.status_mut() = status;
    response
}

fn copy_selected_headers(
    destination: &mut HeaderMap,
    source: &HeaderMap,
    rewritten_manifest: bool,
) {
    for name in [
        header::ACCEPT_RANGES,
        header::CONTENT_RANGE,
        header::CONTENT_TYPE,
    ] {
        if let Some(value) = source.get(&name) {
            destination.insert(name, value.clone());
        }
    }
    if !rewritten_manifest && let Some(value) = source.get(header::CONTENT_LENGTH) {
        destination.insert(header::CONTENT_LENGTH, value.clone());
    }
}

fn upstream_request_headers(
    incoming: &HeaderMap,
    source_headers: &[SecretHeader],
) -> Result<HeaderMap, RelayError> {
    let mut headers = HeaderMap::new();
    for name in ["range", "if-range", "accept", "user-agent"] {
        let name =
            HeaderName::from_bytes(name.as_bytes()).map_err(|_| RelayError::InvalidSourceHeader)?;
        for value in incoming.get_all(&name).iter() {
            let mut value = value.clone();
            value.set_sensitive(true);
            headers.append(name.clone(), value);
        }
    }
    for source_header in source_headers {
        let mut value = HeaderValue::from_str(source_header.value.as_str())
            .map_err(|_| RelayError::InvalidSourceHeader)?;
        value.set_sensitive(true);
        headers.insert(source_header.name.clone(), value);
    }
    // Keep wire representation stable even if a reqwest feature enables
    // transparent content decoding. This value is generated by the relay, not
    // forwarded from the media engine.
    headers.insert(
        header::ACCEPT_ENCODING,
        HeaderValue::from_static("identity"),
    );
    Ok(headers)
}

fn validate_source_headers(
    headers: Vec<PlaybackSourceHeader>,
    require_authorization: bool,
) -> Result<Vec<SecretHeader>, RelayError> {
    if headers.len() > MAX_SOURCE_HEADER_COUNT {
        return Err(RelayError::InvalidSourceHeader);
    }
    let mut result = Vec::with_capacity(headers.len());
    let mut has_authorization = false;
    let mut names = HashSet::new();
    let mut total_header_bytes = 0_usize;
    for header in headers {
        let (raw_name, raw_value) = header.as_pair();
        total_header_bytes = total_header_bytes
            .checked_add(raw_name.len())
            .and_then(|total| total.checked_add(raw_value.len()))
            .ok_or(RelayError::InvalidSourceHeader)?;
        if total_header_bytes > MAX_SOURCE_HEADER_BYTES {
            return Err(RelayError::InvalidSourceHeader);
        }
        let name = HeaderName::from_bytes(raw_name.as_bytes())
            .map_err(|_| RelayError::InvalidSourceHeader)?;
        if source_header_refused(&name, raw_value) || !names.insert(name.clone()) {
            return Err(RelayError::InvalidSourceHeader);
        }
        if name == header::AUTHORIZATION {
            if has_authorization {
                return Err(RelayError::InvalidSourceHeader);
            }
            has_authorization = true;
        }
        HeaderValue::from_str(raw_value).map_err(|_| RelayError::InvalidSourceHeader)?;
        result.push(SecretHeader {
            name,
            value: Zeroizing::new(raw_value.to_owned()),
        });
    }
    if require_authorization && !has_authorization {
        return Err(RelayError::InvalidSourceHeader);
    }
    Ok(result)
}

fn forbidden_source_header(name: &HeaderName) -> bool {
    matches!(
        name.as_str(),
        "host"
            | "proxy-authorization"
            | "proxy-connection"
            | "connection"
            | "keep-alive"
            | "te"
            | "trailer"
            | "transfer-encoding"
            | "upgrade"
            | "content-length"
            | "expect"
    )
}

/// Whether a server-required header cannot be forwarded safely by the relay.
///
/// The relay owns the upstream request framing, so hop-by-hop and routing headers are
/// refused. It also always sends `Accept-Encoding: identity` so manifest rewriting sees
/// uncompressed bodies; a requirement for identity is therefore satisfiable, but any other
/// encoding value is refused instead of being silently overridden.
fn source_header_refused(name: &HeaderName, value: &str) -> bool {
    forbidden_source_header(name)
        || (name == header::ACCEPT_ENCODING && !value.trim().eq_ignore_ascii_case("identity"))
}

async fn read_limited_manifest<S, B>(mut stream: S) -> Result<Zeroizing<Vec<u8>>, RelayError>
where
    S: Stream<Item = Result<B, reqwest::Error>> + Unpin,
    B: AsRef<[u8]>,
{
    let mut body = Zeroizing::new(Vec::new());
    while let Some(chunk) = stream.next().await {
        let chunk = chunk.map_err(|error| {
            if error.is_timeout() {
                RelayError::UpstreamTimeout
            } else {
                RelayError::UpstreamUnavailable
            }
        })?;
        let chunk = chunk.as_ref();
        if body.len().saturating_add(chunk.len()) > MAX_MANIFEST_BYTES {
            return Err(RelayError::ManifestTooLarge);
        }
        body.extend_from_slice(chunk);
    }
    Ok(body)
}

fn is_manifest_url(url: &Url) -> bool {
    url.path().to_ascii_lowercase().ends_with(".m3u8")
}

fn is_playlist_content_type(response: &reqwest::Response) -> bool {
    let Some(value) = response.headers().get(header::CONTENT_TYPE) else {
        return false;
    };
    let media_type = value
        .to_str()
        .unwrap_or_default()
        .split(';')
        .next()
        .unwrap_or_default()
        .trim()
        .to_ascii_lowercase();
    matches!(
        media_type.as_str(),
        "application/vnd.apple.mpegurl"
            | "application/x-mpegurl"
            | "audio/mpegurl"
            | "audio/x-mpegurl"
    )
}

fn parse_allowed_origin(value: &str) -> Result<Url, RelayError> {
    let origin = Url::parse(value).map_err(|_| RelayError::InvalidOrigin)?;
    if !matches!(origin.scheme(), "http" | "https")
        || origin.host_str().is_none()
        || !origin.username().is_empty()
        || origin.password().is_some()
        || origin.path() != "/"
        || origin.query().is_some()
        || origin.fragment().is_some()
    {
        return Err(RelayError::InvalidOrigin);
    }
    // Plain HTTP would send the access token in cleartext, so it is accepted
    // only for hosts that cannot leave the local network.
    if origin.scheme() == "http" && !is_local_network_host(origin.host_str().unwrap_or_default()) {
        return Err(RelayError::InvalidOrigin);
    }
    Ok(origin)
}

/// Return whether a host names the loopback interface, a localhost name,
/// or a private or link-local address. `.local` is not local: any LAN peer
/// can answer mDNS.
fn is_local_network_host(host: &str) -> bool {
    let host = host
        .strip_prefix('[')
        .and_then(|value| value.strip_suffix(']'))
        .unwrap_or(host);
    let lowercase = host.to_ascii_lowercase();
    if lowercase == "localhost" || lowercase.ends_with(".localhost") {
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

fn validate_upstream_url(url: &Url, allowed_origin: &Url) -> Result<(), RelayError> {
    if url.as_str().len() > MAX_UPSTREAM_URL_BYTES
        || !matches!(url.scheme(), "http" | "https")
        || url.host_str().is_none()
        || !url.username().is_empty()
        || url.password().is_some()
        || url.fragment().is_some()
    {
        return Err(RelayError::InvalidSource);
    }
    if url.origin() != allowed_origin.origin() {
        return Err(RelayError::CrossOriginResource);
    }
    Ok(())
}

fn rewrite_manifest(
    bytes: &[u8],
    playlist_url: &SecretUrl,
    allowed_origin: &Url,
    aliases: &mut AliasTable,
) -> Result<Zeroizing<Vec<u8>>, RelayError> {
    if bytes.len() > MAX_MANIFEST_BYTES {
        return Err(RelayError::ManifestTooLarge);
    }
    let text = std::str::from_utf8(bytes).map_err(|_| RelayError::InvalidManifest)?;
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    let base_url = Url::parse(playlist_url.as_str()).map_err(|_| RelayError::InvalidManifest)?;
    validate_upstream_url(&base_url, allowed_origin).map_err(|_| RelayError::InvalidManifest)?;

    let mut lines = split_playlist_lines(text)?;
    let first_line = lines.first().ok_or(RelayError::InvalidManifest)?;
    if first_line
        .content
        .strip_prefix('\u{feff}')
        .unwrap_or(first_line.content.as_str())
        != "#EXTM3U"
    {
        return Err(RelayError::InvalidManifest);
    }

    let mut resolved = Vec::new();
    for line in &mut lines {
        line.uri_ranges = if line.content.starts_with('#') {
            uri_attribute_ranges(&line.content)?
        } else if line.content.is_empty() {
            Vec::new()
        } else {
            if line.content.trim() != line.content.as_str() {
                return Err(RelayError::InvalidManifest);
            }
            line.whole_line_uri = true;
            Vec::new()
        };
        if !line.whole_line_uri
            && has_absolute_url_outside_uri_ranges(&line.content, &line.uri_ranges)
        {
            return Err(RelayError::UnsupportedManifestReference);
        }
        let reference_count = line.uri_ranges.len() + usize::from(line.whole_line_uri);
        if resolved.len().saturating_add(reference_count) > MAX_URI_REFERENCES {
            return Err(RelayError::TooManyReferences);
        }
        if line.whole_line_uri {
            let url = resolve_hls_reference(&line.content, &base_url, allowed_origin)?;
            resolved.push(url);
        }
        for range in &line.uri_ranges {
            let reference = &line.content[range.clone()];
            let url = resolve_hls_reference(reference, &base_url, allowed_origin)?;
            resolved.push(url);
        }
    }

    let ids = aliases.register_batch(&resolved)?;
    let mut result = Zeroizing::new(Vec::with_capacity(bytes.len().min(MAX_MANIFEST_BYTES)));
    let mut id_index = 0;
    for line in lines {
        let mut cursor = 0;
        if line.whole_line_uri {
            result.extend_from_slice(b"./");
            result.extend_from_slice(ids[id_index].as_bytes());
            id_index += 1;
            cursor = line.content.len();
        }
        for range in line.uri_ranges {
            result.extend_from_slice(line.content[cursor..range.start].as_bytes());
            result.extend_from_slice(b"./");
            result.extend_from_slice(ids[id_index].as_bytes());
            id_index += 1;
            cursor = range.end;
        }
        result.extend_from_slice(line.content[cursor..].as_bytes());
        result.extend_from_slice(line.ending.as_bytes());
    }
    debug_assert_eq!(id_index, ids.len());
    Ok(result)
}

struct PlaylistLine {
    content: Zeroizing<String>,
    ending: String,
    uri_ranges: Vec<Range<usize>>,
    whole_line_uri: bool,
}

fn split_playlist_lines(text: &str) -> Result<Vec<PlaylistLine>, RelayError> {
    let mut lines = Vec::new();
    for line in text.split_inclusive('\n') {
        if lines.len() >= MAX_MANIFEST_LINES {
            return Err(RelayError::ManifestTooLarge);
        }
        let (without_lf, ending) = match line.strip_suffix('\n') {
            Some(without_lf) => (without_lf, "\n"),
            None => (line, ""),
        };
        let (content, ending) = match without_lf.strip_suffix('\r') {
            Some(content) if ending == "\n" => (content, "\r\n"),
            Some(_) => return Err(RelayError::InvalidManifest),
            None => (without_lf, ending),
        };
        lines.push(PlaylistLine {
            content: Zeroizing::new(content.to_owned()),
            ending: ending.to_owned(),
            uri_ranges: Vec::new(),
            whole_line_uri: false,
        });
    }
    if lines.is_empty() {
        return Err(RelayError::InvalidManifest);
    }
    Ok(lines)
}

fn uri_attribute_ranges(line: &str) -> Result<Vec<Range<usize>>, RelayError> {
    let tag = line.split(':').next().unwrap_or(line);
    if tag.eq_ignore_ascii_case("#EXT-X-CONTENT-STEERING") {
        return Err(RelayError::UnsupportedManifestReference);
    }
    let Some(colon) = line.find(':') else {
        return Ok(Vec::new());
    };
    let bytes = line.as_bytes();
    let start = colon + 1;
    let mut segment_start = start;
    let mut in_quotes = false;
    let mut ranges = Vec::new();

    for index in start..=bytes.len() {
        if index < bytes.len() && bytes[index] == b'"' {
            in_quotes = !in_quotes;
        }
        if index == bytes.len() || (bytes[index] == b',' && !in_quotes) {
            let segment = &line[segment_start..index];
            if let Some(equal) = segment.find('=') {
                let key = segment[..equal].trim();
                let value_start = segment_start + equal + 1;
                let value = segment[equal + 1..].trim();
                let leading = segment[equal + 1..].len() - segment[equal + 1..].trim_start().len();
                let value_start = value_start + leading;
                let normalized_key = key.to_ascii_uppercase();
                let url_named = normalized_key.contains("URI") || normalized_key.contains("URL");
                if normalized_key == "URI" {
                    if !tag_supports_uri_attribute(tag) {
                        return Err(RelayError::UnsupportedManifestReference);
                    }
                    if value.len() < 2 || !value.starts_with('"') || !value.ends_with('"') {
                        return Err(RelayError::InvalidManifest);
                    }
                    let inner = &value[1..value.len() - 1];
                    if inner.contains('"') {
                        return Err(RelayError::InvalidManifest);
                    }
                    ranges.push(value_start + 1..value_start + value.len() - 1);
                } else if url_named || looks_like_url_attribute_value(value, tag, key) {
                    return Err(RelayError::UnsupportedManifestReference);
                }
            }
            segment_start = index + 1;
        }
    }
    if in_quotes {
        return Err(RelayError::InvalidManifest);
    }
    Ok(ranges)
}

fn has_absolute_url_outside_uri_ranges(line: &str, uri_ranges: &[Range<usize>]) -> bool {
    let mut cursor = 0;
    for range in uri_ranges {
        if line[cursor..range.start].contains("://") {
            return true;
        }
        cursor = range.end;
    }
    line[cursor..].contains("://")
}

fn tag_supports_uri_attribute(tag: &str) -> bool {
    [
        "#EXT-X-KEY",
        "#EXT-X-MAP",
        "#EXT-X-MEDIA",
        "#EXT-X-I-FRAME-STREAM-INF",
        "#EXT-X-SESSION-DATA",
        "#EXT-X-SESSION-KEY",
        "#EXT-X-PRELOAD-HINT",
        "#EXT-X-RENDITION-REPORT",
        "#EXT-X-IMAGE-STREAM-INF",
        "#EXT-X-PART",
    ]
    .iter()
    .any(|supported| tag.eq_ignore_ascii_case(supported))
}

fn tag_supports_attribute(tag: &str, key: &str) -> bool {
    let tag = tag.to_ascii_uppercase();
    let key = key.to_ascii_uppercase();
    let allowed: &[&str] = match tag.as_str() {
        "#EXT-X-KEY" => &["METHOD", "URI", "IV", "KEYFORMAT", "KEYFORMATVERSIONS"],
        "#EXT-X-MAP" => &["URI", "BYTERANGE"],
        "#EXT-X-MEDIA" => &[
            "TYPE",
            "URI",
            "GROUP-ID",
            "LANGUAGE",
            "ASSOC-LANGUAGE",
            "NAME",
            "DEFAULT",
            "AUTOSELECT",
            "FORCED",
            "INSTREAM-ID",
            "CHARACTERISTICS",
            "CHANNELS",
            "STABLE-RENDITION-ID",
        ],
        "#EXT-X-I-FRAME-STREAM-INF" => &[
            "BANDWIDTH",
            "URI",
            "AVERAGE-BANDWIDTH",
            "CODECS",
            "RESOLUTION",
            "HDCP-LEVEL",
            "VIDEO",
            "SCORE",
            "STABLE-VARIANT-ID",
            "VIDEO-RANGE",
            "REQ-VIDEO-LAYOUT",
        ],
        "#EXT-X-SESSION-DATA" => &["DATA-ID", "VALUE", "URI", "LANGUAGE"],
        "#EXT-X-SESSION-KEY" => &["METHOD", "URI", "IV", "KEYFORMAT", "KEYFORMATVERSIONS"],
        "#EXT-X-PRELOAD-HINT" => &["TYPE", "URI", "BYTERANGE-START", "BYTERANGE-LENGTH"],
        "#EXT-X-RENDITION-REPORT" => &["URI", "LAST-MSN", "LAST-PART"],
        "#EXT-X-IMAGE-STREAM-INF" => &[
            "BANDWIDTH",
            "URI",
            "CODECS",
            "RESOLUTION",
            "VIDEO",
            "SCORE",
            "STABLE-VARIANT-ID",
            "VIDEO-RANGE",
            "REQ-VIDEO-LAYOUT",
            "PATHWAY-ID",
        ],
        "#EXT-X-PART" => &["DURATION", "URI", "INDEPENDENT", "BYTERANGE", "GAP"],
        "#EXT-X-STREAM-INF" => &[
            "BANDWIDTH",
            "AVERAGE-BANDWIDTH",
            "CODECS",
            "RESOLUTION",
            "FRAME-RATE",
            "HDCP-LEVEL",
            "AUDIO",
            "VIDEO",
            "SUBTITLES",
            "CLOSED-CAPTIONS",
            "SCORE",
            "STABLE-VARIANT-ID",
            "VIDEO-RANGE",
            "REQ-VIDEO-LAYOUT",
            "PATHWAY-ID",
        ],
        "#EXT-X-DATERANGE" => &[
            "ID",
            "CLASS",
            "START-DATE",
            "CUE",
            "END-DATE",
            "DURATION",
            "PLANNED-DURATION",
            "END-ON-NEXT",
            "SCTE35-CMD",
            "SCTE35-OUT",
            "SCTE35-IN",
            "SCTE35-TYPE",
        ],
        "#EXT-X-DEFINE" => &["NAME", "VALUE", "IMPORT", "QUERYPARAM"],
        "#EXT-X-SERVER-CONTROL" => &[
            "CAN-BLOCK-RELOAD",
            "CAN-SKIP-UNTIL",
            "HOLD-BACK",
            "PART-HOLD-BACK",
            "CAN-SKIP-DATERANGES",
        ],
        "#EXT-X-PART-INF" => &["PART-TARGET"],
        "#EXT-X-SKIP" => &["SKIPPED-SEGMENTS", "RECENTLY-REMOVED-DATERANGES"],
        "#EXT-X-START" => &["TIME-OFFSET", "PRECISE"],
        _ => return false,
    };
    allowed.contains(&key.as_str())
}

fn looks_like_url_attribute_value(value: &str, tag: &str, key: &str) -> bool {
    let value = value.trim();
    let known_non_url_slash_value = (tag.eq_ignore_ascii_case("#EXT-X-MEDIA")
        && key.eq_ignore_ascii_case("CHANNELS"))
        || (tag.eq_ignore_ascii_case("#EXT-X-KEY")
            && key.eq_ignore_ascii_case("KEYFORMATVERSIONS"))
        || (tag_supports_attribute(tag, key)
            && !key.eq_ignore_ascii_case("URI")
            && !key.to_ascii_uppercase().contains("URL"));
    value.contains("://")
        || value.starts_with('/')
        || value.starts_with("./")
        || value.starts_with("../")
        || value.contains('?')
        || value.contains('#')
        || value.contains('\\')
        || (value.contains('/') && !known_non_url_slash_value)
        || value.split_once(':').is_some_and(|(scheme, _)| {
            !scheme.is_empty() && scheme.bytes().all(|byte| byte.is_ascii_alphabetic())
        })
}

fn resolve_hls_reference(
    reference: &str,
    playlist_url: &Url,
    allowed_origin: &Url,
) -> Result<SecretUrl, RelayError> {
    if reference.is_empty()
        || reference.chars().any(char::is_control)
        || reference.trim() != reference
        || reference.contains("{$")
    {
        return Err(RelayError::InvalidManifest);
    }
    let resolved = playlist_url
        .join(reference)
        .map_err(|_| RelayError::InvalidManifest)?;
    validate_upstream_url(&resolved, allowed_origin).map_err(|error| match error {
        RelayError::CrossOriginResource => RelayError::CrossOriginResource,
        _ => RelayError::InvalidManifest,
    })?;
    Ok(SecretUrl::from_url(resolved))
}

fn unique_resource_id(
    existing: &HashMap<String, SecretUrl>,
    reserved: &HashSet<String>,
) -> Result<String, RelayError> {
    loop {
        let token = random_hex(RESOURCE_ID_BYTES)?;
        let id = token.as_str().to_owned();
        if !existing.contains_key(&id) && !reserved.contains(&id) {
            return Ok(id);
        }
    }
}

fn random_hex(byte_count: usize) -> Result<Zeroizing<String>, RelayError> {
    let mut random = Zeroizing::new(vec![0_u8; byte_count]);
    getrandom::fill(&mut random).map_err(|_| RelayError::RandomUnavailable)?;
    let mut output = Zeroizing::new(String::with_capacity(byte_count * 2));
    const HEX: &[u8; 16] = b"0123456789abcdef";
    for byte in random.iter().copied() {
        output.push(HEX[(byte >> 4) as usize] as char);
        output.push(HEX[(byte & 0x0f) as usize] as char);
    }
    Ok(output)
}

fn constant_time_equal(left: &str, right: &str) -> bool {
    if left.len() != right.len() {
        return false;
    }
    left.bytes()
        .zip(right.bytes())
        .fold(0_u8, |difference, (left, right)| {
            difference | (left ^ right)
        })
        == 0
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::body::Body;
    use tokio::{sync::oneshot, time::sleep};

    #[test]
    fn stale_relay_drop_releases_only_its_own_upstream() {
        let (tx, mut old) = oneshot::channel();
        let stale = RelayHandle::for_test().with_upstream(DropSignal(Some(tx)));
        let (tx, mut current) = oneshot::channel();
        let live = RelayHandle::for_test().with_upstream(DropSignal(Some(tx)));
        drop(stale);
        assert_eq!(old.try_recv(), Ok(()));
        assert_eq!(current.try_recv(), Err(oneshot::error::TryRecvError::Empty));
        live.shutdown().unwrap();
        assert_eq!(current.try_recv(), Ok(()));
    }

    struct DropSignal(Option<oneshot::Sender<()>>);

    impl Drop for DropSignal {
        fn drop(&mut self) {
            if let Some(sender) = self.0.take() {
                let _ = sender.send(());
            }
        }
    }

    fn origin() -> Url {
        Url::parse("https://jellyfin.example:8920/").expect("valid test origin")
    }

    fn initial_aliases(source: &str) -> (SecretUrl, AliasTable) {
        let url = Url::parse(source).expect("valid test source");
        let mut aliases = AliasTable::default();
        aliases
            .insert_initial(SecretUrl::from_url(url.clone()))
            .expect("random alias");
        (SecretUrl::from_url(url), aliases)
    }

    fn segment(index: usize) -> SecretUrl {
        SecretUrl::from_url(
            Url::parse(&format!("https://jellyfin.example/segment/{index}")).expect("URL"),
        )
    }

    #[test]
    fn oversized_alias_batch_fails_atomically_and_existing_urls_remain_usable() {
        let (source, mut aliases) = initial_aliases("https://jellyfin.example/master.m3u8");
        let first = aliases.register_batch(&[segment(0)]).expect("first alias")[0].clone();
        let oversized: Vec<_> = (1..=MAX_ALIAS_COUNT).map(segment).collect();
        let mut with_known = oversized.clone();
        with_known.push(segment(0));
        assert!(matches!(
            aliases.register_batch(&with_known),
            Err(RelayError::AliasLimitReached)
        ));
        assert_eq!(aliases.by_id.len(), 2);
        assert!(!aliases.by_url.contains_key(&segment(1)));
        assert_eq!(aliases.get(&first).as_ref(), Some(&segment(0)));
        assert!(aliases.by_url.contains_key(&source));

        let accepted = aliases
            .register_batch(&[segment(1), segment(1), segment(0)])
            .expect("batch fits");
        assert_eq!(accepted[0], accepted[1]);
        assert_eq!(accepted[2], first);
        assert_eq!(aliases.get(&accepted[0]).as_ref(), Some(&segment(1)));
    }

    #[test]
    fn full_alias_table_evicts_least_recently_used_but_keeps_the_batch_and_source() {
        let (source, mut aliases) = initial_aliases("https://jellyfin.example/master.m3u8");
        let filler: Vec<_> = (0..MAX_ALIAS_COUNT - 1).map(segment).collect();
        let filler_ids = aliases.register_batch(&filler).expect("fill table");
        assert_eq!(aliases.by_id.len(), MAX_ALIAS_COUNT);

        // Fetching segment 1 makes it recent, so segment 2 is now the oldest
        // alias that is not in the next batch.
        assert!(aliases.get(&filler_ids[1]).is_some());
        let next = aliases
            .register_batch(&[segment(0), segment(MAX_ALIAS_COUNT)])
            .expect("rolling refresh at capacity");
        assert_eq!(next[0], filler_ids[0]);
        assert_eq!(aliases.by_id.len(), MAX_ALIAS_COUNT);
        assert!(aliases.get(&filler_ids[2]).is_none());
        assert!(aliases.get(&filler_ids[1]).is_some());
        assert_eq!(
            aliases.get(&next[1]).as_ref(),
            Some(&segment(MAX_ALIAS_COUNT))
        );
        assert!(aliases.by_url.contains_key(&source));
    }

    #[test]
    fn rolling_playlist_outlives_the_alias_limit() {
        let (source, mut aliases) = initial_aliases("https://jellyfin.example/live.m3u8");
        let window = 6;
        // Ten times the table size in distinct segments, as a long live session
        // would produce.
        for start in 0..MAX_ALIAS_COUNT * 10 {
            let batch: Vec<_> = (start..start + window).map(segment).collect();
            let ids = aliases.register_batch(&batch).expect("rolling refresh");
            for (id, url) in ids.iter().zip(&batch) {
                assert_eq!(aliases.get(id).as_ref(), Some(url));
            }
        }
        assert!(aliases.by_id.len() <= MAX_ALIAS_COUNT);
        assert_eq!(aliases.by_id.len(), aliases.by_url.len());
        assert_eq!(aliases.stamps.len(), aliases.recency.len());
        assert!(aliases.by_url.contains_key(&source));
    }

    async fn start_timeout_fixture(
        upstream_router: Router,
        path: &str,
        timeout_policy: TimeoutPolicy,
    ) -> (String, RelayHandle, tokio::task::JoinHandle<()>) {
        let upstream_listener = tokio::net::TcpListener::bind((Ipv4Addr::LOCALHOST, 0))
            .await
            .expect("bind upstream fixture");
        let upstream_port = upstream_listener
            .local_addr()
            .expect("upstream fixture address")
            .port();
        let upstream_task = tokio::spawn(async move {
            axum::serve(upstream_listener, upstream_router)
                .await
                .expect("upstream fixture should serve");
        });

        let allowed_origin = Url::parse(&format!("http://127.0.0.1:{upstream_port}/"))
            .expect("valid upstream origin");
        let upstream_url = allowed_origin.join(path).expect("valid upstream URL");
        let mut aliases = AliasTable::default();
        let resource_id = aliases
            .insert_initial(SecretUrl::from_url(upstream_url))
            .expect("create media alias");
        let capability = random_hex(CAPABILITY_BYTES).expect("random test capability");
        let route_capability = capability.clone();
        let relay_listener = StdTcpListener::bind(SocketAddrV4::new(Ipv4Addr::LOCALHOST, 0))
            .expect("bind relay fixture");
        let relay_port = relay_listener
            .local_addr()
            .expect("relay fixture address")
            .port();
        let relay_policy = timeout_policy;
        let relay_handle =
            spawn_server_thread_with_policy(relay_listener, timeout_policy, move |client| {
                let state = Arc::new(RelayState {
                    allowed_origin,
                    capability: route_capability,
                    aliases: Mutex::new(aliases),
                    source_headers: Vec::new(),
                    client,
                    timeout_policy: relay_policy,
                });
                Router::new()
                    .route("/r/{capability}/{resource_id}", any(relay_handler))
                    .with_state(state)
            })
            .expect("relay fixture should start");
        let relay_url = format!(
            "http://127.0.0.1:{relay_port}/r/{}/{resource_id}",
            capability.as_str()
        );
        (relay_url, relay_handle, upstream_task)
    }

    fn fixture_client() -> HttpClient {
        HttpClient::builder()
            .no_proxy()
            .build()
            .expect("fixture HTTP client")
    }

    #[tokio::test]
    async fn shutdown_completes_when_downstream_client_stops_reading() {
        use std::io::Write;

        let router = Router::new().route(
            "/large",
            axum::routing::get(|| async {
                let chunks = (0..512).map(|_| Ok::<_, io::Error>(vec![b'x'; 64 * 1024]));
                Response::new(Body::from_stream(stream::iter(chunks)))
            }),
        );
        let (url, relay, upstream) =
            start_timeout_fixture(router, "large", TimeoutPolicy::DEFAULT).await;
        let address = url
            .strip_prefix("http://")
            .and_then(|rest| rest.split('/').next())
            .expect("fixture URL has an authority");
        let request_path = &url[url.find("/r/").expect("fixture path")..];
        let mut client = std::net::TcpStream::connect(address).expect("raw fixture client");
        write!(
            client,
            "GET {request_path} HTTP/1.1\r\nHost: {address}\r\nConnection: keep-alive\r\n\r\n"
        )
        .expect("write fixture request");
        // Do not read the response: the large body fills the socket buffer and backpressures
        // the relay connection until shutdown has to cancel it.
        sleep(Duration::from_millis(400)).await;
        let started = std::time::Instant::now();
        relay.shutdown().expect("forced shutdown should succeed");
        assert!(
            started.elapsed() < Duration::from_secs(4),
            "shutdown should not wait for the stalled peer"
        );
        drop(client);
        upstream.abort();
    }

    #[tokio::test]
    async fn upstream_redirect_is_rejected_without_following_it() {
        let router = Router::new()
            .route(
                "/redirect",
                axum::routing::get(|| async {
                    let mut response = Response::new(Body::from("redirect"));
                    *response.status_mut() = StatusCode::FOUND;
                    response
                        .headers_mut()
                        .insert(header::LOCATION, HeaderValue::from_static("/target"));
                    response
                }),
            )
            .route("/target", axum::routing::get(|| async { "target" }));
        let (url, relay, upstream) =
            start_timeout_fixture(router, "redirect", TimeoutPolicy::DEFAULT).await;

        let response = fixture_client()
            .get(url)
            .send()
            .await
            .expect("relay should return a gateway response");
        assert_eq!(response.status(), StatusCode::BAD_GATEWAY);

        relay.shutdown().expect("relay fixture should stop");
        upstream.abort();
    }

    #[tokio::test]
    async fn upstream_client_and_server_errors_pass_through_with_their_status() {
        for status in [
            StatusCode::BAD_REQUEST,
            StatusCode::UNAUTHORIZED,
            StatusCode::FORBIDDEN,
            StatusCode::NOT_FOUND,
            StatusCode::RANGE_NOT_SATISFIABLE,
            StatusCode::INTERNAL_SERVER_ERROR,
            StatusCode::SERVICE_UNAVAILABLE,
        ] {
            let router = Router::new().route(
                "/media.mkv",
                axum::routing::get(move || async move {
                    let mut response =
                        Response::new(Body::from("server included a private URL here"));
                    *response.status_mut() = status;
                    if status == StatusCode::RANGE_NOT_SATISFIABLE {
                        response.headers_mut().insert(
                            header::CONTENT_RANGE,
                            HeaderValue::from_static("bytes */10"),
                        );
                    }
                    response
                }),
            );
            let (url, relay, upstream) =
                start_timeout_fixture(router, "media.mkv", TimeoutPolicy::DEFAULT).await;

            let response = fixture_client()
                .get(url)
                .send()
                .await
                .expect("relay should answer");
            assert_eq!(response.status(), status, "status must pass through");
            if status == StatusCode::RANGE_NOT_SATISFIABLE {
                assert_eq!(response.headers()[header::CONTENT_RANGE], "bytes */10");
            }
            assert!(response.bytes().await.expect("read error body").is_empty());

            relay.shutdown().expect("relay fixture should stop");
            upstream.abort();
        }
    }

    #[tokio::test]
    async fn oversized_hls_manifest_from_upstream_is_a_bad_gateway() {
        let router = Router::new().route(
            "/huge.m3u8",
            axum::routing::get(|| async {
                let mut body = String::from("#EXTM3U\n");
                while body.len() <= MAX_MANIFEST_BYTES {
                    body.push_str("#EXT-X-VERSION:3\n");
                }
                let mut response = Response::new(Body::from(body));
                response.headers_mut().insert(
                    header::CONTENT_TYPE,
                    HeaderValue::from_static("application/vnd.apple.mpegurl"),
                );
                response
            }),
        );
        let (url, relay, upstream) =
            start_timeout_fixture(router, "huge.m3u8", TimeoutPolicy::DEFAULT).await;

        let response = fixture_client()
            .get(url)
            .send()
            .await
            .expect("relay should answer");
        assert_eq!(response.status(), StatusCode::BAD_GATEWAY);

        relay.shutdown().expect("relay fixture should stop");
        upstream.abort();
    }

    #[tokio::test]
    async fn manifest_served_through_the_relay_hides_every_upstream_reference() {
        let router = Router::new().route(
            "/hls/main.m3u8",
            axum::routing::get(|| async {
                let api_key = ["api_", "key"].concat();
                let manifest = format!(
                    "#EXTM3U\n#EXT-X-MAP:URI=\"init.mp4?{api_key}=map-secret\"\n#EXTINF:4,\nseg-1.m4s?{api_key}=seg-secret\n"
                );
                let mut response = Response::new(Body::from(manifest));
                response.headers_mut().insert(
                    header::CONTENT_TYPE,
                    HeaderValue::from_static("application/vnd.apple.mpegurl"),
                );
                response
            }),
        );
        let (url, relay, upstream) =
            start_timeout_fixture(router, "hls/main.m3u8", TimeoutPolicy::DEFAULT).await;

        let response = fixture_client()
            .get(url)
            .send()
            .await
            .expect("relay should answer");
        assert_eq!(response.status(), StatusCode::OK);
        let body = response.text().await.expect("manifest body");
        for secret in [
            "map-secret",
            "seg-secret",
            "init.mp4",
            "seg-1.m4s",
            "127.0.0.1",
        ] {
            assert!(!body.contains(secret), "{secret} leaked: {body}");
        }
        assert!(body.starts_with("#EXTM3U"));

        relay.shutdown().expect("relay fixture should stop");
        upstream.abort();
    }

    #[tokio::test]
    async fn redirect_on_a_manifest_url_is_rejected_too() {
        let router = Router::new().route(
            "/main.m3u8",
            axum::routing::get(|| async {
                let mut response = Response::new(Body::empty());
                *response.status_mut() = StatusCode::TEMPORARY_REDIRECT;
                response.headers_mut().insert(
                    header::LOCATION,
                    HeaderValue::from_static("http://127.0.0.1:1/other.m3u8"),
                );
                response
            }),
        );
        let (url, relay, upstream) =
            start_timeout_fixture(router, "main.m3u8", TimeoutPolicy::DEFAULT).await;

        let response = fixture_client()
            .get(url)
            .send()
            .await
            .expect("relay should answer");
        assert_eq!(response.status(), StatusCode::BAD_GATEWAY);
        assert!(response.headers().get(header::LOCATION).is_none());

        relay.shutdown().expect("relay fixture should stop");
        upstream.abort();
    }

    #[tokio::test]
    async fn stalled_upstream_headers_fail_within_response_start_deadline() {
        let router = Router::new().route(
            "/headers",
            axum::routing::get(|| async {
                futures_util::future::pending::<Response<Body>>().await
            }),
        );
        let policy = TimeoutPolicy {
            response_start: Duration::from_millis(150),
            read_idle: Duration::from_millis(500),
        };
        let (url, relay, upstream) = start_timeout_fixture(router, "headers", policy).await;

        let response = timeout(Duration::from_secs(2), fixture_client().get(url).send())
            .await
            .expect("relay should bound the stalled headers")
            .expect("relay should return a gateway response");
        assert_eq!(response.status(), StatusCode::BAD_GATEWAY);

        relay.shutdown().expect("relay fixture should stop");
        upstream.abort();
    }

    #[tokio::test]
    async fn headers_return_before_a_stalled_first_body_chunk_and_body_errors_stream() {
        let router = Router::new().route(
            "/body",
            axum::routing::get(|| async {
                Body::from_stream(stream::once(async {
                    sleep(Duration::from_secs(2)).await;
                    Ok::<_, io::Error>(b"late".to_vec())
                }))
            }),
        );
        let policy = TimeoutPolicy {
            response_start: Duration::from_millis(500),
            read_idle: Duration::from_millis(150),
        };
        let (url, relay, upstream) = start_timeout_fixture(router, "body", policy).await;

        let response = timeout(Duration::from_secs(2), fixture_client().get(url).send())
            .await
            .expect("headers should be returned without waiting for the first body chunk")
            .expect("relay should return upstream headers");
        assert_eq!(response.status(), StatusCode::OK);
        let body_result = timeout(Duration::from_secs(2), response.bytes())
            .await
            .expect("idle timeout should bound the stalled first body chunk");
        assert!(
            body_result.is_err(),
            "a stalled upstream body must surface as a stream error"
        );

        relay.shutdown().expect("relay fixture should stop");
        upstream.abort();
    }

    #[tokio::test]
    async fn stalled_head_headers_fail_within_response_start_deadline() {
        let (started_sender, started_receiver) = oneshot::channel();
        let started_sender = Arc::new(Mutex::new(Some(started_sender)));
        let router = Router::new().route(
            "/head",
            axum::routing::any(move || {
                if let Ok(mut sender) = started_sender.lock()
                    && let Some(sender) = sender.take()
                {
                    let _ = sender.send(());
                }
                async { futures_util::future::pending::<Response<Body>>().await }
            }),
        );
        let policy = TimeoutPolicy {
            response_start: Duration::from_millis(150),
            read_idle: Duration::from_millis(500),
        };
        let (url, relay, upstream) = start_timeout_fixture(router, "head", policy).await;
        let request = tokio::spawn(async move { fixture_client().head(url).send().await });
        timeout(Duration::from_secs(2), started_receiver)
            .await
            .expect("upstream HEAD handler should start")
            .expect("upstream HEAD start signal should arrive");
        let response = timeout(Duration::from_secs(2), request)
            .await
            .expect("HEAD response-start timeout should complete")
            .expect("HEAD request task should complete")
            .expect("relay should return a gateway response");
        assert_eq!(response.status(), StatusCode::BAD_GATEWAY);

        relay.shutdown().expect("relay fixture should stop");
        upstream.abort();
    }

    #[tokio::test]
    async fn stalled_hls_manifest_body_fails_with_existing_idle_timeout() {
        let (stalled_sender, stalled_receiver) = oneshot::channel();
        let stalled_sender = Arc::new(Mutex::new(Some(stalled_sender)));
        let router = Router::new().route(
            "/playlist.m3u8",
            axum::routing::get({
                let stalled_sender = stalled_sender.clone();
                move || {
                    let stalled_sender = stalled_sender.clone();
                    async move {
                        let chunks = stream::iter([Ok::<_, io::Error>(b"#EXTM3U\n".to_vec())])
                            .chain(stream::once(async move {
                                if let Ok(mut sender) = stalled_sender.lock()
                                    && let Some(sender) = sender.take()
                                {
                                    let _ = sender.send(());
                                }
                                futures_util::future::pending::<Result<Vec<u8>, io::Error>>().await
                            }));
                        let mut response = Response::new(Body::from_stream(chunks));
                        response.headers_mut().insert(
                            header::CONTENT_TYPE,
                            HeaderValue::from_static("application/vnd.apple.mpegurl"),
                        );
                        response
                    }
                }
            }),
        );
        let policy = TimeoutPolicy {
            response_start: Duration::from_millis(500),
            read_idle: Duration::from_millis(150),
        };
        let (url, relay, upstream) = start_timeout_fixture(router, "playlist.m3u8", policy).await;
        let request = tokio::spawn(async move { fixture_client().get(url).send().await });
        timeout(Duration::from_secs(2), stalled_receiver)
            .await
            .expect("manifest stream should reach its stalled chunk")
            .expect("manifest stall signal should arrive");
        let response = timeout(Duration::from_secs(2), request)
            .await
            .expect("manifest idle timeout should complete")
            .expect("manifest request task should complete")
            .expect("relay should return a gateway response");
        assert_eq!(response.status(), StatusCode::BAD_GATEWAY);

        relay.shutdown().expect("relay fixture should stop");
        upstream.abort();
    }

    #[tokio::test]
    async fn concurrent_fast_request_completes_while_another_body_is_stalled() {
        let (stalled_sender, stalled_receiver) = oneshot::channel();
        let stalled_sender = Arc::new(Mutex::new(Some(stalled_sender)));
        let router = Router::new().route(
            "/body",
            axum::routing::get(move |request: Request<Body>| {
                let stalled_sender = stalled_sender.clone();
                async move {
                    if request.headers().contains_key(header::RANGE) {
                        let chunks = stream::iter([Ok::<_, io::Error>(b"first".to_vec())]).chain(
                            stream::once(async move {
                                if let Ok(mut sender) = stalled_sender.lock()
                                    && let Some(sender) = sender.take()
                                {
                                    let _ = sender.send(());
                                }
                                futures_util::future::pending::<Result<Vec<u8>, io::Error>>().await
                            }),
                        );
                        Body::from_stream(chunks)
                    } else {
                        Body::from("fast")
                    }
                }
            }),
        );
        let policy = TimeoutPolicy {
            response_start: Duration::from_millis(500),
            read_idle: Duration::from_millis(500),
        };
        let (url, relay, upstream) = start_timeout_fixture(router, "body", policy).await;
        let stalled_url = url.clone();
        let stalled_request = tokio::spawn(async move {
            fixture_client()
                .get(stalled_url)
                .header(header::RANGE, "bytes=0-0")
                .send()
                .await
        });
        timeout(Duration::from_secs(2), stalled_receiver)
            .await
            .expect("stalled request should reach its pending chunk")
            .expect("stalled request signal should arrive");
        let fast_body = timeout(Duration::from_secs(2), async {
            fixture_client().get(url).send().await
        })
        .await
        .expect("concurrent fast request should not wait for the stalled stream")
        .expect("fast request should succeed")
        .bytes()
        .await
        .expect("fast response body should be readable");
        assert_eq!(&fast_body[..], b"fast");

        stalled_request.abort();
        relay.shutdown().expect("relay fixture should stop");
        upstream.abort();
    }

    #[tokio::test]
    async fn cancelling_downstream_body_read_releases_upstream_stream() {
        let (started_sender, started_receiver) = oneshot::channel();
        let (dropped_sender, dropped_receiver) = oneshot::channel();
        let started_sender = Arc::new(Mutex::new(Some(started_sender)));
        let dropped_sender = Arc::new(Mutex::new(Some(dropped_sender)));
        let router = Router::new().route(
            "/body",
            axum::routing::get({
                let started_sender = started_sender.clone();
                let dropped_sender = dropped_sender.clone();
                move || {
                    let started_sender = started_sender.clone();
                    let dropped_sender = dropped_sender.clone();
                    async move {
                        let drop_signal = DropSignal(
                            dropped_sender
                                .lock()
                                .ok()
                                .and_then(|mut sender| sender.take()),
                        );
                        let chunks = stream::iter([Ok::<_, io::Error>(b"first".to_vec())]).chain(
                            stream::once(async move {
                                let _drop_signal = drop_signal;
                                if let Ok(mut sender) = started_sender.lock()
                                    && let Some(sender) = sender.take()
                                {
                                    let _ = sender.send(());
                                }
                                futures_util::future::pending::<Result<Vec<u8>, io::Error>>().await
                            }),
                        );
                        Body::from_stream(chunks)
                    }
                }
            }),
        );
        let policy = TimeoutPolicy {
            response_start: Duration::from_millis(500),
            read_idle: Duration::from_secs(5),
        };
        let (url, relay, upstream) = start_timeout_fixture(router, "body", policy).await;
        let response = fixture_client()
            .get(url)
            .send()
            .await
            .expect("relay should return the first media chunk");
        let mut body = response.bytes_stream();
        assert_eq!(
            body.next()
                .await
                .expect("first body chunk should exist")
                .expect("first body chunk should be successful"),
            &b"first"[..]
        );
        let pending_read = tokio::spawn(async move { body.next().await });
        timeout(Duration::from_secs(2), started_receiver)
            .await
            .expect("upstream stream should enter its pending read")
            .expect("upstream read-start signal should arrive");
        pending_read.abort();
        timeout(Duration::from_secs(2), dropped_receiver)
            .await
            .expect("cancelling the client should release the upstream stream")
            .expect("upstream drop signal should arrive");

        relay.shutdown().expect("relay fixture should stop");
        upstream.abort();
    }

    #[tokio::test]
    async fn idle_read_timeout_rejects_a_body_that_stalls_after_its_first_chunk() {
        let router = Router::new().route(
            "/body",
            axum::routing::get(|| async {
                let chunks = stream::iter([Ok::<_, io::Error>(b"first".to_vec())]).chain(
                    stream::once(async {
                        sleep(Duration::from_secs(2)).await;
                        Ok(b"late".to_vec())
                    }),
                );
                Body::from_stream(chunks)
            }),
        );
        let policy = TimeoutPolicy {
            response_start: Duration::from_millis(500),
            read_idle: Duration::from_millis(150),
        };
        let (url, relay, upstream) = start_timeout_fixture(router, "body", policy).await;

        let response = timeout(Duration::from_secs(2), fixture_client().get(url).send())
            .await
            .expect("first body chunk should arrive")
            .expect("relay should return a response");
        assert_eq!(response.status(), StatusCode::OK);
        let body_result = timeout(Duration::from_secs(2), response.bytes())
            .await
            .expect("idle timeout should bound the body read");
        assert!(body_result.is_err(), "stalled upstream body should fail");

        relay.shutdown().expect("relay fixture should stop");
        upstream.abort();
    }

    #[tokio::test]
    async fn long_stream_completes_when_each_read_arrives_within_idle_window() {
        const CHUNK_COUNT: u8 = 26;
        const CHUNK_DELAY: Duration = Duration::from_millis(125);
        // Keep generous single-gap headroom so CI VM pauses (observed ~1.6s on Intel macOS)
        // do not exceed the per-read timeout while the full 3.125s+ body still outlasts it.
        const IDLE_WINDOW: Duration = Duration::from_secs(3);
        const MAX_ATTEMPTS: usize = 2;

        let expected: Vec<u8> = (0..CHUNK_COUNT).map(|index| b'a' + index).collect();

        for attempt in 0..MAX_ATTEMPTS {
            let timing = Arc::new(Mutex::new((None::<std::time::Instant>, Duration::ZERO)));
            let router = Router::new().route(
                "/body",
                axum::routing::get({
                    let timing = timing.clone();
                    move || {
                        let timing = timing.clone();
                        async move {
                            let chunks =
                                stream::unfold((0_u8, timing), |(index, timing)| async move {
                                    if index == CHUNK_COUNT {
                                        return None;
                                    }
                                    if index > 0 {
                                        sleep(CHUNK_DELAY).await;
                                    }
                                    let now = std::time::Instant::now();
                                    if let Ok(mut state) = timing.lock()
                                        && let Some(prev) = state.0.replace(now)
                                    {
                                        let gap = now.duration_since(prev);
                                        if gap > state.1 {
                                            state.1 = gap;
                                        }
                                    }
                                    Some((
                                        Ok::<_, io::Error>(vec![b'a' + index]),
                                        (index + 1, timing),
                                    ))
                                });
                            Body::from_stream(chunks)
                        }
                    }
                }),
            );
            let policy = TimeoutPolicy {
                response_start: Duration::from_secs(5),
                // The full body outlasts this budget while each planned gap is much shorter.
                read_idle: IDLE_WINDOW,
            };
            let (url, relay, upstream) = start_timeout_fixture(router, "body", policy).await;

            let started = std::time::Instant::now();
            let result = timeout(Duration::from_secs(15), async {
                let response = fixture_client()
                    .get(url)
                    .send()
                    .await
                    .expect("relay request should return headers");
                assert_eq!(response.status(), StatusCode::OK);
                response.bytes().await
            })
            .await;
            let elapsed = started.elapsed();
            let max_send_gap = timing.lock().map(|state| state.1).unwrap_or(Duration::ZERO);

            relay.shutdown().expect("relay fixture should stop");
            upstream.abort();

            match result {
                Ok(Ok(body)) => {
                    assert_eq!(&body[..], expected.as_slice());
                    assert!(
                        elapsed >= IDLE_WINDOW,
                        "total stream duration ({elapsed:?}) should exceed idle window ({IDLE_WINDOW:?})"
                    );
                    return;
                }
                Ok(Err(error)) if max_send_gap >= IDLE_WINDOW && attempt + 1 < MAX_ATTEMPTS => {
                    // The test producer itself paused past the idle window under scheduler load.
                    let _ = error;
                    continue;
                }
                Ok(Err(error)) => panic!(
                    "long stream should complete (elapsed={elapsed:?}, max_send_gap={max_send_gap:?}, idle_window={IDLE_WINDOW:?}): {error}"
                ),
                Err(_) if max_send_gap >= IDLE_WINDOW && attempt + 1 < MAX_ATTEMPTS => {
                    continue;
                }
                Err(_) => panic!(
                    "long stream timed out (elapsed={elapsed:?}, max_send_gap={max_send_gap:?}, idle_window={IDLE_WINDOW:?})"
                ),
            }
        }
    }

    #[test]
    fn rewrites_relative_and_absolute_hls_references_to_opaque_ids() {
        let (playlist_url, mut aliases) =
            initial_aliases("https://jellyfin.example:8920/base/hls/master.m3u8?ticket=top-secret");
        let manifest = concat!(
            "#EXTM3U\r\n",
            "#EXT-X-KEY:METHOD=AES-128,URI=\"../keys/key.bin?sig=key-secret\"\r\n",
            "video/segment-1.ts?sig=segment-secret\r\n",
            "https://jellyfin.example:8920/base/hls/segment-2.ts?sig=absolute-secret\r\n",
        );

        let rewritten =
            rewrite_manifest(manifest.as_bytes(), &playlist_url, &origin(), &mut aliases)
                .expect("same-origin HLS should be rewritten");
        let rewritten = std::str::from_utf8(&rewritten).expect("rewritten playlist is UTF-8");

        assert!(rewritten.starts_with("#EXTM3U\r\n"));
        assert!(rewritten.contains("URI=\"./"));
        assert_eq!(rewritten.matches("./").count(), 3);
        assert!(!rewritten.contains("jellyfin.example"));
        assert!(!rewritten.contains("top-secret"));
        assert!(!rewritten.contains("key-secret"));
        assert!(!rewritten.contains("segment-secret"));
        assert!(!rewritten.contains("absolute-secret"));
        assert_eq!(aliases.by_id.len(), 4);
    }

    #[test]
    fn preserves_new_non_url_hls_attributes_and_rewrites_variant_uri() {
        let (playlist_url, mut aliases) =
            initial_aliases("https://jellyfin.example:8920/base/hls/master.m3u8");
        let manifest = concat!(
            "#EXTM3U\n",
            "#EXT-X-STREAM-INF:BANDWIDTH=1000000,VIDEO-RANGE=SDR/HLG\n",
            "variants/main.m3u8\n",
        );

        let rewritten =
            rewrite_manifest(manifest.as_bytes(), &playlist_url, &origin(), &mut aliases)
                .expect("a modern non-URL variant attribute should be preserved");
        let rewritten = std::str::from_utf8(&rewritten).expect("rewritten manifest is UTF-8");

        assert!(rewritten.contains("VIDEO-RANGE=SDR/HLG"));
        assert!(!rewritten.contains("variants/main.m3u8"));
        assert_eq!(aliases.by_id.len(), 2);
    }

    #[test]
    fn accepts_live_hls_manifest_without_endlist_and_rewrites_segments() {
        let (playlist_url, mut aliases) =
            initial_aliases("https://jellyfin.example:8920/base/live/master.m3u8");
        let manifest = concat!(
            "#EXTM3U\n",
            "#EXT-X-TARGETDURATION:6\n",
            "#EXT-X-MEDIA-SEQUENCE:42\n",
            "#EXTINF:6.000,\n",
            "segment-42.ts?ticket=segment-secret\n",
        );

        let rewritten =
            rewrite_manifest(manifest.as_bytes(), &playlist_url, &origin(), &mut aliases)
                .expect("a rolling live manifest without ENDLIST should be accepted");
        let rewritten = std::str::from_utf8(&rewritten).expect("rewritten manifest is UTF-8");

        assert!(rewritten.contains("#EXT-X-TARGETDURATION:6"));
        assert!(rewritten.contains("#EXT-X-MEDIA-SEQUENCE:42"));
        assert!(!rewritten.contains("#EXT-X-ENDLIST"));
        assert!(!rewritten.contains("segment-42.ts"));
        assert!(!rewritten.contains("segment-secret"));
        assert_eq!(aliases.by_id.len(), 2);
    }

    fn rewrite(manifest: &str) -> Result<String, RelayError> {
        let (playlist_url, mut aliases) =
            initial_aliases("https://jellyfin.example:8920/base/hls/main.m3u8?ticket=top-secret");
        rewrite_manifest(manifest.as_bytes(), &playlist_url, &origin(), &mut aliases)
            .map(|bytes| String::from_utf8_lossy(&bytes).into_owned())
    }

    #[test]
    fn fmp4_init_segment_map_uri_is_rewritten_and_its_byte_range_is_kept() {
        let rewritten = rewrite(concat!(
            "#EXTM3U\n",
            "#EXT-X-VERSION:7\n",
            "#EXT-X-MAP:URI=\"init.mp4?sig=map-secret\",BYTERANGE=\"720@0\"\n",
            "#EXTINF:4.0,\n",
            "seg-1.m4s?sig=seg-secret\n",
        ))
        .expect("an fMP4 playlist is valid");
        assert!(rewritten.contains("#EXT-X-MAP:URI=\"./"), "{rewritten}");
        assert!(rewritten.contains("BYTERANGE=\"720@0\""), "{rewritten}");
        for secret in [
            "init.mp4",
            "map-secret",
            "seg-1.m4s",
            "seg-secret",
            "top-secret",
        ] {
            assert!(!rewritten.contains(secret), "{secret} leaked: {rewritten}");
        }
    }

    #[test]
    fn byte_range_segments_keep_their_range_lines_and_alias_the_uri() {
        let rewritten = rewrite(concat!(
            "#EXTM3U\n",
            "#EXT-X-VERSION:4\n",
            "#EXTINF:4.0,\n",
            "#EXT-X-BYTERANGE:1000@0\n",
            "media.ts?sig=range-secret\n",
            "#EXTINF:4.0,\n",
            "#EXT-X-BYTERANGE:1000\n",
            "media.ts?sig=range-secret\n",
        ))
        .expect("byte-range playlist is valid");
        assert!(
            rewritten.contains("#EXT-X-BYTERANGE:1000@0\n"),
            "{rewritten}"
        );
        assert!(rewritten.contains("#EXT-X-BYTERANGE:1000\n"), "{rewritten}");
        assert!(!rewritten.contains("range-secret"), "{rewritten}");
        assert!(!rewritten.contains("media.ts"), "{rewritten}");
    }

    #[test]
    fn query_strings_on_segments_are_not_forwarded_to_the_player() {
        let api_key = ["api_", "key"].concat();
        let playlist = format!("#EXTM3U\n#EXTINF:6,\nseg.ts?a=1&b=2&{api_key}=abc\n");
        let rewritten = rewrite(&playlist).expect("valid playlist");
        assert!(
            !rewritten.contains('?') && !rewritten.contains("api_key"),
            "{rewritten}"
        );
    }

    #[test]
    fn encrypted_key_uri_is_aliased_and_the_other_key_attributes_survive() {
        let rewritten = rewrite(concat!(
            "#EXTM3U\n",
            "#EXT-X-KEY:METHOD=AES-128,URI=\"key.bin?sig=key-secret\",IV=0x00112233445566778899aabbccddeeff\n",
            "#EXTINF:4,\n",
            "seg.ts\n",
        ))
        .expect("an AES-128 playlist is valid");
        assert!(rewritten.contains("METHOD=AES-128"), "{rewritten}");
        assert!(
            rewritten.contains("IV=0x00112233445566778899aabbccddeeff"),
            "{rewritten}"
        );
        assert!(!rewritten.contains("key.bin") && !rewritten.contains("key-secret"));
    }

    #[test]
    fn key_method_none_without_uri_is_accepted() {
        let rewritten = rewrite("#EXTM3U\n#EXT-X-KEY:METHOD=NONE\n#EXTINF:4,\nseg.ts\n")
            .expect("METHOD=NONE needs no URI");
        assert!(rewritten.contains("#EXT-X-KEY:METHOD=NONE"), "{rewritten}");
    }

    #[test]
    fn a_manifest_over_the_size_cap_is_refused_and_one_at_the_cap_is_not() {
        let (playlist_url, mut aliases) =
            initial_aliases("https://jellyfin.example:8920/base/hls/main.m3u8");
        // Pad with one long comment line: repeating short lines would now hit the line cap
        // (the point of the separate test below), not the byte cap this test covers.
        let at_cap = {
            let mut text = String::from("#EXTM3U\n#");
            text.push_str(&"a".repeat(MAX_MANIFEST_BYTES - text.len()));
            text
        };
        assert_eq!(at_cap.len(), MAX_MANIFEST_BYTES);
        let over = format!("{at_cap}#");
        let refused = rewrite_manifest(over.as_bytes(), &playlist_url, &origin(), &mut aliases);
        assert!(matches!(refused, Err(RelayError::ManifestTooLarge)));
        let at = rewrite_manifest(at_cap.as_bytes(), &playlist_url, &origin(), &mut aliases);
        assert!(
            !matches!(at, Err(RelayError::ManifestTooLarge)),
            "a manifest exactly at the cap must not be reported as too large"
        );
    }

    #[test]
    fn a_manifest_with_too_many_lines_is_refused_before_allocating_them() {
        let (playlist_url, mut aliases) =
            initial_aliases("https://jellyfin.example:8920/base/hls/main.m3u8");
        let mut text = String::from("#EXTM3U\n");
        text.push_str(&"\n".repeat(MAX_MANIFEST_LINES + 1));
        assert!(text.len() < MAX_MANIFEST_BYTES, "still under the byte cap");
        let refused = rewrite_manifest(text.as_bytes(), &playlist_url, &origin(), &mut aliases);
        assert!(matches!(refused, Err(RelayError::ManifestTooLarge)));
    }

    #[test]
    fn non_utf8_and_headerless_manifests_are_invalid() {
        let (playlist_url, mut aliases) =
            initial_aliases("https://jellyfin.example:8920/base/hls/main.m3u8");
        for bytes in [
            &b"#EXTM3U\n\xff\xfe\n"[..],
            b"",
            b"not a playlist\nseg.ts\n",
        ] {
            let result = rewrite_manifest(bytes, &playlist_url, &origin(), &mut aliases);
            assert!(
                matches!(result, Err(RelayError::InvalidManifest)),
                "{bytes:?}"
            );
        }
    }

    #[test]
    fn a_segment_on_another_origin_is_refused() {
        for url in [
            "https://other.example:8920/seg.ts",
            "https://jellyfin.example:9999/seg.ts",
            "http://jellyfin.example:8920/seg.ts",
        ] {
            assert!(
                rewrite(&format!("#EXTM3U\n#EXTINF:4,\n{url}\n")).is_err(),
                "{url} must be refused"
            );
        }
    }

    #[test]
    fn rejects_external_uri_attribute_without_mutating_aliases() {
        let (playlist_url, mut aliases) =
            initial_aliases("https://jellyfin.example:8920/base/hls/master.m3u8");
        let original_alias_count = aliases.by_id.len();
        let manifest = concat!(
            "#EXTM3U\n",
            "#EXT-X-KEY:METHOD=AES-128,URI=\"https://attacker.example/key?secret=value\"\n",
        );

        let error = rewrite_manifest(manifest.as_bytes(), &playlist_url, &origin(), &mut aliases)
            .expect_err("cross-origin key URI must be rejected");

        assert_eq!(error, RelayError::CrossOriginResource);
        assert_eq!(aliases.by_id.len(), original_alias_count);
        let diagnostic = format!("{error:?}");
        assert!(!diagnostic.contains("attacker.example"));
        assert!(!diagnostic.contains("secret=value"));
    }

    #[test]
    fn rejects_content_steering_and_unknown_url_bearing_attributes() {
        let (playlist_url, mut aliases) =
            initial_aliases("https://jellyfin.example:8920/base/hls/master.m3u8");
        let original_alias_count = aliases.by_id.len();
        let unsupported = [
            "#EXT-X-CONTENT-STEERING:SERVER-URI=\"https://jellyfin.example/steering?ticket=secret\"",
            "#EXT-X-VENDOR:PLAYLIST-URI=\"https://jellyfin.example/playlist?ticket=secret\"",
            "#EXT-X-VENDOR:SOURCE=\"../hls/playlist.m3u8?ticket=secret\"",
            "#EXT-X-KEY:METHOD=AES-128,SERVER-URI=\"segment.ts\"",
        ];

        for tag in unsupported {
            let manifest = format!("#EXTM3U\n{tag}\nsegment.ts\n");
            let error =
                rewrite_manifest(manifest.as_bytes(), &playlist_url, &origin(), &mut aliases)
                    .expect_err("unsupported URL-bearing manifest data must be rejected");
            let diagnostic = format!("{error:?}");
            assert!(!diagnostic.contains("jellyfin.example"));
            assert!(!diagnostic.contains("ticket=secret"));
        }

        assert_eq!(aliases.by_id.len(), original_alias_count);
        assert!(uri_attribute_ranges("#EXT-X-MEDIA:CHANNELS=\"6/JOC\"").is_ok());
        assert!(uri_attribute_ranges("#EXT-X-KEY:KEYFORMATVERSIONS=\"1/2\"").is_ok());
    }

    #[test]
    fn rejects_absolute_url_text_outside_rewritten_uri_fields() {
        let (playlist_url, mut aliases) =
            initial_aliases("https://jellyfin.example:8920/base/hls/master.m3u8");
        let token_key = ["to", "ken"].concat();
        let manifest =
            format!("#EXTM3U\n#EXT-X-VENDOR:NOTE=\"https://host/key?{token_key}=private\"\n");

        let error = rewrite_manifest(manifest.as_bytes(), &playlist_url, &origin(), &mut aliases)
            .expect_err("unrewritten absolute URL text must not reach the player");

        assert_eq!(error, RelayError::UnsupportedManifestReference);
    }

    #[test]
    fn rejects_userinfo_fragments_and_non_http_resource_references() {
        let base = Url::parse("https://jellyfin.example:8920/base/master.m3u8")
            .expect("valid playlist URL");
        for reference in [
            "https://user@jellyfin.example:8920/segment.ts",
            "https://jellyfin.example:8920/segment.ts#fragment",
            "data:video/mp2t;base64,AAAA",
        ] {
            assert!(resolve_hls_reference(reference, &base, &origin()).is_err());
        }
    }

    #[test]
    fn debug_output_redacts_loopback_capability_and_upstream_url() {
        let playback_url = RelayPlaybackUrl(Zeroizing::new(
            "http://127.0.0.1:4567/r/secret-capability/secret-resource".to_owned(),
        ));
        let upstream_url = SecretUrl(Zeroizing::new(format!(
            "https://jellyfin.example:8920/stream.m3u8?{}=private-token",
            ["api_", "key"].concat()
        )));

        let playback_debug = format!("{playback_url:?}");
        let upstream_debug = format!("{upstream_url:?}");
        assert!(!playback_debug.contains("secret-capability"));
        assert!(!playback_debug.contains("secret-resource"));
        assert!(!upstream_debug.contains("jellyfin.example"));
        assert!(!upstream_debug.contains("private-token"));
    }

    #[test]
    fn source_headers_are_redacted_and_only_engine_allowlist_is_forwarded() {
        let authorization = format!("MediaBrowser {}={}", "Token", "private-token");
        let required_header = "signed-header-value";
        let source_headers = vec![
            SecretHeader {
                name: HeaderName::from_static("authorization"),
                value: Zeroizing::new(authorization.to_owned()),
            },
            SecretHeader {
                name: HeaderName::from_static("x-jellyfin-required"),
                value: Zeroizing::new(required_header.to_owned()),
            },
        ];
        let debug = format!("{:?}", source_headers[0]);
        assert!(!debug.contains(&authorization));

        let mut incoming = HeaderMap::new();
        incoming.insert(header::RANGE, HeaderValue::from_static("bytes=0-99"));
        incoming.insert(header::ACCEPT, HeaderValue::from_static("video/mp4"));
        incoming.insert(header::COOKIE, HeaderValue::from_static("engine-cookie"));
        incoming.insert(
            header::AUTHORIZATION,
            HeaderValue::from_static("engine-authorization"),
        );
        let forwarded = upstream_request_headers(&incoming, &source_headers)
            .expect("the allowlisted engine headers and source credentials are valid");

        assert_eq!(forwarded.get(header::RANGE).unwrap(), "bytes=0-99");
        assert_eq!(forwarded.get(header::ACCEPT).unwrap(), "video/mp4");
        assert_eq!(
            forwarded.get(header::AUTHORIZATION).unwrap(),
            authorization.as_str()
        );
        assert_eq!(
            forwarded.get("x-jellyfin-required").unwrap(),
            required_header
        );
        assert!(!forwarded.contains_key(header::COOKIE));
        assert_eq!(forwarded.get(header::ACCEPT_ENCODING).unwrap(), "identity");
        let forwarded_debug = format!("{forwarded:?}");
        assert!(!forwarded_debug.contains(&authorization));
        assert!(!forwarded_debug.contains(required_header));
        assert!(!forwarded_debug.contains("engine-cookie"));
        assert!(!forwarded_debug.contains("engine-authorization"));
    }

    #[test]
    fn required_accept_encoding_is_limited_to_identity_the_relay_sends() {
        let accept_encoding = HeaderName::from_static("accept-encoding");
        assert!(!source_header_refused(&accept_encoding, "identity"));
        assert!(!source_header_refused(&accept_encoding, " Identity "));
        assert!(source_header_refused(&accept_encoding, "gzip"));
        assert!(source_header_refused(
            &HeaderName::from_static("connection"),
            "keep-alive"
        ));

        let source_headers = vec![SecretHeader {
            name: accept_encoding,
            value: Zeroizing::new("identity".to_owned()),
        }];
        let forwarded = upstream_request_headers(&HeaderMap::new(), &source_headers)
            .expect("identity accept-encoding is forwardable");
        assert_eq!(forwarded.get(header::ACCEPT_ENCODING).unwrap(), "identity");
    }

    #[test]
    fn accepts_only_an_origin_without_path_or_credentials() {
        assert!(parse_allowed_origin("https://jellyfin.example:8920/").is_ok());
        assert!(parse_allowed_origin("https://jellyfin.example:8920/base/").is_err());
        assert!(parse_allowed_origin("https://user@jellyfin.example:8920/").is_err());
        let token_key = ["to", "ken"].concat();
        let origin_with_query = format!("https://jellyfin.example:8920/?{token_key}=secret");
        assert!(parse_allowed_origin(&origin_with_query).is_err());
    }

    #[test]
    fn refuses_plain_http_for_public_hosts() {
        assert!(parse_allowed_origin("http://jellyfin.example:8096/").is_err());
        assert!(parse_allowed_origin("http://8.8.8.8:8096/").is_err());
        assert!(parse_allowed_origin("http://[2001:4860:4860::8888]:8096/").is_err());
        assert!(parse_allowed_origin("https://jellyfin.example:8920/").is_ok());
    }

    #[test]
    fn accepts_plain_http_for_loopback_private_and_link_local_hosts() {
        assert!(parse_allowed_origin("http://127.0.0.1:8096/").is_ok());
        assert!(parse_allowed_origin("http://localhost:8096/").is_ok());
        assert!(parse_allowed_origin("http://jellyfin.localhost:8096/").is_ok());
        assert!(parse_allowed_origin("http://[::1]:8096/").is_ok());
        assert!(parse_allowed_origin("http://192.168.1.20:8096/").is_ok());
        assert!(parse_allowed_origin("http://10.0.0.5:8096/").is_ok());
        assert!(parse_allowed_origin("http://169.254.10.1:8096/").is_ok());
        assert!(parse_allowed_origin("http://[fd00::20]:8096/").is_ok());
        assert!(parse_allowed_origin("http://[fe80::20]:8096/").is_ok());
    }

    #[test]
    fn owned_runtime_serves_after_caller_without_tokio_runtime_returns() {
        use std::io::{Read, Write};

        let listener = StdTcpListener::bind((Ipv4Addr::LOCALHOST, 0)).expect("bind test listener");
        let port = listener.local_addr().expect("test listener address").port();
        let handle = spawn_server_thread_with_policy(listener, TimeoutPolicy::DEFAULT, |_| {
            Router::new().route("/ready", axum::routing::get(|| async { "relay-ready" }))
        })
        .expect("owned Tokio runtime should start");

        let mut stream = std::net::TcpStream::connect((Ipv4Addr::LOCALHOST, port))
            .expect("connect to loopback listener");
        stream
            .set_read_timeout(Some(std::time::Duration::from_secs(5)))
            .expect("set test timeout");
        stream
            .write_all(b"GET /ready HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n")
            .expect("write test request");
        let mut response = String::new();
        stream
            .read_to_string(&mut response)
            .expect("read loopback response");
        assert!(response.contains("relay-ready"));

        handle
            .shutdown()
            .expect("owned runtime should stop and join");
    }

    #[tokio::test]
    async fn consecutive_relay_sessions_reuse_the_shared_runtime_client_and_connection() {
        let observed_peers = Arc::new(Mutex::new(Vec::new()));
        let upstream_listener = tokio::net::TcpListener::bind((Ipv4Addr::LOCALHOST, 0))
            .await
            .expect("bind upstream fixture");
        let upstream_port = upstream_listener
            .local_addr()
            .expect("upstream fixture address")
            .port();
        let upstream_router = Router::new().route(
            "/media.mkv",
            axum::routing::get({
                let observed_peers = Arc::clone(&observed_peers);
                move |ConnectInfo(peer): ConnectInfo<SocketAddr>| {
                    let observed_peers = Arc::clone(&observed_peers);
                    async move {
                        if let Ok(mut peers) = observed_peers.lock() {
                            peers.push(peer);
                        }
                        Response::new(Body::from("shared-runtime-media"))
                    }
                }
            }),
        );
        let upstream_task = tokio::spawn(async move {
            axum::serve(
                upstream_listener,
                upstream_router.into_make_service_with_connect_info::<SocketAddr>(),
            )
            .await
            .expect("upstream fixture should serve");
        });

        let allowed_origin = Url::parse(&format!("http://127.0.0.1:{upstream_port}/"))
            .expect("valid upstream origin");
        let upstream_url = allowed_origin
            .join("media.mkv")
            .expect("valid upstream media URL");
        for _ in 0..2 {
            let mut aliases = AliasTable::default();
            let resource_id = aliases
                .insert_initial(SecretUrl::from_url(upstream_url.clone()))
                .expect("create media alias");
            let capability = random_hex(CAPABILITY_BYTES).expect("random test capability");
            let route_capability = capability.clone();
            let route_origin = allowed_origin.clone();
            let relay_listener = StdTcpListener::bind(SocketAddrV4::new(Ipv4Addr::LOCALHOST, 0))
                .expect("bind relay fixture");
            let relay_port = relay_listener
                .local_addr()
                .expect("relay fixture address")
                .port();
            let relay_handle = spawn_server_thread_with_policy(
                relay_listener,
                TimeoutPolicy::DEFAULT,
                move |client| {
                    let state = Arc::new(RelayState {
                        allowed_origin: route_origin,
                        capability: route_capability,
                        aliases: Mutex::new(aliases),
                        source_headers: Vec::new(),
                        client,
                        timeout_policy: TimeoutPolicy::DEFAULT,
                    });
                    Router::new()
                        .route("/r/{capability}/{resource_id}", any(relay_handler))
                        .with_state(state)
                },
            )
            .expect("relay fixture should start");
            let relay_url = format!(
                "http://127.0.0.1:{relay_port}/r/{}/{resource_id}",
                capability.as_str()
            );
            let body = timeout(Duration::from_secs(2), async {
                let response = fixture_client()
                    .get(relay_url)
                    .send()
                    .await
                    .expect("relay request should complete");
                assert_eq!(response.status(), StatusCode::OK);
                response
                    .bytes()
                    .await
                    .expect("relay body should be readable")
            })
            .await
            .expect("relay session should not hang on a stale runtime");
            assert_eq!(&body[..], b"shared-runtime-media");
            relay_handle.shutdown().expect("relay fixture should stop");
            sleep(Duration::from_millis(20)).await;
        }

        let peers = observed_peers
            .lock()
            .expect("observed upstream peers")
            .clone();
        assert_eq!(peers.len(), 2);
        assert_eq!(
            peers[0], peers[1],
            "consecutive sessions should reuse the shared client's pooled upstream connection"
        );
        upstream_task.abort();
    }

    #[tokio::test]
    async fn relay_preserves_authenticated_range_requests_and_partial_content() {
        let observed_range = Arc::new(Mutex::new(None::<String>));
        let observed_authorization = Arc::new(Mutex::new(None::<String>));
        let range_slot = Arc::clone(&observed_range);
        let authorization_slot = Arc::clone(&observed_authorization);
        let upstream_listener = tokio::net::TcpListener::bind((Ipv4Addr::LOCALHOST, 0))
            .await
            .expect("bind upstream fixture");
        let upstream_port = upstream_listener
            .local_addr()
            .expect("upstream fixture address")
            .port();
        let upstream_router = Router::new().route(
            "/media.mkv",
            any(move |headers: HeaderMap| {
                let range_slot = Arc::clone(&range_slot);
                let authorization_slot = Arc::clone(&authorization_slot);
                async move {
                    let range = headers
                        .get(header::RANGE)
                        .and_then(|value| value.to_str().ok())
                        .map(str::to_owned);
                    let authorization = headers
                        .get(header::AUTHORIZATION)
                        .and_then(|value| value.to_str().ok())
                        .map(str::to_owned);
                    if let Ok(mut observed) = range_slot.lock() {
                        *observed = range.clone();
                    }
                    if let Ok(mut observed) = authorization_slot.lock() {
                        *observed = authorization;
                    }

                    let mut response = Response::new(Body::from("0123"));
                    *response.status_mut() = if range.as_deref() == Some("bytes=0-3") {
                        StatusCode::PARTIAL_CONTENT
                    } else {
                        StatusCode::BAD_REQUEST
                    };
                    response
                        .headers_mut()
                        .insert(header::ACCEPT_RANGES, HeaderValue::from_static("bytes"));
                    response.headers_mut().insert(
                        header::CONTENT_RANGE,
                        HeaderValue::from_static("bytes 0-3/10"),
                    );
                    response
                }
            }),
        );
        let upstream_task = tokio::spawn(async move {
            axum::serve(upstream_listener, upstream_router)
                .await
                .expect("upstream fixture should serve");
        });

        let allowed_origin = Url::parse(&format!("http://127.0.0.1:{upstream_port}/"))
            .expect("valid upstream origin");
        let upstream_url = allowed_origin
            .join("media.mkv")
            .expect("valid upstream media URL");
        let mut aliases = AliasTable::default();
        let resource_id = aliases
            .insert_initial(SecretUrl::from_url(upstream_url))
            .expect("create media alias");
        let capability = random_hex(CAPABILITY_BYTES).expect("random test capability");
        let route_capability = capability.clone();
        let source_headers = vec![SecretHeader {
            name: HeaderName::from_static("authorization"),
            value: Zeroizing::new(format!("MediaBrowser {}={}", "Token", "relay-test-secret")),
        }];

        let relay_listener = StdTcpListener::bind(SocketAddrV4::new(Ipv4Addr::LOCALHOST, 0))
            .expect("bind relay listener");
        let relay_port = relay_listener
            .local_addr()
            .expect("relay listener address")
            .port();
        let relay_handle = spawn_server_thread_with_policy(
            relay_listener,
            TimeoutPolicy::DEFAULT,
            move |client| {
                let state = Arc::new(RelayState {
                    allowed_origin,
                    capability: route_capability,
                    aliases: Mutex::new(aliases),
                    source_headers,
                    client,
                    timeout_policy: TimeoutPolicy::DEFAULT,
                });
                Router::new()
                    .route("/r/{capability}/{resource_id}", any(relay_handler))
                    .with_state(state)
            },
        )
        .expect("relay server should start");

        let relay_url = format!(
            "http://127.0.0.1:{relay_port}/r/{}/{resource_id}",
            capability.as_str()
        );
        let response = HttpClient::builder()
            .no_proxy()
            .build()
            .expect("test HTTP client")
            .get(relay_url)
            .header(header::RANGE, "bytes=0-3")
            .send()
            .await
            .expect("request through relay");
        assert_eq!(response.status(), StatusCode::PARTIAL_CONTENT);
        assert_eq!(
            response.headers().get(header::ACCEPT_RANGES).unwrap(),
            "bytes"
        );
        assert_eq!(
            response.headers().get(header::CONTENT_RANGE).unwrap(),
            "bytes 0-3/10"
        );
        assert_eq!(&response.bytes().await.unwrap()[..], b"0123");
        assert_eq!(observed_range.lock().unwrap().as_deref(), Some("bytes=0-3"));
        let expected_authorization = format!("MediaBrowser {}={}", "Token", "relay-test-secret");
        assert_eq!(
            observed_authorization.lock().unwrap().as_deref(),
            Some(expected_authorization.as_str())
        );

        relay_handle.shutdown().expect("relay should stop cleanly");
        upstream_task.abort();
    }

    #[test]
    fn capability_comparison_checks_equal_length_without_early_byte_exit() {
        assert!(constant_time_equal("0123456789abcdef", "0123456789abcdef"));
        assert!(!constant_time_equal("0123456789abcdef", "0123456789abcdeg"));
        assert!(!constant_time_equal("short", "longer"));
    }

    #[test]
    fn build_relay_http_client_works_with_shared_relay_server() {
        let client = build_relay_http_client().expect("build shared relay http client");
        let (source, aliases) = initial_aliases("https://jellyfin.example/master.m3u8");
        let _ = source;
        let capability = random_hex(CAPABILITY_BYTES).expect("random test capability");
        let listener = StdTcpListener::bind(SocketAddrV4::new(Ipv4Addr::LOCALHOST, 0))
            .expect("bind relay listener");
        let handle = spawn_server_thread_with_policy_and_client(
            listener,
            TimeoutPolicy::DEFAULT,
            Some(client),
            move |client| {
                let state = Arc::new(RelayState {
                    allowed_origin: origin(),
                    capability,
                    aliases: Mutex::new(aliases),
                    source_headers: Vec::new(),
                    client,
                    timeout_policy: TimeoutPolicy::DEFAULT,
                });
                Router::new()
                    .route("/r/{capability}/{resource_id}", any(relay_handler))
                    .with_state(state)
            },
        )
        .expect("start relay with shared client");
        handle.shutdown().expect("relay should stop cleanly");
    }

    #[test]
    fn external_relay_allows_headerless_and_user_agent_only_while_jellyfin_requires_auth() {
        let loopback = PlaybackSourceRequest::from_external(
            "http://127.0.0.1:41234/stream/0".to_owned(),
            vec![],
        );
        let (_, handle) = start_external_relay("http://127.0.0.1:41234", loopback)
            .expect("headerless loopback external stream should start");
        handle.shutdown().expect("relay should stop cleanly");

        let https_ua = PlaybackSourceRequest::from_external(
            "https://cdn.example.com/movie.mp4".to_owned(),
            vec![("User-Agent".to_owned(), "JetfinTest/1.0".to_owned())],
        );
        let (_, handle) = start_external_relay("https://cdn.example.com", https_ua)
            .expect("user-agent-only external stream should start");
        handle.shutdown().expect("relay should stop cleanly");

        // Jellyfin's authenticated relay path must continue rejecting headerless requests.
        let missing_auth = PlaybackSourceRequest::from_external(
            "http://127.0.0.1:41234/stream/0".to_owned(),
            vec![],
        );
        assert!(matches!(
            start_relay("http://127.0.0.1:41234", missing_auth),
            Err(RelayError::InvalidSourceHeader)
        ));

        // Forbidden hop-by-hop headers and plain remote HTTP must still be refused.
        let forbidden = PlaybackSourceRequest::from_external(
            "http://127.0.0.1:41234/stream/0".to_owned(),
            vec![("Host".to_owned(), "evil.example".to_owned())],
        );
        assert!(matches!(
            start_external_relay("http://127.0.0.1:41234", forbidden),
            Err(RelayError::InvalidSourceHeader)
        ));
        let remote_http = PlaybackSourceRequest::from_external(
            "http://cdn.example.com/movie.mp4".to_owned(),
            vec![],
        );
        assert!(matches!(
            start_external_relay("http://cdn.example.com", remote_http),
            Err(RelayError::InvalidOrigin)
        ));
    }

    #[tokio::test]
    async fn external_relay_serves_loopback_byte_ranges_and_isolates_credentials() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};

        const PAYLOAD: &[u8] = b"0123456789abcdefghijklmnopqrstuvwxyz";

        async fn spawn_range_upstream() -> (
            String,
            tokio::sync::mpsc::Receiver<Vec<(String, String)>>,
            tokio::task::JoinHandle<()>,
        ) {
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
                .await
                .expect("bind loopback upstream");
            let addr = listener.local_addr().expect("upstream addr");
            let (tx, rx) = tokio::sync::mpsc::channel(4);
            let task = tokio::spawn(async move {
                while let Ok((mut socket, _)) = listener.accept().await {
                    let mut buf = vec![0u8; 4096];
                    let Ok(n) = socket.read(&mut buf).await else {
                        break;
                    };
                    if n == 0 {
                        continue;
                    }
                    let req = String::from_utf8_lossy(&buf[..n]);
                    let mut headers = Vec::new();
                    let mut range = None;
                    for line in req.lines().skip(1) {
                        if line.is_empty() {
                            break;
                        }
                        if let Some((k, v)) = line.split_once(':') {
                            let name = k.trim().to_ascii_lowercase();
                            let value = v.trim().to_owned();
                            if name == "range" {
                                range = Some(value.clone());
                            }
                            headers.push((name, value));
                        }
                    }
                    let _ = tx.send(headers).await;
                    let (status, content_range, body) = if let Some(r) = range
                        .as_deref()
                        .and_then(|v| v.strip_prefix("bytes="))
                        .and_then(|v| v.split_once('-'))
                    {
                        let start: usize = r.0.parse().unwrap_or(0);
                        let end: usize =
                            r.1.parse()
                                .unwrap_or(PAYLOAD.len() - 1)
                                .min(PAYLOAD.len() - 1);
                        (
                            "206 Partial Content",
                            Some(format!("bytes {start}-{end}/{}", PAYLOAD.len())),
                            &PAYLOAD[start..=end],
                        )
                    } else {
                        ("200 OK", None, PAYLOAD)
                    };
                    let mut response = format!(
                        "HTTP/1.1 {status}\r\nAccept-Ranges: bytes\r\nContent-Type: video/mp4\r\nContent-Length: {}\r\n",
                        body.len()
                    );
                    if let Some(cr) = content_range {
                        response.push_str(&format!("Content-Range: {cr}\r\n"));
                    }
                    response.push_str("Connection: close\r\n\r\n");
                    let _ = socket.write_all(response.as_bytes()).await;
                    let _ = socket.write_all(body).await;
                }
            });
            (format!("http://127.0.0.1:{}", addr.port()), rx, task)
        }

        let (origin, mut seen_headers, upstream_task) = spawn_range_upstream().await;
        let client = reqwest::Client::builder()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .expect("client");

        // Case 1: headerless external stream (embedded torrent loopback shape).
        // Even if an incoming caller supplies Authorization on loopback, the relay strips it.
        let source = PlaybackSourceRequest::from_external(format!("{origin}/stream/abc"), vec![]);
        let (relay_url, handle) =
            start_external_relay(&origin, source).expect("headerless relay starts");
        let resp = client
            .get(relay_url.as_str())
            .header("Range", "bytes=4-11")
            .header("Authorization", "MediaBrowser Token=\"must-not-forward\"")
            .send()
            .await
            .expect("relay range get");
        assert_eq!(resp.status(), StatusCode::PARTIAL_CONTENT);
        assert_eq!(
            resp.headers()
                .get(header::CONTENT_RANGE)
                .and_then(|v| v.to_str().ok()),
            Some("bytes 4-11/36")
        );
        assert_eq!(resp.bytes().await.expect("body").as_ref(), &PAYLOAD[4..=11]);
        let upstream_hdrs = seen_headers.recv().await.expect("upstream saw request");
        assert!(
            !upstream_hdrs.iter().any(|(k, _)| k == "authorization"),
            "unexpected Authorization forwarded on headerless external relay"
        );
        handle.shutdown().expect("shutdown");

        // Case 2: User-Agent-only external stream preserves UA without adding Authorization.
        let source_ua = PlaybackSourceRequest::from_external(
            format!("{origin}/stream/ua"),
            vec![("User-Agent".to_owned(), "JetfinExternalTest/1.0".to_owned())],
        );
        let (relay_url_ua, handle_ua) =
            start_external_relay(&origin, source_ua).expect("ua relay starts");
        let resp_ua = client
            .get(relay_url_ua.as_str())
            .header("Range", "bytes=0-3")
            .header("Authorization", "Bearer must-not-forward")
            .send()
            .await
            .expect("relay ua get");
        assert_eq!(resp_ua.status(), StatusCode::PARTIAL_CONTENT);
        assert_eq!(
            resp_ua.bytes().await.expect("body").as_ref(),
            &PAYLOAD[0..=3]
        );
        let ua_hdrs = seen_headers.recv().await.expect("upstream saw ua request");
        assert!(
            ua_hdrs
                .iter()
                .any(|(k, v)| k == "user-agent" && v == "JetfinExternalTest/1.0"),
            "configured User-Agent was not forwarded"
        );
        assert!(
            !ua_hdrs.iter().any(|(k, _)| k == "authorization"),
            "unexpected Authorization forwarded on UA-only external relay"
        );
        handle_ua.shutdown().expect("shutdown");
        upstream_task.abort();
    }
}
