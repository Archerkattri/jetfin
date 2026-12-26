//! Embedded pure-Rust sequential BitTorrent HTTP Range streaming engine.
//!
//! Powered by `librqbit` (Apache-2.0) and an in-process `axum` HTTP server bound
//! strictly to `127.0.0.1:<ephemeral-port>` with a per-session random path
//! capability token.
//!
//! Features:
//! - Zero external helpers or daemons required.
//! - Requires an explicit file index when several playable videos exist.
//! - Restricts downloads to that single video file (`only_files`).
//! - Dynamic piece re-prioritization on HTTP `Range` seek via `librqbit`'s
//!   `FileStream`.
//! - Redacted `Debug` output so magnets, infoHashes, and local capability URLs
//!   never leak into logs.

use std::fmt;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use axum::Router;
use axum::body::Body;
use axum::extract::{Path as AxumPath, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use futures_util::stream;
use librqbit::api::TorrentIdOrHash;
use librqbit::{
    AddTorrent, AddTorrentOptions, AddTorrentResponse, ManagedTorrent, Session, SessionOptions,
};
use thiserror::Error;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncSeekExt};
use tokio::net::TcpListener;
use tokio::sync::oneshot;
use zeroize::Zeroizing;

const MAX_MAGNET_BYTES: usize = 2048;
const STREAM_CHUNK_BYTES: usize = 64 * 1024;
const METADATA_TIMEOUT: Duration = Duration::from_secs(45);

const VIDEO_EXTENSIONS: &[&str] = &["mkv", "mp4", "m4v", "avi", "mov", "webm", "ts", "m2ts"];

/// Typed failures returned by [`TorrentStreamServer`].
///
/// No variant carries a raw magnet URI, infoHash, tracker URL, or capability token.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Error)]
pub enum TorrentStreamError {
    #[error("torrent release has no valid magnet URI or infoHash")]
    InvalidTorrent,
    #[error("could not generate a stream capability")]
    RandomUnavailable,
    #[error("could not create temporary torrent cache directory")]
    CacheDir,
    #[error("could not initialize embedded torrent engine")]
    EngineInit,
    #[error("could not add torrent to embedded engine")]
    AddTorrent,
    #[error("timed out waiting for torrent metadata from peers")]
    MetadataTimeout,
    #[error("no playable video file found in this torrent")]
    NoVideoFile,
    #[error("multiple video files found in this torrent; select a specific file index")]
    FileSelectionRequired,
    #[error("selected torrent file index is invalid or not a playable video file")]
    InvalidFileIndex,
    #[error("could not bind local loopback streaming port")]
    BindFailed,
    #[error("could not open torrent file stream")]
    StreamOpen,
    #[error("invalid HTTP byte range")]
    InvalidByteRange,
}

/// Active loopback stream session. Dropping it stops the local HTTP server and
/// deletes the torrent from the embedded session (cleaning up temp cache files).
pub struct ActiveTorrentStream {
    local_url: Zeroizing<String>,
    file_name: String,
    file_size: u64,
    shutdown: oneshot::Sender<()>,
    cleanup: tokio::task::JoinHandle<()>,
}

impl fmt::Debug for ActiveTorrentStream {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ActiveTorrentStream")
            .field("local_url", &"[REDACTED]")
            .field("file_name", &"[REDACTED]")
            .field("file_size", &self.file_size)
            .finish()
    }
}

impl ActiveTorrentStream {
    /// Loopback HTTP Range URL ready for `libmpv` (via `jellyfin-playback-relay`).
    pub fn local_url(&self) -> &str {
        self.local_url.as_str()
    }

    /// Selected video file name inside the torrent.
    pub fn file_name(&self) -> &str {
        &self.file_name
    }

    /// Selected video file size in bytes.
    pub fn file_size(&self) -> u64 {
        self.file_size
    }

    /// Stop the stream server and remove the torrent + temporary files.
    pub async fn stop(self) {
        drop(self.shutdown);
        let _ = self.cleanup.await;
    }
}

/// Dropping the sender on any exit path schedules cleanup on the engine runtime,
/// even when the playback handle was released on a different thread.
fn cleanup_on_drop<F: Future<Output = ()> + Send + 'static>(
    cleanup: F,
) -> (oneshot::Sender<()>, tokio::task::JoinHandle<()>) {
    let (tx, rx) = oneshot::channel();
    let task = tokio::spawn(async move {
        let _ = rx.await;
        cleanup.await;
    });
    (tx, task)
}

/// Embedded pure-Rust BitTorrent streaming server.
pub struct TorrentStreamServer {
    session: Arc<Session>,
    _cache_dir: PathBuf,
}

impl fmt::Debug for TorrentStreamServer {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("TorrentStreamServer")
            .finish_non_exhaustive()
    }
}

#[derive(Clone)]
struct StreamRouteState {
    token: Arc<str>,
    torrent: Arc<ManagedTorrent>,
    file_id: usize,
    file_len: u64,
    content_type: &'static str,
}

impl TorrentStreamServer {
    /// Start an embedded `librqbit` session storing temporary stream buffers in `cache_dir`.
    pub async fn start(cache_dir: PathBuf) -> Result<Self, TorrentStreamError> {
        tokio::fs::create_dir_all(&cache_dir)
            .await
            .map_err(|_| TorrentStreamError::CacheDir)?;
        let options = SessionOptions {
            fastresume: false,
            persistence: None,
            ..SessionOptions::default()
        };
        let session = Session::new_with_opts(cache_dir.clone(), options)
            .await
            .map_err(|_| TorrentStreamError::EngineInit)?;
        Ok(Self {
            session,
            _cache_dir: cache_dir,
        })
    }

    /// Default temporary cache directory under the OS temp folder.
    pub fn default_cache_dir() -> PathBuf {
        std::env::temp_dir().join("jetfin-torrent-stream")
    }

    /// Add a magnet URI or infoHash, select the requested or sole video, and serve it
    /// over `127.0.0.1:<ephemeral-port>` with full HTTP Range seeking.
    pub async fn open_stream(
        &self,
        magnet_or_hash: &str,
        preferred_file_idx: Option<u32>,
    ) -> Result<ActiveTorrentStream, TorrentStreamError> {
        let magnet = normalize_magnet(magnet_or_hash)?;
        let opts = AddTorrentOptions {
            sub_folder: Some(generate_token()?),
            ..AddTorrentOptions::default()
        };
        let response = tokio::time::timeout(
            METADATA_TIMEOUT,
            self.session
                .add_torrent(AddTorrent::from_url(magnet), Some(opts)),
        )
        .await
        .map_err(|_| TorrentStreamError::MetadataTimeout)?
        .map_err(|_| TorrentStreamError::AddTorrent)?;

        let handle = match response {
            AddTorrentResponse::Added(_, handle) => handle,
            // Another playback owns this torrent. Never delete its files.
            AddTorrentResponse::AlreadyManaged(_, _) | AddTorrentResponse::ListOnly(_) => {
                return Err(TorrentStreamError::AddTorrent);
            }
        };
        let torrent_id = handle.id();
        let session = Arc::clone(&self.session);
        let (shutdown_tx, shutdown_rx) = oneshot::channel::<()>();
        let (shutdown, cleanup) = cleanup_on_drop(async move {
            drop(shutdown_tx);
            let _ = session.delete(TorrentIdOrHash::Id(torrent_id), true).await;
        });

        tokio::time::timeout(METADATA_TIMEOUT, handle.wait_until_initialized())
            .await
            .map_err(|_| TorrentStreamError::MetadataTimeout)?
            .map_err(|_| TorrentStreamError::AddTorrent)?;

        let (file_id, file_name, file_size) = select_video_file(&handle, preferred_file_idx)?;
        self.session
            .update_only_files(&handle, &std::collections::HashSet::from([file_id]))
            .await
            .map_err(|_| TorrentStreamError::StreamOpen)?;

        let token = generate_token()?;
        let content_type = video_content_type(&file_name);
        let state = StreamRouteState {
            token: Arc::from(token.as_str()),
            torrent: handle,
            file_id,
            file_len: file_size,
            content_type,
        };

        let app = Router::new()
            .route("/stream/{token}", get(serve_stream_range))
            .with_state(state);

        let listener = TcpListener::bind(SocketAddr::from(([127, 0, 0, 1], 0)))
            .await
            .map_err(|_| TorrentStreamError::BindFailed)?;
        let addr = listener
            .local_addr()
            .map_err(|_| TorrentStreamError::BindFailed)?;

        tokio::spawn(async move {
            let _ = axum::serve(listener, app)
                .with_graceful_shutdown(async move {
                    let _ = shutdown_rx.await;
                })
                .await;
        });

        let local_url = Zeroizing::new(format!("http://127.0.0.1:{}/stream/{token}", addr.port()));
        Ok(ActiveTorrentStream {
            local_url,
            file_name,
            file_size,
            shutdown,
            cleanup,
        })
    }
}

/// Candidate video file inside a multi-file torrent.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TorrentVideoFile {
    pub index: usize,
    pub name: String,
    pub size: u64,
}

fn is_video_file_name(name: &str) -> bool {
    Path::new(name)
        .extension()
        .and_then(|e| e.to_str())
        .is_some_and(|ext| {
            VIDEO_EXTENSIONS
                .iter()
                .any(|known| ext.eq_ignore_ascii_case(known))
        })
}

fn select_video_file(
    handle: &Arc<ManagedTorrent>,
    preferred_file_idx: Option<u32>,
) -> Result<(usize, String, u64), TorrentStreamError> {
    let metadata = handle
        .metadata
        .load_full()
        .ok_or(TorrentStreamError::NoVideoFile)?;
    let files: Vec<TorrentVideoFile> = metadata
        .file_infos
        .iter()
        .enumerate()
        .map(|(index, info)| {
            let name = info
                .relative_filename
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_else(|| format!("video-{index}"));
            TorrentVideoFile {
                index,
                name,
                size: info.len,
            }
        })
        .collect();
    choose_video_file(&files, preferred_file_idx).map(|file| (file.index, file.name, file.size))
}

/// Choose a playable video file explicitly and fail closed on ambiguous multi-file torrents.
///
/// - When `preferred_file_idx` is supplied, that index must exist and refer to a video file;
///   it never silently falls back to a different file.
/// - When `preferred_file_idx` is `None` and the torrent has multiple video files, this
///   returns [`TorrentStreamError::FileSelectionRequired`] so episode packs cannot silently
///   play the wrong episode.
pub fn choose_video_file(
    files: &[TorrentVideoFile],
    preferred_file_idx: Option<u32>,
) -> Result<TorrentVideoFile, TorrentStreamError> {
    if let Some(idx) = preferred_file_idx {
        let idx = idx as usize;
        let file = files.get(idx).ok_or(TorrentStreamError::InvalidFileIndex)?;
        if !is_video_file_name(&file.name) {
            return Err(TorrentStreamError::InvalidFileIndex);
        }
        return Ok(file.clone());
    }
    let videos: Vec<&TorrentVideoFile> = files
        .iter()
        .filter(|file| is_video_file_name(&file.name))
        .collect();
    match videos.as_slice() {
        [] => Err(TorrentStreamError::NoVideoFile),
        [only] => Ok((*only).clone()),
        _ => Err(TorrentStreamError::FileSelectionRequired),
    }
}

async fn serve_stream_range(
    State(state): State<StreamRouteState>,
    AxumPath(token): AxumPath<String>,
    headers: HeaderMap,
) -> Response {
    if token != state.token.as_ref() {
        return StatusCode::NOT_FOUND.into_response();
    }
    let total = state.file_len;
    let range_hdr = headers.get(header::RANGE).and_then(|v| v.to_str().ok());
    let (start, end, is_partial) = match parse_byte_range(range_hdr, total) {
        Ok(Some((s, e))) => (s, e, true),
        Ok(None) => (0, total.saturating_sub(1), false),
        Err(_) => {
            return (
                StatusCode::RANGE_NOT_SATISFIABLE,
                [(header::CONTENT_RANGE, format!("bytes */{total}"))],
            )
                .into_response();
        }
    };
    let content_len = if total == 0 {
        0
    } else {
        end.saturating_sub(start).saturating_add(1)
    };

    let mut file_stream = match Arc::clone(&state.torrent).stream(state.file_id).await {
        Ok(stream) => stream,
        Err(_) => return StatusCode::SERVICE_UNAVAILABLE.into_response(),
    };
    if start > 0
        && file_stream
            .seek(std::io::SeekFrom::Start(start))
            .await
            .is_err()
    {
        return StatusCode::INTERNAL_SERVER_ERROR.into_response();
    }

    let reader = file_stream.take(content_len);
    let body_stream = reader_to_stream(reader);
    let mut response_headers = HeaderMap::new();
    response_headers.insert(header::ACCEPT_RANGES, HeaderValue::from_static("bytes"));
    response_headers.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static(state.content_type),
    );
    if let Ok(len_val) = HeaderValue::from_str(&content_len.to_string()) {
        response_headers.insert(header::CONTENT_LENGTH, len_val);
    }
    if is_partial {
        if let Ok(cr) = HeaderValue::from_str(&format!("bytes {start}-{end}/{total}")) {
            response_headers.insert(header::CONTENT_RANGE, cr);
        }
        (
            StatusCode::PARTIAL_CONTENT,
            response_headers,
            Body::from_stream(body_stream),
        )
            .into_response()
    } else {
        (
            StatusCode::OK,
            response_headers,
            Body::from_stream(body_stream),
        )
            .into_response()
    }
}

fn reader_to_stream<R: AsyncRead + Unpin + Send + 'static>(
    reader: R,
) -> impl futures_util::Stream<Item = Result<Vec<u8>, std::io::Error>> + Send {
    stream::unfold(reader, |mut r| async move {
        let mut buf = vec![0u8; STREAM_CHUNK_BYTES];
        match r.read(&mut buf).await {
            Ok(0) => None,
            Ok(n) => {
                buf.truncate(n);
                Some((Ok(buf), r))
            }
            Err(err) => Some((Err(err), r)),
        }
    })
}

/// Parse an HTTP `Range: bytes=start-end` header against `total_len`.
pub fn parse_byte_range(
    header_val: Option<&str>,
    total_len: u64,
) -> Result<Option<(u64, u64)>, TorrentStreamError> {
    let Some(raw) = header_val else {
        return Ok(None);
    };
    let spec = raw
        .trim()
        .strip_prefix("bytes=")
        .ok_or(TorrentStreamError::InvalidByteRange)?;
    let (start_str, end_str) = spec
        .split_once('-')
        .ok_or(TorrentStreamError::InvalidByteRange)?;
    if total_len == 0
        || !start_str
            .bytes()
            .chain(end_str.bytes())
            .all(|b| b.is_ascii_digit())
    {
        return Err(TorrentStreamError::InvalidByteRange);
    }
    if start_str.is_empty() {
        let suffix: u64 = end_str
            .parse()
            .map_err(|_| TorrentStreamError::InvalidByteRange)?;
        if suffix == 0 {
            return Err(TorrentStreamError::InvalidByteRange);
        }
        let start = total_len.saturating_sub(suffix);
        return Ok(Some((start, total_len - 1)));
    }
    let start: u64 = start_str
        .parse()
        .map_err(|_| TorrentStreamError::InvalidByteRange)?;
    if start >= total_len {
        return Err(TorrentStreamError::InvalidByteRange);
    }
    let end = if end_str.is_empty() {
        total_len - 1
    } else {
        end_str
            .parse::<u64>()
            .map_err(|_| TorrentStreamError::InvalidByteRange)?
            .min(total_len - 1)
    };
    if end < start {
        return Err(TorrentStreamError::InvalidByteRange);
    }
    Ok(Some((start, end)))
}

/// Validate a 40-char hex or 32-char base32 BitTorrent v1 infoHash.
pub fn is_valid_info_hash(raw: &str) -> bool {
    let hash = raw.trim();
    (hash.len() == 40 && hash.bytes().all(|b| b.is_ascii_hexdigit()))
        || (hash.len() == 32
            && hash
                .bytes()
                .all(|b| b.is_ascii_uppercase() || (b'2'..=b'7').contains(&b)))
}

/// Return a validated `magnet:?` URI from either a magnet URI or raw infoHash.
pub fn normalize_magnet(raw: &str) -> Result<String, TorrentStreamError> {
    let trimmed = raw.trim();
    if trimmed.starts_with("magnet:?")
        && trimmed.len() <= MAX_MAGNET_BYTES
        && !trimmed.chars().any(char::is_control)
    {
        // librqbit expands "so" ranges eagerly. Selection belongs to the player.
        let url = url::Url::parse(trimmed).map_err(|_| TorrentStreamError::InvalidTorrent)?;
        if url.query_pairs().any(|(key, _)| key == "so")
            || !matches!(librqbit::Magnet::parse(trimmed), Ok(m) if m.as_id20().is_some())
        {
            return Err(TorrentStreamError::InvalidTorrent);
        }
        return Ok(trimmed.to_owned());
    }
    if is_valid_info_hash(trimmed) {
        return Ok(format!("magnet:?xt=urn:btih:{}", trimmed));
    }
    Err(TorrentStreamError::InvalidTorrent)
}

fn video_content_type(file_name: &str) -> &'static str {
    let ext = Path::new(file_name)
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    match ext.as_str() {
        "mp4" | "m4v" => "video/mp4",
        "mkv" => "video/x-matroska",
        "webm" => "video/webm",
        "mov" => "video/quicktime",
        "avi" => "video/x-msvideo",
        "ts" | "m2ts" => "video/mp2t",
        _ => "application/octet-stream",
    }
}

fn generate_token() -> Result<String, TorrentStreamError> {
    let mut bytes = [0; 16];
    getrandom::fill(&mut bytes).map_err(|_| TorrentStreamError::RandomUnavailable)?;
    Ok(format!("{:032x}", u128::from_be_bytes(bytes)))
}

#[cfg(test)]
mod tests {
    use super::*;

    const VALID_HEX: &str = "0123456789abcdef0123456789abcdef01234567";
    const VALID_B32: &str = "ABCDEFGHIJKLMNOPQRSTUVWXYZ234567";

    #[test]
    fn validates_hashes_and_magnets() {
        assert!(is_valid_info_hash(VALID_HEX));
        assert!(is_valid_info_hash(VALID_B32));
        assert!(!is_valid_info_hash("bad"));
        assert!(!is_valid_info_hash("../etc/passwd"));
        assert_eq!(
            normalize_magnet(VALID_HEX).expect("valid"),
            format!("magnet:?xt=urn:btih:{VALID_HEX}")
        );
        assert!(normalize_magnet("http://example.com/file.torrent").is_err());
    }

    #[test]
    fn parses_http_byte_ranges() {
        assert_eq!(parse_byte_range(None, 100), Ok(None));
        assert_eq!(parse_byte_range(Some("bytes=0-9"), 100), Ok(Some((0, 9))));
        assert_eq!(parse_byte_range(Some("bytes=50-"), 100), Ok(Some((50, 99))));
        assert_eq!(parse_byte_range(Some("bytes=-10"), 100), Ok(Some((90, 99))));
        assert_eq!(
            parse_byte_range(Some("bytes=90-500"), 100),
            Ok(Some((90, 99)))
        );
        assert!(parse_byte_range(Some("bytes=100-110"), 100).is_err());
        assert!(parse_byte_range(Some("bytes=50-10"), 100).is_err());
    }

    #[test]
    fn content_types_match_common_containers() {
        assert_eq!(video_content_type("movie.mkv"), "video/x-matroska");
        assert_eq!(video_content_type("movie.mp4"), "video/mp4");
        assert_eq!(video_content_type("clip.webm"), "video/webm");
        assert_eq!(
            video_content_type("unknown.bin"),
            "application/octet-stream"
        );
    }

    #[test]
    fn tokens_are_32_hex_chars_and_unique() {
        let a = generate_token().unwrap();
        let b = generate_token().unwrap();
        assert_eq!(a.len(), 32);
        assert_ne!(a, b);
        assert!(a.bytes().all(|c| c.is_ascii_hexdigit()));
    }

    #[test]
    fn choose_video_file_refuses_ambiguous_multi_file_and_invalid_index() {
        let single = vec![
            TorrentVideoFile {
                index: 0,
                name: "readme.txt".to_owned(),
                size: 128,
            },
            TorrentVideoFile {
                index: 1,
                name: "Movie.2025.mkv".to_owned(),
                size: 1000,
            },
        ];
        assert_eq!(
            choose_video_file(&single, None)
                .expect("single video selected")
                .index,
            1
        );
        assert_eq!(
            choose_video_file(&single, Some(0)),
            Err(TorrentStreamError::InvalidFileIndex)
        );
        assert_eq!(
            choose_video_file(&single, Some(9)),
            Err(TorrentStreamError::InvalidFileIndex)
        );

        let pack = vec![
            TorrentVideoFile {
                index: 0,
                name: "Show.S01E01.mkv".to_owned(),
                size: 500,
            },
            TorrentVideoFile {
                index: 1,
                name: "Show.S01E02.mkv".to_owned(),
                size: 600,
            },
        ];
        assert_eq!(
            choose_video_file(&pack, None),
            Err(TorrentStreamError::FileSelectionRequired)
        );
        assert_eq!(
            choose_video_file(&pack, Some(0))
                .expect("explicit episode 1")
                .name,
            "Show.S01E01.mkv"
        );
    }
}

#[cfg(test)]
mod properties {
    use super::*;

    #[test]
    fn accepted_ranges_equal_the_intersection_with_the_file() {
        for n in 0..=32u64 {
            for a in 0..=35 {
                for b in 0..=35 {
                    let header = format!("bytes={a}-{b}");
                    let actual = parse_byte_range(Some(&header), n).ok().flatten();
                    let expected = (a < n && a <= b).then(|| (a, b.min(n - 1)));
                    assert_eq!(actual, expected);
                }
            }
        }
        for spec in ["+1-2", "1-+2", "-+2", "1- 2", "1-2,4-5"] {
            assert!(parse_byte_range(Some(&format!("bytes={spec}")), 10).is_err());
        }
    }

    #[test]
    fn normalized_hashes_round_trip_and_selection_is_bounded() {
        for hash in ["ABCDEFGHIJKLMNOPQRSTUVWXYZ234567", "AB".repeat(20).as_str()] {
            let uri = normalize_magnet(hash).unwrap();
            assert_eq!(normalize_magnet(&uri).unwrap(), uri);
            for key in ["so", "%73o", "s%6f"] {
                assert!(normalize_magnet(&format!("{uri}&{key}=0-99")).is_err());
            }
        }
        assert!(normalize_magnet("magnet:?dn=missing").is_err());
    }

    #[test]
    fn cancelling_one_owner_never_stops_another() {
        tokio::runtime::Builder::new_current_thread()
            .build()
            .unwrap()
            .block_on(async {
                for first in [true, false] {
                    let (a, done_a) = cleanup_on_drop(async {});
                    let (b, done_b) = cleanup_on_drop(async {});
                    let (old, done, current, remaining) = if first {
                        (a, done_a, b, done_b)
                    } else {
                        (b, done_b, a, done_a)
                    };
                    drop(old);
                    done.await.unwrap();
                    assert!(!remaining.is_finished());
                    drop(current);
                    remaining.await.unwrap();
                }
            });
    }
}
