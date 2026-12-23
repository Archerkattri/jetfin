//! Linux media controls published through MPRIS.
//!
//! The adapter serves `org.mpris.MediaPlayer2` and
//! `org.mpris.MediaPlayer2.Player` on the session bus. zbus handles the D-Bus
//! traffic on its own executor; this module keeps the shared state bounded and
//! forwards player commands into [`IncomingMediaEvents`], which wakes the UI
//! thread.

use std::collections::HashMap;
use std::sync::mpsc::{self, RecvTimeoutError, SyncSender};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use async_channel::{Receiver, Sender};
use zbus::connection::Builder;
use zbus::object_server::SignalEmitter;
use zbus::zvariant::{ObjectPath, OwnedValue, Value};
use zbus::{Connection, fdo, interface};

use super::{
    IncomingMediaEvents, MediaControlEvent, MediaControls, MediaControlsWaker, MediaMetadata,
    MediaPlaybackState, MediaTransportButton,
};
use crate::PlatformError;

/// Well-known MPRIS name. A second instance falls back to `.instance<pid>`.
pub const MPRIS_BUS_NAME: &str = "org.mpris.MediaPlayer2.jetfin";

/// The single MPRIS object path.
pub const MPRIS_OBJECT_PATH: &str = "/org/mpris/MediaPlayer2";

/// Track id published when there is no current item.
const NO_TRACK: &str = "/org/mpris/MediaPlayer2/TrackList/NoTrack";

/// How long construction waits for the session bus before falling back.
const STARTUP_TIMEOUT: Duration = Duration::from_secs(10);

/// Overlay state mirrored by MPRIS properties.
#[derive(Debug)]
struct PublishedState {
    metadata: Option<MediaMetadata>,
    playback: MediaPlaybackState,
    position: Option<Duration>,
    track_id: String,
    next_track: u64,
}

impl PublishedState {
    fn new() -> Self {
        Self {
            metadata: None,
            playback: MediaPlaybackState::Stopped,
            position: None,
            track_id: NO_TRACK.to_owned(),
            next_track: 1,
        }
    }

    fn update_metadata(&mut self, metadata: Option<MediaMetadata>) {
        if self.metadata != metadata {
            if metadata.is_some() {
                self.track_id = format!("/org/jetfin/MediaPlayer2/Track/{}", self.next_track);
                self.next_track = self.next_track.saturating_add(1);
            } else {
                self.track_id = NO_TRACK.to_owned();
            }
        }
        self.metadata = metadata;
    }

    fn update_playback(&mut self, state: MediaPlaybackState, position: Option<Duration>) {
        self.playback = state;
        // A stopped item has no progress to show; for play and pause the caller
        // owns the position, so `None` clears a stale one.
        self.position = match state {
            MediaPlaybackState::Stopped => None,
            MediaPlaybackState::Playing | MediaPlaybackState::Paused => position,
        };
    }

    fn clear(&mut self) {
        self.metadata = None;
        self.playback = MediaPlaybackState::Stopped;
        self.position = None;
        self.track_id = NO_TRACK.to_owned();
    }
}

/// State shared by the MPRIS interface and the host-facing adapter.
#[derive(Debug)]
struct Shared {
    state: Mutex<PublishedState>,
}

impl Shared {
    fn new() -> Self {
        Self {
            state: Mutex::new(PublishedState::new()),
        }
    }

    fn lock(&self) -> MutexGuard<'_, PublishedState> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn update_metadata(&self, metadata: Option<MediaMetadata>) {
        self.lock().update_metadata(metadata);
    }

    fn update_playback(&self, state: MediaPlaybackState, position: Option<Duration>) {
        self.lock().update_playback(state, position);
    }

    fn clear(&self) {
        self.lock().clear();
    }

    fn track_id(&self) -> String {
        self.lock().track_id.clone()
    }

    fn position_micros(&self) -> i64 {
        self.lock().position.map(duration_micros).unwrap_or(0)
    }

    fn duration_micros(&self) -> Option<i64> {
        self.lock()
            .metadata
            .as_ref()
            .and_then(MediaMetadata::duration)
            .map(duration_micros)
    }

    fn metadata_map(&self) -> HashMap<String, OwnedValue> {
        let state = self.lock();
        let Some(metadata) = state.metadata.as_ref() else {
            return HashMap::new();
        };

        let mut map = HashMap::new();
        if let Ok(track_id) = ObjectPath::try_from(state.track_id.clone()) {
            map.insert("mpris:trackid".to_owned(), OwnedValue::from(track_id));
        }
        if let Some(value) = text_value(metadata.title()) {
            map.insert("xesam:title".to_owned(), value);
        }
        if let Some(subtitle) = metadata.subtitle()
            && let Some(value) = text_list_value(subtitle)
        {
            map.insert("xesam:artist".to_owned(), value);
        }
        if let Some(album) = metadata.album()
            && let Some(value) = text_value(album)
        {
            map.insert("xesam:album".to_owned(), value);
        }
        if let Some(duration) = metadata.duration() {
            map.insert(
                "mpris:length".to_owned(),
                OwnedValue::from(duration_micros(duration)),
            );
        }
        map
    }
}

fn duration_micros(duration: Duration) -> i64 {
    i64::try_from(duration.as_micros()).unwrap_or(i64::MAX)
}

fn micros_duration(micros: i64) -> Duration {
    Duration::from_micros(u64::try_from(micros).unwrap_or(0))
}

fn text_value(text: &str) -> Option<OwnedValue> {
    OwnedValue::try_from(Value::from(text.to_owned())).ok()
}

fn text_list_value(text: &str) -> Option<OwnedValue> {
    OwnedValue::try_from(Value::from(vec![text.to_owned()])).ok()
}

/// MPRIS `org.mpris.MediaPlayer2.Player` interface.
#[derive(Debug)]
struct Player {
    shared: Arc<Shared>,
    events: Arc<IncomingMediaEvents>,
}

impl Player {
    fn push_button(&self, button: MediaTransportButton) {
        if let Some(event) = button.event() {
            self.events.push(event);
        }
    }
}

#[interface(name = "org.mpris.MediaPlayer2.Player")]
impl Player {
    fn next(&self) {
        self.push_button(MediaTransportButton::Next);
    }

    fn previous(&self) {
        self.push_button(MediaTransportButton::Previous);
    }

    fn pause(&self) {
        self.push_button(MediaTransportButton::Pause);
    }

    fn play_pause(&self) {
        self.events.push(MediaControlEvent::TogglePlayPause);
    }

    fn stop(&self) {
        self.push_button(MediaTransportButton::Stop);
    }

    fn play(&self) {
        self.push_button(MediaTransportButton::Play);
    }

    async fn seek(
        &self,
        offset: i64,
        #[zbus(signal_emitter)] emitter: SignalEmitter<'_>,
    ) -> fdo::Result<()> {
        let target = self.shared.position_micros().saturating_add(offset).max(0);
        let target = self
            .shared
            .duration_micros()
            .map_or(target, |duration| target.min(duration));
        self.events
            .push(MediaControlEvent::SeekTo(micros_duration(target)));
        emitter.seeked(target).await.map_err(fdo::Error::ZBus)
    }

    async fn set_position(
        &self,
        track_id: ObjectPath<'_>,
        position: i64,
        #[zbus(signal_emitter)] emitter: SignalEmitter<'_>,
    ) -> fdo::Result<()> {
        let current = self.shared.track_id();
        if track_id.as_str() != current.as_str() {
            return Ok(());
        }
        let position = position.max(0);
        let position = self
            .shared
            .duration_micros()
            .map_or(position, |duration| position.min(duration));
        self.events
            .push(MediaControlEvent::SeekTo(micros_duration(position)));
        emitter.seeked(position).await.map_err(fdo::Error::ZBus)
    }

    fn open_uri(&self, _uri: &str) -> fdo::Result<()> {
        Err(fdo::Error::NotSupported(
            "OpenUri is not supported".to_owned(),
        ))
    }

    #[zbus(property)]
    fn playback_status(&self) -> String {
        match self.shared.lock().playback {
            MediaPlaybackState::Playing => "Playing",
            MediaPlaybackState::Paused => "Paused",
            MediaPlaybackState::Stopped => "Stopped",
        }
        .to_owned()
    }

    #[zbus(property)]
    fn metadata(&self) -> HashMap<String, OwnedValue> {
        self.shared.metadata_map()
    }

    #[zbus(property)]
    fn position(&self) -> i64 {
        self.shared.position_micros()
    }

    #[zbus(property)]
    fn can_go_next(&self) -> bool {
        true
    }

    #[zbus(property)]
    fn can_go_previous(&self) -> bool {
        true
    }

    #[zbus(property)]
    fn can_play(&self) -> bool {
        true
    }

    #[zbus(property)]
    fn can_pause(&self) -> bool {
        true
    }

    #[zbus(property)]
    fn can_seek(&self) -> bool {
        true
    }

    #[zbus(property)]
    fn can_control(&self) -> bool {
        true
    }

    #[zbus(property)]
    fn minimum_rate(&self) -> f64 {
        1.0
    }

    #[zbus(property)]
    fn maximum_rate(&self) -> f64 {
        1.0
    }

    #[zbus(property)]
    fn rate(&self) -> f64 {
        1.0
    }

    #[zbus(property)]
    fn set_rate(&self, _rate: f64) {}

    #[zbus(property)]
    fn loop_status(&self) -> String {
        "None".to_owned()
    }

    #[zbus(property)]
    fn set_loop_status(&self, _status: String) {}

    #[zbus(property)]
    fn shuffle(&self) -> bool {
        false
    }

    #[zbus(property)]
    fn set_shuffle(&self, _shuffle: bool) {}

    #[zbus(property)]
    fn volume(&self) -> f64 {
        1.0
    }

    #[zbus(property)]
    fn set_volume(&self, _volume: f64) {}

    #[zbus(signal)]
    async fn seeked(emitter: &SignalEmitter<'_>, position: i64) -> zbus::Result<()>;
}

/// MPRIS `org.mpris.MediaPlayer2` root interface.
#[derive(Debug)]
struct MediaPlayer2;

#[interface(name = "org.mpris.MediaPlayer2")]
impl MediaPlayer2 {
    fn raise(&self) {}

    fn quit(&self) {}

    #[zbus(property)]
    fn identity(&self) -> String {
        "Jellyfin Kattri".to_owned()
    }

    #[zbus(property)]
    fn desktop_entry(&self) -> String {
        "jellyfin-kattri".to_owned()
    }

    #[zbus(property)]
    fn supported_uri_schemes(&self) -> Vec<String> {
        Vec::new()
    }

    #[zbus(property)]
    fn supported_mime_types(&self) -> Vec<String> {
        Vec::new()
    }

    #[zbus(property)]
    fn can_quit(&self) -> bool {
        false
    }

    #[zbus(property)]
    fn can_raise(&self) -> bool {
        false
    }

    #[zbus(property)]
    fn has_track_list(&self) -> bool {
        false
    }

    #[zbus(property)]
    fn fullscreen(&self) -> bool {
        false
    }

    #[zbus(property)]
    fn set_fullscreen(&self, _fullscreen: bool) {}

    #[zbus(property)]
    fn can_set_fullscreen(&self) -> bool {
        false
    }
}

/// Linux media controls backed by MPRIS.
///
/// Construction starts one worker thread that owns the D-Bus connection.
/// Updates and polls only touch bounded in-memory state, so they never wait on
/// D-Bus. Dropping the adapter closes the worker and releases the bus name.
pub(super) struct LinuxMprisControls {
    shared: Arc<Shared>,
    events: Arc<IncomingMediaEvents>,
    dirty: Sender<()>,
    worker: Option<JoinHandle<()>>,
}

impl std::fmt::Debug for LinuxMprisControls {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("LinuxMprisControls")
            .field("connected", &self.worker.is_some())
            .finish_non_exhaustive()
    }
}

impl LinuxMprisControls {
    /// Connect to the session bus and serve MPRIS.
    ///
    /// Returns an error when no session bus is reachable or the name cannot be
    /// acquired. Callers that only need best-effort integration should fall
    /// back to [`super::NoopMediaControls`].
    pub(super) fn new(wake_ui: MediaControlsWaker) -> Result<Self, PlatformError> {
        Self::with_bus_name(MPRIS_BUS_NAME, wake_ui)
    }

    /// Same as [`Self::new`] with an explicit well-known name.
    pub(super) fn with_bus_name(
        bus_name: &str,
        wake_ui: MediaControlsWaker,
    ) -> Result<Self, PlatformError> {
        let shared = Arc::new(Shared::new());
        let events = Arc::new(IncomingMediaEvents::with_waker(wake_ui));
        let (dirty, dirty_rx) = async_channel::bounded::<()>(1);
        let (ready_tx, ready_rx) = mpsc::sync_channel(1);

        let worker_shared = Arc::clone(&shared);
        let worker_events = Arc::clone(&events);
        let worker_name = bus_name.to_owned();
        let worker = thread::Builder::new()
            .name("kattri-mpris".to_owned())
            .spawn(move || {
                run_worker(
                    worker_shared,
                    worker_events,
                    dirty_rx,
                    ready_tx,
                    worker_name,
                )
            })
            .map_err(|error| {
                PlatformError::Failed(format!("could not start MPRIS worker: {error}"))
            })?;

        match ready_rx.recv_timeout(STARTUP_TIMEOUT) {
            Ok(Ok(())) => Ok(Self {
                shared,
                events,
                dirty,
                worker: Some(worker),
            }),
            Ok(Err(message)) => {
                let _ = worker.join();
                Err(PlatformError::Failed(message))
            }
            Err(RecvTimeoutError::Timeout) => {
                dirty.close();
                Err(PlatformError::Failed("MPRIS startup timed out".to_owned()))
            }
            Err(RecvTimeoutError::Disconnected) => {
                let _ = worker.join();
                Err(PlatformError::Failed(
                    "MPRIS worker stopped during startup".to_owned(),
                ))
            }
        }
    }

    fn notify(&self) {
        // Capacity one with drop-on-full coalesces bursts into one update.
        let _ = self.dirty.try_send(());
    }
}

impl Drop for LinuxMprisControls {
    fn drop(&mut self) {
        self.dirty.close();
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

impl MediaControls for LinuxMprisControls {
    fn update_metadata(&mut self, metadata: Option<MediaMetadata>) -> Result<(), PlatformError> {
        self.shared.update_metadata(metadata);
        self.notify();
        Ok(())
    }

    fn update_playback(
        &mut self,
        state: MediaPlaybackState,
        position: Option<Duration>,
    ) -> Result<(), PlatformError> {
        self.shared.update_playback(state, position);
        self.notify();
        Ok(())
    }

    fn clear(&mut self) -> Result<(), PlatformError> {
        self.shared.clear();
        self.notify();
        Ok(())
    }

    fn poll_event(&mut self) -> Result<Option<MediaControlEvent>, PlatformError> {
        Ok(self.events.pop())
    }
}

fn run_worker(
    shared: Arc<Shared>,
    events: Arc<IncomingMediaEvents>,
    dirty: Receiver<()>,
    ready: SyncSender<Result<(), String>>,
    bus_name: String,
) {
    async_io::block_on(async move {
        let connection = match connect(&bus_name, shared, events).await {
            Ok(connection) => connection,
            Err(error) => {
                let _ = ready.try_send(Err(format!("MPRIS unavailable: {error}")));
                return;
            }
        };
        let _ = ready.try_send(Ok(()));

        while dirty.recv().await.is_ok() {
            while dirty.try_recv().is_ok() {}
            let _ = publish_changes(&connection).await;
        }
    });
}

async fn connect(
    bus_name: &str,
    shared: Arc<Shared>,
    events: Arc<IncomingMediaEvents>,
) -> zbus::Result<Connection> {
    match build_connection(
        bus_name.to_owned(),
        Arc::clone(&shared),
        Arc::clone(&events),
    )
    .await
    {
        Ok(connection) => Ok(connection),
        Err(first_error) => {
            let fallback = format!("{bus_name}.instance{}", std::process::id());
            build_connection(fallback, shared, events)
                .await
                .map_err(|_| first_error)
        }
    }
}

async fn build_connection(
    bus_name: String,
    shared: Arc<Shared>,
    events: Arc<IncomingMediaEvents>,
) -> zbus::Result<Connection> {
    Builder::session()?
        .name(bus_name)?
        .serve_at(MPRIS_OBJECT_PATH, MediaPlayer2)?
        .serve_at(MPRIS_OBJECT_PATH, Player { shared, events })?
        .build()
        .await
}

async fn publish_changes(connection: &Connection) -> zbus::Result<()> {
    let iface_ref = connection
        .object_server()
        .interface::<_, Player>(MPRIS_OBJECT_PATH)
        .await?;
    let iface = iface_ref.get().await;
    iface.metadata_changed(iface_ref.signal_emitter()).await?;
    iface
        .playback_status_changed(iface_ref.signal_emitter())
        .await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn metadata_map_reports_the_current_track() {
        let shared = Shared::new();
        shared.update_metadata(Some(
            MediaMetadata::new("Episode 1")
                .with_subtitle("S01E01")
                .with_album("Season 1")
                .with_duration(Duration::from_secs(1320)),
        ));

        let map = shared.metadata_map();
        assert!(map.contains_key("mpris:trackid"));
        assert!(map.contains_key("xesam:title"));
        assert!(map.contains_key("xesam:artist"));
        assert!(map.contains_key("xesam:album"));
        assert!(map.contains_key("mpris:length"));
        assert_eq!(shared.track_id(), "/org/jetfin/MediaPlayer2/Track/1");
    }

    #[test]
    fn clearing_metadata_resets_the_track_id() {
        let shared = Shared::new();
        shared.update_metadata(Some(MediaMetadata::new("Episode 1")));
        shared.clear();

        assert_eq!(shared.track_id(), NO_TRACK);
        assert!(shared.metadata_map().is_empty());
    }

    #[test]
    fn microsecond_conversion_saturates() {
        assert_eq!(duration_micros(Duration::from_millis(1)), 1_000);
        assert_eq!(micros_duration(-1), Duration::ZERO);
        assert_eq!(duration_micros(Duration::MAX), i64::MAX);
    }
}
