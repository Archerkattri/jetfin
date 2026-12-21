use super::{
    KattriApp, PlayAnchor, PlayerSnapshot, SyncPlayPlaybackHandoff, SyncPlayQueueState,
    SyncPlayState, TICKS_PER_MS,
};
use crate::worker::{ApiWorker, SavedSignInRequest};
use jellyfin_api::websocket::SyncPlayQueueEntry;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};
use zeroize::Zeroizing;

const GROUP_A: &str = "11111111-1111-4111-8111-111111111111";
const GROUP_B: &str = "22222222-2222-4222-8222-222222222222";
const ITEM_A: &str = "3f2504e0-4f89-11d3-9a0c-0305e82c3301";
const ENTRY_A: &str = "3f2504e0-4f89-11d3-9a0c-0305e82c3302";
const PLAYBACK_GENERATION: u64 = 42;

struct Gate {
    state: Mutex<(bool, bool)>,
    changed: Condvar,
}

impl Gate {
    fn new() -> Self {
        Self {
            state: Mutex::new((false, false)),
            changed: Condvar::new(),
        }
    }

    fn wait(&self) {
        let mut state = self.state.lock().expect("gate lock");
        state.1 = true;
        self.changed.notify_all();
        while !state.0 {
            state = self.changed.wait(state).expect("gate wait");
        }
    }

    fn wait_until_entered(&self) {
        let deadline = Instant::now() + Duration::from_secs(5);
        let mut state = self.state.lock().expect("gate lock");
        while !state.1 {
            let remaining = deadline.saturating_duration_since(Instant::now());
            assert!(
                !remaining.is_zero(),
                "Join B did not reach the scripted server"
            );
            let (next, timeout) = self
                .changed
                .wait_timeout(state, remaining)
                .expect("gate entry wait");
            state = next;
            assert!(
                !timeout.timed_out() || state.1,
                "Join B did not reach the scripted server"
            );
        }
    }

    fn release(&self) {
        self.state.lock().expect("gate lock").0 = true;
        self.changed.notify_all();
    }
}

#[derive(Clone, Debug)]
struct RecordedRequest {
    method: String,
    path: String,
    body: serde_json::Value,
    current_group: Option<String>,
}

struct MockState {
    requests: Mutex<Vec<RecordedRequest>>,
    changed: Condvar,
    current_group: Mutex<Option<String>>,
    join_b_gate: Arc<Gate>,
}

struct MockServer {
    url: String,
    state: Arc<MockState>,
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl MockServer {
    fn start() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind loopback fixture");
        listener.set_nonblocking(true).expect("nonblocking accept");
        let url = format!("http://{}", listener.local_addr().expect("local address"));
        let state = Arc::new(MockState {
            requests: Mutex::new(Vec::new()),
            changed: Condvar::new(),
            current_group: Mutex::new(Some(GROUP_A.to_owned())),
            join_b_gate: Arc::new(Gate::new()),
        });
        let stop = Arc::new(AtomicBool::new(false));
        let thread_state = state.clone();
        let thread_stop = stop.clone();
        let thread = thread::spawn(move || {
            while !thread_stop.load(Ordering::Acquire) {
                match listener.accept() {
                    Ok((stream, _)) => {
                        let state = thread_state.clone();
                        thread::spawn(move || serve_one(stream, state));
                    }
                    Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                        thread::park_timeout(Duration::from_millis(1));
                    }
                    Err(_) => break,
                }
            }
        });
        Self {
            url,
            state,
            stop,
            thread: Some(thread),
        }
    }

    fn wait_for_path(&self, path: &str) -> Vec<RecordedRequest> {
        let deadline = Instant::now() + Duration::from_secs(5);
        let mut requests = self.state.requests.lock().expect("requests lock");
        while !requests.iter().any(|request| request.path == path) {
            let remaining = deadline.saturating_duration_since(Instant::now());
            assert!(
                !remaining.is_zero(),
                "fixture did not receive {path}; saw {:?}",
                requests
                    .iter()
                    .map(|request| request.path.as_str())
                    .collect::<Vec<_>>()
            );
            let (next, timeout) = self
                .state
                .changed
                .wait_timeout(requests, remaining)
                .expect("request wait");
            requests = next;
            assert!(
                !timeout.timed_out() || requests.iter().any(|request| request.path == path),
                "fixture did not receive {path}"
            );
        }
        requests.clone()
    }
}

impl Drop for MockServer {
    fn drop(&mut self) {
        self.state.join_b_gate.release();
        self.stop.store(true, Ordering::Release);
        if let Some(thread) = self.thread.take() {
            thread.join().expect("stop fixture accept loop");
        }
    }
}

fn serve_one(mut stream: TcpStream, state: Arc<MockState>) {
    stream
        .set_nonblocking(false)
        .expect("blocking fixture stream");
    let mut reader = BufReader::new(stream.try_clone().expect("clone fixture stream"));
    let mut request_line = String::new();
    if reader.read_line(&mut request_line).is_err() || request_line.is_empty() {
        return;
    }
    let mut parts = request_line.split_whitespace();
    let method = parts.next().unwrap_or_default().to_owned();
    let path = parts.next().unwrap_or("/").to_owned();
    let mut content_length = 0;
    loop {
        let mut header = String::new();
        if reader.read_line(&mut header).is_err() || header == "\r\n" || header.is_empty() {
            break;
        }
        if let Some(value) = header.to_ascii_lowercase().strip_prefix("content-length:") {
            content_length = value.trim().parse::<usize>().unwrap_or(0);
        }
    }
    let mut body_bytes = vec![0; content_length];
    if reader.read_exact(&mut body_bytes).is_err() && content_length != 0 {
        return;
    }
    let body: serde_json::Value =
        serde_json::from_slice(&body_bytes).unwrap_or(serde_json::Value::Null);
    let route = path.split('?').next().unwrap_or("/");
    let is_join_b = method == "POST"
        && route == "/SyncPlay/Join"
        && body.get("GroupId").and_then(serde_json::Value::as_str) == Some(GROUP_B);
    if is_join_b {
        *state.current_group.lock().expect("current group lock") = Some(GROUP_B.to_owned());
    }
    let current_group = state
        .current_group
        .lock()
        .expect("current group lock")
        .clone();
    {
        let mut requests = state.requests.lock().expect("requests lock");
        requests.push(RecordedRequest {
            method: method.clone(),
            path: path.clone(),
            body,
            current_group,
        });
        state.changed.notify_all();
    }
    if is_join_b {
        // The server has accepted Join B but keeps the HTTP response open.
        state.join_b_gate.wait();
    }

    let (status, content_type, response_body) = match (method.as_str(), route) {
        ("GET", "/System/Info/Public") => (
            200,
            "application/json",
            r#"{"ServerName":"Fixture","Version":"1.0","Id":"local"}"#.to_owned(),
        ),
        ("POST", "/Users/AuthenticateByName") => (
            200,
            "application/json",
            r#"{"AccessToken":"local-token","ServerId":"local","User":{"Id":"user-1","Name":"fixture"}}"#
                .to_owned(),
        ),
        ("GET", "/Items") => (
            200,
            "application/json",
            r#"{"Items":[],"TotalRecordCount":0,"StartIndex":0}"#.to_owned(),
        ),
        ("GET", "/SyncPlay/List") => (200, "application/json", "[]".to_owned()),
        ("GET", "/GetUtcTime") => (
            200,
            "application/json",
            r#"{"RequestReceptionTime":"2026-12-15T00:00:00.0000000Z","ResponseTransmissionTime":"2026-12-15T00:00:00.0000000Z"}"#
                .to_owned(),
        ),
        _ => (204, "application/json", String::new()),
    };
    let header = format!(
        "HTTP/1.1 {status} {}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        if status == 200 { "OK" } else { "No Content" },
        response_body.len()
    );
    let _ = stream.write_all(header.as_bytes());
    let _ = stream.write_all(response_body.as_bytes());
}

fn is_sync_play_playback_command(path: &str) -> bool {
    matches!(
        path.split('?').next().unwrap_or(path),
        "/SyncPlay/Pause"
            | "/SyncPlay/Unpause"
            | "/SyncPlay/Seek"
            | "/SyncPlay/Stop"
            | "/SyncPlay/SetNewQueue"
            | "/SyncPlay/Ready"
            | "/SyncPlay/Buffering"
    )
}

#[test]
fn join_b_does_not_release_an_old_queue_command_after_the_server_accepted_it() {
    let server = MockServer::start();
    let ctx = egui::Context::default();
    // This race needs a live worker thread against the loopback fixture, so
    // inject a real worker explicitly instead of using the production
    // constructor (whose profile and saved-server stores are the real ones).
    // The debug-only device-id override keeps `ApiWorker::new` from reading
    // or creating the installation device-id file; it is restored right
    // after construction. No other test in this binary constructs a real
    // worker (all other constructions are inert), so the brief process-wide
    // synthetic value cannot redirect another construction's identity.
    let previous_device_id = std::env::var_os("KATTRI_DEBUG_DEVICE_ID");
    // SAFETY: fixed synthetic UUID, restored below before the worker is used.
    unsafe {
        std::env::set_var(
            "KATTRI_DEBUG_DEVICE_ID",
            "6f9619ff-8b86-d011-b42d-00c04fc964ff",
        );
    }
    let worker = ApiWorker::new(ctx.clone(), crate::worker::ClientTlsFiles::default())
        .expect("inject real worker for loopback fixture");
    // SAFETY: restores the exact prior process value (or absence) set above.
    unsafe {
        match &previous_device_id {
            Some(value) => std::env::set_var("KATTRI_DEBUG_DEVICE_ID", value),
            None => std::env::remove_var("KATTRI_DEBUG_DEVICE_ID"),
        }
    }
    let mut app = KattriApp::new_for_test_with_worker(ctx.clone(), worker);
    app.worker
        .as_ref()
        .expect("injected real worker")
        .connect(
            9001,
            server.url.clone(),
            "fixture".to_owned(),
            Zeroizing::new("fixture-password".to_owned()),
            true,
            SavedSignInRequest {
                // Out-of-range scope keeps the real OS credential store untouched.
                scope: "x".repeat(129),
                remember: false,
            },
        )
        .expect("worker connect command admitted");

    app.sync_play_state = SyncPlayState::Playing {
        group_id: GROUP_A.to_owned(),
        anchor: PlayAnchor {
            position_ms: 1_000,
            server_time_ms: 1_000,
        },
    };
    app.sync_play_queue_generation = 7;
    app.sync_play_queue = Some(SyncPlayQueueState {
        group_id: GROUP_A.to_owned(),
        generation: 7,
        last_update_ms: 1_000_000,
        playlist: vec![SyncPlayQueueEntry {
            item_id: ITEM_A.to_owned(),
            playlist_item_id: ENTRY_A.to_owned(),
        }],
        playing_item_index: Some(0),
        start_position_ticks: 1_000 * TICKS_PER_MS,
        is_playing: true,
    });
    app.sync_play_playback_handoff = Some(SyncPlayPlaybackHandoff {
        generation: 7,
        item_id: ITEM_A.to_owned(),
        playlist_item_id: ENTRY_A.to_owned(),
        playback_generation: PLAYBACK_GENERATION,
    });
    app.player_view.player = Some(PlayerSnapshot {
        paused: false,
        position_ms: 1_000,
        at_ms: 1_000,
    });
    app.player_view.echo = None;

    app.join_sync_play_group(GROUP_B.to_owned())
        .expect("Join B submitted");
    server.state.join_b_gate.wait_until_entered();
    app.settings.settings_mut().playback.external_player = true;
    assert!(app.sync_play_join_pending());
    assert!(app.sync_play_can_send());
    assert!(app.sync_play_speed_locked());
    assert!(!app.sync_play_commands_allowed());
    assert!(
        !app.external_video_player_enabled(),
        "a pending join must not make the external player eligible"
    );

    // A pause observation for group A is injected while Join B is accepted but unanswered.
    app.observe_sync_play_player(PLAYBACK_GENERATION, true, 100_000_000);
    // A later control command is the drain marker after the queued old-queue command.
    app.worker
        .as_ref()
        .expect("worker still present")
        .sync_play_list(9002)
        .expect("drain marker submitted");

    server.state.join_b_gate.release();
    let requests = server.wait_for_path("/SyncPlay/List");

    // The UI has not handled SyncPlayJoined yet: the worker drained on its own.
    assert!(app.sync_play_join_pending());
    assert_eq!(app.joined_sync_play_group_id(), Some(GROUP_A));

    let join_b = requests
        .iter()
        .position(|request| {
            request.method == "POST"
                && request.path.split('?').next() == Some("/SyncPlay/Join")
                && request
                    .body
                    .get("GroupId")
                    .and_then(serde_json::Value::as_str)
                    == Some(GROUP_B)
        })
        .expect("Join B request recorded");
    let drain_marker = requests
        .iter()
        .position(|request| request.path.split('?').next() == Some("/SyncPlay/List"))
        .expect("drain marker recorded");
    assert!(join_b < drain_marker);
    let stale: Vec<_> = requests[join_b + 1..drain_marker]
        .iter()
        .filter(|request| is_sync_play_playback_command(&request.path))
        .map(|request| {
            format!(
                "{} (server group {:?})",
                request.path, request.current_group
            )
        })
        .collect();
    assert!(
        stale.is_empty(),
        "old-queue SyncPlay command(s) reached the server after Join B while the UI had not handled SyncPlayJoined: {stale:?}"
    );

    app.receive_worker_events(&ctx);
    assert_eq!(app.joined_sync_play_group_id(), Some(GROUP_B));
    assert!(app.sync_play_queue.is_none());
    assert_ne!(app.sync_play_queue_generation, 7);
}
