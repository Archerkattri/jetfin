//! Embedded pure-Rust torrent streaming bridge for the API worker.
//!
//! Lazily starts [`kattri_torrent_stream::TorrentStreamServer`] on the first
//! `Stream` click so Jetfin startup time and idle memory stay untouched.
//! Each playback relay owns its upstream until it is dropped.

use std::fmt;
use std::sync::Arc;

use kattri_torrent_stream::{ActiveTorrentStream, TorrentStreamServer};
use tokio::sync::OnceCell;
use zeroize::Zeroizing;

static ENGINE: OnceCell<Arc<TorrentStreamServer>> = OnceCell::const_new();

/// Redacted request to stream a single torrent release inside Jetfin.
#[derive(Clone)]
pub(crate) struct TorrentStreamTarget {
    pub(crate) title: String,
    pub(crate) magnet_or_hash: Zeroizing<String>,
    pub(crate) file_idx: Option<u32>,
}

impl fmt::Debug for TorrentStreamTarget {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("TorrentStreamTarget")
            .field("title", &self.title)
            .field("magnet_or_hash", &"[REDACTED]")
            .field("file_idx", &self.file_idx)
            .finish()
    }
}

/// Start streaming a torrent release using Jetfin's embedded pure-Rust engine.
///
/// Returns the upstream owner ready for `jellyfin-playback-relay` -> `libmpv`.
pub(crate) async fn start_embedded_stream(
    target: &TorrentStreamTarget,
) -> Result<ActiveTorrentStream, String> {
    let _ = kattri_torrent_stream::normalize_magnet(&target.magnet_or_hash)
        .map_err(|err| err.to_string())?;

    let engine = ENGINE
        .get_or_try_init(|| async {
            TorrentStreamServer::start(TorrentStreamServer::default_cache_dir())
                .await
                .map(Arc::new)
        })
        .await
        .map_err(|err| err.to_string())?;

    engine
        .open_stream(&target.magnet_or_hash, target.file_idx)
        .await
        .map_err(|err| err.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    const VALID_HEX: &str = "0123456789abcdef0123456789abcdef01234567";

    #[test]
    fn target_debug_redacts_magnet() {
        let target = TorrentStreamTarget {
            title: "Example Movie".to_owned(),
            magnet_or_hash: Zeroizing::new(format!("magnet:?xt=urn:btih:{VALID_HEX}&tr=secret")),
            file_idx: Some(0),
        };
        let debug = format!("{target:?}");
        assert!(debug.contains("[REDACTED]"));
        assert!(!debug.contains(VALID_HEX));
        assert!(!debug.contains("secret"));
    }
}
