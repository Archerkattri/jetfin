//! Host-side bridge from playback state to the OS media overlay.
//!
//! The player owns the window and the UI thread, so this module binds the OS
//! backend once at startup, republishes state only when it changes, and drains
//! OS commands from the bounded queue on the UI thread. On platforms without a
//! backend the wrapped [`kattri_platform::media_controls::NoopMediaControls`]
//! keeps these calls inert.

use std::time::{Duration, Instant};

use kattri_platform::media_controls::{
    MediaControlEvent, MediaControls, MediaMetadata, MediaPlaybackState, default_media_controls,
};
use winit::event_loop::EventLoopProxy;
use winit::window::Window;

use crate::HostEvent;

/// Timeline updates are throttled: the OS progress bar does not need a COM call
/// per frame, but a stale position is visible after a pause or a track change.
const POSITION_UPDATE_INTERVAL: Duration = Duration::from_secs(1);

pub(crate) struct OsMediaControls {
    controls: Option<Box<dyn MediaControls>>,
    /// Last metadata accepted by the backend, to avoid republishing every frame.
    metadata: Option<MediaMetadata>,
    /// Last playback state and whole-second position accepted by the backend.
    playback: Option<(MediaPlaybackState, Option<Duration>)>,
    published_position_at: Option<Instant>,
    error_logged: bool,
}

impl OsMediaControls {
    pub(crate) fn new(window: &Window, proxy: EventLoopProxy<HostEvent>) -> Self {
        Self::from_controls(create_controls(window, proxy))
    }

    fn from_controls(controls: Box<dyn MediaControls>) -> Self {
        Self {
            controls: Some(controls),
            metadata: None,
            playback: None,
            published_position_at: None,
            error_logged: false,
        }
    }

    /// Publish the current item and transport state, skipping redundant OS calls.
    pub(crate) fn sync(
        &mut self,
        now: Instant,
        title: Option<&str>,
        duration: Option<Duration>,
        position: Option<Duration>,
        paused: Option<bool>,
        media_active: bool,
    ) {
        let Some(controls) = self.controls.as_mut() else {
            return;
        };

        let metadata = if media_active {
            title.map(|title| {
                let metadata = MediaMetadata::new(title);
                match duration {
                    Some(duration) => metadata.with_duration(duration),
                    None => metadata,
                }
            })
        } else {
            None
        };
        let metadata_changed = metadata != self.metadata;
        if metadata_changed {
            match controls.update_metadata(metadata.clone()) {
                Ok(()) => {
                    self.metadata = metadata;
                    // A new item's timeline publishes without waiting for the interval.
                    self.published_position_at = None;
                }
                Err(error) => log_error(
                    &mut self.error_logged,
                    format_args!("metadata update failed: {error}"),
                ),
            }
        }

        let state = if media_active {
            match paused {
                Some(true) => Some(MediaPlaybackState::Paused),
                Some(false) => Some(MediaPlaybackState::Playing),
                // Before mpv reports a pause property there is nothing truthful to show.
                None => None,
            }
        } else {
            Some(MediaPlaybackState::Stopped)
        };
        let Some(state) = state else {
            return;
        };
        let position = if media_active { position } else { None };
        let position = position.map(|position| Duration::from_secs(position.as_secs()));
        let state_changed = self.playback.map(|(last, _)| last) != Some(state);
        let position_changed = self.playback.map(|(_, last)| last) != Some(position);
        let position_due = self
            .published_position_at
            .is_none_or(|at| now.saturating_duration_since(at) >= POSITION_UPDATE_INTERVAL);
        if state_changed || metadata_changed || (position_changed && position_due) {
            match controls.update_playback(state, position) {
                Ok(()) => {
                    self.playback = Some((state, position));
                    if position.is_some() {
                        self.published_position_at = Some(now);
                    }
                }
                Err(error) => log_error(
                    &mut self.error_logged,
                    format_args!("playback update failed: {error}"),
                ),
            }
        }
    }

    /// Next OS command, if any. Never blocks.
    pub(crate) fn next_event(&mut self) -> Option<MediaControlEvent> {
        let controls = self.controls.as_mut()?;
        match controls.poll_event() {
            Ok(event) => event,
            Err(error) => {
                log_error(
                    &mut self.error_logged,
                    format_args!("event poll failed: {error}"),
                );
                None
            }
        }
    }

    /// Remove the overlay item and drop the backend, unregistering OS handlers.
    pub(crate) fn shutdown(&mut self) {
        let Some(mut controls) = self.controls.take() else {
            return;
        };
        if let Err(error) = controls.clear() {
            log_error(
                &mut self.error_logged,
                format_args!("clear failed: {error}"),
            );
        }
    }
}

fn log_error(error_logged: &mut bool, message: impl std::fmt::Display) {
    if *error_logged {
        return;
    }
    *error_logged = true;
    crate::report_warning(format!("OS media controls: {message}"));
}

impl Drop for OsMediaControls {
    fn drop(&mut self) {
        // The host calls shutdown at teardown; this covers tests and future owners.
        self.shutdown();
    }
}

fn create_controls(window: &Window, proxy: EventLoopProxy<HostEvent>) -> Box<dyn MediaControls> {
    #[cfg(windows)]
    {
        use kattri_platform::media_controls::{MediaControlsWindow, media_controls_for_window};
        use winit::raw_window_handle::{HasWindowHandle, RawWindowHandle};

        let raw = match window.window_handle() {
            Ok(handle) => handle.as_raw(),
            Err(error) => {
                crate::report_warning(format!("OS media controls need a window handle: {error}"));
                return default_media_controls();
            }
        };
        let RawWindowHandle::Win32(win32) = raw else {
            crate::report_warning("OS media controls are unavailable for this window type");
            return default_media_controls();
        };
        let window = MediaControlsWindow::from_raw(win32.hwnd.get());
        // `EventLoopProxy` is Send but not Sync on Windows; the mutex makes the
        // wake closure shareable by the SMTC callback threads.
        let proxy = std::sync::Mutex::new(proxy);
        match media_controls_for_window(window, move || {
            // Runs on an SMTC callback thread: only wake the UI thread, never
            // touch player state here.
            let proxy = proxy
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let _ = proxy.send_event(HostEvent::PlatformRepaint);
        }) {
            Ok(controls) => controls,
            Err(error) => {
                crate::report_warning(format!("Windows media controls unavailable: {error}"));
                default_media_controls()
            }
        }
    }
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    {
        use kattri_platform::media_controls::{MediaControlsWindow, media_controls_for_window};

        let _ = window;
        let proxy = std::sync::Mutex::new(proxy);
        match media_controls_for_window(MediaControlsWindow::from_raw(0), move || {
            let proxy = proxy
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let _ = proxy.send_event(HostEvent::PlatformRepaint);
        }) {
            Ok(controls) => controls,
            Err(error) => {
                crate::report_warning(format!("OS media controls unavailable: {error}"));
                default_media_controls()
            }
        }
    }
    #[cfg(not(any(windows, target_os = "linux", target_os = "macos")))]
    {
        let _ = (window, proxy);
        default_media_controls()
    }
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::collections::VecDeque;
    use std::rc::Rc;

    use kattri_platform::PlatformError;

    use super::*;

    #[derive(Default)]
    struct Recorded {
        metadata: Vec<Option<MediaMetadata>>,
        playback: Vec<(MediaPlaybackState, Option<Duration>)>,
        events: VecDeque<MediaControlEvent>,
        cleared: bool,
    }

    struct RecordingControls(Rc<RefCell<Recorded>>);

    impl MediaControls for RecordingControls {
        fn update_metadata(
            &mut self,
            metadata: Option<MediaMetadata>,
        ) -> Result<(), PlatformError> {
            self.0.borrow_mut().metadata.push(metadata);
            Ok(())
        }

        fn update_playback(
            &mut self,
            state: MediaPlaybackState,
            position: Option<Duration>,
        ) -> Result<(), PlatformError> {
            self.0.borrow_mut().playback.push((state, position));
            Ok(())
        }

        fn clear(&mut self) -> Result<(), PlatformError> {
            self.0.borrow_mut().cleared = true;
            Ok(())
        }

        fn poll_event(&mut self) -> Result<Option<MediaControlEvent>, PlatformError> {
            Ok(self.0.borrow_mut().events.pop_front())
        }
    }

    fn recording() -> (Rc<RefCell<Recorded>>, OsMediaControls) {
        let recorded = Rc::new(RefCell::new(Recorded::default()));
        let controls =
            OsMediaControls::from_controls(Box::new(RecordingControls(Rc::clone(&recorded))));
        (recorded, controls)
    }

    #[test]
    fn metadata_is_published_once_and_position_is_throttled() {
        let (recorded, mut controls) = recording();
        let start = Instant::now();
        controls.sync(
            start,
            Some("Episode 1"),
            Some(Duration::from_secs(60)),
            Some(Duration::from_secs(1)),
            Some(false),
            true,
        );
        assert_eq!(recorded.borrow().metadata.len(), 1);
        assert_eq!(recorded.borrow().playback.len(), 1);

        // Same second: no new OS call even though the position grew.
        controls.sync(
            start + Duration::from_millis(200),
            Some("Episode 1"),
            Some(Duration::from_secs(60)),
            Some(Duration::from_millis(1_500)),
            Some(false),
            true,
        );
        assert_eq!(recorded.borrow().playback.len(), 1);

        // A second later the timeline advances.
        controls.sync(
            start + Duration::from_secs(1),
            Some("Episode 1"),
            Some(Duration::from_secs(60)),
            Some(Duration::from_secs(2)),
            Some(false),
            true,
        );
        assert_eq!(recorded.borrow().playback.len(), 2);

        // Pause is published immediately, even inside the position interval.
        controls.sync(
            start + Duration::from_millis(1_100),
            Some("Episode 1"),
            Some(Duration::from_secs(60)),
            Some(Duration::from_secs(2)),
            Some(true),
            true,
        );
        assert_eq!(recorded.borrow().playback.len(), 3);
        assert_eq!(
            recorded.borrow().playback.last().copied(),
            Some((MediaPlaybackState::Paused, Some(Duration::from_secs(2))))
        );
    }

    #[test]
    fn inactive_media_clears_metadata_and_stops_the_overlay() {
        let (recorded, mut controls) = recording();
        let start = Instant::now();
        controls.sync(
            start,
            Some("Episode 1"),
            Some(Duration::from_secs(60)),
            Some(Duration::ZERO),
            Some(false),
            true,
        );
        controls.sync(
            start + Duration::from_millis(500),
            None,
            None,
            None,
            None,
            false,
        );

        let recorded = recorded.borrow();
        assert_eq!(recorded.metadata.last(), Some(&None));
        assert_eq!(
            recorded.playback.last().copied(),
            Some((MediaPlaybackState::Stopped, None))
        );
    }

    #[test]
    fn unknown_pause_state_does_not_publish_playback() {
        let (recorded, mut controls) = recording();
        controls.sync(Instant::now(), Some("Episode 1"), None, None, None, true);
        assert_eq!(recorded.borrow().metadata.len(), 1);
        assert!(recorded.borrow().playback.is_empty());
    }

    #[test]
    fn os_events_are_drained_in_order_and_shutdown_clears() {
        let (recorded, mut controls) = recording();
        recorded.borrow_mut().events.extend([
            MediaControlEvent::Play,
            MediaControlEvent::SeekTo(Duration::from_secs(5)),
        ]);
        assert_eq!(controls.next_event(), Some(MediaControlEvent::Play));
        assert_eq!(
            controls.next_event(),
            Some(MediaControlEvent::SeekTo(Duration::from_secs(5)))
        );
        assert_eq!(controls.next_event(), None);

        controls.shutdown();
        assert!(recorded.borrow().cleared);
        assert_eq!(controls.next_event(), None);
    }
}
