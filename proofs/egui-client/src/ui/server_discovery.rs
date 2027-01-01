//! Bounded LAN discovery for the Connect screen.
//!
//! Local UDP broadcast runs concurrently with direct public-identity checks for
//! saved server hosts, so servers on another subnet appear in the same server
//! list without separate setup.

use std::{
    net::SocketAddr,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
};

use egui::RichText;
use jellyfin_api::{
    DiscoveryCandidate, DiscoveryError, DiscoveryOptions, DiscoveryTarget,
    MAX_DISCOVERY_CANDIDATES, MAX_DISCOVERY_TARGETS, discover_lan_servers,
    resolve_discovery_target,
};
use kattri_i18n::ids;

use super::{connect, ui_text};

pub(super) struct SavedServerRow {
    pub name: String,
    pub url: String,
}

pub(super) enum ServerChoice {
    ConnectSaved { url: String },
    RemoveSaved { url: String },
    ConnectDiscovered { address: String },
}

type ScanResult = Result<Vec<DiscoveryCandidate>, DiscoveryError>;
type ResolvedTargets = (Vec<SocketAddr>, Vec<(String, DiscoveryTarget)>);

#[derive(Default)]
struct ScanState {
    receiver: Option<mpsc::Receiver<ScanResult>>,
    cancelled: Arc<AtomicBool>,
    candidates: Vec<DiscoveryCandidate>,
    notice: Option<&'static str>,
    started_for: Option<Vec<String>>,
}

impl ScanState {
    fn poll(&mut self) {
        let Some(receiver) = self.receiver.as_ref() else {
            return;
        };
        let result = match receiver.try_recv() {
            Ok(result) => result,
            Err(mpsc::TryRecvError::Empty) => return,
            Err(mpsc::TryRecvError::Disconnected) => {
                Err(DiscoveryError::Socket(std::io::ErrorKind::BrokenPipe))
            }
        };
        self.receiver = None;
        match result {
            Ok(candidates) => {
                self.notice = candidates
                    .is_empty()
                    .then_some(ids::CONNECT_DISCOVERY_EMPTY);
                self.candidates = candidates;
            }
            Err(DiscoveryError::Cancelled) => {}
            Err(_) => self.notice = Some(ids::CONNECT_DISCOVERY_FAILED),
        }
    }

    fn start(&mut self, ctx: egui::Context, targets: Vec<String>) {
        if self.receiver.is_some() {
            return;
        }
        let (sender, receiver) = mpsc::sync_channel(1);
        let cancelled = Arc::new(AtomicBool::new(false));
        let worker_cancelled = Arc::clone(&cancelled);
        let worker_targets = targets.clone();
        let spawned = std::thread::Builder::new()
            .name("kattri-lan-discovery".to_owned())
            .spawn(move || {
                let result = scan_targets(&worker_targets, &worker_cancelled);
                let _ = sender.send(result);
                ctx.request_repaint();
            });
        self.started_for = Some(targets);
        match spawned {
            Ok(_) => {
                self.receiver = Some(receiver);
                self.cancelled = cancelled;
                self.notice = None;
            }
            Err(_) => self.notice = Some(ids::CONNECT_DISCOVERY_FAILED),
        }
    }
}

impl Drop for ScanState {
    fn drop(&mut self) {
        self.cancelled.store(true, Ordering::Release);
    }
}

/// Probe the caller-preferred scheme first, in parallel across its ports, then
/// try the next permitted scheme. Explicit HTTPS never falls back. Each request is
/// bounded by the pinned client's 1.5 s timeout.
async fn probe_target(target: String, host: DiscoveryTarget) -> Option<DiscoveryCandidate> {
    let candidates = crate::app::server_check_candidates(&target);
    let https_first = candidates
        .first()
        .is_some_and(|url| url.starts_with("https://"));
    let (secure, plain): (Vec<_>, Vec<_>) = candidates
        .into_iter()
        .partition(|url| url.starts_with("https://"));
    let batches = if https_first {
        [secure, plain]
    } else {
        [plain, secure]
    };
    for urls in batches {
        let mut checks = tokio::task::JoinSet::new();
        for url in urls {
            let host = host.clone();
            checks.spawn(async move { host.probe(&url, true).await });
        }
        while let Some(result) = checks.join_next().await {
            if let Ok(Some(candidate)) = result {
                checks.abort_all();
                return Some(candidate);
            }
        }
    }
    None
}

fn resolve_saved_targets(
    targets: &[String],
    cancelled: &AtomicBool,
) -> Result<ResolvedTargets, DiscoveryError> {
    let mut extra = Vec::new();
    let mut resolved = Vec::new();
    for target in targets.iter().take(MAX_DISCOVERY_TARGETS) {
        if cancelled.load(Ordering::Acquire) {
            return Err(DiscoveryError::Cancelled);
        }
        let Ok(host) = resolve_discovery_target(target) else {
            continue;
        };
        if resolved.iter().any(|(existing, _)| existing == target) {
            continue;
        }
        for address in host.addresses() {
            if extra.len() + 1 < MAX_DISCOVERY_TARGETS && !extra.contains(address) {
                extra.push(*address);
            }
        }
        resolved.push((target.clone(), host));
    }
    Ok((extra, resolved))
}

/// Direct checks are independent of UDP replies. Only saved server hosts are
/// resolved. The local UDP scan runs concurrently so saved hosts are never
/// delayed by a silent broadcast probe.
fn scan_targets(targets: &[String], cancelled: &AtomicBool) -> ScanResult {
    let (extra, resolved) = resolve_saved_targets(targets, cancelled)?;
    let options = DiscoveryOptions::default().with_additional_targets(extra);
    if resolved.is_empty() {
        return discover_lan_servers(options, cancelled);
    }

    let udp_options = options.clone();
    let (found, udp) = std::thread::scope(|scope| {
        let udp_handle = std::thread::Builder::new()
            .name("kattri-udp-discovery".to_owned())
            .spawn_scoped(scope, || discover_lan_servers(options, cancelled));
        let mut found: Vec<DiscoveryCandidate> = Vec::new();
        if let Ok(runtime) = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
        {
            runtime.block_on(async {
                let mut checks = tokio::task::JoinSet::new();
                for (target, host) in resolved {
                    if cancelled.load(Ordering::Acquire) {
                        break;
                    }
                    checks.spawn(probe_target(target, host));
                }
                while !checks.is_empty() && !cancelled.load(Ordering::Acquire) {
                    if let Ok(Some(Ok(Some(candidate)))) = tokio::time::timeout(
                        std::time::Duration::from_millis(50),
                        checks.join_next(),
                    )
                    .await
                    {
                        merge_candidate(&mut found, candidate);
                    }
                }
            });
        }
        let udp = match udp_handle {
            Ok(handle) => handle
                .join()
                .unwrap_or(Err(DiscoveryError::Socket(std::io::ErrorKind::Other))),
            Err(_) => discover_lan_servers(udp_options, cancelled),
        };
        (found, udp)
    });

    if cancelled.load(Ordering::Acquire) {
        return Err(DiscoveryError::Cancelled);
    }
    if found.is_empty() {
        return udp;
    }
    let mut combined = found;
    for candidate in udp.unwrap_or_default() {
        if combined.len() >= MAX_DISCOVERY_CANDIDATES {
            break;
        }
        merge_candidate(&mut combined, candidate);
    }
    Ok(combined)
}

fn merge_candidate(combined: &mut Vec<DiscoveryCandidate>, item: DiscoveryCandidate) {
    if combined
        .iter()
        .any(|candidate| candidate.id() == item.id() || candidate.address() == item.address())
    {
        return;
    }
    if combined.len() < MAX_DISCOVERY_CANDIDATES {
        combined.push(item);
    }
}

fn normalize_address(address: &str) -> String {
    address.trim().trim_end_matches('/').to_ascii_lowercase()
}

/// Auto-running server list: saved servers followed by servers discovered on
/// the local network or at saved hosts. Returns the user's chosen action.
pub(super) fn show(ui: &mut egui::Ui, saved: &[SavedServerRow]) -> Option<ServerChoice> {
    let id = egui::Id::unique("kattri-lan-discovery-state");
    let state = ui.ctx().data_mut(|data| {
        data.get_temp_mut_or_default::<Arc<Mutex<ScanState>>>(id)
            .clone()
    });
    let mut state = state
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    state.poll();
    let targets: Vec<String> = saved.iter().map(|server| server.url.clone()).collect();
    if state.receiver.is_none() && state.started_for.as_ref() != Some(&targets) {
        state.start(ui.ctx().clone(), targets.clone());
    }
    let scanning = state.receiver.is_some();
    let colors = crate::theme::palette();
    let mut choice = None;

    ui.add_space(12.0);
    ui.horizontal(|ui| {
        ui.label(
            RichText::new(ui_text(ids::CONNECT_DISCOVERY_HEADING))
                .strong()
                .color(colors.text),
        );
        if scanning {
            ui.spinner();
            ui.label(
                RichText::new(ui_text(ids::CONNECT_DISCOVERY_SCANNING))
                    .size(12.5)
                    .color(colors.muted),
            );
        }
    });

    for server in saved {
        match connect::saved_server(ui, colors, &server.name, &server.url) {
            connect::SavedServerAction::Connect => {
                choice = Some(ServerChoice::ConnectSaved {
                    url: server.url.clone(),
                });
            }
            connect::SavedServerAction::Remove => {
                choice = Some(ServerChoice::RemoveSaved {
                    url: server.url.clone(),
                });
            }
            connect::SavedServerAction::None => {}
        }
        ui.add_space(4.0);
    }

    let saved_addresses: Vec<String> = saved
        .iter()
        .map(|server| normalize_address(&server.url))
        .collect();
    let discovered: Vec<(String, String)> = state
        .candidates
        .iter()
        .filter_map(|candidate| {
            let address = normalize_address(candidate.address().as_str());
            if saved_addresses.contains(&address) {
                return None;
            }
            let name = candidate.name().trim().to_owned();
            let display = candidate
                .address()
                .as_str()
                .trim_end_matches('/')
                .to_owned();
            Some((name, display))
        })
        .collect();
    for (name, address) in &discovered {
        if connect::discovered_server(ui, colors, name, address) {
            choice = Some(ServerChoice::ConnectDiscovered {
                address: address.clone(),
            });
        }
        ui.add_space(4.0);
    }

    if !scanning {
        if let Some(notice) = state.notice {
            ui.label(
                RichText::new(ui_text(notice))
                    .size(12.5)
                    .color(colors.muted),
            );
        } else if saved.is_empty() && discovered.is_empty() {
            ui.label(
                RichText::new(ui_text(ids::CONNECT_DISCOVERY_EMPTY))
                    .size(12.5)
                    .color(colors.muted),
            );
        }
    }
    let refresh = ui.add(
        egui::Button::new(
            RichText::new(ui_text(ids::CONNECT_DISCOVERY_REFRESH))
                .size(13.0)
                .color(colors.text),
        )
        .fill(colors.inset())
        .stroke(colors.rim())
        .corner_radius(8)
        .min_size(egui::vec2(84.0, 32.0)),
    );
    if refresh.clicked() && !scanning {
        state.start(ui.ctx().clone(), targets);
    }
    choice
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scan_errors_leave_the_form_usable_and_allow_retry() {
        let (sender, receiver) = mpsc::sync_channel(1);
        let mut state = ScanState {
            receiver: Some(receiver),
            cancelled: Arc::new(AtomicBool::new(false)),
            candidates: Vec::new(),
            notice: None,
            started_for: None,
        };
        state.poll();
        assert!(state.receiver.is_some(), "a pending scan stays pending");
        sender
            .send(Err(DiscoveryError::Socket(std::io::ErrorKind::Other)))
            .expect("receiver alive");
        state.poll();
        assert!(state.receiver.is_none());
        assert_eq!(state.notice, Some(ids::CONNECT_DISCOVERY_FAILED));
        let (sender, receiver) = mpsc::sync_channel(1);
        state.receiver = Some(receiver);
        sender.send(Ok(Vec::new())).expect("receiver alive");
        state.poll();
        assert_eq!(state.notice, Some(ids::CONNECT_DISCOVERY_EMPTY));
    }

    #[test]
    fn dropping_scan_state_cancels_its_worker_without_waiting() {
        let state = ScanState::default();
        let cancelled = Arc::clone(&state.cancelled);
        drop(state);
        assert!(cancelled.load(Ordering::Acquire));
    }

    fn one_shot_http_server(path: &'static str) -> (String, std::thread::JoinHandle<()>) {
        use std::io::{Read, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let target = listener.local_addr().unwrap().to_string();
        let server = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            stream
                .set_read_timeout(Some(std::time::Duration::from_secs(2)))
                .unwrap();
            let mut buf = [0; 4096];
            let len = stream.read(&mut buf).unwrap();
            let request = String::from_utf8_lossy(&buf[..len]);
            assert!(request.starts_with(&format!("GET {path}/System/Info/Public ")));
            assert!(!request.to_ascii_lowercase().contains("token"));
            let body =
                r#"{"ProductName":"Jellyfin Server","ServerName":"Across subnet","Id":"fixture"}"#;
            write!(
                stream,
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            )
            .unwrap();
        });
        (target, server)
    }

    #[test]
    fn saved_target_path_is_probed_over_http_when_udp_is_silent() {
        let (first, first_server) = one_shot_http_server("/jf");
        let (second, second_server) = one_shot_http_server("/jf");
        let found = scan_targets(
            &[format!("http://{first}/jf"), format!("http://{second}/jf")],
            &AtomicBool::new(false),
        )
        .unwrap();
        first_server.join().unwrap();
        second_server.join().unwrap();
        assert_eq!(found.len(), 1, "same server id is listed once");
        assert_eq!(found[0].id(), "fixture");
        assert_eq!(found[0].name(), "Across subnet");
        assert!(
            found[0].address().as_str() == format!("http://{first}/jf")
                || found[0].address().as_str() == format!("http://{second}/jf")
        );
    }

    #[test]
    fn saved_target_probes_are_bounded() {
        let cancelled = AtomicBool::new(false);
        let targets: Vec<String> = (0..MAX_DISCOVERY_TARGETS + 8)
            .map(|index| format!("http://127.0.0.1:{}", 8000 + index))
            .collect();
        let (extra, resolved) = resolve_saved_targets(&targets, &cancelled).unwrap();
        assert_eq!(resolved.len(), MAX_DISCOVERY_TARGETS);
        assert_eq!(extra, [SocketAddr::from(([127, 0, 0, 1], 7359))]);
    }

    #[test]
    fn loopback_target_resolves_and_scans_without_panicking() {
        let cancelled = AtomicBool::new(false);
        let result = scan_targets(&["127.0.0.1:7359".to_owned()], &cancelled);
        assert!(matches!(result, Ok(_) | Err(DiscoveryError::Socket(_))));
    }

    #[test]
    fn cancelled_scan_returns_cancelled_before_probing() {
        let cancelled = AtomicBool::new(true);
        assert_eq!(
            scan_targets(&["127.0.0.1:8096".to_owned()], &cancelled),
            Err(DiscoveryError::Cancelled)
        );
    }
}
