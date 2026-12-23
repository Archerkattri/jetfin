//! macOS media controls published through Now Playing.
//!
//! The adapter talks to MediaPlayer's `MPNowPlayingInfoCenter` and
//! `MPRemoteCommandCenter` through objc2. Both services are main-thread UI
//! services, so this adapter must be created, used and dropped on the main
//! thread.
//!
//! Artwork is not published: Now Playing expects an `MPMediaItemArtwork`
//! object built from an `NSImage`, which the raw bytes in [`MediaMetadata`] do
//! not provide.

use std::ffi::CStr;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use block2::RcBlock;
use objc2::msg_send;
use objc2::rc::{Retained, autoreleasepool};
use objc2::runtime::{AnyClass, AnyObject};
use objc2_foundation::{NSMutableDictionary, NSNumber, NSString};

use super::{
    IncomingMediaEvents, MediaControlEvent, MediaControls, MediaControlsWaker, MediaMetadata,
    MediaPlaybackState,
};
use crate::PlatformError;

/// `MPRemoteCommandHandlerStatusSuccess`.
const REMOTE_COMMAND_SUCCESS: isize = 0;

/// `MPNowPlayingPlaybackState` values.
const NOW_PLAYING_STATE_PLAYING: usize = 1;
const NOW_PLAYING_STATE_PAUSED: usize = 2;
const NOW_PLAYING_STATE_STOPPED: usize = 3;

#[link(name = "MediaPlayer", kind = "framework")]
unsafe extern "C" {
    #[link_name = "MPMediaItemPropertyTitle"]
    static MEDIA_ITEM_TITLE: &'static NSString;
    #[link_name = "MPMediaItemPropertyArtist"]
    static MEDIA_ITEM_ARTIST: &'static NSString;
    #[link_name = "MPMediaItemPropertyAlbumTitle"]
    static MEDIA_ITEM_ALBUM_TITLE: &'static NSString;
    #[link_name = "MPMediaItemPropertyPlaybackDuration"]
    static MEDIA_ITEM_PLAYBACK_DURATION: &'static NSString;
    #[link_name = "MPNowPlayingInfoPropertyElapsedPlaybackTime"]
    static NOW_PLAYING_ELAPSED: &'static NSString;
    #[link_name = "MPNowPlayingInfoPropertyPlaybackRate"]
    static NOW_PLAYING_RATE: &'static NSString;
}

fn class(name: &'static CStr) -> Result<&'static AnyClass, PlatformError> {
    AnyClass::get(name)
        .ok_or_else(|| PlatformError::Failed(format!("Objective-C class {name:?} is unavailable")))
}

fn now_playing_state(state: MediaPlaybackState) -> usize {
    match state {
        MediaPlaybackState::Playing => NOW_PLAYING_STATE_PLAYING,
        MediaPlaybackState::Paused => NOW_PLAYING_STATE_PAUSED,
        MediaPlaybackState::Stopped => NOW_PLAYING_STATE_STOPPED,
    }
}

/// Overlay state mirrored by the Now Playing info dictionary.
#[derive(Debug, Default)]
struct Published {
    metadata: Option<MediaMetadata>,
    playback: MediaPlaybackState,
    position: Option<Duration>,
}

impl Published {
    fn update_metadata(&mut self, metadata: Option<MediaMetadata>) {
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
    }
}

/// macOS media controls backed by Now Playing.
///
/// Must be created, used and dropped on the main thread.
pub(super) struct MacNowPlayingControls {
    info_center: Retained<AnyObject>,
    command_center: Retained<AnyObject>,
    state: Mutex<Published>,
    events: Arc<IncomingMediaEvents>,
    targets: Vec<CommandTarget>,
}

struct CommandTarget {
    command: Retained<AnyObject>,
    target: Retained<AnyObject>,
}

impl std::fmt::Debug for MacNowPlayingControls {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MacNowPlayingControls")
            .field("targets", &self.targets.len())
            .finish_non_exhaustive()
    }
}

macro_rules! add_command {
    ($controls:ident, $selector:ident, $map:expr) => {{
        let command: Option<Retained<AnyObject>> =
            unsafe { msg_send![&$controls.command_center, $selector] };
        let command = command.ok_or_else(|| {
            PlatformError::Failed(concat!(
                "Now Playing command ",
                stringify!($selector),
                " is unavailable"
            )
            .to_owned())
        })?;
        let _: () = unsafe { msg_send![&command, setEnabled: true] };
        let target = add_handler(&command, &$controls.events, $map)?;
        $controls.targets.push(CommandTarget { command, target });
    }};
}

impl MacNowPlayingControls {
    /// Attach to the Now Playing and remote command centers.
    ///
    /// Must run on the main thread. Returns an error when the MediaPlayer
    /// classes or command objects are unavailable. Callers that only need
    /// best-effort integration should fall back to [`super::NoopMediaControls`].
    pub(super) fn new(wake_ui: MediaControlsWaker) -> Result<Self, PlatformError> {
        let info_class = class(c"MPNowPlayingInfoCenter")?;
        let command_class = class(c"MPRemoteCommandCenter")?;

        let info_center: Option<Retained<AnyObject>> =
            unsafe { msg_send![info_class, defaultCenter] };
        let info_center = info_center.ok_or_else(|| {
            PlatformError::Failed("Now Playing info center is unavailable".to_owned())
        })?;
        let command_center: Option<Retained<AnyObject>> =
            unsafe { msg_send![command_class, sharedCommandCenter] };
        let command_center = command_center.ok_or_else(|| {
            PlatformError::Failed("Now Playing command center is unavailable".to_owned())
        })?;

        let mut controls = Self {
            info_center,
            command_center,
            state: Mutex::new(Published::default()),
            events: Arc::new(IncomingMediaEvents::with_waker(wake_ui)),
            targets: Vec::new(),
        };
        add_command!(controls, playCommand, |_| Some(MediaControlEvent::Play));
        add_command!(controls, pauseCommand, |_| Some(MediaControlEvent::Pause));
        add_command!(controls, togglePlayPauseCommand, |_| {
            Some(MediaControlEvent::TogglePlayPause)
        });
        add_command!(controls, nextTrackCommand, |_| {
            Some(MediaControlEvent::Next)
        });
        add_command!(controls, previousTrackCommand, |_| {
            Some(MediaControlEvent::Previous)
        });
        add_command!(controls, stopCommand, |_| Some(MediaControlEvent::Stop));
        add_command!(
            controls,
            changePlaybackPositionCommand,
            |event: *mut AnyObject| {
                let position: f64 = unsafe { msg_send![event, positionTime] };
                Duration::try_from_secs_f64(position)
                    .ok()
                    .map(MediaControlEvent::SeekTo)
            }
        );
        Ok(controls)
    }

    fn lock(&self) -> MutexGuard<'_, Published> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn set_now_playing_info(&self, info: Option<&AnyObject>) {
        let _: () = unsafe { msg_send![&self.info_center, setNowPlayingInfo: info] };
    }

    fn set_playback_state(&self, state: MediaPlaybackState) {
        let state = now_playing_state(state);
        let _: () = unsafe { msg_send![&self.info_center, setPlaybackState: state] };
    }

    fn publish(
        &self,
        metadata: Option<&MediaMetadata>,
        state: MediaPlaybackState,
        position: Option<Duration>,
    ) {
        match metadata {
            Some(metadata) => {
                autoreleasepool(|_| {
                    let info = now_playing_info(metadata, state, position);
                    let info: &AnyObject = &info;
                    self.set_now_playing_info(Some(info));
                });
            }
            None => self.set_now_playing_info(None),
        }
        self.set_playback_state(state);
    }
}

impl Drop for MacNowPlayingControls {
    fn drop(&mut self) {
        for target in self.targets.drain(..) {
            let _: () = unsafe { msg_send![&target.command, removeTarget: &*target.target] };
        }
        self.set_now_playing_info(None);
        self.set_playback_state(MediaPlaybackState::Stopped);
    }
}

impl MediaControls for MacNowPlayingControls {
    fn update_metadata(&mut self, metadata: Option<MediaMetadata>) -> Result<(), PlatformError> {
        let (state, position) = {
            let mut published = self.lock();
            published.update_metadata(metadata.clone());
            (published.playback, published.position)
        };
        self.publish(metadata.as_ref(), state, position);
        Ok(())
    }

    fn update_playback(
        &mut self,
        state: MediaPlaybackState,
        position: Option<Duration>,
    ) -> Result<(), PlatformError> {
        let metadata = {
            let mut published = self.lock();
            published.update_playback(state, position);
            published.metadata.clone()
        };
        self.publish(metadata.as_ref(), state, position);
        Ok(())
    }

    fn clear(&mut self) -> Result<(), PlatformError> {
        self.lock().clear();
        self.publish(None, MediaPlaybackState::Stopped, None);
        Ok(())
    }

    fn poll_event(&mut self) -> Result<Option<MediaControlEvent>, PlatformError> {
        Ok(self.events.pop())
    }
}

fn add_handler<F>(
    command: &AnyObject,
    events: &Arc<IncomingMediaEvents>,
    map: F,
) -> Result<Retained<AnyObject>, PlatformError>
where
    F: Fn(*mut AnyObject) -> Option<MediaControlEvent> + 'static,
{
    let events = Arc::clone(events);
    let block = RcBlock::new(move |event: *mut AnyObject| -> isize {
        if let Some(control) = map(event) {
            events.push(control);
        }
        REMOTE_COMMAND_SUCCESS
    });
    let target: Option<Retained<AnyObject>> =
        unsafe { msg_send![command, addTargetWithHandler: &*block] };
    target.ok_or_else(|| PlatformError::Failed("Now Playing rejected a command handler".to_owned()))
}

fn now_playing_info(
    metadata: &MediaMetadata,
    state: MediaPlaybackState,
    position: Option<Duration>,
) -> Retained<AnyObject> {
    let dictionary = NSMutableDictionary::<NSString, AnyObject>::new();
    let (title_key, artist_key, album_key, duration_key, elapsed_key, rate_key) = unsafe {
        // SAFETY: MediaPlayer exports these as immortal NSString constants.
        (
            MEDIA_ITEM_TITLE,
            MEDIA_ITEM_ARTIST,
            MEDIA_ITEM_ALBUM_TITLE,
            MEDIA_ITEM_PLAYBACK_DURATION,
            NOW_PLAYING_ELAPSED,
            NOW_PLAYING_RATE,
        )
    };

    insert_text(&dictionary, title_key, metadata.title());
    if let Some(subtitle) = metadata.subtitle() {
        insert_text(&dictionary, artist_key, subtitle);
    }
    if let Some(album) = metadata.album() {
        insert_text(&dictionary, album_key, album);
    }
    if let Some(duration) = metadata.duration() {
        insert_number(&dictionary, duration_key, duration.as_secs_f64());
    }
    if let Some(position) = position {
        insert_number(&dictionary, elapsed_key, position.as_secs_f64());
    }
    insert_number(
        &dictionary,
        rate_key,
        if state == MediaPlaybackState::Playing {
            1.0
        } else {
            0.0
        },
    );

    dictionary.into()
}

fn insert_text(dictionary: &NSMutableDictionary<NSString, AnyObject>, key: &NSString, text: &str) {
    let value: Retained<AnyObject> = NSString::from_str(text).into();
    dictionary.insert(key, &value);
}

fn insert_number(
    dictionary: &NSMutableDictionary<NSString, AnyObject>,
    key: &NSString,
    number: f64,
) {
    let value: Retained<AnyObject> = NSNumber::new_f64(number).into();
    dictionary.insert(key, &value);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn playback_states_map_to_media_player_values() {
        assert_eq!(now_playing_state(MediaPlaybackState::Playing), 1);
        assert_eq!(now_playing_state(MediaPlaybackState::Paused), 2);
        assert_eq!(now_playing_state(MediaPlaybackState::Stopped), 3);
    }
}
