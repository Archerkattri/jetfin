//! OS media controls: Windows SMTC, macOS Now Playing and Linux MPRIS.
//!
//! Following the layering rule in the crate docs, each OS backend is selected at
//! startup: [`media_controls_for_window`] binds the platform backend to the app
//! window, and [`default_media_controls`] is the inert fallback. Windows SMTC is
//! implemented in the `windows_smtc` module; macOS Now Playing and Linux MPRIS
//! plug into the same contract (implement [`MediaControls`], reuse
//! [`IncomingMediaEvents`] for OS callbacks, map native buttons through
//! [`MediaTransportButton`], and select the backend in
//! [`media_controls_for_window`]).
//!
//! Everything that crosses the OS boundary is bounded: metadata text is cut to
//! [`limits::MAX_TEXT_BYTES`], artwork is dropped above
//! [`limits::MAX_ARTWORK_BYTES`], and both the in-memory double and the queue that
//! OS callbacks feed hold at most [`limits::MAX_PENDING_EVENTS`] commands.

use std::collections::VecDeque;
use std::fmt;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use crate::PlatformError;

#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "macos")]
mod macos;
#[cfg(windows)]
mod windows_smtc;

/// Caps applied to data exchanged with the OS media overlay.
pub mod limits {
    /// Maximum UTF-8 bytes kept for each metadata text field.
    pub const MAX_TEXT_BYTES: usize = 512;
    /// Maximum artwork payload accepted for the OS overlay.
    pub const MAX_ARTWORK_BYTES: usize = 2 * 1024 * 1024;
    /// Maximum queued commands in [`super::MemoryMediaControls`] and
    /// [`super::IncomingMediaEvents`].
    pub const MAX_PENDING_EVENTS: usize = 64;
}

/// Playback state shown by the OS media overlay.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum MediaPlaybackState {
    /// Nothing is loaded in the overlay.
    #[default]
    Stopped,
    /// Playback is advancing.
    Playing,
    /// Playback is held at the current position.
    Paused,
}

/// Metadata shown by the OS media overlay, bounded at construction.
///
/// The fields are private so every instance passes the caps in [`limits`].
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct MediaMetadata {
    title: String,
    subtitle: Option<String>,
    album: Option<String>,
    duration: Option<Duration>,
    artwork: Option<Vec<u8>>,
}

impl MediaMetadata {
    /// Metadata for `title`. Text longer than the cap is cut on a char boundary.
    pub fn new(title: impl Into<String>) -> Self {
        Self {
            title: bounded_text(title),
            ..Self::default()
        }
    }

    /// Secondary line, for example `S01E02` or an artist name.
    pub fn with_subtitle(mut self, subtitle: impl Into<String>) -> Self {
        self.subtitle = Some(bounded_text(subtitle));
        self
    }

    /// Album or collection name.
    pub fn with_album(mut self, album: impl Into<String>) -> Self {
        self.album = Some(bounded_text(album));
        self
    }

    /// Total length, used by the OS progress bar.
    pub fn with_duration(mut self, duration: Duration) -> Self {
        self.duration = Some(duration);
        self
    }

    /// Attach artwork. Payloads above [`limits::MAX_ARTWORK_BYTES`] are dropped
    /// rather than truncated: a cut image cannot be decoded.
    pub fn with_artwork(mut self, artwork: impl Into<Vec<u8>>) -> Self {
        let artwork = artwork.into();
        self.artwork = (artwork.len() <= limits::MAX_ARTWORK_BYTES).then_some(artwork);
        self
    }

    pub fn title(&self) -> &str {
        &self.title
    }

    pub fn subtitle(&self) -> Option<&str> {
        self.subtitle.as_deref()
    }

    pub fn album(&self) -> Option<&str> {
        self.album.as_deref()
    }

    pub fn duration(&self) -> Option<Duration> {
        self.duration
    }

    pub fn artwork(&self) -> Option<&[u8]> {
        self.artwork.as_deref()
    }
}

/// Cut `text` to [`limits::MAX_TEXT_BYTES`] without splitting a UTF-8 sequence.
fn bounded_text(text: impl Into<String>) -> String {
    let text = text.into();
    if text.len() <= limits::MAX_TEXT_BYTES {
        return text;
    }
    let mut end = limits::MAX_TEXT_BYTES;
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    text[..end].to_owned()
}

/// A command from the OS media overlay or a hardware media key.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MediaControlEvent {
    Play,
    Pause,
    TogglePlayPause,
    Next,
    Previous,
    Stop,
    /// Scrub to an absolute position.
    SeekTo(Duration),
}

/// Transport buttons common to OS overlays and media keys.
///
/// Each backend maps its native button codes here, so the routing rules stay
/// shared between SMTC, MPRIS and macOS Now Playing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MediaTransportButton {
    Play,
    Pause,
    Stop,
    Next,
    Previous,
    FastForward,
    Rewind,
}

impl MediaTransportButton {
    /// Contract event for this button, if the contract can express it.
    ///
    /// Fast-forward and rewind have no relative-seek event yet, so they map to
    /// `None` rather than being misrouted as track changes.
    pub fn event(self) -> Option<MediaControlEvent> {
        match self {
            Self::Play => Some(MediaControlEvent::Play),
            Self::Pause => Some(MediaControlEvent::Pause),
            Self::Stop => Some(MediaControlEvent::Stop),
            Self::Next => Some(MediaControlEvent::Next),
            Self::Previous => Some(MediaControlEvent::Previous),
            Self::FastForward | Self::Rewind => None,
        }
    }
}

/// Publication of now-playing state and delivery of OS commands.
///
/// All methods are non-blocking from the caller's point of view. `poll_event`
/// returns one queued command at a time and `Ok(None)` when the queue is empty.
pub trait MediaControls {
    /// Publish metadata for the current item. `None` clears it.
    fn update_metadata(&mut self, metadata: Option<MediaMetadata>) -> Result<(), PlatformError>;

    /// Publish the playback state and, when known, the current position.
    fn update_playback(
        &mut self,
        state: MediaPlaybackState,
        position: Option<Duration>,
    ) -> Result<(), PlatformError>;

    /// Remove the item from the overlay and reset the published state.
    fn clear(&mut self) -> Result<(), PlatformError>;

    /// Next command from the OS, if any. Must not block.
    fn poll_event(&mut self) -> Result<Option<MediaControlEvent>, PlatformError>;
}

/// Default controls used until an OS backend is bound.
///
/// It is deliberately Windows-safe (and every-OS-safe): no OS API is called, so
/// it can never fail or block. SMTC, MPRIS and Now Playing backends replace it
/// without changing this contract.
#[derive(Debug, Default, Clone, Copy)]
pub struct NoopMediaControls;

impl MediaControls for NoopMediaControls {
    fn update_metadata(&mut self, _metadata: Option<MediaMetadata>) -> Result<(), PlatformError> {
        Ok(())
    }

    fn update_playback(
        &mut self,
        _state: MediaPlaybackState,
        _position: Option<Duration>,
    ) -> Result<(), PlatformError> {
        Ok(())
    }

    fn clear(&mut self) -> Result<(), PlatformError> {
        Ok(())
    }

    fn poll_event(&mut self) -> Result<Option<MediaControlEvent>, PlatformError> {
        Ok(None)
    }
}

/// Inert media controls used when no OS backend is bound.
pub fn default_media_controls() -> Box<dyn MediaControls> {
    Box::new(NoopMediaControls)
}

/// Native window handle for OS media integrations that bind to the app window.
///
/// The value is the platform handle: `HWND` on Windows, the `NSView` pointer on
/// macOS, and the X11 window id or Wayland surface pointer on Linux as the
/// backend defines. The caller must keep the window alive for as long as the
/// bound controls live.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MediaControlsWindow(isize);

impl MediaControlsWindow {
    /// Wrap a raw platform window handle.
    pub const fn from_raw(raw: isize) -> Self {
        Self(raw)
    }

    /// The raw handle this value was built from.
    pub const fn raw(self) -> isize {
        self.0
    }
}

/// Wakes the UI thread after an OS callback queues a command.
///
/// OS callbacks run on platform threads, so the wake closure must be thread-safe
/// and must not block; the UI thread reads the command from the queue.
pub type MediaControlsWaker = Arc<dyn Fn() + Send + Sync>;

/// Bind the platform media controls to the app window.
///
/// Windows binds the real SMTC overlay and transport buttons. Platforms whose
/// backend has not landed yet return [`NoopMediaControls`], so callers can use
/// the result unconditionally. `wake_ui` is invoked from the OS callback thread
/// after a command is queued; implementers for macOS/Linux should reuse
/// [`IncomingMediaEvents`] and add their backend here.
pub fn media_controls_for_window(
    window: MediaControlsWindow,
    wake_ui: impl Fn() + Send + Sync + 'static,
) -> Result<Box<dyn MediaControls>, PlatformError> {
    #[cfg(windows)]
    {
        Ok(Box::new(windows_smtc::WindowsSmtcControls::new(
            window.raw(),
            Arc::new(wake_ui),
        )?))
    }
    #[cfg(target_os = "linux")]
    {
        let _ = window;
        Ok(Box::new(linux::LinuxMprisControls::new(Arc::new(wake_ui))?))
    }
    #[cfg(target_os = "macos")]
    {
        let _ = window;
        Ok(Box::new(macos::MacNowPlayingControls::new(Arc::new(
            wake_ui,
        ))?))
    }
    #[cfg(not(any(windows, target_os = "linux", target_os = "macos")))]
    {
        let _ = (window, wake_ui);
        Ok(Box::new(NoopMediaControls))
    }
}

/// Bounded command queue shared by OS media backends.
///
/// OS callbacks call [`Self::push`] from their own threads; the UI thread calls
/// [`Self::pop`] from its update loop. The queue holds at most
/// [`limits::MAX_PENDING_EVENTS`] commands; when it is full the oldest command is
/// discarded so the newest user intent survives, and [`Self::dropped`] counts
/// the discards. A configured waker is called at most once per undrained burst,
/// so a flood of OS callbacks cannot flood the UI event loop with wake events.
pub struct IncomingMediaEvents {
    queue: Mutex<EventQueue>,
    capacity: usize,
    waker: Option<MediaControlsWaker>,
}

#[derive(Default)]
struct EventQueue {
    pending: VecDeque<MediaControlEvent>,
    dropped: usize,
    /// A wake was sent and the UI has not drained the queue since.
    wake_pending: bool,
}

impl Default for IncomingMediaEvents {
    fn default() -> Self {
        Self::new()
    }
}

impl IncomingMediaEvents {
    /// Queue with the default cap and no waker.
    pub fn new() -> Self {
        Self::with_capacity(limits::MAX_PENDING_EVENTS)
    }

    /// Queue with a smaller cap, clamped to [`limits::MAX_PENDING_EVENTS`].
    pub fn with_capacity(capacity: usize) -> Self {
        Self {
            queue: Mutex::new(EventQueue::default()),
            capacity: capacity.min(limits::MAX_PENDING_EVENTS),
            waker: None,
        }
    }

    /// Queue that wakes the UI thread after each queued command.
    pub fn with_waker(waker: MediaControlsWaker) -> Self {
        Self {
            waker: Some(waker),
            ..Self::new()
        }
    }

    /// Queue a command, dropping the oldest one when the queue is full.
    pub fn push(&self, event: MediaControlEvent) {
        let waker = {
            let mut queue = self.lock();
            if self.capacity == 0 {
                queue.dropped += 1;
                None
            } else {
                if queue.pending.len() >= self.capacity {
                    queue.pending.pop_front();
                    queue.dropped += 1;
                }
                queue.pending.push_back(event);
                // One wake per burst is enough: the UI drains until empty.
                if queue.wake_pending {
                    None
                } else {
                    queue.wake_pending = true;
                    self.waker.clone()
                }
            }
        };
        // Wake outside the lock: the waker may synchronously re-enter the queue.
        if let Some(waker) = waker {
            waker();
        }
    }

    /// Take the oldest queued command. Never blocks on the OS.
    pub fn pop(&self) -> Option<MediaControlEvent> {
        let mut queue = self.lock();
        let event = queue.pending.pop_front();
        if queue.pending.is_empty() {
            queue.wake_pending = false;
        }
        event
    }

    pub fn pending_len(&self) -> usize {
        self.lock().pending.len()
    }

    pub fn dropped(&self) -> usize {
        self.lock().dropped
    }

    fn lock(&self) -> MutexGuard<'_, EventQueue> {
        self.queue
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }
}

impl fmt::Debug for IncomingMediaEvents {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let queue = self.lock();
        f.debug_struct("IncomingMediaEvents")
            .field("capacity", &self.capacity)
            .field("pending", &queue.pending.len())
            .field("dropped", &queue.dropped)
            .field("wake_pending", &queue.wake_pending)
            .field("has_waker", &self.waker.is_some())
            .finish()
    }
}

/// In-memory controls double: records published state and queues OS commands.
///
/// The queue is bounded. When it is full, the oldest command is discarded so
/// the most recent user intent survives; [`Self::dropped_events`] counts the
/// discards.
#[derive(Debug)]
pub struct MemoryMediaControls {
    metadata: Option<MediaMetadata>,
    playback: MediaPlaybackState,
    position: Option<Duration>,
    events: IncomingMediaEvents,
}

impl Default for MemoryMediaControls {
    fn default() -> Self {
        Self::with_capacity(limits::MAX_PENDING_EVENTS)
    }
}

impl MemoryMediaControls {
    pub fn new() -> Self {
        Self::default()
    }

    /// Double with a smaller queue, for exercising the cap in tests.
    /// Values above [`limits::MAX_PENDING_EVENTS`] are clamped to keep it bounded.
    pub fn with_capacity(capacity: usize) -> Self {
        Self {
            metadata: None,
            playback: MediaPlaybackState::Stopped,
            position: None,
            events: IncomingMediaEvents::with_capacity(capacity),
        }
    }

    /// Simulate a command delivered by the OS.
    pub fn push_event(&mut self, event: MediaControlEvent) {
        self.events.push(event);
    }

    pub fn metadata(&self) -> Option<&MediaMetadata> {
        self.metadata.as_ref()
    }

    pub fn playback(&self) -> MediaPlaybackState {
        self.playback
    }

    pub fn position(&self) -> Option<Duration> {
        self.position
    }

    pub fn pending_len(&self) -> usize {
        self.events.pending_len()
    }

    pub fn dropped_events(&self) -> usize {
        self.events.dropped()
    }
}

impl MediaControls for MemoryMediaControls {
    fn update_metadata(&mut self, metadata: Option<MediaMetadata>) -> Result<(), PlatformError> {
        self.metadata = metadata;
        Ok(())
    }

    fn update_playback(
        &mut self,
        state: MediaPlaybackState,
        position: Option<Duration>,
    ) -> Result<(), PlatformError> {
        self.playback = state;
        // A stopped item has no progress to show. For play and pause the caller
        // owns the position, so `None` clears a stale one instead of keeping it.
        self.position = match state {
            MediaPlaybackState::Stopped => None,
            MediaPlaybackState::Playing | MediaPlaybackState::Paused => position,
        };
        Ok(())
    }

    fn clear(&mut self) -> Result<(), PlatformError> {
        self.metadata = None;
        self.playback = MediaPlaybackState::Stopped;
        self.position = None;
        // Pending commands are user input, not overlay state, so they survive.
        Ok(())
    }

    fn poll_event(&mut self) -> Result<Option<MediaControlEvent>, PlatformError> {
        Ok(self.events.pop())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn metadata_text_is_bounded_on_char_boundaries() {
        // Three-byte characters: the cap (512) is not a multiple of 3, so a byte
        // slice without the boundary walk would split the last character.
        let long = "\u{20ac}".repeat(limits::MAX_TEXT_BYTES);
        let metadata = MediaMetadata::new(long.clone())
            .with_subtitle(long.clone())
            .with_album(long);

        for text in [
            metadata.title(),
            metadata.subtitle().expect("subtitle"),
            metadata.album().expect("album"),
        ] {
            assert!(text.len() <= limits::MAX_TEXT_BYTES);
            assert!(text.is_char_boundary(text.len()));
            assert_eq!(
                text.len(),
                limits::MAX_TEXT_BYTES - limits::MAX_TEXT_BYTES % 3
            );
        }
    }

    #[test]
    fn short_metadata_is_kept_verbatim() {
        let metadata = MediaMetadata::new("Episode 1")
            .with_subtitle("S01E01")
            .with_album("Season 1")
            .with_duration(Duration::from_secs(1320));
        assert_eq!(metadata.title(), "Episode 1");
        assert_eq!(metadata.subtitle(), Some("S01E01"));
        assert_eq!(metadata.album(), Some("Season 1"));
        assert_eq!(metadata.duration(), Some(Duration::from_secs(1320)));
    }

    #[test]
    fn artwork_is_capped() {
        let at_cap = MediaMetadata::new("ok").with_artwork(vec![0u8; limits::MAX_ARTWORK_BYTES]);
        assert_eq!(
            at_cap.artwork().map(<[u8]>::len),
            Some(limits::MAX_ARTWORK_BYTES)
        );

        let over_cap =
            MediaMetadata::new("too big").with_artwork(vec![0u8; limits::MAX_ARTWORK_BYTES + 1]);
        assert_eq!(over_cap.artwork(), None);
    }

    #[test]
    fn playback_state_transitions_publish_and_clear_position() {
        let mut controls = MemoryMediaControls::new();
        assert_eq!(controls.playback(), MediaPlaybackState::Stopped);

        controls
            .update_playback(MediaPlaybackState::Playing, Some(Duration::from_secs(42)))
            .expect("playing");
        assert_eq!(controls.playback(), MediaPlaybackState::Playing);
        assert_eq!(controls.position(), Some(Duration::from_secs(42)));

        controls
            .update_playback(MediaPlaybackState::Paused, None)
            .expect("paused");
        assert_eq!(controls.playback(), MediaPlaybackState::Paused);
        assert_eq!(controls.position(), None);

        controls
            .update_playback(MediaPlaybackState::Playing, Some(Duration::from_secs(7)))
            .expect("resumed");
        controls
            .update_playback(MediaPlaybackState::Stopped, Some(Duration::from_secs(9)))
            .expect("stopped");
        assert_eq!(controls.playback(), MediaPlaybackState::Stopped);
        assert_eq!(controls.position(), None, "stop drops progress");
    }

    #[test]
    fn event_queue_is_capped_and_keeps_the_newest() {
        let mut controls = MemoryMediaControls::with_capacity(2);
        controls.push_event(MediaControlEvent::Play);
        controls.push_event(MediaControlEvent::Pause);
        controls.push_event(MediaControlEvent::Next);

        assert_eq!(controls.pending_len(), 2);
        assert_eq!(controls.dropped_events(), 1);
        assert_eq!(
            controls.poll_event().expect("first"),
            Some(MediaControlEvent::Pause)
        );
        assert_eq!(
            controls.poll_event().expect("second"),
            Some(MediaControlEvent::Next)
        );
        assert_eq!(controls.poll_event().expect("empty"), None);
    }

    #[test]
    fn zero_capacity_queue_drops_everything() {
        let mut controls = MemoryMediaControls::with_capacity(0);
        controls.push_event(MediaControlEvent::TogglePlayPause);
        assert_eq!(controls.pending_len(), 0);
        assert_eq!(controls.dropped_events(), 1);
        assert_eq!(controls.poll_event().expect("empty"), None);
    }

    #[test]
    fn stop_and_seek_events_round_trip() {
        let mut controls = MemoryMediaControls::new();
        controls.push_event(MediaControlEvent::Stop);
        controls.push_event(MediaControlEvent::SeekTo(Duration::from_millis(1500)));

        assert_eq!(
            controls.poll_event().expect("stop"),
            Some(MediaControlEvent::Stop)
        );
        assert_eq!(
            controls.poll_event().expect("seek"),
            Some(MediaControlEvent::SeekTo(Duration::from_millis(1500)))
        );
        assert_eq!(controls.poll_event().expect("empty"), None);
    }

    #[test]
    fn metadata_publication_and_clear() {
        let mut controls = MemoryMediaControls::new();
        let metadata = MediaMetadata::new("Episode 1").with_duration(Duration::from_secs(1320));
        controls
            .update_metadata(Some(metadata.clone()))
            .expect("publish");
        assert_eq!(controls.metadata(), Some(&metadata));

        controls.push_event(MediaControlEvent::TogglePlayPause);
        controls.clear().expect("clear");
        assert_eq!(controls.metadata(), None);
        assert_eq!(controls.playback(), MediaPlaybackState::Stopped);
        // Pending commands are user input and survive a clear.
        assert_eq!(
            controls.poll_event().expect("pending"),
            Some(MediaControlEvent::TogglePlayPause)
        );

        controls.update_metadata(None).expect("clear metadata");
        assert_eq!(controls.metadata(), None);
    }

    #[test]
    fn noop_controls_accept_updates_and_report_no_events() {
        let mut controls = NoopMediaControls;
        controls
            .update_metadata(Some(MediaMetadata::new("Episode 1")))
            .expect("metadata");
        controls
            .update_playback(MediaPlaybackState::Playing, Some(Duration::from_secs(1)))
            .expect("playback");
        assert_eq!(controls.poll_event().expect("poll"), None);
        controls.clear().expect("clear");
    }

    #[test]
    fn default_controls_are_the_noop_backend() {
        let mut controls = default_media_controls();
        controls
            .update_playback(MediaPlaybackState::Playing, None)
            .expect("playback");
        assert_eq!(controls.poll_event().expect("poll"), None);
    }

    #[test]
    fn incoming_events_are_bounded_and_keep_the_newest() {
        let events = IncomingMediaEvents::with_capacity(2);
        events.push(MediaControlEvent::Play);
        events.push(MediaControlEvent::Pause);
        events.push(MediaControlEvent::Next);

        assert_eq!(events.pending_len(), 2);
        assert_eq!(events.dropped(), 1);
        assert_eq!(events.pop(), Some(MediaControlEvent::Pause));
        assert_eq!(events.pop(), Some(MediaControlEvent::Next));
        assert_eq!(events.pop(), None);
    }

    #[test]
    fn zero_capacity_incoming_events_drop_everything() {
        let events = IncomingMediaEvents::with_capacity(0);
        events.push(MediaControlEvent::TogglePlayPause);
        assert_eq!(events.pending_len(), 0);
        assert_eq!(events.dropped(), 1);
        assert_eq!(events.pop(), None);
    }

    #[test]
    fn incoming_events_wake_the_ui_thread_after_queueing() {
        use std::sync::atomic::{AtomicUsize, Ordering};

        let wakes = Arc::new(AtomicUsize::new(0));
        let counter = Arc::clone(&wakes);
        let events = IncomingMediaEvents::with_waker(Arc::new(move || {
            counter.fetch_add(1, Ordering::SeqCst);
        }));

        events.push(MediaControlEvent::Play);
        events.push(MediaControlEvent::Pause);
        // A burst wakes the UI once; it drains until empty.
        assert_eq!(wakes.load(Ordering::SeqCst), 1);
        assert_eq!(events.pop(), Some(MediaControlEvent::Play));
        assert_eq!(events.pop(), Some(MediaControlEvent::Pause));
        events.push(MediaControlEvent::Stop);
        assert_eq!(wakes.load(Ordering::SeqCst), 2);
    }

    #[test]
    fn transport_buttons_map_to_contract_events() {
        assert_eq!(
            MediaTransportButton::Play.event(),
            Some(MediaControlEvent::Play)
        );
        assert_eq!(
            MediaTransportButton::Pause.event(),
            Some(MediaControlEvent::Pause)
        );
        assert_eq!(
            MediaTransportButton::Stop.event(),
            Some(MediaControlEvent::Stop)
        );
        assert_eq!(
            MediaTransportButton::Next.event(),
            Some(MediaControlEvent::Next)
        );
        assert_eq!(
            MediaTransportButton::Previous.event(),
            Some(MediaControlEvent::Previous)
        );
        // No relative-seek event exists, so these are not misrouted as track changes.
        assert_eq!(MediaTransportButton::FastForward.event(), None);
        assert_eq!(MediaTransportButton::Rewind.event(), None);
    }

    #[cfg(not(windows))]
    #[test]
    fn window_controls_fall_back_to_noop_without_a_backend() {
        let mut controls =
            media_controls_for_window(MediaControlsWindow::from_raw(0), || {}).expect("fallback");
        controls
            .update_metadata(Some(MediaMetadata::new("Episode 1")))
            .expect("metadata");
        assert_eq!(controls.poll_event().expect("poll"), None);
    }
}
