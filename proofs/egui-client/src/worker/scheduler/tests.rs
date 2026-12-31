use super::*;
use crate::ui::media_requests::SeerrSearchRequest;
use crate::worker::media_requests::{MediaRequestsCommand, MediaRequestsConfig};
use crate::worker::{HomeRowKind, WorkerCommand, WorkerEvent, WorkerSink};
use jellyfin_api::{ItemQuery, PlaybackProgressInfo};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};
use tokio::sync::mpsc as tokio_mpsc;

fn fetch(id: u64, term: &str) -> WorkerCommand {
    WorkerCommand::FetchItems {
        request_id: id,
        epoch: kattri_client_core::epoch::Epoch::NONE,
        query: ItemQuery {
            search_term: Some(term.into()),
            ..ItemQuery::default()
        },
    }
}

#[test]
fn rapid_searches_keep_only_latest_key_and_invalidate_started_ticket() {
    let queue = CommandQueue::default();
    queue.send(fetch(1, "one")).expect("enqueue first search");
    let first = queue.pop(Lane::Read).expect("first search queued");
    queue.send(fetch(2, "two")).expect("enqueue replacement");
    assert!(!queue.current(first.ticket));
    queue
        .send(fetch(3, "three"))
        .expect("enqueue latest search");

    assert!(
        matches!(queue.pop(Lane::Read).map(|entry| entry.command), Some(WorkerCommand::FetchItems { request_id: 3, query, .. }) if query.search_term.as_deref() == Some("three"))
    );
    assert!(queue.pop(Lane::Read).is_none());
}

#[test]
fn background_read_can_run_when_no_foreground_read_is_waiting() {
    let queue = CommandQueue::default();
    queue
        .send(WorkerCommand::LoadHomeRow {
            request_id: 1,
            epoch: kattri_client_core::epoch::Epoch::NONE,
            row: HomeRowKind::LatestMovies,
        })
        .expect("queue background row");
    let queued = queue
        .pop_read(!queue.has_foreground_read(), false)
        .expect("do not starve a lone background request");
    assert!(matches!(queued.command, WorkerCommand::LoadHomeRow { .. }));
}

#[test]
fn full_control_fifo_rejects_without_dropping_and_reserves_disconnect() {
    let queue = CommandQueue::default();
    for id in 0..CONTROL_CAPACITY {
        queue
            .send(WorkerCommand::SetPlayed {
                request_id: id as u64,
                item_id: format!("item-{id}"),
                played: id % 2 == 0,
            })
            .expect("control capacity accepts every slot");
    }
    assert_eq!(
        queue.send(WorkerCommand::SetPlayed {
            request_id: 99,
            item_id: "rejected".into(),
            played: true,
        }),
        Err(WorkerSubmitError::Busy),
    );
    queue
        .send(WorkerCommand::Disconnect { forget_saved: true })
        .expect("reserved disconnect slot");

    for id in 0..CONTROL_CAPACITY {
        assert!(
            matches!(queue.pop(Lane::Control).map(|entry| entry.command), Some(WorkerCommand::SetPlayed { request_id, .. }) if request_id == id as u64)
        );
    }
    assert!(matches!(
        queue.pop(Lane::Control).map(|entry| entry.command),
        Some(WorkerCommand::Disconnect { forget_saved: true })
    ));
    assert!(queue.pop(Lane::Control).is_none());
}

#[test]
fn disconnect_barrier_reserve_is_bounded_and_pressure_is_reported() {
    let queue = CommandQueue::default();
    for index in 0..DISCONNECT_CAPACITY {
        queue
            .send(WorkerCommand::Disconnect { forget_saved: true })
            .expect("reserved barrier");
        queue
            .send(WorkerCommand::SetPlayed {
                request_id: index as u64,
                item_id: format!("item-{index}"),
                played: true,
            })
            .expect("ordinary slot remains available");
    }
    assert!(matches!(
        queue.send(WorkerCommand::Disconnect { forget_saved: true }),
        Err(WorkerSubmitError::Busy)
    ));
    assert_eq!(queue.state.lock().expect("queue lock").controls.len(), 64);
}

#[test]
fn disconnect_and_read_cancellation_invalidate_queued_reads_and_artwork() {
    let queue = CommandQueue::default();
    queue.send(fetch(1, "obsolete")).expect("queue search");
    queue
        .send(WorkerCommand::GetPrimaryArtwork {
            request_id: 2,
            item_id: "poster".into(),
            image_tag: None,
        })
        .expect("queue artwork");
    let read_ticket = queue
        .state
        .lock()
        .expect("queue lock")
        .reads
        .front()
        .expect("read ticket")
        .ticket;
    let artwork_ticket = queue
        .state
        .lock()
        .expect("queue lock")
        .artwork
        .front()
        .expect("art ticket")
        .ticket;
    queue
        .send(WorkerCommand::Disconnect { forget_saved: true })
        .expect("queue barrier");

    assert!(!queue.current(read_ticket));
    assert!(!queue.current(artwork_ticket));
    assert!(queue.state.lock().expect("queue lock").reads.is_empty());
    assert!(queue.state.lock().expect("queue lock").artwork.is_empty());

    queue
        .send(fetch(3, "cancel me"))
        .expect("queue another search");
    queue.cancel_reads();
    assert!(queue.state.lock().expect("queue lock").reads.is_empty());
    assert!(queue.boundary_pending());

    queue
        .send(fetch(4, "navigation"))
        .expect("queue navigation read");
    queue
        .send(WorkerCommand::LoadHomeRow {
            request_id: 5,
            epoch: kattri_client_core::epoch::Epoch::NONE,
            row: HomeRowKind::LatestMovies,
        })
        .expect("queue background home read");
    queue
        .send(WorkerCommand::CheckServer {
            request_id: 6,
            server_url: "http://127.0.0.1:8096".into(),
            allow_insecure_remote_http: false,
        })
        .expect("queue server probe");
    queue.cancel_navigation_reads();
    let state = queue.state.lock().expect("queue lock");
    assert!(state.reads.iter().all(|entry| entry.ticket.key != Some(1)));
    assert!(state.reads.iter().any(|entry| entry.ticket.key == Some(5)));
    assert!(state.reads.iter().any(|entry| entry.ticket.key == Some(0)));
}

#[test]
fn artwork_admission_is_bounded_and_rejects_without_eviction() {
    let queue = CommandQueue::default();
    for id in 0..ARTWORK_CAPACITY {
        queue
            .send(WorkerCommand::GetPrimaryArtwork {
                request_id: id as u64,
                item_id: format!("poster-{id}"),
                image_tag: None,
            })
            .expect("artwork slot available");
    }
    assert_eq!(
        queue.send(WorkerCommand::GetPrimaryArtwork {
            request_id: 99,
            item_id: "overflow".into(),
            image_tag: None,
        }),
        Err(WorkerSubmitError::Busy),
    );
    let queued = queue.state.lock().expect("queue lock").artwork.len();
    assert_eq!(queued, ARTWORK_CAPACITY);
    for id in 0..ARTWORK_CAPACITY {
        assert!(
            matches!(queue.pop(Lane::Artwork).map(|entry| entry.command), Some(WorkerCommand::GetPrimaryArtwork { request_id, .. }) if request_id == id as u64)
        );
    }
}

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
            assert!(!remaining.is_zero(), "request did not reach its HTTP gate");
            let (next, timeout) = self
                .changed
                .wait_timeout(state, remaining)
                .expect("gate entry wait");
            state = next;
            assert!(
                !timeout.timed_out() || state.1,
                "request did not reach its HTTP gate"
            );
        }
    }

    fn release(&self) {
        self.state.lock().expect("gate lock").0 = true;
        self.changed.notify_all();
    }
}

#[derive(Default)]
struct HttpControl {
    pauses: Mutex<Vec<(String, Arc<Gate>)>>,
    active_reads: AtomicUsize,
    max_reads: AtomicUsize,
    entered: Mutex<Vec<String>>,
    entered_changed: Condvar,
}

struct LocalServer {
    url: String,
    control: Arc<HttpControl>,
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl LocalServer {
    fn start() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind local fixture");
        listener.set_nonblocking(true).expect("nonblocking accept");
        let url = format!("http://{}", listener.local_addr().expect("local address"));
        let control = Arc::new(HttpControl::default());
        let stop = Arc::new(AtomicBool::new(false));
        let thread_control = control.clone();
        let thread_stop = stop.clone();
        let thread = thread::spawn(move || {
            while !thread_stop.load(Ordering::Acquire) {
                match listener.accept() {
                    Ok((stream, _)) => {
                        let control = thread_control.clone();
                        thread::spawn(move || serve_one(stream, control));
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
            control,
            stop,
            thread: Some(thread),
        }
    }

    fn pause(&self, path_fragment: &str) -> Arc<Gate> {
        let gate = Arc::new(Gate::new());
        self.control
            .pauses
            .lock()
            .expect("pauses lock")
            .push((path_fragment.into(), gate.clone()));
        gate
    }

    fn wait_entered(&self, expected: usize) -> Vec<String> {
        let deadline = Instant::now() + Duration::from_secs(5);
        let mut entered = self.control.entered.lock().expect("entered lock");
        while entered.len() < expected {
            let remaining = deadline.saturating_duration_since(Instant::now());
            assert!(
                !remaining.is_zero(),
                "timed out waiting for local HTTP requests"
            );
            let (next, timeout) = self
                .control
                .entered_changed
                .wait_timeout(entered, remaining)
                .expect("entered wait");
            entered = next;
            assert!(
                !timeout.timed_out() || entered.len() >= expected,
                "timed out waiting for local HTTP requests"
            );
        }
        entered.clone()
    }
}

impl Drop for LocalServer {
    fn drop(&mut self) {
        if let Ok(pauses) = self.control.pauses.lock() {
            for (_, gate) in pauses.iter() {
                gate.release();
            }
        }
        self.stop.store(true, Ordering::Release);
        if let Some(thread) = self.thread.take() {
            thread.join().expect("stop accept loop");
        }
    }
}

fn serve_one(mut stream: TcpStream, control: Arc<HttpControl>) {
    // The listener is non-blocking and Windows passes that mode to accepted sockets, so a
    // request read before its bytes arrive would fail with WouldBlock and be dropped.
    stream
        .set_nonblocking(false)
        .expect("blocking fixture stream");
    let mut reader = BufReader::new(stream.try_clone().expect("clone fixture stream"));
    let mut first_line = String::new();
    if reader.read_line(&mut first_line).is_err() || first_line.is_empty() {
        return;
    }
    let path = first_line
        .split_whitespace()
        .nth(1)
        .unwrap_or("/")
        .to_owned();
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
    let mut body = vec![0; content_length];
    if reader.read_exact(&mut body).is_err() && content_length != 0 {
        return;
    }

    let is_read = path.contains("/Items")
        || path.contains("/Shows/NextUp")
        || path.contains("/QuickConnect/Enabled")
        || path.contains("/System/Info/Public");
    // Count the read before announcing the request: a test that wakes on `entered` and then
    // asserts on `max_reads` must not see the announcement ahead of the count.
    if is_read {
        let active = control.active_reads.fetch_add(1, Ordering::AcqRel) + 1;
        control.max_reads.fetch_max(active, Ordering::AcqRel);
    }
    control
        .entered
        .lock()
        .expect("entered lock")
        .push(path.clone());
    control.entered_changed.notify_all();

    let gates: Vec<Arc<Gate>> = control
        .pauses
        .lock()
        .expect("pauses lock")
        .iter()
        .filter(|(fragment, _)| fragment == "READ" && is_read || path.contains(fragment))
        .map(|(_, gate)| gate.clone())
        .collect();
    for gate in gates {
        gate.wait();
    }
    if is_read {
        control.active_reads.fetch_sub(1, Ordering::AcqRel);
    }

    let (status, response) = if path.contains("/System/Info/Public") {
        (
            "200 OK",
            r#"{"ServerName":"Fixture","Version":"1.0","Id":"local"}"#,
        )
    } else if path.contains("/Users/AuthenticateByName") {
        (
            "200 OK",
            r#"{"AccessToken":"local-token","ServerId":"local","User":{"Id":"user-1","Name":"fixture"}}"#,
        )
    } else if path.contains("/QuickConnect/Enabled") {
        ("200 OK", "true")
    } else if path.contains("/Shows/NextUp") || path.contains("/Items") {
        (
            "200 OK",
            r#"{"Items":[],"TotalRecordCount":0,"StartIndex":0}"#,
        )
    } else {
        ("204 No Content", "")
    };
    let bytes = response.as_bytes();
    let header = format!(
        "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        bytes.len()
    );
    let _ = stream.write_all(header.as_bytes());
    let _ = stream.write_all(bytes);
}

fn sink() -> (WorkerSink, tokio_mpsc::Receiver<WorkerEvent>) {
    let (sender, receiver) = tokio_mpsc::channel(EVENT_CAPACITY);
    (WorkerSink::for_test(sender), receiver)
}

fn run_on_thread(
    queue: Arc<CommandQueue>,
    events: WorkerSink,
    grace: Duration,
) -> JoinHandle<WorkerShutdownReport> {
    thread::spawn(move || {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("build test runtime");
        runtime.block_on(run_with_grace(
            queue,
            events,
            "scheduler-test-device".into(),
            grace,
        ))
    })
}

#[test]
fn scheduler_caps_reads_at_three_and_keeps_control_and_queued_read_moving() {
    let server = LocalServer::start();
    let queue = Arc::new(CommandQueue::default());
    let (events, mut receiver) = sink();
    let worker = run_on_thread(queue.clone(), events, Duration::from_secs(2));
    queue
        .send(WorkerCommand::Connect {
            request_id: 1,
            server_url: server.url.clone(),
            username: "fixture".into(),
            password: zeroize::Zeroizing::new("synthetic".into()),
            allow_insecure_remote_http: false,
            saved: crate::worker::SavedSignInRequest::not_remembered(),
        })
        .expect("connect to synthetic fixture");
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        if matches!(
            receiver.try_recv(),
            Ok(WorkerEvent::ItemsLoaded { request_id: 1, .. })
        ) {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "fixture connection did not complete"
        );
        thread::yield_now();
    }

    server.control.entered.lock().expect("entered lock").clear();
    let gate = server.pause("READ");
    // Make background work available before filling the foreground slots. Sending
    // it last races the real worker: all three slots can legitimately be occupied
    // before this test thread submits it.
    queue
        .send(WorkerCommand::LoadHomeRow {
            request_id: 14,
            epoch: kattri_client_core::epoch::Epoch::NONE,
            row: HomeRowKind::LatestMovies,
        })
        .expect("queue background read");
    queue.send(fetch(10, "slow-a")).expect("enqueue first read");
    queue
        .send(WorkerCommand::CheckServer {
            request_id: 11,
            server_url: server.url.clone(),
            allow_insecure_remote_http: false,
        })
        .expect("enqueue second read");
    queue
        .send(WorkerCommand::CheckQuickConnect {
            request_id: 12,
            server_url: server.url.clone(),
            allow_insecure_remote_http: false,
        })
        .expect("enqueue third read");
    queue
        .send(WorkerCommand::GetItem {
            request_id: 13,
            epoch: kattri_client_core::epoch::Epoch::NONE,
            item_id: "fixture-item".into(),
        })
        .expect("queue fourth foreground read");
    let paths = server.wait_entered(3);
    // A home request gets a reserved slot; the fourth foreground request waits.
    let started = server.control.entered.lock().expect("entered lock").len();
    assert_eq!(started, 3);
    assert_eq!(server.control.max_reads.load(Ordering::Acquire), 3);
    assert!(
        paths
            .iter()
            .any(|path| path.contains("/Items") && path.contains("searchTerm=slow-a"))
    );
    assert!(
        paths
            .iter()
            .any(|path| path.contains("/System/Info/Public"))
    );
    assert!(paths.iter().any(|path| path.contains("/Items/Latest")));
    queue
        .send(WorkerCommand::ReportPlayback {
            request_id: 14,
            action: kattri_client_core::playback_reporting::PlaybackReportAction::Started(
                PlaybackProgressInfo::new("movie"),
            ),
        })
        .expect("submit ordered playback report while reads wait");
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        if matches!(
            receiver.try_recv(),
            Ok(WorkerEvent::PlaybackReportSent { request_id: 14 })
        ) {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "ordered playback report waited behind held reads"
        );
        thread::yield_now();
    }
    gate.release();
    let completed_paths = server.wait_entered(6);
    assert!(
        completed_paths
            .iter()
            .any(|path| path.contains("/QuickConnect/Enabled"))
    );
    assert!(
        completed_paths
            .iter()
            .any(|path| path.contains("fixture-item"))
    );
    queue.shutdown();
    let report = worker.join().expect("worker exits");
    assert_eq!(report, WorkerShutdownReport::default());
}

#[test]
fn hiding_a_home_row_aborts_its_active_read_and_keeps_other_rows() {
    let server = LocalServer::start();
    let queue = Arc::new(CommandQueue::default());
    let (events, mut receiver) = sink();
    let worker = run_on_thread(queue.clone(), events, Duration::from_secs(2));
    queue
        .send(WorkerCommand::Connect {
            request_id: 1,
            server_url: server.url.clone(),
            username: "fixture".into(),
            password: zeroize::Zeroizing::new("synthetic".into()),
            allow_insecure_remote_http: false,
            saved: crate::worker::SavedSignInRequest::not_remembered(),
        })
        .expect("connect to synthetic fixture");
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        if matches!(
            receiver.try_recv(),
            Ok(WorkerEvent::ItemsLoaded { request_id: 1, .. })
        ) {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "fixture connection did not complete"
        );
        thread::yield_now();
    }

    server.control.entered.lock().expect("entered lock").clear();
    let gate = server.pause("READ");
    queue
        .send(WorkerCommand::LoadHomeRow {
            request_id: 10,
            epoch: kattri_client_core::epoch::Epoch::NONE,
            row: HomeRowKind::LatestMovies,
        })
        .expect("queue latest row");
    let paths = server.wait_entered(1);
    assert!(paths.iter().any(|path| path.contains("/Items/Latest")));
    queue
        .send(WorkerCommand::LoadHomeRow {
            request_id: 11,
            epoch: kattri_client_core::epoch::Epoch::NONE,
            row: HomeRowKind::NextUp,
        })
        .expect("queue next-up row");
    queue
        .send(WorkerCommand::GetItem {
            request_id: 12,
            epoch: kattri_client_core::epoch::Epoch::NONE,
            item_id: "fixture-item".into(),
        })
        .expect("queue foreground item read");
    queue
        .send(WorkerCommand::CheckQuickConnect {
            request_id: 13,
            server_url: server.url.clone(),
            allow_insecure_remote_http: false,
        })
        .expect("queue foreground quick-connect read");
    queue
        .send(fetch(14, "queued-after-hide"))
        .expect("queue another foreground read");

    let paths = server.wait_entered(3);
    assert!(!paths.iter().any(|path| path.contains("/Items/NextUp")));
    queue.cancel_home_rows(&[HomeRowKind::LatestMovies]);

    let paths = server.wait_entered(4);
    assert!(
        paths.iter().any(|path| path.contains("/Shows/NextUp")),
        "cancelling Latest must preserve the queued NextUp row"
    );
    gate.release();
    server.wait_entered(5);

    let deadline = Instant::now() + Duration::from_secs(5);
    let mut next_up_loaded = false;
    let mut queued_search_loaded = false;
    let mut received = Vec::new();
    while !(next_up_loaded && queued_search_loaded) {
        while let Ok(event) = receiver.try_recv() {
            if matches!(
                &event,
                WorkerEvent::HomeRowLoaded {
                    request_id: 11,
                    row: HomeRowKind::NextUp,
                    ..
                }
            ) {
                next_up_loaded = true;
            }
            if matches!(&event, WorkerEvent::ItemsLoaded { request_id: 14, .. }) {
                queued_search_loaded = true;
            }
            received.push(event);
        }
        assert!(
            Instant::now() < deadline,
            "unhidden row or a queued foreground read did not complete"
        );
        thread::yield_now();
    }

    queue.shutdown();
    let report = worker.join().expect("worker exits");
    assert_eq!(report, WorkerShutdownReport::default());
    received.extend(std::iter::from_fn(|| receiver.try_recv().ok()));
    assert!(!received.iter().any(|event| matches!(
        event,
        WorkerEvent::HomeRowLoaded {
            request_id: 10,
            row: HomeRowKind::LatestMovies,
            ..
        }
    )));
}

#[test]
fn newer_search_cancels_slow_inflight_http_read_without_waiting_for_its_response() {
    let server = LocalServer::start();
    let queue = Arc::new(CommandQueue::default());
    let (events, mut receiver) = sink();
    let worker = run_on_thread(queue.clone(), events, Duration::from_secs(2));
    queue
        .send(WorkerCommand::Connect {
            request_id: 1,
            server_url: server.url.clone(),
            username: "fixture".into(),
            password: zeroize::Zeroizing::new("synthetic".into()),
            allow_insecure_remote_http: false,
            saved: crate::worker::SavedSignInRequest::not_remembered(),
        })
        .expect("connect to synthetic fixture");
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        if matches!(
            receiver.try_recv(),
            Ok(WorkerEvent::ItemsLoaded { request_id: 1, .. })
        ) {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "fixture connection did not complete"
        );
        thread::yield_now();
    }

    server.control.entered.lock().expect("entered lock").clear();
    let old_search_gate = server.pause("searchTerm=old");
    queue.send(fetch(2, "old")).expect("enqueue slow search");
    let old_path = server.wait_entered(1);
    assert!(old_path[0].contains("searchTerm=old"));
    old_search_gate.wait_until_entered();

    queue
        .send(fetch(3, "newest"))
        .expect("replace in-flight search");
    let paths = server.wait_entered(2);
    assert!(paths.iter().any(|path| path.contains("searchTerm=newest")));
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        if matches!(
            receiver.try_recv(),
            Ok(WorkerEvent::ItemsLoaded { request_id: 3, .. })
        ) {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "new search waited for obsolete HTTP response"
        );
        thread::yield_now();
    }

    old_search_gate.release();
    queue.shutdown();
    assert_eq!(
        worker.join().expect("worker exits"),
        WorkerShutdownReport::default()
    );
}

#[test]
fn disconnect_cancels_inflight_and_queued_controls_then_retains_work_after_barrier() {
    let server = LocalServer::start();
    let queue = Arc::new(CommandQueue::default());
    let (events, mut receiver) = sink();
    let worker = run_on_thread(queue.clone(), events, Duration::from_secs(2));
    queue
        .send(WorkerCommand::Connect {
            request_id: 1,
            server_url: server.url.clone(),
            username: "fixture".into(),
            password: zeroize::Zeroizing::new("synthetic".into()),
            allow_insecure_remote_http: false,
            saved: crate::worker::SavedSignInRequest::not_remembered(),
        })
        .expect("connect to synthetic fixture");
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        if matches!(
            receiver.try_recv(),
            Ok(WorkerEvent::ItemsLoaded { request_id: 1, .. })
        ) {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "fixture connection did not complete"
        );
        thread::yield_now();
    }

    server.control.entered.lock().expect("entered lock").clear();
    let inflight_gate = server.pause("/Sessions/Playing");
    let control_gate = server.pause("/UserFavoriteItems");
    queue
        .send(WorkerCommand::ReportPlayback {
            request_id: 20,
            action: kattri_client_core::playback_reporting::PlaybackReportAction::Started(
                PlaybackProgressInfo::new("in-flight-item"),
            ),
        })
        .expect("start slow protected playback report");
    // Occupy the control lane too so the follow-up SetPlayed is deterministically queued.
    queue
        .send(WorkerCommand::SetFavorite {
            request_id: 19,
            item_id: "in-flight-favorite".into(),
            favorite: true,
        })
        .expect("start slow protected favorite mutation");
    server.wait_entered(2);
    inflight_gate.wait_until_entered();
    control_gate.wait_until_entered();
    queue
        .send(WorkerCommand::SetPlayed {
            request_id: 21,
            item_id: "queued-item".into(),
            played: true,
        })
        .expect("queue protected mutation");
    queue
        .send(WorkerCommand::ReportPlayback {
            request_id: 22,
            action: kattri_client_core::playback_reporting::PlaybackReportAction::Started(
                PlaybackProgressInfo::new("queued-report"),
            ),
        })
        .expect("queue protected playback report");
    queue
        .send(WorkerCommand::Disconnect { forget_saved: true })
        .expect("enqueue urgent disconnect barrier");
    queue
        .send(WorkerCommand::Connect {
            request_id: 23,
            server_url: server.url.clone(),
            username: "fixture".into(),
            password: zeroize::Zeroizing::new("synthetic".into()),
            allow_insecure_remote_http: false,
            saved: crate::worker::SavedSignInRequest::not_remembered(),
        })
        .expect("queue reconnect after disconnect barrier");

    let mut inflight_failed = false;
    let mut inflight_control_failed = false;
    let mut queued_failed = false;
    let mut queued_report_failed = false;
    let mut reconnected = false;
    let deadline = Instant::now() + Duration::from_secs(5);
    while !(inflight_failed
        && inflight_control_failed
        && queued_failed
        && queued_report_failed
        && reconnected)
    {
        assert!(
            Instant::now() < deadline,
            "disconnect did not report cancellations and run post-barrier connect"
        );
        match receiver.try_recv() {
            Ok(WorkerEvent::PlaybackReportFailed {
                request_id: 20,
                message,
            }) => {
                assert!(message.contains("server operation may already have completed"));
                inflight_failed = true;
            }
            Ok(WorkerEvent::FavoriteStateFailed {
                request_id: 19,
                message,
                ..
            }) => {
                assert!(message.contains("server operation may already have completed"));
                inflight_control_failed = true;
            }
            Ok(WorkerEvent::WatchedStateFailed {
                request_id: 21,
                message,
                ..
            }) => {
                assert!(message.contains("before execution"));
                queued_failed = true;
            }
            Ok(WorkerEvent::PlaybackReportFailed {
                request_id: 22,
                message,
            }) => {
                assert!(message.contains("before execution"));
                queued_report_failed = true;
            }
            Ok(WorkerEvent::ItemsLoaded { request_id: 23, .. }) => reconnected = true,
            _ => thread::yield_now(),
        }
    }
    let paths = server.control.entered.lock().expect("entered lock").clone();
    assert!(paths.iter().any(|path| path.contains("/Sessions/Playing")));
    assert!(
        paths
            .iter()
            .any(|path| path.contains("/UserFavoriteItems/in-flight-favorite"))
    );
    assert!(!paths.iter().any(|path| path.contains("queued-item")));
    assert_eq!(
        paths
            .iter()
            .filter(|path| path.contains("/Sessions/Playing"))
            .count(),
        1
    );

    control_gate.release();
    inflight_gate.release();
    queue.shutdown();
    assert_eq!(
        worker.join().expect("worker exits"),
        WorkerShutdownReport::default()
    );
}

#[test]
fn configured_shutdown_grace_reports_abandoned_ordered_work_and_fast_shutdown_flushes() {
    let server = LocalServer::start();
    let gate = server.pause("/Users/AuthenticateByName");
    let queue = Arc::new(CommandQueue::default());
    let (events, _receiver) = sink();
    let worker = run_on_thread(queue.clone(), events, Duration::from_millis(80));
    queue
        .send(WorkerCommand::Connect {
            request_id: 1,
            server_url: server.url.clone(),
            username: "fixture".into(),
            password: zeroize::Zeroizing::new("synthetic".into()),
            allow_insecure_remote_http: false,
            saved: crate::worker::SavedSignInRequest::not_remembered(),
        })
        .expect("start connect");
    server.wait_entered(2);
    gate.wait_until_entered();
    queue
        .send(WorkerCommand::ReportPlayback {
            request_id: 2,
            action: kattri_client_core::playback_reporting::PlaybackReportAction::Started(
                PlaybackProgressInfo::new("movie"),
            ),
        })
        .expect("queue ordered playback report");
    queue.shutdown();
    let report = worker.join().expect("grace-expired worker exits");
    assert_eq!(report.abandoned_commands, 2);
    assert!(!report.worker_panicked);
    gate.release();

    let queue = Arc::new(CommandQueue::default());
    let (events, _receiver) = sink();
    let worker = run_on_thread(queue.clone(), events, Duration::from_secs(1));
    queue
        .send(WorkerCommand::ReportPlayback {
            request_id: 3,
            action: kattri_client_core::playback_reporting::PlaybackReportAction::Started(
                PlaybackProgressInfo::new("no-session"),
            ),
        })
        .expect("accept report before shutdown");
    queue.shutdown();
    assert_eq!(
        worker.join().expect("flushed worker exits"),
        WorkerShutdownReport::default()
    );
}

#[test]
fn every_read_command_has_a_bounded_intentional_key_and_all_slots_are_covered() {
    let epoch = kattri_client_core::epoch::Epoch::NONE;
    let mut cases: Vec<(usize, WorkerCommand)> = vec![
        (
            0,
            WorkerCommand::CheckServer {
                request_id: 1,
                server_url: "http://127.0.0.1".into(),
                allow_insecure_remote_http: false,
            },
        ),
        (
            1,
            WorkerCommand::FetchItems {
                request_id: 2,
                epoch,
                query: ItemQuery::default(),
            },
        ),
        (
            1,
            WorkerCommand::ListLibrarySuggestions {
                request_id: 3,
                epoch,
                library_id: "library".into(),
            },
        ),
        (1, WorkerCommand::ListUpcomingEpisodes { request_id: 4 }),
        (
            2,
            WorkerCommand::GetItem {
                request_id: 5,
                epoch,
                item_id: "item".into(),
            },
        ),
        (
            6,
            WorkerCommand::LoadHomeCatalog {
                request_id: 6,
                epoch,
                kind: crate::worker::HomeCatalogKind::Libraries,
            },
        ),
        (
            7,
            WorkerCommand::LoadHomeCatalog {
                request_id: 7,
                epoch,
                kind: crate::worker::HomeCatalogKind::Collections,
            },
        ),
        (
            8,
            WorkerCommand::ListSeasons {
                request_id: 8,
                epoch,
                series_id: "series".into(),
            },
        ),
        (
            9,
            WorkerCommand::ListEpisodes {
                request_id: 9,
                epoch,
                series_id: "series".into(),
                season_id: "season".into(),
            },
        ),
        (
            10,
            WorkerCommand::ListSimilar {
                request_id: 10,
                epoch,
                item_id: "item".into(),
                limit: 1,
            },
        ),
        (
            11,
            WorkerCommand::ListPersonItems {
                request_id: 11,
                epoch,
                person_id: "person".into(),
                limit: 1,
            },
        ),
        (
            12,
            WorkerCommand::CheckQuickConnect {
                request_id: 12,
                server_url: "http://127.0.0.1".into(),
                allow_insecure_remote_http: false,
            },
        ),
        (
            13,
            WorkerCommand::GetTrickplayResolutions {
                request_id: 13,
                item_id: "item".into(),
                media_source_id: None,
            },
        ),
        (
            14,
            WorkerCommand::SearchRemoteSubtitles {
                request_id: 14,
                item_id: "item".into(),
                language: "en".into(),
            },
        ),
        (15, WorkerCommand::ListSubtitleCultures { request_id: 15 }),
        (
            16,
            WorkerCommand::CheckLatestRelease {
                request_id: 16,
                channel: kattri_settings::UpdateChannel::Stable,
            },
        ),
        (
            17,
            WorkerCommand::ThemeMedia {
                request_id: 17,
                epoch,
                item_id: "item".into(),
            },
        ),
        (
            18,
            WorkerCommand::GetAdjacentEpisodes {
                canon: false,
                request_id: 18,
                epoch,
                series_id: "series".into(),
                episode_id: "episode".into(),
            },
        ),
        (
            19,
            WorkerCommand::ListSeasonSiblings {
                request_id: 19,
                epoch,
                series_id: "series".into(),
                season: 1,
            },
        ),
        (
            20,
            WorkerCommand::ListExtras {
                request_id: 20,
                epoch,
                item_id: "item".into(),
            },
        ),
        (
            21,
            WorkerCommand::GetLyrics {
                request_id: 21,
                epoch,
                item_id: "item".into(),
            },
        ),
        (
            22,
            WorkerCommand::ListMediaSegments {
                request_id: 22,
                epoch,
                item_id: "item".into(),
            },
        ),
        (
            23,
            WorkerCommand::GetSeriesNextUp {
                canon: false,
                request_id: 23,
                series_id: "series".into(),
            },
        ),
        (
            24,
            WorkerCommand::ListGenres {
                request_id: 24,
                epoch,
                parent_id: None,
                item_types: None,
            },
        ),
        (
            25,
            WorkerCommand::ListMusicAlbumTracks {
                request_id: 25,
                epoch,
                album_id: "album".into(),
            },
        ),
        (
            26,
            WorkerCommand::ListPlaylistItems {
                request_id: 26,
                epoch,
                playlist_id: "playlist".into(),
            },
        ),
        (27, WorkerCommand::ListUserPlaylists { request_id: 27 }),
        (28, WorkerCommand::ListMenuCollections { request_id: 28 }),
        (29, WorkerCommand::LoadPlaylistCandidates { request_id: 29 }),
        (
            30,
            WorkerCommand::LoadLiveTvChannels {
                request_id: 30,
                epoch,
                start_index: 0,
                limit: 1,
            },
        ),
        (
            31,
            WorkerCommand::SearchLiveTvChannels {
                request_id: 31,
                epoch,
                term: "news".into(),
                start_index: 0,
                limit: 1,
            },
        ),
        (
            32,
            WorkerCommand::LoadLiveTvPrograms {
                request_id: 32,
                epoch,
                window: jellyfin_api::GuideWindow::new(0, 1).expect("valid guide window"),
                channel_ids: Vec::new(),
            },
        ),
        (33, WorkerCommand::LoadRecordings { request_id: 33 }),
        (
            34,
            WorkerCommand::RestoreQueueItems {
                request_id: 34,
                epoch,
                item_ids: Vec::new(),
            },
        ),
        (
            35,
            WorkerCommand::ShuffleSeries {
                request_id: 35,
                series_id: "series".into(),
            },
        ),
        (36, WorkerCommand::LoadDashboard { request_id: 36 }),
        (
            37,
            WorkerCommand::LoadAdminUsers {
                request_id: 37,
                generation: 0,
            },
        ),
        (
            38,
            WorkerCommand::LoadMetadataManager {
                request_id: 38,
                epoch,
                query: Box::new(ItemQuery::default()),
            },
        ),
        (
            STREAM_LAUNCH_KEY,
            WorkerCommand::StartExternalStream {
                generation: 42,
                title: String::new(),
                url: Default::default(),
                headers: Vec::new(),
            },
        ),
        (
            STREAM_LAUNCH_KEY,
            WorkerCommand::StartTorrentStream {
                generation: 43,
                title: String::new(),
                magnet_or_hash: Default::default(),
                file_idx: None,
            },
        ),
        (XRAY_SUPPORT_KEY, WorkerCommand::CheckXRaySupport { epoch }),
        (
            AVATAR_PACK_KEY,
            WorkerCommand::FetchCharacterAvatarPack {
                request_id: 45,
                pack: "dp".to_owned(),
            },
        ),
        (
            XRAY_TIMELINE_KEY,
            WorkerCommand::LoadXRayTimeline {
                epoch,
                request_id: 44,
                item_id: "source".into(),
            },
        ),
        (
            TRANSCRIPT_KEY,
            WorkerCommand::ReadTranscript {
                request_id: 45,
                epoch,
                item_id: "source".into(),
                stream: jellyfin_api::ItemSubtitleStream {
                    media_source_id: "ms".into(),
                    index: 2,
                    codec: "srt".into(),
                    language: Some("en".into()),
                    title: None,
                    is_external: true,
                    is_text: true,
                },
            },
        ),
        (
            PICKER_READ_KEY,
            WorkerCommand::MediaRequests {
                command: MediaRequestsCommand::LoadMovieReleases {
                    request_id: 42,
                    movie_id: 1,
                    title: "Test".into(),
                },
            },
        ),
        (
            MEDIA_REQUESTS_READ_KEY,
            WorkerCommand::MediaRequests {
                command: MediaRequestsCommand::LoadDiscover {
                    request_id: 41,
                    search: SeerrSearchRequest {
                        query: "dune".to_owned(),
                        page: 1,
                    },
                },
            },
        ),
    ];
    for row in HomeRowKind::ALL {
        cases.push((
            home_row_read_key(row),
            WorkerCommand::LoadHomeRow {
                request_id: 40,
                epoch,
                row,
            },
        ));
    }

    let mut covered = [false; READ_KEYS];
    for (expected, command) in &cases {
        assert_eq!(
            command.read_key(),
            Some(*expected),
            "unexpected read key for {}",
            command_name(command)
        );
        assert!(
            *expected < READ_KEYS,
            "read key {expected} for {} exceeds READ_KEYS {READ_KEYS}",
            command_name(command)
        );
        assert_eq!(
            command.lane(),
            Lane::Read,
            "read-key command {} must use the read lane",
            command_name(command)
        );
        covered[*expected] = true;
    }
    assert_eq!(
        covered.iter().filter(|covered| **covered).count(),
        READ_KEYS,
        "every READ_KEYS slot should map to at least one classified read command"
    );
}

#[test]
fn configuring_services_invalidates_media_request_reads() {
    let queue = CommandQueue::default();
    let load = |request_id: u64| WorkerCommand::MediaRequests {
        command: MediaRequestsCommand::LoadDiscover {
            request_id,
            search: SeerrSearchRequest {
                query: "old".to_owned(),
                page: 1,
            },
        },
    };

    queue.send(load(1)).expect("queue a media read");
    let first = queue
        .state
        .lock()
        .expect("queue lock")
        .reads
        .front()
        .expect("read ticket")
        .ticket;

    // A newer media read supersedes the older queued one through the shared key.
    queue.send(load(2)).expect("queue the newer media read");
    assert!(!queue.current(first));
    let second = {
        let state = queue.state.lock().expect("queue lock");
        assert_eq!(state.reads.len(), 1);
        assert_eq!(
            state.reads.front().map(|entry| entry.ticket.key),
            Some(Some(MEDIA_REQUESTS_READ_KEY))
        );
        state.reads.front().expect("newer ticket").ticket
    };

    for request_id in 4..12 {
        queue
            .send(WorkerCommand::MediaRequests {
                command: MediaRequestsCommand::LoadMovieReleases {
                    request_id,
                    movie_id: 1,
                    title: "Test".into(),
                },
            })
            .unwrap();
        assert!(queue.current(second));
        assert_eq!(queue.state.lock().unwrap().reads.len(), 2);
    }
    let picker = queue.state.lock().unwrap().reads.back().unwrap().ticket;
    assert_eq!(picker.key, Some(PICKER_READ_KEY));
    // Replacing the clients makes both outstanding reads obsolete.
    queue
        .send(WorkerCommand::ConfigureMediaRequests {
            request_id: 3,
            config: MediaRequestsConfig::default(),
        })
        .expect("queue configuration");
    assert!(!queue.current(second));
    assert!(!queue.current(picker));
    assert!(queue.state.lock().expect("queue lock").reads.is_empty());
}

fn command_name(command: &WorkerCommand) -> &'static str {
    match command {
        WorkerCommand::CheckServer { .. } => "CheckServer",
        WorkerCommand::FetchItems { .. } => "FetchItems",
        WorkerCommand::ListLibrarySuggestions { .. } => "ListLibrarySuggestions",
        WorkerCommand::ListUpcomingEpisodes { .. } => "ListUpcomingEpisodes",
        WorkerCommand::GetItem { .. } => "GetItem",
        WorkerCommand::LoadHomeRow { .. } => "LoadHomeRow",
        WorkerCommand::LoadHomeCatalog { .. } => "LoadHomeCatalog",
        WorkerCommand::ListSeasons { .. } => "ListSeasons",
        WorkerCommand::ListEpisodes { .. } => "ListEpisodes",
        WorkerCommand::ListSimilar { .. } => "ListSimilar",
        WorkerCommand::ListPersonItems { .. } => "ListPersonItems",
        WorkerCommand::CheckQuickConnect { .. } => "CheckQuickConnect",
        WorkerCommand::GetTrickplayResolutions { .. } => "GetTrickplayResolutions",
        WorkerCommand::SearchRemoteSubtitles { .. } => "SearchRemoteSubtitles",
        WorkerCommand::ListSubtitleCultures { .. } => "ListSubtitleCultures",
        WorkerCommand::CheckLatestRelease { .. } => "CheckLatestRelease",
        WorkerCommand::ThemeMedia { .. } => "ThemeMedia",
        WorkerCommand::GetAdjacentEpisodes { .. } => "GetAdjacentEpisodes",
        WorkerCommand::ListSeasonSiblings { .. } => "ListSeasonSiblings",
        WorkerCommand::ListExtras { .. } => "ListExtras",
        WorkerCommand::GetLyrics { .. } => "GetLyrics",
        WorkerCommand::ReadTranscript { .. } => "ReadTranscript",
        WorkerCommand::ListMediaSegments { .. } => "ListMediaSegments",
        WorkerCommand::GetSeriesNextUp { .. } => "GetSeriesNextUp",
        WorkerCommand::ListGenres { .. } => "ListGenres",
        WorkerCommand::ListMusicAlbumTracks { .. } => "ListMusicAlbumTracks",
        WorkerCommand::ListPlaylistItems { .. } => "ListPlaylistItems",
        WorkerCommand::ListUserPlaylists { .. } => "ListUserPlaylists",
        WorkerCommand::ListMenuCollections { .. } => "ListMenuCollections",
        WorkerCommand::LoadPlaylistCandidates { .. } => "LoadPlaylistCandidates",
        WorkerCommand::LoadLiveTvChannels { .. } => "LoadLiveTvChannels",
        WorkerCommand::SearchLiveTvChannels { .. } => "SearchLiveTvChannels",
        WorkerCommand::LoadLiveTvPrograms { .. } => "LoadLiveTvPrograms",
        WorkerCommand::LoadRecordings { .. } => "LoadRecordings",
        WorkerCommand::RestoreQueueItems { .. } => "RestoreQueueItems",
        WorkerCommand::ShuffleSeries { .. } => "ShuffleSeries",
        WorkerCommand::LoadDashboard { .. } => "LoadDashboard",
        WorkerCommand::LoadAdminUsers { .. } => "LoadAdminUsers",
        WorkerCommand::LoadMetadataManager { .. } => "LoadMetadataManager",
        WorkerCommand::MediaRequests { .. } => "MediaRequests",
        WorkerCommand::CheckXRaySupport { .. } => "CheckXRaySupport",
        WorkerCommand::LoadXRayTimeline { .. } => "LoadXRayTimeline",
        _ => "unclassified read-key command",
    }
}
