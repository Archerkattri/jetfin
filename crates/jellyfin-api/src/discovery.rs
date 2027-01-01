//! Bounded IPv4 LAN discovery using Jellyfin's UDP client-discovery protocol.
//!
//! Discovery returns untrusted candidates only. It does not validate that a
//! server is reachable, connect to it, or log its advertised URL. Run
//! [`discover_lan_servers`] away from a UI thread because its receive loop is
//! synchronous.
//!
//! The wire contract follows Jellyfin server revision
//! `5b385862fb97201d954a6ac7c9c745d791a738fa`:
//! `src/Jellyfin.Networking/AutoDiscoveryHost.cs` and
//! `MediaBrowser.Model/ApiClient/ServerDiscoveryInfo.cs`.

use std::{
    fmt, io,
    net::{Ipv4Addr, SocketAddr, ToSocketAddrs, UdpSocket},
    sync::atomic::{AtomicBool, Ordering},
    time::{Duration, Instant},
};

use serde::Deserialize;
use url::Url;

/// UDP port used by Jellyfin client discovery.
pub const DISCOVERY_PORT: u16 = 7359;
/// The exact probe recognized by the Jellyfin server discovery listener.
pub const DISCOVERY_REQUEST: &[u8] = b"Who is JellyfinServer?";
/// Largest discovery response accepted, including JSON syntax.
pub const MAX_DISCOVERY_DATAGRAM_BYTES: usize = 4 * 1024;
/// Maximum number of received datagrams examined by one scan.
pub const MAX_DISCOVERY_DATAGRAMS: usize = 128;
/// Maximum number of unique candidates returned by one scan.
pub const MAX_DISCOVERY_CANDIDATES: usize = 32;
/// Maximum number of destinations probed by one scan.
pub const MAX_DISCOVERY_TARGETS: usize = 16;
/// Largest accepted discovery host name or advertisement.
const MAX_DISCOVERY_HOST_BYTES: usize = 255;
/// Largest permitted scan duration.
pub const MAX_DISCOVERY_TIMEOUT: Duration = Duration::from_secs(5);

const DEFAULT_DISCOVERY_TIMEOUT: Duration = Duration::from_millis(1500);
const READ_POLL_INTERVAL: Duration = Duration::from_millis(25);
const MAX_DISCOVERY_URL_BYTES: usize = 2048;
const MAX_SERVER_ID_BYTES: usize = 128;
const MAX_SERVER_NAME_BYTES: usize = 256;

/// Limits and destination for one IPv4 discovery scan.
///
/// The default destination is the IPv4 limited broadcast address on UDP 7359.
/// Custom destinations are restricted to loopback, private, or link-local IPv4
/// addresses. A nonstandard port is accepted only for loopback testing.
#[derive(Clone, Debug)]
pub struct DiscoveryOptions {
    targets: Vec<SocketAddr>,
    timeout: Duration,
    max_datagrams: usize,
    max_candidates: usize,
}

impl DiscoveryOptions {
    /// Set a single local IPv4 destination, useful for directed broadcasts or
    /// a caller-selected interface address.
    pub fn with_target(mut self, target: SocketAddr) -> Self {
        self.targets = vec![target];
        self
    }

    /// Add local IPv4 destinations to the scan, keeping the default local
    /// broadcast. Duplicate destinations are ignored.
    pub fn with_additional_targets(
        mut self,
        targets: impl IntoIterator<Item = SocketAddr>,
    ) -> Self {
        for target in targets {
            if !self.targets.contains(&target) {
                self.targets.push(target);
            }
        }
        self
    }

    /// Set the scan duration. Values are validated against
    /// [`MAX_DISCOVERY_TIMEOUT`] when the scan starts.
    pub fn with_timeout(mut self, timeout: Duration) -> Self {
        self.timeout = timeout;
        self
    }

    /// Set the receive cap. Values must be between 1 and
    /// [`MAX_DISCOVERY_DATAGRAMS`].
    pub fn with_max_datagrams(mut self, max_datagrams: usize) -> Self {
        self.max_datagrams = max_datagrams;
        self
    }

    /// Set the result cap. Values must be between 1 and
    /// [`MAX_DISCOVERY_CANDIDATES`].
    pub fn with_max_candidates(mut self, max_candidates: usize) -> Self {
        self.max_candidates = max_candidates;
        self
    }

    fn is_valid(&self) -> bool {
        !self.targets.is_empty()
            && self.targets.len() <= MAX_DISCOVERY_TARGETS
            && self
                .targets
                .iter()
                .all(|target| valid_discovery_target(*target))
            && !self.timeout.is_zero()
            && self.timeout <= MAX_DISCOVERY_TIMEOUT
            && (1..=MAX_DISCOVERY_DATAGRAMS).contains(&self.max_datagrams)
            && (1..=MAX_DISCOVERY_CANDIDATES).contains(&self.max_candidates)
    }
}

fn valid_discovery_target(target: SocketAddr) -> bool {
    let SocketAddr::V4(target) = target else {
        return false;
    };
    let ip = *target.ip();
    let local_target =
        ip == Ipv4Addr::BROADCAST || ip.is_private() || ip.is_loopback() || ip.is_link_local();
    local_target && (target.port() == DISCOVERY_PORT || ip.is_loopback())
}

impl Default for DiscoveryOptions {
    fn default() -> Self {
        Self {
            targets: vec![SocketAddr::from((Ipv4Addr::BROADCAST, DISCOVERY_PORT))],
            timeout: DEFAULT_DISCOVERY_TIMEOUT,
            max_datagrams: MAX_DISCOVERY_DATAGRAMS,
            max_candidates: MAX_DISCOVERY_CANDIDATES,
        }
    }
}

/// A validated discovery host resolved to local IPv4 destinations.
///
/// The host is kept so a server that advertises a container-local address can
/// also be offered under the user-provided DNS name.
#[derive(Clone, PartialEq, Eq)]
pub struct DiscoveryTarget {
    host: String,
    addresses: Vec<SocketAddr>,
}

impl DiscoveryTarget {
    /// The normalized host name or IPv4 literal supplied by the caller.
    pub fn host(&self) -> &str {
        &self.host
    }

    /// Check public identity without session credentials. Pin the validated LAN
    /// addresses for this request, retaining the hostname, port, and path for
    /// TLS, Host, and reverse-proxy routing.
    pub async fn probe(&self, url: &str, allow_http: bool) -> Option<DiscoveryCandidate> {
        if url.is_empty() || url.len() > MAX_DISCOVERY_URL_BYTES {
            return None;
        }
        let mut config = crate::ClientConfig::new(
            url,
            "Jetfin",
            "Discovery",
            "discovery",
            env!("CARGO_PKG_VERSION"),
        )
        .ok()?;
        let address = config.base_url.clone();
        if !address.host_str()?.eq_ignore_ascii_case(&self.host) {
            return None;
        }
        if allow_http {
            config = config.with_insecure_remote_http();
        }
        let port = address.port_or_known_default()?;
        let endpoints: Vec<_> = self
            .addresses
            .iter()
            .map(|a| SocketAddr::new(a.ip(), port))
            .collect();
        let client = crate::JellyfinClient::build(config, Some(&endpoints)).ok()?;
        let info = client.public_system_info().await.ok()?;
        if !info.has_jellyfin_identity() {
            return None;
        }
        let id = info.id?;
        let name = info.server_name?;
        Some(DiscoveryCandidate {
            address,
            id,
            name,
            source: *endpoints.first()?,
        })
    }

    /// Local IPv4 destinations resolved for this host.
    pub fn addresses(&self) -> &[SocketAddr] {
        &self.addresses
    }
}

impl fmt::Debug for DiscoveryTarget {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("DiscoveryTarget")
            .field("host", &"[REDACTED]")
            .field("addresses", &"[REDACTED]")
            .finish()
    }
}

/// Normalize and resolve one user-supplied discovery host.
///
/// Accepted forms are a bare hostname or IPv4 address, `host:port[/path]`, or
/// an `http(s)://host[:port][/path]` address. The UDP probe always uses the
/// Jellyfin discovery port 7359; a supplied port and path are preserved by
/// callers for the direct public-info check. Public destinations, credentials,
/// queries, fragments, and IPv6-only targets are refused.
pub fn resolve_discovery_target(input: &str) -> Result<DiscoveryTarget, DiscoveryError> {
    let trimmed = input.trim();
    if trimmed.is_empty()
        || trimmed.len() > MAX_DISCOVERY_HOST_BYTES * 2
        || trimmed.contains('\\')
        || trimmed
            .chars()
            .any(|character| character.is_whitespace() || character.is_control())
    {
        return Err(DiscoveryError::InvalidOptions);
    }
    let has_scheme = trimmed.contains("://");
    if has_scheme {
        let scheme = trimmed
            .split_once("://")
            .map(|(scheme, _)| scheme)
            .unwrap_or_default();
        if !scheme.eq_ignore_ascii_case("http") && !scheme.eq_ignore_ascii_case("https") {
            return Err(DiscoveryError::InvalidOptions);
        }
    } else if trimmed.contains(['?', '#', '@']) {
        return Err(DiscoveryError::InvalidOptions);
    }
    let candidate = if has_scheme {
        trimmed.to_owned()
    } else {
        format!("https://{trimmed}")
    };
    if has_user_info(&candidate) {
        return Err(DiscoveryError::InvalidOptions);
    }
    let url = Url::parse(&candidate).map_err(|_| DiscoveryError::InvalidOptions)?;
    if url.host_str().is_none()
        || !url.username().is_empty()
        || url.password().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
        || url.port() == Some(0)
    {
        return Err(DiscoveryError::InvalidOptions);
    }
    let host = url.host_str().unwrap_or_default().to_owned();
    if host.is_empty()
        || host.len() > MAX_DISCOVERY_HOST_BYTES
        || host.chars().any(char::is_control)
    {
        return Err(DiscoveryError::InvalidOptions);
    }
    let mut addresses = Vec::new();
    let resolved = (host.as_str(), DISCOVERY_PORT)
        .to_socket_addrs()
        .map_err(|_| DiscoveryError::InvalidOptions)?;
    for address in resolved {
        let SocketAddr::V4(address) = address else {
            continue;
        };
        let target = SocketAddr::V4(address);
        if !address.ip().is_broadcast()
            && valid_discovery_target(target)
            && !addresses.contains(&target)
            && addresses.len() < MAX_DISCOVERY_TARGETS
        {
            addresses.push(target);
        }
    }
    if addresses.is_empty() {
        return Err(DiscoveryError::InvalidOptions);
    }
    Ok(DiscoveryTarget { host, addresses })
}

/// An untrusted server found by UDP or a public identity check.
///
/// This is an untrusted candidate; callers must require an explicit user
/// choice and apply their normal connection policy before using its URL.
#[derive(Clone, PartialEq, Eq)]
pub struct DiscoveryCandidate {
    address: Url,
    id: String,
    name: String,
    source: SocketAddr,
}

impl DiscoveryCandidate {
    /// The validated HTTP(S) URL announced by the server.
    pub fn address(&self) -> &Url {
        &self.address
    }

    /// The server identifier announced in the response.
    pub fn id(&self) -> &str {
        &self.id
    }

    /// The display name announced in the response.
    pub fn name(&self) -> &str {
        &self.name
    }

    /// The UDP source or first pinned endpoint for a direct check.
    pub fn source(&self) -> SocketAddr {
        self.source
    }

    /// Return a copy whose advertised host is replaced by a caller-verified
    /// DNS name. The scheme, port, and path from the server response survive.
    pub fn with_host(&self, host: &str) -> Option<Self> {
        let host = host.trim();
        if host.is_empty()
            || host.len() > MAX_DISCOVERY_HOST_BYTES
            || host.chars().any(|character| {
                character.is_control()
                    || character.is_whitespace()
                    || matches!(character, '/' | '@' | '?' | '#')
            })
        {
            return None;
        }
        let mut address = self.address.clone();
        address.set_host(Some(host)).ok()?;
        Some(Self {
            address,
            id: self.id.clone(),
            name: self.name.clone(),
            source: self.source,
        })
    }
}

impl fmt::Debug for DiscoveryCandidate {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("DiscoveryCandidate")
            .field("address", &"[REDACTED]")
            .field("id", &"[REDACTED]")
            .field("name", &"[REDACTED]")
            .field("source", &"[REDACTED]")
            .finish()
    }
}

/// Failure to start or complete a local discovery scan.
#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum DiscoveryError {
    /// Options exceeded a safety bound or selected a nonlocal destination.
    #[error("LAN discovery options are invalid or exceed a safety limit")]
    InvalidOptions,
    /// The caller set its cancellation flag while discovery was in progress.
    #[error("LAN discovery was cancelled")]
    Cancelled,
    /// A local UDP socket operation failed. The OS message and addresses are
    /// intentionally omitted from the public error.
    #[error("LAN discovery socket operation failed ({0:?})")]
    Socket(io::ErrorKind),
}

/// A directed broadcast is only safe when the adapter has a real LAN prefix.
/// In particular, a point-to-point VPN's adjacent address is another host.
fn lan_broadcast(ip: Ipv4Addr, mask: Ipv4Addr) -> Option<Ipv4Addr> {
    let local = |addr: Ipv4Addr| addr.is_private() || addr.is_link_local();
    let bits = mask.to_bits();
    let prefix = bits.leading_ones();
    if !local(ip) || prefix > 30 || prefix != bits.count_ones() {
        return None;
    }
    let network = Ipv4Addr::from_bits(ip.to_bits() & bits);
    let broadcast = Ipv4Addr::from_bits(ip.to_bits() | !bits);
    (local(network) && local(broadcast) && ip != network && ip != broadcast).then_some(broadcast)
}

fn discovery_sockets(
    targets: &[SocketAddr],
) -> Result<Vec<(UdpSocket, Vec<SocketAddr>)>, DiscoveryError> {
    use network_interface::{Addr, NetworkInterface, NetworkInterfaceConfig};
    let bind = |ip| {
        let socket = UdpSocket::bind((ip, 0))?;
        socket.set_broadcast(true)?;
        socket.set_nonblocking(true)?;
        Ok(socket)
    };
    let broadcast = SocketAddr::from((Ipv4Addr::BROADCAST, DISCOVERY_PORT));
    let mut sockets = Vec::new();
    let unicast: Vec<SocketAddr> = targets
        .iter()
        .copied()
        .filter(|target| *target != broadcast)
        .collect();
    if !unicast.is_empty() {
        sockets.push((bind(Ipv4Addr::UNSPECIFIED).map_err(socket_error)?, unicast));
    }
    if !targets.contains(&broadcast) {
        return Ok(sockets);
    }

    // Retain limited broadcast as a fallback when interface lookup isn't available.
    sockets.push((
        bind(Ipv4Addr::UNSPECIFIED).map_err(socket_error)?,
        vec![broadcast],
    ));
    let mut bound = Vec::new();
    for address in NetworkInterface::show()
        .unwrap_or_default()
        .into_iter()
        .filter(|interface| !interface.internal)
        .flat_map(|interface| interface.addr)
    {
        let Addr::V4(addr) = address else { continue };
        if bound.len() >= MAX_DISCOVERY_CANDIDATES {
            break;
        }
        if !bound.contains(&addr.ip)
            && let Some(destination) = addr.netmask.and_then(|mask| lan_broadcast(addr.ip, mask))
            && let Ok(socket) = bind(addr.ip)
        {
            bound.push(addr.ip);
            sockets.push((
                socket,
                vec![broadcast, SocketAddr::from((destination, DISCOVERY_PORT))],
            ));
        }
    }
    Ok(sockets)
}

fn send_discovery_probes(sockets: &[(UdpSocket, Vec<SocketAddr>)]) -> Result<(), DiscoveryError> {
    let mut any_sent = false;
    let mut last_error = None;
    for (socket, targets) in sockets {
        for target in targets {
            match socket.send_to(DISCOVERY_REQUEST, target) {
                Ok(_) => any_sent = true,
                Err(err) => last_error = Some(err),
            }
        }
    }
    if any_sent {
        Ok(())
    } else if let Some(err) = last_error {
        Err(socket_error(err))
    } else {
        Err(DiscoveryError::Socket(io::ErrorKind::Other))
    }
}

/// Send Jellyfin client-discovery probes across local IPv4 interfaces and collect bounded responses.
///
/// `cancelled` is checked before sending and at least every 25 ms while
/// receiving. A normal timeout returns all valid candidates collected so far.
/// Malformed, oversized, duplicate, or unsafe responses are ignored.
pub fn discover_lan_servers(
    options: DiscoveryOptions,
    cancelled: &AtomicBool,
) -> Result<Vec<DiscoveryCandidate>, DiscoveryError> {
    if !options.is_valid() {
        return Err(DiscoveryError::InvalidOptions);
    }
    if cancelled.load(Ordering::Acquire) {
        return Err(DiscoveryError::Cancelled);
    }

    let sockets = discovery_sockets(&options.targets)?;

    let start = Instant::now();
    let deadline = start
        .checked_add(options.timeout)
        .ok_or(DiscoveryError::InvalidOptions)?;
    let retry_at = start.checked_add(options.timeout / 2);
    let mut retried = false;

    send_discovery_probes(&sockets)?;

    let mut candidates = Vec::with_capacity(options.max_candidates);
    let mut datagrams_seen = 0;
    let mut buffer = [0_u8; MAX_DISCOVERY_DATAGRAM_BYTES + 1];

    while datagrams_seen < options.max_datagrams {
        if cancelled.load(Ordering::Acquire) {
            return Err(DiscoveryError::Cancelled);
        }

        let now = Instant::now();
        let remaining = deadline.saturating_duration_since(now);
        if remaining.is_zero() {
            break;
        }
        if !retried && candidates.is_empty() && retry_at.is_some_and(|at| now >= at) {
            let _ = send_discovery_probes(&sockets);
            retried = true;
        }

        let mut received_any = false;
        for (socket, _) in &sockets {
            loop {
                if datagrams_seen >= options.max_datagrams
                    || candidates.len() >= options.max_candidates
                {
                    break;
                }
                match socket.recv_from(&mut buffer) {
                    Ok((length, source)) => {
                        received_any = true;
                        datagrams_seen += 1;
                        if length > MAX_DISCOVERY_DATAGRAM_BYTES {
                            continue;
                        }
                        let Some(candidate) = parse_candidate(&buffer[..length], source) else {
                            continue;
                        };
                        if candidates.iter().any(|existing: &DiscoveryCandidate| {
                            existing.id == candidate.id && existing.address == candidate.address
                        }) {
                            continue;
                        }
                        candidates.push(candidate);
                    }
                    // Winsock discards the excess bytes and returns WSAEMSGSIZE.
                    #[cfg(windows)]
                    Err(error) if error.raw_os_error() == Some(10040) => {
                        received_any = true;
                        datagrams_seen += 1;
                    }
                    Err(error)
                        if matches!(
                            error.kind(),
                            io::ErrorKind::WouldBlock
                                | io::ErrorKind::TimedOut
                                | io::ErrorKind::Interrupted
                                | io::ErrorKind::ConnectionReset
                        ) =>
                    {
                        break;
                    }
                    Err(error) => return Err(socket_error(error)),
                }
            }
            if candidates.len() == options.max_candidates {
                break;
            }
        }
        if candidates.len() == options.max_candidates {
            break;
        }
        if !received_any {
            std::thread::sleep(
                remaining
                    .min(READ_POLL_INTERVAL)
                    .max(Duration::from_millis(1)),
            );
        }
    }

    Ok(candidates)
}

fn socket_error(error: io::Error) -> DiscoveryError {
    DiscoveryError::Socket(error.kind())
}

#[derive(Deserialize)]
struct ServerDiscoveryInfo {
    #[serde(rename = "Address")]
    address: String,
    #[serde(rename = "Id")]
    id: String,
    #[serde(rename = "Name")]
    name: String,
}

fn parse_candidate(bytes: &[u8], source: SocketAddr) -> Option<DiscoveryCandidate> {
    let response: ServerDiscoveryInfo = serde_json::from_slice(bytes).ok()?;
    if !valid_text_field(&response.id, MAX_SERVER_ID_BYTES)
        || !valid_text_field(&response.name, MAX_SERVER_NAME_BYTES)
        || response.address.len() > MAX_DISCOVERY_URL_BYTES
        || response.address.trim() != response.address
        || response
            .address
            .chars()
            .any(|character| character.is_control() || character == '\\')
    {
        return None;
    }

    let address = Url::parse(&response.address).ok()?;
    if !matches!(address.scheme(), "http" | "https")
        || address.host_str().is_none()
        || has_user_info(&response.address)
        || !address.username().is_empty()
        || address.password().is_some()
        || address.query().is_some()
        || address.fragment().is_some()
        || address.port() == Some(0)
    {
        return None;
    }

    Some(DiscoveryCandidate {
        address,
        id: response.id,
        name: response.name,
        source,
    })
}

fn has_user_info(raw_url: &str) -> bool {
    let Some((_, remainder)) = raw_url.split_once("://") else {
        return true;
    };
    let authority_end = remainder.find(['/', '?', '#']).unwrap_or(remainder.len());
    let authority = &remainder[..authority_end];
    authority.is_empty() || authority.contains('@')
}

impl crate::PublicSystemInfo {
    /// Reject unrelated JSON before offering sign-in on a probed web port.
    pub fn has_jellyfin_identity(&self) -> bool {
        matches!(
            self.product_name.as_deref(),
            Some("Jellyfin" | "Jellyfin Server")
        ) && self
            .id
            .as_deref()
            .is_some_and(|id| valid_text_field(id, MAX_SERVER_ID_BYTES))
            && self
                .server_name
                .as_deref()
                .is_some_and(|name| valid_text_field(name, MAX_SERVER_NAME_BYTES))
    }
}

fn valid_text_field(value: &str, max_bytes: usize) -> bool {
    !value.trim().is_empty() && value.len() <= max_bytes && !value.chars().any(char::is_control)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn broadcast_is_the_last_address_of_a_private_non_point_to_point_subnet() {
        let ip = Ipv4Addr::new(10, 23, 46, 5);
        for prefix in 0..=32 {
            let mask = u32::MAX.checked_shl(32 - prefix).unwrap_or(0);
            let result = lan_broadcast(ip, Ipv4Addr::from_bits(mask));
            assert_eq!(result.is_some(), (8..=30).contains(&prefix));
            if let Some(addr) = result {
                assert_eq!(ip.to_bits() & mask, addr.to_bits() & mask);
                assert_eq!(addr.to_bits() & !mask, !mask);
            }
        }
        for bits in [0xff00ff00, 0x80000001, 0xffff00ff] {
            assert!(lan_broadcast(ip, Ipv4Addr::from_bits(bits)).is_none());
        }
        for ip in [
            Ipv4Addr::LOCALHOST,
            Ipv4Addr::UNSPECIFIED,
            Ipv4Addr::new(203, 0, 113, 42),
        ] {
            assert!(lan_broadcast(ip, Ipv4Addr::new(255, 255, 255, 0)).is_none());
        }
    }

    #[tokio::test]
    async fn discovery_pins_dns_preserves_host_and_requires_http_consent() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let target = DiscoveryTarget {
            host: "media.invalid".into(),
            addresses: vec![SocketAddr::from(([127, 0, 0, 1], DISCOVERY_PORT))],
        };
        let url = format!("http://media.invalid:{port}/jf");
        assert!(target.probe(&url, false).await.is_none());
        assert!(
            target
                .probe(&format!("http://127.0.0.1:{port}/jf"), true)
                .await
                .is_none()
        );
        assert!(
            tokio::time::timeout(Duration::from_millis(50), listener.accept())
                .await
                .is_err()
        );
        let responder = tokio::spawn(async move {
            for body in [
                r#"{"unrelated":true}"#,
                r#"{"ProductName":"Jellyfin Server","Id":"fixture","ServerName":"Test"}"#,
            ] {
                let (mut socket, _) = listener.accept().await.unwrap();
                let mut request = Vec::new();
                while !request.ends_with(b"\r\n\r\n") && request.len() < 8192 {
                    request.push(socket.read_u8().await.unwrap());
                }
                let request = String::from_utf8(request).unwrap();
                assert!(request.starts_with("GET /jf/System/Info/Public "));
                let headers = request.to_ascii_lowercase();
                assert!(headers.contains(&format!("host: media.invalid:{port}")));
                assert!(!headers.contains("token="));
                assert!(!headers.contains("password"));
                let response = format!(
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                socket.write_all(response.as_bytes()).await.unwrap();
            }
        });
        assert!(target.probe(&url, true).await.is_none());
        assert_eq!(target.probe(&url, true).await.unwrap().name(), "Test");
        responder.await.unwrap();
    }

    #[test]
    fn discovery_target_parser_accepts_local_hosts_and_rejects_unsafe_forms() {
        let target = resolve_discovery_target(" 127.0.0.1:7359 ").expect("loopback target");
        assert_eq!(target.host(), "127.0.0.1");
        assert_eq!(
            target.addresses(),
            &[SocketAddr::from(([127, 0, 0, 1], DISCOVERY_PORT))]
        );
        assert_eq!(resolve_discovery_target("127.0.0.1:8096").unwrap(), target);
        for input in [
            "http://127.0.0.1:8096/",
            "http://127.0.0.1:8096/jf/",
            "127.0.0.1:8096/jf/",
            "127.0.0.1/jf/",
        ] {
            let url_target = resolve_discovery_target(input).expect("URL target");
            assert_eq!(url_target.host(), "127.0.0.1");
            assert_eq!(
                url_target.addresses(),
                &[SocketAddr::from(([127, 0, 0, 1], DISCOVERY_PORT))]
            );
        }
        for invalid in [
            "",
            "http://user:secret@127.0.0.1",
            "http://@127.0.0.1",
            "http://127.0.0.1/path?query=1",
            "127.0.0.1?query=1",
            "127.0.0.1/path#fragment",
            "127.0.0.1:0",
            "203.0.113.10",
            "[::1]:7359",
            "ftp://127.0.0.1",
        ] {
            assert_eq!(
                resolve_discovery_target(invalid),
                Err(DiscoveryError::InvalidOptions),
                "{invalid:?}"
            );
        }
        let debug = format!("{target:?}");
        assert!(!debug.contains("127.0.0.1"));
    }

    #[test]
    fn discovery_candidate_host_replacement_preserves_scheme_port_and_path() {
        let candidate = DiscoveryCandidate {
            address: Url::parse("http://172.18.0.8:8096/jf").expect("sample URL"),
            id: "server-id".to_owned(),
            name: "server-name".to_owned(),
            source: SocketAddr::from(([192, 168, 1, 11], DISCOVERY_PORT)),
        };
        let rewritten = candidate.with_host("ARCHER").expect("valid host");
        assert_eq!(rewritten.address().as_str(), "http://archer:8096/jf");
        assert_eq!(rewritten.id, "server-id");
        assert_eq!(rewritten.name, "server-name");
        assert!(candidate.with_host("bad/host").is_none());
        assert!(candidate.with_host("bad host").is_none());
    }

    #[test]
    fn target_validation_bounds_multi_target_scans() {
        let mut options = DiscoveryOptions::default();
        for index in 0..MAX_DISCOVERY_TARGETS - 1 {
            options = options.with_additional_targets([SocketAddr::from((
                [10, 0, 0, index as u8 + 1],
                DISCOVERY_PORT,
            ))]);
        }
        assert!(options.is_valid());
        let duplicate = SocketAddr::from(([10, 0, 0, 1], DISCOVERY_PORT));
        let deduped = options.clone().with_additional_targets([duplicate]);
        assert!(deduped.is_valid());
        assert_eq!(deduped.targets.len(), MAX_DISCOVERY_TARGETS);
        let too_many =
            options.with_additional_targets([SocketAddr::from(([10, 0, 0, 99], DISCOVERY_PORT))]);
        assert!(!too_many.is_valid());
        let replacement =
            DiscoveryOptions::default().with_target(SocketAddr::from(([127, 0, 0, 1], 10000)));
        assert!(replacement.is_valid());
        assert_eq!(replacement.targets.len(), 1);
    }
}
