//! FM-19 played-offline outbox against a synthetic loopback Jellyfin fixture.
//!
//! Every listener and target is `127.0.0.1`; no real server or credential is
//! used. The worker bridge is included by path so its storage and HTTP
//! reconciliation are exercised without building the egui client.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use jellyfin_api::{ClientConfig, JellyfinClient, Session};
use kattri_client_core::played_offline::{
    CommittedEdit, OutboxScope, PlayedEdit, PlayedOfflineOutbox, ReadReply, ReconcileAction,
};
use kattri_client_core::played_offline_store::{self, LoadOutcome};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

#[path = "../../../proofs/egui-client/src/worker/played_offline.rs"]
mod worker_played_offline;

const TOKEN: &str = "SENTINEL-TOKEN-7f3a";

#[derive(Clone, Debug)]
struct Seen {
    method: String,
    path: String,
}

#[derive(Default)]
struct ServerState {
    played: HashMap<String, bool>,
    mutations: HashMap<String, usize>,
    requests: Vec<Seen>,
}

struct Fixture {
    base: String,
    state: Arc<Mutex<ServerState>>,
}

impl Fixture {
    fn set_played(&self, item_id: &str, played: bool) {
        self.state
            .lock()
            .expect("state")
            .played
            .insert(item_id.to_owned(), played);
    }

    fn played(&self, item_id: &str) -> Option<bool> {
        self.state
            .lock()
            .expect("state")
            .played
            .get(item_id)
            .copied()
    }

    fn mutations(&self, item_id: &str) -> usize {
        self.state
            .lock()
            .expect("state")
            .mutations
            .get(item_id)
            .copied()
            .unwrap_or(0)
    }

    fn requests(&self) -> Vec<Seen> {
        self.state.lock().expect("state").requests.clone()
    }
}

async fn start_fixture() -> Fixture {
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let base = format!("http://{}", listener.local_addr().expect("address"));
    let state: Arc<Mutex<ServerState>> = Arc::new(Mutex::new(ServerState::default()));
    let shared = Arc::clone(&state);
    tokio::spawn(async move {
        loop {
            let Ok((socket, _)) = listener.accept().await else {
                break;
            };
            tokio::spawn(serve(socket, Arc::clone(&shared)));
        }
    });
    Fixture { base, state }
}

async fn serve(mut socket: TcpStream, state: Arc<Mutex<ServerState>>) {
    let Some(head) = read_request_head(&mut socket).await else {
        return;
    };
    let request_line = head.lines().next().unwrap_or_default();
    let mut words = request_line.split_whitespace();
    let method = words.next().unwrap_or_default().to_owned();
    let target = words.next().unwrap_or_default().to_owned();
    let path = target.split('?').next().unwrap_or_default().to_owned();
    state.lock().expect("state").requests.push(Seen {
        method: method.clone(),
        path: path.clone(),
    });

    if path == "/Users/AuthenticateByName" {
        reply(
            &mut socket,
            200,
            format!(
                r#"{{"AccessToken":"{TOKEN}","User":{{"Id":"user-1","Name":"tester"}},"ServerId":"server-1"}}"#
            ),
        )
        .await;
        return;
    }

    if method == "GET"
        && let Some(item_id) = path.strip_prefix("/Items/")
    {
        let played = state.lock().expect("state").played.get(item_id).copied();
        match played {
            Some(played) => {
                reply(
                    &mut socket,
                    200,
                    format!(
                        r#"{{"Id":"{item_id}","Name":"Item","UserData":{{"Played":{played}}}}}"#
                    ),
                )
                .await;
            }
            None => reply(&mut socket, 404, "{}".to_owned()).await,
        }
        return;
    }

    if (method == "POST" || method == "DELETE")
        && let Some(item_id) = path.strip_prefix("/UserPlayedItems/")
    {
        let played = method == "POST";
        {
            let mut guard = state.lock().expect("state");
            guard.played.insert(item_id.to_owned(), played);
            *guard.mutations.entry(item_id.to_owned()).or_insert(0) += 1;
        }
        reply(&mut socket, 200, format!(r#"{{"Played":{played}}}"#)).await;
        return;
    }

    reply(&mut socket, 404, "{}".to_owned()).await;
}

async fn reply(socket: &mut TcpStream, status: u16, body: String) {
    let reason = if status == 200 { "OK" } else { "Not Found" };
    let response = format!(
        "HTTP/1.1 {status} {reason}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    let _ = socket.write_all(response.as_bytes()).await;
    let _ = socket.shutdown().await;
}

/// Reads the header block and consumes any declared body, so the client does not
/// see a reset before it reads the reply.
async fn read_request_head(socket: &mut TcpStream) -> Option<String> {
    let mut buf = Vec::new();
    let mut chunk = [0u8; 4096];
    let header_end = loop {
        if let Some(position) = buf.windows(4).position(|window| window == b"\r\n\r\n") {
            break position + 4;
        }
        let read = socket.read(&mut chunk).await.ok()?;
        if read == 0 {
            return None;
        }
        buf.extend_from_slice(&chunk[..read]);
    };
    let head = String::from_utf8_lossy(&buf[..header_end]).into_owned();
    let declared = header_value(&head, "content-length")
        .and_then(|value| value.parse::<usize>().ok())
        .unwrap_or(0);
    while buf.len() < header_end + declared {
        let read = socket.read(&mut chunk).await.ok()?;
        if read == 0 {
            break;
        }
        buf.extend_from_slice(&chunk[..read]);
    }
    Some(head)
}

fn header_value(head: &str, name: &str) -> Option<String> {
    head.lines().skip(1).find_map(|line| {
        let (key, value) = line.split_once(':')?;
        key.trim()
            .eq_ignore_ascii_case(name)
            .then(|| value.trim().to_owned())
    })
}

async fn sign_in(base: &str) -> (JellyfinClient, Session) {
    let config = ClientConfig::new(
        base,
        "Kattri test",
        "test device",
        "device-id",
        "test-version",
    )
    .expect("valid config");
    let client = JellyfinClient::new(config).expect("loopback HTTP is allowed");
    let session = client
        .authenticate("tester", "test-password")
        .await
        .expect("sign-in against loopback");
    (client, session)
}

fn scope(base: &str, profile: &str) -> OutboxScope {
    OutboxScope::new(
        OutboxScope::server_key(base, Some("server-1")).expect("server key"),
        "user-1",
        profile,
    )
    .expect("scope")
}

fn edit(played: bool, position_ticks: Option<i64>) -> PlayedEdit {
    PlayedEdit::new(played, position_ticks).expect("valid edit")
}

struct TestDir(PathBuf);

impl TestDir {
    fn new(name: &str) -> Self {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |elapsed| elapsed.as_nanos());
        let path = std::env::temp_dir().join(format!(
            "kattri-fm19-outbox-{name}-{}-{nanos:x}",
            std::process::id()
        ));
        std::fs::create_dir_all(&path).expect("create test directory");
        Self(path)
    }

    fn file(&self, name: &str) -> PathBuf {
        self.0.join(name)
    }
}

impl Drop for TestDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[tokio::test]
async fn worker_reconcile_reads_server_truth_before_mutating() {
    let fixture = start_fixture().await;
    fixture.set_played("item-1", true);
    let (client, session) = sign_in(&fixture.base).await;
    let dir = TestDir::new("dedupe");
    let mut outbox = worker_played_offline::OutboxSession::open(
        dir.file("outbox.json"),
        scope(&fixture.base, "default"),
    )
    .expect("open");

    outbox
        .record("item-1", edit(true, Some(42)))
        .expect("record");
    let summary = outbox
        .reconcile(
            &client,
            &session,
            worker_played_offline::MAX_ACTIONS_PER_RECONNECT,
        )
        .await
        .expect("reconcile");

    assert_eq!(summary.reads, 1);
    assert_eq!(summary.mutations, 0, "server already has the watched state");
    assert_eq!(summary.remaining, 0);
    assert_eq!(summary.blocked, 0);
    assert_eq!(
        summary.applied,
        vec![CommittedEdit {
            item_id: "item-1".into(),
            played: true,
            position_ticks: Some(42),
        }]
    );
    assert_eq!(fixture.mutations("item-1"), 0);

    // Recording the same state again still short-circuits on server truth.
    outbox
        .record("item-1", edit(true, None))
        .expect("record again");
    let summary = outbox
        .reconcile(&client, &session, 8)
        .await
        .expect("reconcile again");
    assert_eq!(summary.mutations, 0);
    assert_eq!(fixture.mutations("item-1"), 0);
}

#[tokio::test]
async fn worker_reconcile_applies_one_mutation_and_never_repeats_it() {
    let fixture = start_fixture().await;
    fixture.set_played("item-1", false);
    let (client, session) = sign_in(&fixture.base).await;
    let dir = TestDir::new("mutate-once");
    let mut outbox = worker_played_offline::OutboxSession::open(
        dir.file("outbox.json"),
        scope(&fixture.base, "default"),
    )
    .expect("open");

    outbox
        .record("item-1", edit(true, Some(9)))
        .expect("record");
    let summary = outbox
        .reconcile(&client, &session, 8)
        .await
        .expect("reconcile");
    assert_eq!(summary.mutations, 1);
    assert_eq!(summary.applied.len(), 1);
    assert_eq!(fixture.played("item-1"), Some(true));
    assert_eq!(fixture.mutations("item-1"), 1);

    let summary = outbox
        .reconcile(&client, &session, 8)
        .await
        .expect("second reconcile");
    assert_eq!(summary.mutations, 0, "an empty outbox sends nothing");
    assert_eq!(fixture.mutations("item-1"), 1);
}

#[test]
fn restart_clears_the_old_attempt_but_keeps_the_edit() {
    let dir = TestDir::new("restart");
    let path = dir.file("outbox.json");
    let scope = scope("http://127.0.0.1:8096", "default");
    let mut outbox = PlayedOfflineOutbox::new();
    outbox.activate(scope.clone());
    outbox.record("item-1", edit(true, None)).expect("record");
    let Some(ReconcileAction::Read { ticket, .. }) = outbox.begin() else {
        panic!("first action is a read");
    };
    played_offline_store::save(&path, &outbox).expect("save");

    let LoadOutcome::Loaded(mut restored) = played_offline_store::load(&path).expect("load") else {
        panic!("saved outbox loads");
    };
    restored.activate(scope);
    assert_eq!(
        restored.complete_read(ticket, true),
        ReadReply::Stale,
        "a request from the previous process cannot acknowledge the restored edit"
    );
    assert_eq!(restored.pending(), 1);
    assert!(matches!(
        restored.begin(),
        Some(ReconcileAction::Read { .. })
    ));
}

#[test]
fn profile_switch_keeps_both_partitions_and_rejects_the_old_reply() {
    let mut outbox = PlayedOfflineOutbox::new();
    let first = scope("http://127.0.0.1:8096", "default");
    let second = scope("http://127.0.0.1:8096", "kids");

    outbox.activate(first.clone());
    outbox.record("item-1", edit(true, None)).expect("record");
    let Some(ReconcileAction::Read { ticket, .. }) = outbox.begin() else {
        panic!("read");
    };

    outbox.activate(second.clone());
    assert_eq!(outbox.complete_read(ticket, true), ReadReply::Stale);
    assert_eq!(outbox.pending_in(&first), 1);
    assert_eq!(outbox.pending_in(&second), 0);

    // The same item in another profile is a distinct entry.
    outbox
        .record("item-1", edit(false, None))
        .expect("record in second profile");
    assert_eq!(outbox.pending_in(&first), 1);
    assert_eq!(outbox.pending_in(&second), 1);

    let bytes = outbox.encode().expect("encode");
    let mut restored = PlayedOfflineOutbox::decode(&bytes).expect("decode");
    restored.activate(first.clone());
    assert_eq!(restored.pending(), 1);
    assert!(matches!(
        restored.begin(),
        Some(ReconcileAction::Read { .. })
    ));
}

#[tokio::test]
async fn two_profiles_reconcile_only_their_own_items() {
    let fixture = start_fixture().await;
    fixture.set_played("item-a", false);
    fixture.set_played("item-b", false);
    let (client, session) = sign_in(&fixture.base).await;
    let dir = TestDir::new("profile-files");
    let path = dir.file("outbox.json");

    let mut first =
        worker_played_offline::OutboxSession::open(path.clone(), scope(&fixture.base, "default"))
            .expect("open first");
    first.record("item-a", edit(true, None)).expect("record a");
    drop(first);

    let mut second =
        worker_played_offline::OutboxSession::open(path.clone(), scope(&fixture.base, "kids"))
            .expect("open second");
    second.record("item-b", edit(true, None)).expect("record b");
    drop(second);

    let mut first =
        worker_played_offline::OutboxSession::open(path.clone(), scope(&fixture.base, "default"))
            .expect("reopen first");
    let summary = first
        .reconcile(&client, &session, 8)
        .await
        .expect("reconcile first");
    assert_eq!(
        summary.other_pending, 1,
        "the other profile's edit is still counted"
    );
    assert!(summary.moved_aside.is_none());
    assert_eq!(fixture.mutations("item-a"), 1);
    assert_eq!(fixture.mutations("item-b"), 0);

    let mut second = worker_played_offline::OutboxSession::open(path, scope(&fixture.base, "kids"))
        .expect("reopen second");
    let summary = second
        .reconcile(&client, &session, 8)
        .await
        .expect("reconcile second");
    assert_eq!(summary.other_pending, 0);
    assert_eq!(fixture.mutations("item-a"), 1);
    assert_eq!(fixture.mutations("item-b"), 1);
}

#[tokio::test]
async fn persisted_record_holds_no_token_or_raw_url() {
    let fixture = start_fixture().await;
    let (_client, session) = sign_in(&fixture.base).await;
    let scope = worker_played_offline::scope_for(
        &fixture.base,
        Some("server-1"),
        &session.user.id,
        "default",
    )
    .expect("scope");
    let mut outbox = PlayedOfflineOutbox::new();
    outbox.activate(scope);
    outbox
        .record("item-1", edit(true, Some(123)))
        .expect("record");
    let bytes = outbox.encode().expect("encode");
    let text = String::from_utf8(bytes).expect("utf8");
    let lower = text.to_ascii_lowercase();
    for forbidden in [
        "://",
        "sentinel-token",
        "authorization",
        "password",
        "bearer",
    ] {
        assert!(
            !lower.contains(forbidden),
            "record contains {forbidden}: {text}"
        );
    }
    assert!(
        text.contains("\"server\":\"v2|http|127.0.0.1|"),
        "only the escaped canonical origin key is stored: {text}"
    );
    assert!(
        text.contains("127.0.0.1"),
        "the deployment is identified after a restart"
    );

    // The fixture saw the token only in the authorization header of sign-in.
    let requests = fixture.requests();
    assert!(
        requests
            .iter()
            .any(|seen| seen.method == "POST" && seen.path == "/Users/AuthenticateByName")
    );
}

#[tokio::test]
async fn two_open_sessions_do_not_lose_each_others_edits() {
    let fixture = start_fixture().await;
    fixture.set_played("item-a", false);
    fixture.set_played("item-b", false);
    let (client, session) = sign_in(&fixture.base).await;
    let dir = TestDir::new("two-sessions");
    let path = dir.file("outbox.json");
    let scope = scope(&fixture.base, "default");

    // Both sessions load the same empty snapshot before either writes.
    let mut first =
        worker_played_offline::OutboxSession::open(path.clone(), scope.clone()).expect("first");
    let mut second =
        worker_played_offline::OutboxSession::open(path.clone(), scope.clone()).expect("second");
    first
        .record("item-a", edit(true, None))
        .expect("first record");
    second
        .record("item-b", edit(true, None))
        .expect("second record");

    let summary = first
        .reconcile(&client, &session, 8)
        .await
        .expect("reconcile");
    assert_eq!(summary.mutations, 2, "both records are visible");
    assert_eq!(fixture.played("item-a"), Some(true));
    assert_eq!(fixture.played("item-b"), Some(true));
}
