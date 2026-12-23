//! Windows System Media Transport Controls backend.
//!
//! The overlay is bound to the host window with
//! `ISystemMediaTransportControlsInterop::GetForWindow`. SMTC may raise its
//! button callbacks on other threads, so the handlers only push bounded commands
//! into [`IncomingMediaEvents`]; the UI thread drains them through
//! [`MediaControls::poll_event`]. Dropping the backend unregisters the handlers
//! and disables the overlay.
//!
//! Artwork is not published: the contract's image payload would need an async
//! stream write, and the overlay text and timeline are the useful metadata.

use std::sync::Arc;
use std::time::Duration;

use windows::Foundation::{TimeSpan, TypedEventHandler};
use windows::Media::{
    MediaPlaybackStatus, MediaPlaybackType, PlaybackPositionChangeRequestedEventArgs,
    SystemMediaTransportControls, SystemMediaTransportControlsButton,
    SystemMediaTransportControlsButtonPressedEventArgs,
    SystemMediaTransportControlsTimelineProperties,
};
use windows::Win32::Foundation::{HWND, RPC_E_CHANGED_MODE};
use windows::Win32::System::Com::{COINIT_APARTMENTTHREADED, CoInitializeEx, CoUninitialize};
use windows::Win32::System::WinRT::ISystemMediaTransportControlsInterop;
use windows::core::HSTRING;

use crate::PlatformError;

use super::{
    IncomingMediaEvents, MediaControlEvent, MediaControls, MediaControlsWaker, MediaMetadata,
    MediaPlaybackState, MediaTransportButton,
};

/// 100-nanosecond ticks are the SMTC timeline unit.
const TICKS_PER_100NS: u64 = 100;

pub(super) struct WindowsSmtcControls {
    smtc: SystemMediaTransportControls,
    button_token: Option<i64>,
    position_token: Option<i64>,
    /// Duration of the current item, needed to build the timeline on position updates.
    duration: Option<Duration>,
    events: Arc<IncomingMediaEvents>,
    // Declared last: COM is uninitialized only after the SMTC objects are released.
    _apartment: ComApartment,
}

impl WindowsSmtcControls {
    pub(super) fn new(
        raw_window: isize,
        wake_ui: MediaControlsWaker,
    ) -> Result<Self, PlatformError> {
        if raw_window == 0 {
            return Err(PlatformError::Failed(
                "SMTC needs a live window handle".to_owned(),
            ));
        }
        let apartment = ComApartment::initialize()?;
        let events = Arc::new(IncomingMediaEvents::with_waker(wake_ui));
        let interop: ISystemMediaTransportControlsInterop = windows::core::factory::<
            SystemMediaTransportControls,
            ISystemMediaTransportControlsInterop,
        >()
        .map_err(|error| failed("SMTC activation", error))?;
        let hwnd = HWND(raw_window as _);
        // SAFETY: the caller passes the live host window handle, and `interop` is the
        // SMTC activation factory for this process.
        let smtc: SystemMediaTransportControls = unsafe { interop.GetForWindow(hwnd) }
            .map_err(|error| failed("SMTC could not bind to the window", error))?;
        smtc.SetIsEnabled(true)
            .map_err(|error| failed("SMTC could not be enabled", error))?;
        configure_transport(&smtc)?;

        let button_events = Arc::clone(&events);
        let button_handler = TypedEventHandler::<
            SystemMediaTransportControls,
            SystemMediaTransportControlsButtonPressedEventArgs,
        >::new(move |_sender, args| {
            if let Some(args) = args.as_ref()
                && let Ok(button) = args.Button()
                && let Some(button) = transport_button(button)
                && let Some(event) = button.event()
            {
                button_events.push(event);
            }
            Ok(())
        });
        let button_token = smtc
            .ButtonPressed(&button_handler)
            .map_err(|error| failed("SMTC button handler", error))?;

        // Position-change events need the ISystemMediaTransportControls2 interface,
        // which older Windows versions lack. The transport buttons still work then.
        let position_events = Arc::clone(&events);
        let position_handler = TypedEventHandler::<
            SystemMediaTransportControls,
            PlaybackPositionChangeRequestedEventArgs,
        >::new(move |_sender, args| {
            if let Some(args) = args.as_ref()
                && let Ok(requested) = args.RequestedPlaybackPosition()
                && let Some(position) = duration_from_ticks_100ns(requested.Duration)
            {
                position_events.push(MediaControlEvent::SeekTo(position));
            }
            Ok(())
        });
        let position_token = smtc.PlaybackPositionChangeRequested(&position_handler).ok();

        Ok(Self {
            smtc,
            button_token: Some(button_token),
            position_token,
            duration: None,
            events,
            _apartment: apartment,
        })
    }
}

fn configure_transport(smtc: &SystemMediaTransportControls) -> Result<(), PlatformError> {
    let calls = [
        smtc.SetIsPlayEnabled(true),
        smtc.SetIsPauseEnabled(true),
        smtc.SetIsStopEnabled(true),
        smtc.SetIsNextEnabled(true),
        smtc.SetIsPreviousEnabled(true),
        // No relative-seek event exists in the contract.
        smtc.SetIsFastForwardEnabled(false),
        smtc.SetIsRewindEnabled(false),
    ];
    for call in calls {
        call.map_err(|error| failed("SMTC transport configuration", error))?;
    }
    Ok(())
}

impl MediaControls for WindowsSmtcControls {
    fn update_metadata(&mut self, metadata: Option<MediaMetadata>) -> Result<(), PlatformError> {
        let updater = self
            .smtc
            .DisplayUpdater()
            .map_err(|error| failed("SMTC display updater", error))?;
        let Some(metadata) = metadata else {
            updater
                .ClearAll()
                .map_err(|error| failed("SMTC metadata clear", error))?;
            updater
                .Update()
                .map_err(|error| failed("SMTC metadata update", error))?;
            self.duration = None;
            return Ok(());
        };

        self.smtc
            .SetIsEnabled(true)
            .map_err(|error| failed("SMTC could not be enabled", error))?;
        // Replace, do not merge: a new item must not inherit the previous artist,
        // album or subtitle.
        updater
            .ClearAll()
            .map_err(|error| failed("SMTC metadata clear", error))?;
        if let Some(album) = metadata.album() {
            updater
                .SetType(MediaPlaybackType::Music)
                .map_err(|error| failed("SMTC metadata type", error))?;
            let music = updater
                .MusicProperties()
                .map_err(|error| failed("SMTC music properties", error))?;
            music
                .SetTitle(&HSTRING::from(metadata.title()))
                .map_err(|error| failed("SMTC title", error))?;
            if let Some(subtitle) = metadata.subtitle() {
                music
                    .SetArtist(&HSTRING::from(subtitle))
                    .map_err(|error| failed("SMTC artist", error))?;
            }
            music
                .SetAlbumTitle(&HSTRING::from(album))
                .map_err(|error| failed("SMTC album", error))?;
        } else {
            updater
                .SetType(MediaPlaybackType::Video)
                .map_err(|error| failed("SMTC metadata type", error))?;
            let video = updater
                .VideoProperties()
                .map_err(|error| failed("SMTC video properties", error))?;
            video
                .SetTitle(&HSTRING::from(metadata.title()))
                .map_err(|error| failed("SMTC title", error))?;
            if let Some(subtitle) = metadata.subtitle() {
                video
                    .SetSubtitle(&HSTRING::from(subtitle))
                    .map_err(|error| failed("SMTC subtitle", error))?;
            }
        }
        updater
            .Update()
            .map_err(|error| failed("SMTC metadata update", error))?;
        self.duration = metadata.duration();
        Ok(())
    }

    fn update_playback(
        &mut self,
        state: MediaPlaybackState,
        position: Option<Duration>,
    ) -> Result<(), PlatformError> {
        let status = match state {
            MediaPlaybackState::Stopped => MediaPlaybackStatus::Stopped,
            MediaPlaybackState::Playing => MediaPlaybackStatus::Playing,
            MediaPlaybackState::Paused => MediaPlaybackStatus::Paused,
        };
        self.smtc
            .SetPlaybackStatus(status)
            .map_err(|error| failed("SMTC playback status", error))?;
        // A stopped item has no progress to show.
        let position = match state {
            MediaPlaybackState::Stopped => None,
            MediaPlaybackState::Playing | MediaPlaybackState::Paused => position,
        };

        if let (Some(duration), Some(position)) = (self.duration, position)
            && !duration.is_zero()
        {
            let timeline = SystemMediaTransportControlsTimelineProperties::new()
                .map_err(|error| failed("SMTC timeline", error))?;
            let end = TimeSpan {
                Duration: duration_to_ticks_100ns(duration),
            };
            let start = TimeSpan { Duration: 0 };
            timeline
                .SetStartTime(start)
                .map_err(|error| failed("SMTC timeline start", error))?;
            timeline
                .SetEndTime(end)
                .map_err(|error| failed("SMTC timeline end", error))?;
            timeline
                .SetMinSeekTime(start)
                .map_err(|error| failed("SMTC seek range start", error))?;
            timeline
                .SetMaxSeekTime(end)
                .map_err(|error| failed("SMTC seek range end", error))?;
            timeline
                .SetPosition(TimeSpan {
                    Duration: duration_to_ticks_100ns(position.min(duration)),
                })
                .map_err(|error| failed("SMTC timeline position", error))?;
            self.smtc
                .UpdateTimelineProperties(&timeline)
                .map_err(|error| failed("SMTC timeline update", error))?;
        }
        Ok(())
    }

    fn clear(&mut self) -> Result<(), PlatformError> {
        self.duration = None;
        self.smtc
            .SetPlaybackStatus(MediaPlaybackStatus::Stopped)
            .map_err(|error| failed("SMTC playback status", error))?;
        if let Ok(updater) = self.smtc.DisplayUpdater() {
            let _ = updater.ClearAll();
            let _ = updater.Update();
        }
        // The event registrations stay; a later item re-enables the overlay.
        self.smtc
            .SetIsEnabled(false)
            .map_err(|error| failed("SMTC could not be disabled", error))
    }

    fn poll_event(&mut self) -> Result<Option<MediaControlEvent>, PlatformError> {
        Ok(self.events.pop())
    }
}

impl Drop for WindowsSmtcControls {
    fn drop(&mut self) {
        if let Some(token) = self.button_token.take() {
            let _ = self.smtc.RemoveButtonPressed(token);
        }
        if let Some(token) = self.position_token.take() {
            let _ = self.smtc.RemovePlaybackPositionChangeRequested(token);
        }
        let _ = self.smtc.SetIsEnabled(false);
        // Fields then drop in declaration order: SMTC objects first, COM last.
    }
}

/// COM apartment owned by the controls, if the host had not initialized one.
struct ComApartment {
    uninitialize: bool,
}

impl ComApartment {
    fn initialize() -> Result<Self, PlatformError> {
        // SAFETY: standard COM initialization. A successful (or S_FALSE) result is
        // balanced by `CoUninitialize` in Drop; `RPC_E_CHANGED_MODE` means the host
        // already initialized this thread in another apartment, so we own nothing.
        let result = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) };
        if result.is_ok() {
            Ok(Self { uninitialize: true })
        } else if result == RPC_E_CHANGED_MODE {
            Ok(Self {
                uninitialize: false,
            })
        } else {
            Err(PlatformError::Failed(format!(
                "COM initialization for SMTC failed: {result:?}"
            )))
        }
    }
}

impl Drop for ComApartment {
    fn drop(&mut self) {
        if self.uninitialize {
            // SAFETY: balances the successful CoInitializeEx above.
            unsafe { CoUninitialize() };
        }
    }
}

fn transport_button(button: SystemMediaTransportControlsButton) -> Option<MediaTransportButton> {
    match button {
        SystemMediaTransportControlsButton::Play => Some(MediaTransportButton::Play),
        SystemMediaTransportControlsButton::Pause => Some(MediaTransportButton::Pause),
        SystemMediaTransportControlsButton::Stop => Some(MediaTransportButton::Stop),
        SystemMediaTransportControlsButton::Next => Some(MediaTransportButton::Next),
        SystemMediaTransportControlsButton::Previous => Some(MediaTransportButton::Previous),
        SystemMediaTransportControlsButton::FastForward => Some(MediaTransportButton::FastForward),
        SystemMediaTransportControlsButton::Rewind => Some(MediaTransportButton::Rewind),
        _ => None,
    }
}

/// Convert a duration to SMTC's 100-nanosecond ticks, saturating at `i64::MAX`.
fn duration_to_ticks_100ns(duration: Duration) -> i64 {
    let ticks = duration.as_nanos() / u128::from(TICKS_PER_100NS);
    i64::try_from(ticks).unwrap_or(i64::MAX)
}

/// Convert SMTC 100-nanosecond ticks to a duration. Negative ticks are invalid.
fn duration_from_ticks_100ns(ticks: i64) -> Option<Duration> {
    let ticks = u64::try_from(ticks).ok()?;
    let nanos = ticks.checked_mul(TICKS_PER_100NS)?;
    Some(Duration::from_nanos(nanos))
}

fn failed(context: &str, error: impl std::fmt::Display) -> PlatformError {
    PlatformError::Failed(format!("{context}: {error}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tick_conversion_round_trips_and_rejects_negative_values() {
        let duration = Duration::from_millis(12_345);
        let ticks = duration_to_ticks_100ns(duration);
        assert_eq!(ticks, 123_450_000);
        assert_eq!(duration_from_ticks_100ns(ticks), Some(duration));
        assert_eq!(duration_from_ticks_100ns(-1), None);
        assert_eq!(duration_to_ticks_100ns(Duration::MAX), i64::MAX);
    }

    #[test]
    fn smtc_buttons_map_to_shared_transport_buttons() {
        assert_eq!(
            transport_button(SystemMediaTransportControlsButton::Play),
            Some(MediaTransportButton::Play)
        );
        assert_eq!(
            transport_button(SystemMediaTransportControlsButton::Pause),
            Some(MediaTransportButton::Pause)
        );
        assert_eq!(
            transport_button(SystemMediaTransportControlsButton::Stop),
            Some(MediaTransportButton::Stop)
        );
        assert_eq!(
            transport_button(SystemMediaTransportControlsButton::Next),
            Some(MediaTransportButton::Next)
        );
        assert_eq!(
            transport_button(SystemMediaTransportControlsButton::Previous),
            Some(MediaTransportButton::Previous)
        );
        assert_eq!(
            transport_button(SystemMediaTransportControlsButton::FastForward),
            Some(MediaTransportButton::FastForward)
        );
        assert_eq!(
            transport_button(SystemMediaTransportControlsButton::Rewind),
            Some(MediaTransportButton::Rewind)
        );
        assert_eq!(
            transport_button(SystemMediaTransportControlsButton::ChannelUp),
            None
        );
    }
}
