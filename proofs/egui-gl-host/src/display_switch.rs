//! Refresh-rate matching for the host (M6-04). The choice of mode and the restore bookkeeping are
//! in `kattri_client_core::display_match`; this file connects them to the operating system and to
//! playback: switch when a file with a known frame rate starts, put the original mode back when
//! playback has been over for a moment, on exit, and at the next launch after a crash.
//!
//! Windows and macOS have display backends. Wayland, X11 and other platforms report that
//! switching is unavailable on that display server once and change nothing; the backend's
//! capability is checked before any display call.

use std::time::{Duration, Instant};

#[cfg(any(target_os = "macos", test))]
use kattri_client_core::display_match::DisplayMode;
use kattri_client_core::display_match::{
    DisplayBackend, DisplayServerKind, FileRecordStore, MatchError, Matcher, Outcome, RecordStore,
};

#[cfg(target_os = "macos")]
mod macos_backend;
#[cfg(windows)]
mod windows_backend;

#[cfg(target_os = "macos")]
use macos_backend::PrimaryDisplay as Backend;
#[cfg(all(not(windows), not(target_os = "macos")))]
use unsupported::Unsupported as Backend;
#[cfg(windows)]
use windows_backend::PrimaryDisplay as Backend;

/// How long playback must be over before the original mode is restored. Moving between two files
/// ends one and starts the next within this time, and must not flash the display back.
const RESTORE_GRACE: Duration = Duration::from_millis(1500);

#[cfg(all(not(windows), not(target_os = "macos")))]
mod unsupported {
    use kattri_client_core::display_match::{
        DisplayBackend, DisplayMode, DisplayModeCapability, DisplayServerKind,
    };

    pub(super) struct Unsupported;

    /// The reason for this session's display server, e.g. Wayland or X11.
    pub(super) fn note() -> &'static str {
        DisplayServerKind::detect()
            .unsupported_note()
            .unwrap_or("Refresh-rate switching is unavailable on this platform.")
    }

    impl DisplayBackend for Unsupported {
        type Error = String;
        fn capability(&mut self) -> DisplayModeCapability {
            DisplayModeCapability::NONE
        }
        fn current_mode(&mut self) -> Result<DisplayMode, String> {
            Err(note().to_owned())
        }
        fn available_modes(&mut self) -> Result<Vec<DisplayMode>, String> {
            Err(note().to_owned())
        }
        fn set_mode(&mut self, _mode: DisplayMode) -> Result<(), String> {
            Err(note().to_owned())
        }
    }
}

#[cfg(any(target_os = "macos", test))]
#[derive(Clone, Copy)]
struct ModeProperties {
    display_mode: DisplayMode,
    pixel_width: usize,
    pixel_height: usize,
    io_flags: u32,
    usable_for_desktop: bool,
}

#[cfg(any(target_os = "macos", test))]
fn display_mode_from_values(width: usize, height: usize, refresh_hz: f64) -> Option<DisplayMode> {
    let width = u32::try_from(width).ok()?;
    let height = u32::try_from(height).ok()?;
    if width == 0 || height == 0 || !refresh_hz.is_finite() || refresh_hz <= 0.0 {
        return None;
    }
    let refresh_millihz = (refresh_hz * 1000.0).round();
    if !refresh_millihz.is_finite() || !(1.0..=f64::from(u32::MAX)).contains(&refresh_millihz) {
        return None;
    }
    Some(DisplayMode::new(width, height, refresh_millihz as u32))
}

#[cfg(any(target_os = "macos", test))]
fn is_safe_target_mode(
    candidate: &ModeProperties,
    wanted: DisplayMode,
    current: &ModeProperties,
) -> bool {
    candidate.display_mode == wanted
        && candidate.pixel_width == current.pixel_width
        && candidate.pixel_height == current.pixel_height
        && candidate.io_flags == current.io_flags
        && candidate.usable_for_desktop
}

/// The production switch: the platform backend and the on-disk record.
pub(crate) struct DisplaySwitch {
    inner: Switch<Backend, FileRecordStore>,
}

impl DisplaySwitch {
    pub(crate) fn new() -> Self {
        let path = kattri_platform::app_dirs::AppDirs::get()
            .map(|dirs| dirs.data_local_dir().join("display-mode-record.txt"))
            .unwrap_or_else(|| std::env::temp_dir().join("kattri-display-mode-record.txt"));
        Self {
            inner: Switch::new(
                Backend,
                FileRecordStore::new(path),
                DisplayServerKind::detect(),
            ),
        }
    }

    pub(crate) fn apply(&mut self, content_fps: f64, avoid_25_30_hz: bool) -> Option<String> {
        self.inner.apply(content_fps, avoid_25_30_hz)
    }

    pub(crate) fn restore_deadline(&self) -> Option<Instant> {
        self.inner.restore_deadline()
    }

    pub(crate) fn tick(&mut self, has_media: bool, now: Instant) -> Option<String> {
        self.inner.tick(has_media, now)
    }

    pub(crate) fn restore_now(&mut self) -> Option<String> {
        self.inner.restore_now()
    }
}

/// The switch state, generic so tests use a fake display and record store.
struct Switch<B: DisplayBackend, S: RecordStore> {
    matcher: Matcher<B, S>,
    /// The window system this process runs on, for the "not supported here" note.
    server: DisplayServerKind,
    /// When playback was first seen to be over, while a switch is active.
    idle_since: Option<Instant>,
    /// A failure is shown once per kind of failure, not on every file.
    last_error: Option<String>,
    /// The start-up recovery ran.
    recovered: bool,
}

impl<B: DisplayBackend, S: RecordStore> Switch<B, S> {
    fn new(backend: B, store: S, server: DisplayServerKind) -> Self {
        Self {
            matcher: Matcher::new(backend, store),
            server,
            idle_since: None,
            last_error: None,
            recovered: false,
        }
    }

    /// Put the display back after a crash. [`Self::tick`] runs it on its first call, whatever the
    /// setting says, so a mode left behind by an earlier run is never kept.
    fn recover(&mut self) -> Option<String> {
        match self.matcher.recover() {
            Ok(Outcome::Restored(mode)) => {
                self.last_error = None;
                tracing::info!(%mode, "restored the display mode left by an earlier run");
                None
            }
            // No backend can act on a record here; keep any note the apply path already showed.
            Ok(Outcome::Unsupported) => None,
            Ok(_) => {
                self.last_error = None;
                None
            }
            Err(error) => self.report(error),
        }
    }

    /// Switch to the mode that suits `content_fps`.
    pub(crate) fn apply(&mut self, content_fps: f64, avoid_25_30_hz: bool) -> Option<String> {
        self.idle_since = None;
        match self.matcher.apply(content_fps, avoid_25_30_hz) {
            Ok(Outcome::Switched(mode)) => {
                self.last_error = None;
                tracing::info!(%mode, content_fps, "display mode matched to the content");
                None
            }
            Ok(Outcome::Unsupported) => self.note_unsupported(),
            Ok(_) => {
                self.last_error = None;
                None
            }
            Err(error) => self.report(error),
        }
    }

    /// Say once, per session, that this display server cannot switch the rate.
    fn note_unsupported(&mut self) -> Option<String> {
        let text = self.server.unsupported_note().map_or_else(
            || "Refresh-rate switching is unavailable on this platform.".to_owned(),
            str::to_owned,
        );
        if self.last_error.as_deref() == Some(text.as_str()) {
            return None;
        }
        tracing::info!(%text, "display refresh-rate switching is unavailable");
        self.last_error = Some(text.clone());
        Some(text)
    }

    /// Deadline of the pending restore while playback is idle and the display is still switched.
    pub(crate) fn restore_deadline(&self) -> Option<Instant> {
        if self.matcher.is_switched() {
            self.idle_since.map(|since| since + RESTORE_GRACE)
        } else {
            None
        }
    }

    /// Call every frame. Restores the original mode once playback has been over for
    /// [`RESTORE_GRACE`]. A failed restore keeps a deadline so it is retried in this run.
    pub(crate) fn tick(&mut self, has_media: bool, now: Instant) -> Option<String> {
        if !self.recovered {
            self.recovered = true;
            if let Some(notice) = self.recover() {
                return Some(notice);
            }
        }
        if has_media || !self.matcher.is_switched() {
            self.idle_since = None;
            return None;
        }
        let since = *self.idle_since.get_or_insert(now);
        if now.saturating_duration_since(since) < RESTORE_GRACE {
            return None;
        }
        let (notice, still_switched) = self.try_restore();
        self.idle_since = still_switched.then_some(now);
        notice
    }

    /// Restore at once, for exit. A failure keeps the record for the next launch and for the
    /// drop backstop.
    pub(crate) fn restore_now(&mut self) -> Option<String> {
        self.try_restore().0
    }

    /// One restore attempt: the notice to show and whether the display is still switched, so
    /// the caller can schedule another attempt.
    fn try_restore(&mut self) -> (Option<String>, bool) {
        match self.matcher.restore() {
            Ok(Outcome::Restored(mode)) => {
                self.last_error = None;
                tracing::info!(%mode, "display mode restored");
                (None, false)
            }
            Ok(_) => {
                self.last_error = None;
                (None, false)
            }
            Err(error) => (self.report(error), true),
        }
    }

    fn report(&mut self, error: MatchError) -> Option<String> {
        let text = error.to_string();
        if self.last_error.as_deref() == Some(text.as_str()) {
            return None;
        }
        tracing::warn!(error = %text, "display refresh-rate switching");
        self.last_error = Some(text.clone());
        Some(text)
    }

    #[cfg(test)]
    fn is_switched(&self) -> bool {
        self.matcher.is_switched()
    }
}

impl<B: DisplayBackend, S: RecordStore> Drop for Switch<B, S> {
    fn drop(&mut self) {
        // Backstop for an early return or a panic. The normal exit path restores first; a
        // failure here still leaves the on-disk record for the next launch.
        let _ = self.matcher.restore();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use kattri_client_core::display_match::{DisplayMode, DisplayModeCapability};
    use std::cell::RefCell;
    use std::rc::Rc;

    fn m(hz_milli: u32) -> DisplayMode {
        DisplayMode::new(1920, 1080, hz_milli)
    }

    #[derive(Clone)]
    struct FakeDisplay {
        state: Rc<RefCell<FakeState>>,
    }

    struct FakeState {
        mode: DisplayMode,
        modes: Vec<DisplayMode>,
        capability: DisplayModeCapability,
        fail_set_for: Vec<DisplayMode>,
    }

    impl FakeDisplay {
        fn new() -> Self {
            Self {
                state: Rc::new(RefCell::new(FakeState {
                    mode: m(60_000),
                    modes: vec![m(23_976), m(24_000), m(50_000), m(60_000)],
                    capability: DisplayModeCapability::RATE_ONLY,
                    fail_set_for: Vec::new(),
                })),
            }
        }
        fn mode(&self) -> DisplayMode {
            self.state.borrow().mode
        }
        fn set_capability(&self, capability: DisplayModeCapability) {
            self.state.borrow_mut().capability = capability;
        }
        fn fail_set(&self, mode: DisplayMode) {
            self.state.borrow_mut().fail_set_for = vec![mode];
        }
        fn allow_set(&self) {
            self.state.borrow_mut().fail_set_for.clear();
        }
    }

    impl DisplayBackend for FakeDisplay {
        type Error = String;
        fn capability(&mut self) -> DisplayModeCapability {
            self.state.borrow().capability
        }
        fn current_mode(&mut self) -> Result<DisplayMode, String> {
            Ok(self.state.borrow().mode)
        }
        fn available_modes(&mut self) -> Result<Vec<DisplayMode>, String> {
            Ok(self.state.borrow().modes.clone())
        }
        fn set_mode(&mut self, mode: DisplayMode) -> Result<(), String> {
            let mut state = self.state.borrow_mut();
            if state.fail_set_for.contains(&mode) {
                return Err(format!("{mode} is not supported"));
            }
            state.mode = mode;
            Ok(())
        }
    }

    #[derive(Clone, Default)]
    struct FakeRecord {
        stored: Rc<RefCell<Option<DisplayMode>>>,
    }

    impl RecordStore for FakeRecord {
        type Error = String;
        fn save(&mut self, original: DisplayMode) -> Result<(), String> {
            *self.stored.borrow_mut() = Some(original);
            Ok(())
        }
        fn load(&mut self) -> Result<Option<DisplayMode>, String> {
            Ok(*self.stored.borrow())
        }
        fn clear(&mut self) -> Result<(), String> {
            *self.stored.borrow_mut() = None;
            Ok(())
        }
    }

    fn switch(
        display: &FakeDisplay,
        record: &FakeRecord,
        server: DisplayServerKind,
    ) -> Switch<FakeDisplay, FakeRecord> {
        Switch::new(display.clone(), record.clone(), server)
    }

    /// A switch that has already run its start-up recovery, as in a running session.
    fn running_switch(
        display: &FakeDisplay,
        record: &FakeRecord,
        server: DisplayServerKind,
    ) -> Switch<FakeDisplay, FakeRecord> {
        let mut switch = switch(display, record, server);
        switch.recovered = true;
        switch
    }

    #[test]
    fn an_unsupported_display_server_is_named_once_and_nothing_changes() {
        let display = FakeDisplay::new();
        display.set_capability(DisplayModeCapability::NONE);
        let record = FakeRecord::default();
        let mut switch = switch(&display, &record, DisplayServerKind::Wayland);

        let first = switch.apply(24.0, true);
        assert!(
            first
                .as_deref()
                .is_some_and(|text| text.contains("Wayland")),
            "{first:?}"
        );
        assert_eq!(switch.apply(24.0, true), None);
        assert_eq!(display.mode(), m(60_000));
        assert_eq!(*record.stored.borrow(), None);
        assert!(!switch.is_switched());
    }

    #[test]
    fn a_failed_idle_restore_keeps_a_retry_deadline() {
        let display = FakeDisplay::new();
        let record = FakeRecord::default();
        let mut switch = running_switch(&display, &record, DisplayServerKind::Windows);
        switch.apply(24.0, true);
        assert_eq!(display.mode(), m(24_000));

        display.fail_set(m(60_000));
        let start = Instant::now();
        assert_eq!(switch.tick(false, start), None);
        let first_deadline = switch.restore_deadline().expect("a restore is pending");
        let notice = switch.tick(false, first_deadline);
        assert!(
            notice
                .as_ref()
                .is_some_and(|text| text.contains("could not restore")),
            "{notice:?}"
        );
        // The failure is kept as a new deadline instead of being forgotten.
        assert_eq!(
            switch.restore_deadline(),
            Some(first_deadline + RESTORE_GRACE)
        );

        display.allow_set();
        assert_eq!(switch.tick(false, first_deadline + RESTORE_GRACE), None);
        assert_eq!(display.mode(), m(60_000));
        assert_eq!(*record.stored.borrow(), None);
    }

    #[test]
    fn dropping_a_switched_display_restores_it() {
        let display = FakeDisplay::new();
        let record = FakeRecord::default();
        let mut switch = running_switch(&display, &record, DisplayServerKind::Windows);
        switch.apply(24.0, true);
        assert!(switch.is_switched());

        drop(switch);
        assert_eq!(display.mode(), m(60_000));
        assert_eq!(*record.stored.borrow(), None);
    }

    #[test]
    fn a_failed_exit_restore_keeps_the_record_for_the_next_launch() {
        let display = FakeDisplay::new();
        let record = FakeRecord::default();
        let mut switch = running_switch(&display, &record, DisplayServerKind::Windows);
        switch.apply(24.0, true);
        display.fail_set(m(60_000));

        assert!(switch.restore_now().is_some());
        assert_eq!(*record.stored.borrow(), Some(m(60_000)));
        // The drop backstop tries again and also fails, so the record survives.
        drop(switch);
        assert_eq!(*record.stored.borrow(), Some(m(60_000)));

        display.allow_set();
        let mut next_launch = Matcher::new(display.clone(), record.clone());
        assert_eq!(next_launch.recover(), Ok(Outcome::Restored(m(60_000))));
        assert_eq!(display.mode(), m(60_000));
    }
}

#[cfg(test)]
mod mode_tests {
    use super::*;

    #[test]
    fn fractional_refresh_rates_are_kept_to_millihertz() {
        assert_eq!(
            display_mode_from_values(1920, 1080, 23.976),
            Some(DisplayMode::new(1920, 1080, 23_976))
        );
        assert_eq!(
            display_mode_from_values(3840, 2160, 59.94),
            Some(DisplayMode::new(3840, 2160, 59_940))
        );
    }

    #[test]
    fn invalid_display_mode_values_are_refused() {
        for (width, height, refresh) in [
            (0, 1080, 60.0),
            (1920, 0, 60.0),
            (1920, 1080, 0.0),
            (1920, 1080, -1.0),
            (1920, 1080, f64::NAN),
            (1920, 1080, f64::INFINITY),
            (1920, 1080, f64::MAX),
        ] {
            assert_eq!(display_mode_from_values(width, height, refresh), None);
        }
    }

    #[test]
    fn target_mode_preserves_pixel_dimensions_and_display_flags() {
        let wanted = DisplayMode::new(1920, 1080, 24_000);
        let current = ModeProperties {
            display_mode: DisplayMode::new(1920, 1080, 60_000),
            pixel_width: 3840,
            pixel_height: 2160,
            io_flags: 4,
            usable_for_desktop: true,
        };
        let compatible = ModeProperties {
            display_mode: wanted,
            pixel_width: 3840,
            pixel_height: 2160,
            io_flags: 4,
            usable_for_desktop: true,
        };
        assert!(is_safe_target_mode(&compatible, wanted, &current));

        let mut scaled = compatible;
        scaled.pixel_width = 1920;
        assert!(!is_safe_target_mode(&scaled, wanted, &current));

        let mut different_output_flags = compatible;
        different_output_flags.io_flags = 8;
        assert!(!is_safe_target_mode(
            &different_output_flags,
            wanted,
            &current
        ));

        let mut unusable = compatible;
        unusable.usable_for_desktop = false;
        assert!(!is_safe_target_mode(&unusable, wanted, &current));
    }
}

#[cfg(all(test, windows))]
mod windows_tests {
    use super::*;
    use kattri_client_core::display_match::DisplayBackend;

    #[test]
    fn the_windows_backend_reports_rate_switching_without_touching_the_display() {
        let mut display = windows_backend::PrimaryDisplay;
        let capability = display.capability();
        assert_eq!(capability, DisplayServerKind::Windows.capability());
        assert!(capability.can_switch_rate);
        assert!(!capability.can_switch_resolution);
    }
}
