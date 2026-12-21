//! Download manager against a loopback mock: start, pause, resume and list, the job-list file
//! contents, and recovery from a corrupt job list. No real server and no network beyond
//! 127.0.0.1.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use jellyfin_api::{ClientConfig, JellyfinClient, SessionAuthorization};
use kattri_client_core::downloads::DownloadState;
use kattri_downloads::driver::SYNC_CHUNK_BYTES;
use kattri_downloads::manager::{
    DownloadManager, DownloadOwner, JOB_LIST_FILE, JobView, ManagerError, PlaybackRefusal,
};
use kattri_downloads::verify::Verification;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

const TOKEN: &str = "SENTINEL-TOKEN-7f3a";
const SERVER_ID: &str = "server-1";
const USER_ID: &str = "user-1";
const ITEM: &str = "item-1";
const BODY_LEN: usize = 1024 * 1024;
/// The mock stops sending here on the first request, after one flush has happened.
const STALL_AFTER: usize = 300 * 1024;

fn body() -> Vec<u8> {
    (0..BODY_LEN).map(|index| (index % 251) as u8).collect()
}

fn owner() -> DownloadOwner {
    DownloadOwner::new(SERVER_ID, USER_ID).expect("valid owner")
}

fn owner_for(server_id: &str, user_id: &str) -> DownloadOwner {
    DownloadOwner::new(server_id, user_id).expect("valid owner")
}

fn sha256_hex(bytes: &[u8]) -> String {
    use sha2::{Digest, Sha256};
    Sha256::digest(bytes)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

#[derive(Clone, Debug)]
struct Seen {
    range: Option<String>,
    authorization: Option<String>,
}

struct Server {
    base: String,
    seen: Arc<Mutex<Vec<Seen>>>,
}

/// Serves sign-in and the original-file route. The first download request streams part of the
/// body and then stalls. A request with `Range` gets the rest as a 206.
async fn start_server() -> Server {
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let base = format!("http://{}", listener.local_addr().expect("addr"));
    let seen: Arc<Mutex<Vec<Seen>>> = Arc::new(Mutex::new(Vec::new()));
    let log = Arc::clone(&seen);
    tokio::spawn(async move {
        loop {
            let Ok((socket, _)) = listener.accept().await else {
                break;
            };
            tokio::spawn(serve(socket, Arc::clone(&log)));
        }
    });
    Server { base, seen }
}

async fn serve(mut socket: TcpStream, log: Arc<Mutex<Vec<Seen>>>) {
    let Some(head) = read_request_head(&mut socket).await else {
        return;
    };
    let path = head
        .lines()
        .next()
        .and_then(|line| line.split_whitespace().nth(1))
        .unwrap_or("")
        .to_owned();
    if path == "/Users/AuthenticateByName" {
        let body = format!(
            r#"{{"AccessToken":"{TOKEN}","User":{{"Id":"user-1","Name":"tester"}},"ServerId":"{SERVER_ID}"}}"#
        );
        let reply = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        );
        let _ = socket.write_all(reply.as_bytes()).await;
        let _ = socket.shutdown().await;
        return;
    }
    if path == format!("/Items/{ITEM}/Download") {
        let range = header_value(&head, "range");
        log.lock().expect("log").push(Seen {
            range: range.clone(),
            authorization: header_value(&head, "authorization"),
        });
        let data = body();
        match range.as_deref().and_then(range_start) {
            // A range at the end of a complete file: nothing is left to send.
            Some(start) if start >= BODY_LEN => {
                let reply = format!(
                    "HTTP/1.1 416 Range Not Satisfiable\r\nContent-Length: 0\r\nETag: \"v1\"\r\nContent-Range: bytes */{BODY_LEN}\r\nConnection: close\r\n\r\n"
                );
                let _ = socket.write_all(reply.as_bytes()).await;
            }
            Some(start) => {
                let reply = format!(
                    "HTTP/1.1 206 Partial Content\r\nContent-Length: {}\r\nETag: \"v1\"\r\nContent-Range: bytes {start}-{}/{BODY_LEN}\r\nConnection: close\r\n\r\n",
                    BODY_LEN - start,
                    BODY_LEN - 1
                );
                if socket.write_all(reply.as_bytes()).await.is_ok() {
                    let _ = socket.write_all(&data[start..]).await;
                }
            }
            None => {
                let reply = format!(
                    "HTTP/1.1 200 OK\r\nContent-Length: {BODY_LEN}\r\nETag: \"v1\"\r\nConnection: close\r\n\r\n"
                );
                if socket.write_all(reply.as_bytes()).await.is_ok() {
                    let _ = socket.write_all(&data[..STALL_AFTER]).await;
                    tokio::time::sleep(Duration::from_secs(60)).await;
                }
            }
        }
        let _ = socket.shutdown().await;
        return;
    }
    let _ = socket
        .write_all(b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
        .await;
}

/// Reads up to the end of the header block and any declared body, so the client does not see
/// a reset before it reads the reply.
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

/// The first byte of a `bytes=N-` range header.
fn range_start(value: &str) -> Option<usize> {
    value
        .strip_prefix("bytes=")?
        .strip_suffix('-')?
        .parse()
        .ok()
}

async fn authorization_for(base: &str) -> SessionAuthorization {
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
    client.session_authorization(&session)
}

/// Polls the manager until `condition` holds, or fails the test after 15 seconds.
async fn wait_for<F>(manager: &DownloadManager, what: &str, condition: F) -> Vec<JobView>
where
    F: Fn(&[JobView]) -> bool,
{
    tokio::time::timeout(Duration::from_secs(15), async {
        loop {
            let jobs = manager.list();
            if condition(&jobs) {
                return jobs;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap_or_else(|_| panic!("timed out waiting for {what}"))
}

/// Waits until the temp folder holds a file with at least `minimum` bytes, so a durable
/// flush has happened before the test acts.
async fn wait_for_flushed_bytes(tmp_dir: &Path, minimum: u64) {
    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            let flushed = fs::read_dir(tmp_dir)
                .ok()
                .into_iter()
                .flatten()
                .filter_map(Result::ok)
                .filter_map(|entry| entry.metadata().ok())
                .any(|metadata| metadata.len() >= minimum);
            if flushed {
                return;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .expect("download flushed the requested bytes");
}

fn flush_bytes() -> u64 {
    u64::try_from(SYNC_CHUNK_BYTES).expect("flush size fits in u64")
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn start_pause_resume_and_list_commit_the_whole_body() {
    let server = start_server().await;
    let authorization = authorization_for(&server.base).await;
    let dir = tempfile::tempdir().expect("tempdir");
    let downloads = dir.path().join("downloads");
    let manager = DownloadManager::open(&downloads).expect("open manager");
    assert!(manager.list().is_empty());
    assert!(manager.recovered_list().is_none());

    manager
        .start(&owner(), &server.base, ITEM, &authorization)
        .expect("start");
    let started = manager.list();
    assert_eq!(started.len(), 1);
    assert_eq!(started[0].item_id, ITEM);
    assert!(started[0].running, "transfer owns the job after start");

    assert!(matches!(
        manager.start(&owner(), &server.base, ITEM, &authorization),
        Err(ManagerError::AlreadyTracked)
    ));

    wait_for_flushed_bytes(&downloads.join("tmp"), flush_bytes()).await;
    wait_for(
        &manager,
        "durable progress while the transfer still owns the job",
        |jobs| jobs[0].running && jobs[0].durable_offset >= flush_bytes(),
    )
    .await;
    manager.pause(ITEM).expect("pause a running job");
    let paused = wait_for(&manager, "pause to stop the transfer", |jobs| {
        !jobs[0].running
    })
    .await;
    assert_eq!(paused[0].state, DownloadState::Paused);
    let offset = paused[0].durable_offset;
    assert!(
        offset >= flush_bytes() && offset <= STALL_AFTER as u64,
        "paused at a flushed offset, got {offset}"
    );

    manager
        .pause(ITEM)
        .expect("pausing an idle paused job is a no-op");
    assert!(matches!(
        manager.resume(
            &owner_for("server-2", USER_ID),
            &server.base,
            ITEM,
            &authorization
        ),
        Err(ManagerError::ServerMismatch)
    ));

    manager
        .resume(&owner(), &server.base, ITEM, &authorization)
        .expect("resume");
    let committed = wait_for(&manager, "commit after resume", |jobs| {
        !jobs[0].running && jobs[0].state == DownloadState::Committed
    })
    .await;
    assert_eq!(committed[0].durable_offset, BODY_LEN as u64);

    let seen = server.seen.lock().expect("log").clone();
    assert_eq!(seen.len(), 2, "one request per transfer");
    assert_eq!(seen[0].range, None, "first request is a full GET");
    assert_eq!(
        seen[1].range.as_deref(),
        Some(format!("bytes={offset}-").as_str()),
        "resume starts at the flushed offset"
    );
    assert!(
        seen.iter().all(|request| request
            .authorization
            .as_deref()
            .is_some_and(|value| value.contains(TOKEN))),
        "the session authorization travels in the header"
    );

    let temp_files: Vec<PathBuf> = fs::read_dir(downloads.join("tmp"))
        .expect("temp folder")
        .filter_map(|entry| entry.ok().map(|entry| entry.path()))
        .collect();
    assert_eq!(temp_files.len(), 1, "one temp file for the item");
    let committed_bytes = fs::read(&temp_files[0]).expect("temp bytes");
    assert!(
        committed_bytes == body(),
        "committed bytes match the server body"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn job_list_file_holds_no_token_no_url_and_reloads_as_paused() {
    let server = start_server().await;
    let authorization = authorization_for(&server.base).await;
    let dir = tempfile::tempdir().expect("tempdir");
    let downloads = dir.path().join("downloads");
    let manager = DownloadManager::open(&downloads).expect("open manager");
    manager
        .start(&owner(), &server.base, ITEM, &authorization)
        .expect("start");
    wait_for_flushed_bytes(&downloads.join("tmp"), flush_bytes()).await;
    manager.pause(ITEM).expect("pause");
    let paused = wait_for(&manager, "pause", |jobs| !jobs[0].running).await;
    drop(manager);

    let list = fs::read_to_string(downloads.join(JOB_LIST_FILE)).expect("job list written");
    assert!(list.contains(ITEM), "item ID is saved");
    assert!(list.contains(SERVER_ID), "server ID is saved");
    for forbidden in [
        TOKEN,
        "Token",
        "Authorization",
        "api_key",
        "http",
        "127.0.0.1",
    ] {
        assert!(
            !list.contains(forbidden),
            "job list must not contain the forbidden text {forbidden:?}"
        );
    }

    let reopened = DownloadManager::open(&downloads).expect("reopen manager");
    let reloaded = reopened.list();
    assert_eq!(reloaded.len(), 1);
    assert_eq!(reloaded[0].state, DownloadState::Paused);
    assert!(!reloaded[0].running);
    assert_eq!(reloaded[0].durable_offset, paused[0].durable_offset);
    assert_eq!(
        reopened.committed_artifact(ITEM).expect("artifact lookup"),
        None
    );

    reopened
        .resume(&owner(), &server.base, ITEM, &authorization)
        .expect("resume after reopening the manager");
    let completed = wait_for(&reopened, "commit after manager restart", |jobs| {
        !jobs[0].running && jobs[0].state == DownloadState::Committed
    })
    .await;
    assert_eq!(completed[0].verification, Some(Verification::Unverified));
    let requests = server.seen.lock().expect("log").clone();
    assert_eq!(requests.len(), 2, "restart resumes with one range request");
    assert_eq!(
        requests[1].range.as_deref(),
        Some(format!("bytes={}-", paused[0].durable_offset).as_str()),
        "restart resumes from the last durable offset"
    );

    let artifact = reopened
        .committed_artifact(ITEM)
        .expect("artifact lookup")
        .expect("committed artifact");
    assert_eq!(artifact.verification, Verification::Unverified);
    assert_eq!(
        artifact
            .content_digest
            .as_ref()
            .map(|digest| digest.value()),
        Some(sha256_hex(&body()).as_str()),
        "a commit in this process reports the local digest"
    );
    assert_eq!(fs::read(&artifact.path).expect("artifact bytes"), body());

    drop(reopened);
    let completed_reopened = DownloadManager::open(&downloads).expect("reopen completed manager");
    let reloaded_completed = completed_reopened.list();
    assert_eq!(reloaded_completed[0].state, DownloadState::Committed);
    assert_eq!(
        reloaded_completed[0].verification,
        Some(Verification::Unverified)
    );
    let artifact_after_restart = completed_reopened
        .committed_artifact(ITEM)
        .expect("artifact lookup after restart")
        .expect("committed artifact after restart");
    assert_eq!(
        artifact_after_restart.verification,
        Verification::Unverified
    );
    assert_eq!(
        artifact_after_restart
            .content_digest
            .as_ref()
            .map(|digest| digest.value()),
        Some(sha256_hex(&body()).as_str()),
        "the job list is the durable carrier, so the digest survives a restart"
    );
    assert_eq!(
        fs::read(artifact_after_restart.path).expect("reloaded artifact bytes"),
        body()
    );
}

#[test]
fn corrupt_job_list_is_moved_aside_and_the_manager_starts_empty() {
    let dir = tempfile::tempdir().expect("tempdir");
    let downloads = dir.path().join("downloads");
    fs::create_dir_all(&downloads).expect("downloads folder");
    let list_path = downloads.join(JOB_LIST_FILE);
    fs::write(&list_path, b"{ not json").expect("write corrupt list");

    let manager = DownloadManager::open(&downloads).expect("open with a corrupt list");
    assert!(manager.list().is_empty(), "manager starts empty");
    let first_moved = downloads.join(format!("{JOB_LIST_FILE}.corrupt"));
    assert_eq!(manager.recovered_list(), Some(first_moved.as_path()));
    assert_eq!(
        fs::read(&first_moved).expect("moved copy"),
        b"{ not json",
        "the corrupt bytes are kept"
    );
    assert!(!list_path.exists(), "the original name is free");
    drop(manager);

    fs::write(&list_path, br#"{"schemaVersion":99,"jobs":[]}"#).expect("write future list");
    let manager = DownloadManager::open(&downloads).expect("open with a future-version list");
    assert!(manager.list().is_empty());
    let second_moved = downloads.join(format!("{JOB_LIST_FILE}.corrupt.1"));
    assert_eq!(manager.recovered_list(), Some(second_moved.as_path()));
    assert_eq!(
        fs::read(&first_moved).expect("first copy"),
        b"{ not json",
        "an earlier moved-aside copy is not overwritten"
    );
}

/// Seeds a downloads folder as a crash after the body finished would leave it: a complete
/// temp file and a `Verifying` job-list record with a matching total and strong ETag.
fn seed_verifying_folder(downloads: &Path, temp_name: &str) -> Vec<u8> {
    fs::create_dir_all(downloads.join("tmp")).expect("temp dir");
    let data = body();
    fs::write(downloads.join("tmp").join(temp_name), &data).expect("complete temp file");
    let list = format!(
        r#"{{"schemaVersion":1,"jobs":[{{"itemId":"{ITEM}","serverId":"{SERVER_ID}","userId":"{USER_ID}","record":{{"version":1,"state":"verifying","etag":"\"v1\"","last_modified":null,"expected_total_length":{BODY_LEN},"durable_offset":{BODY_LEN},"temp_name":"{temp_name}"}}}}]}}"#
    );
    fs::write(downloads.join(JOB_LIST_FILE), list).expect("verifying job list");
    data
}

/// A restored `Verifying` job is offered by the manager, re-negotiated at the full offset,
/// re-verified after a trusted 416 and committed without downloading the body again.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn restored_verifying_job_resumes_through_the_manager_and_commits() {
    let server = start_server().await;
    let authorization = authorization_for(&server.base).await;
    let dir = tempfile::tempdir().expect("tempdir");
    let downloads = dir.path().join("downloads");
    let data = seed_verifying_folder(&downloads, "0123456789abcdef.part");

    let manager = DownloadManager::open(&downloads).expect("open manager");
    let restored = manager.list();
    assert_eq!(restored.len(), 1);
    assert_eq!(restored[0].state, DownloadState::Verifying);
    assert_eq!(restored[0].user_id.as_deref(), Some(USER_ID));
    assert!(!restored[0].running);

    assert!(matches!(
        manager.resume(
            &owner_for(SERVER_ID, "user-2"),
            &server.base,
            ITEM,
            &authorization
        ),
        Err(ManagerError::UserMismatch)
    ));
    assert!(server.seen.lock().expect("log").is_empty());

    manager
        .resume(&owner(), &server.base, ITEM, &authorization)
        .expect("resume a verifying job");
    let committed = wait_for(&manager, "commit after re-verification", |jobs| {
        !jobs[0].running && jobs[0].state == DownloadState::Committed
    })
    .await;
    assert_eq!(committed[0].durable_offset, BODY_LEN as u64);
    assert_eq!(committed[0].verification, Some(Verification::Unverified));

    let seen = server.seen.lock().expect("log").clone();
    assert_eq!(seen.len(), 1, "no body request for a complete file");
    assert_eq!(
        seen[0].range.as_deref(),
        Some(format!("bytes={BODY_LEN}-").as_str())
    );

    let artifact = manager
        .committed_artifact(ITEM)
        .expect("artifact lookup")
        .expect("committed artifact");
    assert_eq!(artifact.verification, Verification::Unverified);
    assert_eq!(
        artifact
            .content_digest
            .as_ref()
            .map(|digest| digest.value()),
        Some(sha256_hex(&data).as_str()),
        "re-verifying a restored file still produces the local digest"
    );
    assert_eq!(fs::read(&artifact.path).expect("artifact bytes"), data);

    // The commit is saved in the job list, so a fresh manager sees it too.
    drop(manager);
    let reopened = DownloadManager::open(&downloads).expect("reopen manager");
    assert_eq!(reopened.list()[0].state, DownloadState::Committed);
    assert_eq!(reopened.list()[0].user_id.as_deref(), Some(USER_ID));
}

/// Seeds a downloads folder as a completed job would leave it. No server exists for these
/// tests: every path below reads the profile folder only.
fn seed_committed_folder(
    downloads: &Path,
    file_bytes: &[u8],
    record_state: &str,
    offset: usize,
    total: usize,
    verification: Option<&str>,
    user_id: Option<&str>,
) {
    fs::create_dir_all(downloads.join("tmp")).expect("temp dir");
    let temp_name = "0123456789abcdef.part";
    fs::write(downloads.join("tmp").join(temp_name), file_bytes).expect("temp bytes");
    let verification = verification
        .map(|value| format!(r#","verification":"{value}""#))
        .unwrap_or_default();
    let user = user_id
        .map(|value| format!(r#","userId":"{value}""#))
        .unwrap_or_default();
    let list = format!(
        r#"{{"schemaVersion":1,"jobs":[{{"itemId":"{ITEM}","serverId":"{SERVER_ID}"{user},"record":{{"version":1,"state":"{record_state}","etag":null,"last_modified":null,"expected_total_length":{total},"durable_offset":{offset},"temp_name":"{temp_name}"}}{verification}}}]}}"#
    );
    fs::write(downloads.join(JOB_LIST_FILE), list).expect("job list");
}

#[test]
fn committed_download_is_playable_offline_without_a_server() {
    let dir = tempfile::tempdir().expect("tempdir");
    let downloads = dir.path().join("downloads");
    let bytes = b"offline playback bytes";
    seed_committed_folder(
        &downloads,
        bytes,
        "committed",
        bytes.len(),
        bytes.len(),
        Some("verified"),
        Some(USER_ID),
    );

    let manager = DownloadManager::open(&downloads).expect("open manager offline");
    let playable = manager
        .playable_download(ITEM, &owner())
        .expect("playable offline");
    assert_eq!(playable.item_id, ITEM);
    assert_eq!(playable.length, bytes.len() as u64);
    assert_eq!(playable.verification, Verification::Verified);
    assert_eq!(fs::read(&playable.path).expect("artifact bytes"), bytes);
}

#[test]
fn incomplete_download_is_refused_offline_with_a_reason() {
    let dir = tempfile::tempdir().expect("tempdir");
    let downloads = dir.path().join("downloads");
    seed_committed_folder(&downloads, b"half", "paused", 4, 8, None, Some(USER_ID));

    let manager = DownloadManager::open(&downloads).expect("open manager offline");
    assert_eq!(
        manager.playable_download(ITEM, &owner()),
        Err(PlaybackRefusal::Incomplete {
            state: DownloadState::Paused
        })
    );
}

#[test]
fn damaged_committed_file_is_refused_offline() {
    let dir = tempfile::tempdir().expect("tempdir");
    let downloads = dir.path().join("downloads");
    seed_committed_folder(
        &downloads,
        b"short",
        "committed",
        8,
        8,
        Some("verified"),
        Some(USER_ID),
    );

    let manager = DownloadManager::open(&downloads).expect("open manager offline");
    assert_eq!(
        manager.playable_download(ITEM, &owner()),
        Err(PlaybackRefusal::CorruptFile)
    );
}

#[test]
fn committed_download_is_refused_for_another_server_or_user_across_a_restart() {
    let dir = tempfile::tempdir().expect("tempdir");
    let downloads = dir.path().join("downloads");
    let bytes = b"owned playback bytes";
    seed_committed_folder(
        &downloads,
        bytes,
        "committed",
        bytes.len(),
        bytes.len(),
        Some("verified"),
        Some(USER_ID),
    );

    {
        let manager = DownloadManager::open(&downloads).expect("open manager offline");
        let playable = manager
            .playable_download(ITEM, &owner())
            .expect("own bytes");
        assert_eq!(playable.server_id, SERVER_ID);
        assert_eq!(playable.user_id, USER_ID);
        assert_eq!(fs::read(&playable.path).expect("bytes"), bytes);
        assert_eq!(
            manager.playable_download(ITEM, &owner_for("server-2", USER_ID)),
            Err(PlaybackRefusal::ServerMismatch),
            "the same item ID on another server is not these bytes"
        );
        assert_eq!(
            manager.playable_download(ITEM, &owner_for(SERVER_ID, "user-2")),
            Err(PlaybackRefusal::UserMismatch),
            "another user on the same server is not these bytes"
        );
    }

    let reopened = DownloadManager::open(&downloads).expect("reopen manager offline");
    assert_eq!(reopened.list()[0].server_id, SERVER_ID);
    assert_eq!(reopened.list()[0].user_id.as_deref(), Some(USER_ID));
    assert!(reopened.playable_download(ITEM, &owner()).is_ok());
    assert_eq!(
        reopened.playable_download(ITEM, &owner_for(SERVER_ID, "user-2")),
        Err(PlaybackRefusal::UserMismatch),
        "saved ownership survives the restart"
    );
}

#[test]
fn a_legacy_job_without_a_saved_user_is_refused_offline() {
    let dir = tempfile::tempdir().expect("tempdir");
    let downloads = dir.path().join("downloads");
    let bytes = b"legacy bytes";
    seed_committed_folder(
        &downloads,
        bytes,
        "committed",
        bytes.len(),
        bytes.len(),
        Some("verified"),
        None,
    );

    let manager = DownloadManager::open(&downloads).expect("open manager offline");
    assert_eq!(
        manager.playable_download(ITEM, &owner()),
        Err(PlaybackRefusal::OwnerUnknown),
        "a job saved without a user is never assigned to the caller"
    );
}
