use std::{
    ffi::OsString,
    path::PathBuf,
    sync::Arc,
    time::{Duration, Instant},
};

use egui::Key;
use jellyfin_api::JellyfinTicks;
use jellyfin_api::{DeviceProfile, device_profile_from_runtime_inventory};
use jellyfin_egui_client::{DownloadedSubtitle, PlaybackReportSubmitError, PlayerLabel};
use jellyfin_playback_relay::{RelayHandle, RelayPlaybackUrl};
use kattri_client_core::ab_loop::plan_frame_step;
use kattri_client_core::audio::gapless_audio_option;
use kattri_client_core::cache::{BufferSettings, demuxer_options};
use kattri_client_core::controls::{PlaybackSpeed, SeekRequest, seek_target};
use kattri_client_core::language_memory::{
    AudioChoice, AudioTrackCandidate, LanguageCode, SeriesLanguageMemory, SubtitleChoice,
    TrackLanguage, choose_default_audio_fallback,
};
use kattri_client_core::media_info::{MediaInfo, MediaInput};
use kattri_client_core::media_info_mpv::media_input_from_mpv;
use kattri_client_core::mpv_options::{
    MpvOptionError, OptionValue, ValidatedOption, aspect_options, audio_channels_for_layout,
    audio_filter_options, default_speed_for_setting, framedrop_for_setting, hwdec_for_decode_mode,
    placement_options, subtitle_font_and_border_options, subtitle_size_and_color_options, validate,
    validate_audio_track, validate_subtitle_track, video_sync_for_sync_mode, zoom_reset_options,
};
use kattri_client_core::playback_reporting::{
    PlaybackReportAction, PlaybackReportInput, PlaybackReportMetadata, PlaybackReportScheduler,
    PlaybackReportSessionId,
};
use kattri_client_core::remote::LocalAction as RemoteAction;
use kattri_client_core::segments::{MediaSegment, SegmentSkipper};
use kattri_client_core::stream_url::StreamUrl;
use kattri_client_core::subtitle_ass::{AssStyleOverride, subtitle_ass_options};
use kattri_client_core::subtitle_style::subtitle_background_option;
use kattri_client_core::subtitle_sync::{
    DriftAnchor, OffsetDirection, OffsetStep, SubtitleOffset, TwoAnchorDriftCalibrator,
};
use kattri_client_core::subtitles::{
    ReselectObservation, SecondaryRefusal, SecondarySelection, SelectionOrigin,
    SubtitleReselectGate, SubtitleTrackId, choose_secondary_in_inventory, reconcile_secondary,
    reselect_sid_writes, secondary_candidates,
};
use kattri_client_core::volume::clamp_volume;
use kattri_player::{
    ProbeValue, ProbeWarning, RuntimeCapabilitySnapshot, RuntimeIdentity,
    cache_runtime_capabilities, cached_runtime_capabilities,
};
use kattri_settings::{
    AspectMode, AudioSettings, DecodeMode, PlaybackSettings, SubtitleSettings, VideoSettings,
};
use mpv_render_proof::playback_policy::OptionWriteLedger;
use mpv_render_proof::{
    BackendSelection, CalibrationMarker, CapabilityUnavailable, CapabilityValue, ChapterStep,
    CommandId, EndFileReason, EventKind, FboTarget, FrameDecision, MpvError, MpvRenderer,
    MpvSession, MpvTrack, ObservationId, PlaybackProperty, PlaybackPropertyValue, RepaintNotifier,
    StreamSnapshot, SubtitleDelayError, SubtitleSelectionError, SubtitleSyncController,
    SubtitleSyncFailure, SubtitleSyncUpdate, SubtitleVisibility, TrackInventory,
    TrackInventoryError, TrackKind, TrackSelection, TrackSelectionError, TrackSelectionState,
};
use winit::event_loop::EventLoopProxy;

use crate::gl_adapter::HostGlContextProvider;
use crate::media_info_panel::MediaInfoState;
use crate::player_controls::{SecondarySubtitleChoice, TrackChoice};
use crate::report_handoff::{ReportCounts, ReportHandoff};

#[cfg(test)]
pub(crate) const SYNC_MARKER_BUTTONS: [(CalibrationMarker, &str); 2] = [
    (CalibrationMarker::VoiceHeard, "I hear the spoken line"),
    (CalibrationMarker::TextSeen, "I see the subtitle"),
];

const PLAYBACK_REPORT_CADENCE: Duration = Duration::from_secs(2);
// A broken HLS playlist can make mpv try every segment without ever opening the file.
const SERVER_OPEN_TIMEOUT: Duration = Duration::from_secs(30);
const OPEN_STOP_RETRY_DELAY: Duration = Duration::from_millis(100);
const MAX_CONTROL_CHAPTERS: usize = 128;

/// Validation can disable reporting before playback starts. An invalid cadence also leaves
/// reporting off with a warning rather than panicking.
fn playback_report_scheduler(enabled: bool) -> Option<PlaybackReportScheduler> {
    if !enabled {
        return None;
    }
    match PlaybackReportScheduler::new(PLAYBACK_REPORT_CADENCE) {
        Ok(scheduler) => Some(scheduler),
        Err(error) => {
            tracing::warn!(
                ?error,
                "playback reporting is off: invalid progress cadence"
            );
            None
        }
    }
}

/// The mpv value for a track menu choice: `auto`, `no`, or the track id.
fn track_selection_value(selection: TrackSelection) -> OptionValue<'static> {
    match selection {
        TrackSelection::Automatic => OptionValue::Text("auto"),
        TrackSelection::Disabled => OptionValue::Text("no"),
        TrackSelection::Track(id) => OptionValue::Int(id.get()),
    }
}

/// Check an audio track selection against the `aid` allowlist entry and the current inventory.
/// The session also checks the inventory; this keeps the allowlist on the write path.
fn audio_track_gate(
    selection: TrackSelection,
    inventory: &TrackInventory,
) -> Result<(), MpvOptionError> {
    let audio_ids: Vec<i64> = inventory
        .audio_tracks()
        .map(|track| track.id.get())
        .collect();
    validate_audio_track(track_selection_value(selection), &audio_ids).map(|_| ())
}

/// Check a subtitle track selection against the `sid` allowlist entry and the current inventory.
/// The write goes through the same gate as `aid`, so no `sid` value reaches libmpv unchecked.
fn subtitle_track_gate(
    selection: TrackSelection,
    inventory: &TrackInventory,
) -> Result<(), MpvOptionError> {
    let subtitle_ids: Vec<i64> = inventory
        .subtitle_tracks()
        .map(|track| track.id.get())
        .collect();
    validate_subtitle_track(track_selection_value(selection), &subtitle_ids).map(|_| ())
}

/// Why an `hwdec` write was not made for a decode mode (M2-22). The text names no value.
#[derive(Debug, PartialEq, Eq)]
enum HwdecRefusal {
    /// The mode has no mpv value, so the allowlist is never asked.
    NoMpvValue,
    /// The allowlist refused the mapped value.
    Rejected(MpvOptionError),
}

impl std::fmt::Display for HwdecRefusal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NoMpvValue => f.write_str("the decode mode has no mpv hwdec value"),
            Self::Rejected(error) => write!(f, "{error}"),
        }
    }
}

/// The checked `hwdec` write for a mapped decode mode. `None` is a mode with no mpv value.
fn hwdec_write(mapped: Option<&str>) -> Result<ValidatedOption, HwdecRefusal> {
    let value = mapped.ok_or(HwdecRefusal::NoMpvValue)?;
    validate("hwdec", OptionValue::Text(value)).map_err(HwdecRefusal::Rejected)
}

/// Queue `hwdec` for the file about to load (M2-22). mpv keeps `hwdec` across files, so a refused
/// mode falls back to the setting default; otherwise the previous file's value would carry over.
fn queue_hwdec(session: &MpvSession, mode: DecodeMode) {
    let option = match hwdec_write(hwdec_for_decode_mode(mode)) {
        Ok(option) => option,
        Err(refusal) => {
            tracing::warn!(
                setting = "video.decode_mode",
                %refusal,
                "hwdec refused; using the default"
            );
            match hwdec_write(hwdec_for_decode_mode(DecodeMode::Auto)) {
                Ok(option) => option,
                Err(error) => {
                    tracing::warn!(setting = "video.decode_mode", %error, "hwdec default was not queued");
                    return;
                }
            }
        }
    };
    if let Err(error) = session.command(&["set", option.name, &option.value]) {
        tracing::warn!(setting = "video.decode_mode", %error, "hwdec was not queued");
    }
}

/// The enqueue step the M2-21 re-select and its restore need. `MpvSession` implements it. The
/// tests use a scripted queue, so a refused write can be forced without libmpv.
trait CommandQueue {
    fn enqueue(&self, arguments: &[&str]) -> Result<(), MpvError>;
}

impl CommandQueue for MpvSession {
    fn enqueue(&self, arguments: &[&str]) -> Result<(), MpvError> {
        self.command(arguments).map(|_| ())
    }
}

/// Queue validated settings writes in order. A refused or unqueued write is logged by setting key
/// only, so a path or font name never reaches the log through an error.
fn queue_validated<Q: CommandQueue + ?Sized>(
    queue: &Q,
    setting: &'static str,
    options: Result<Vec<ValidatedOption>, MpvOptionError>,
) {
    let options = match options {
        Ok(options) => options,
        Err(error) => {
            tracing::warn!(setting, %error, "setting rejected by the mpv allowlist");
            return;
        }
    };
    for option in options {
        if let Err(error) = queue.enqueue(&["set", option.name, &option.value]) {
            tracing::warn!(setting, %error, "setting was not queued");
        }
    }
}

fn queue_stream_buffer(session: &MpvSession, direct_file_bytes: Option<i64>) {
    queue_validated(
        session,
        "stream-buffer-size",
        kattri_client_core::cache::stream_buffer_option(direct_file_bytes)
            .map(|option| vec![option]),
    );
}

fn queue_subtitle_speed<Q: CommandQueue + ?Sized>(queue: &Q, speed: f64) -> bool {
    match validate("sub-speed", OptionValue::Float(speed)) {
        Ok(option) => {
            queue_validated(queue, "sub-speed", Ok(vec![option]));
            true
        }
        Err(_) => false,
    }
}

fn queue_subtitle_delay_seconds<Q: CommandQueue + ?Sized>(queue: &Q, delay_seconds: f64) -> bool {
    match validate("sub-delay", OptionValue::Float(delay_seconds)) {
        Ok(option) => {
            queue_validated(queue, "sub-delay", Ok(vec![option]));
            true
        }
        Err(_) => false,
    }
}

/// UI snapshot for two-anchor subtitle drift calibration in the player popover.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct DriftUiState {
    pub(crate) has_first_anchor: bool,
    pub(crate) preview_text: Option<String>,
    pub(crate) speed: f64,
}

/// The shortest time between two equalizer or filter writes while a slider is dragged.
pub(crate) const AUDIO_FILTER_APPLY_GAP: Duration = Duration::from_millis(150);

/// The mpv write for a remote volume command. It goes through the allowlist, so `volume`
/// cannot take a value outside its range even if the caller's clamp is wrong.
fn remote_volume_write(percent: u32) -> Result<ValidatedOption, MpvOptionError> {
    validate("volume", OptionValue::Int(i64::from(percent)))
}

/// Video layout writes from `video.aspect` and `video.allow_zoom` (M2-20). Both load paths queue
/// them before loadfile, so a file starts from the saved aspect and not from the last file's state.
fn video_layout_options(
    video: &VideoSettings,
) -> [(&'static str, Result<Vec<ValidatedOption>, MpvOptionError>); 2] {
    [
        ("video.aspect", aspect_options(video.aspect)),
        ("video.allow_zoom", zoom_reset_options()),
    ]
}

/// Subtitle layout and background writes (M2-20). Both load paths queue these before loadfile, so
/// a local file starts with the same placement, size, colour, and background as a stream.
fn subtitle_layout_options(
    subtitles: &SubtitleSettings,
) -> [(&'static str, Result<Vec<ValidatedOption>, MpvOptionError>); 5] {
    let resolved_ass = AssStyleOverride::resolve_stored(subtitles.ass_style_override.as_deref());
    if let Some(refusal) = resolved_ass.refusal {
        tracing::warn!(
            setting = "subtitles.ass_style_override",
            %refusal,
            "stored subtitle style override refused; using the authored ASS default"
        );
    }
    [
        (
            "subtitles.ass",
            subtitle_ass_options(subtitles.ass_scale_border_and_shadow, resolved_ass.mode),
        ),
        (
            "subtitles.font_and_border",
            subtitle_font_and_border_options(
                &subtitles.font,
                subtitles.border_size,
                subtitles.bold,
            ),
        ),
        (
            "subtitles.placement",
            placement_options(subtitles.placement.as_deref()),
        ),
        (
            "subtitles.size_and_color",
            subtitle_size_and_color_options(subtitles.size, subtitles.color.as_deref()),
        ),
        (
            "subtitles.background_transparency",
            subtitle_background_option(
                subtitles.background_color.as_deref(),
                subtitles.background_transparency.as_deref(),
            )
            .map(|option| vec![option]),
        ),
    ]
}

/// The layout writes the local-file path queues before loadfile: video aspect and zoom, then
/// subtitle placement, size, colour, and background. The same builders feed `load_relay`.
fn local_file_layout_options(
    video: &VideoSettings,
    subtitles: &SubtitleSettings,
) -> Vec<(&'static str, Result<Vec<ValidatedOption>, MpvOptionError>)> {
    video_layout_options(video)
        .into_iter()
        .chain(subtitle_layout_options(subtitles))
        .collect()
}

/// Only values used by audio_filter_options belong in the per-frame comparison.
/// Invalid band counts are treated as flat by that builder.
#[derive(PartialEq)]
struct AudioFilterKey {
    gains: Option<[f32; kattri_settings::EQUALIZER_BANDS]>,
    normalize: bool,
    target: i32,
    compress: bool,
    pitch: bool,
}

impl From<&AudioSettings> for AudioFilterKey {
    fn from(audio: &AudioSettings) -> Self {
        Self {
            gains: audio.equalizer_gains_db.as_slice().try_into().ok(),
            normalize: audio.loudness_normalization,
            target: audio.loudness_target_lufs,
            compress: audio.dynamic_range_compression,
            pitch: audio.pitch_correction,
        }
    }
}

#[derive(Default)]
struct AudioFilterSync {
    applied: Option<AudioFilterKey>,
    ledger: OptionWriteLedger,
    last_attempt: Option<Instant>,
}

impl AudioFilterSync {
    fn sync(&mut self, queue: &impl CommandQueue, audio: &AudioSettings, now: Instant) -> bool {
        let key = AudioFilterKey::from(audio);
        if self.applied.as_ref() == Some(&key) {
            return false;
        }
        if self
            .last_attempt
            .is_some_and(|at| now.duration_since(at) < AUDIO_FILTER_APPLY_GAP)
        {
            return true;
        }
        let options = match audio_filter_options(audio) {
            Ok(options) => options,
            Err(error) => {
                tracing::warn!(%error, "audio filter settings rejected by the mpv allowlist");
                return false;
            }
        };
        // A partial write invalidates the previous snapshot even if the user
        // immediately reverts the change. Retry only the unqueued properties.
        self.applied = None;
        let mut retry = false;
        for option in options {
            let name = option.name;
            if self.ledger.applied(name) == Some(option.value.as_str()) {
                continue;
            }
            self.last_attempt = Some(now);
            if queue.enqueue(&["set", name, &option.value]).is_ok() {
                self.ledger.mark_applied(name, option.value);
            } else {
                tracing::warn!(setting = name, "audio filter write was not queued");
                retry = true;
            }
        }
        if !retry {
            self.applied = Some(key);
        }
        retry
    }
}

/// Detect a changed subtitle settings snapshot while media is open and queue the same validated
/// layout writes the load path uses. The first snapshot is seeded by the load path, so a file
/// that just opened is not written twice and an unchanged frame writes nothing.
#[derive(Default)]
struct SubtitleStyleSync {
    applied: Option<SubtitleSettings>,
}

impl SubtitleStyleSync {
    /// Record the snapshot the load path just queued, without writing it again.
    fn seed(&mut self, subtitles: &SubtitleSettings) {
        self.applied = Some(subtitles.clone());
    }

    /// Queue the layout writes when `subtitles` differs from the seeded or last written
    /// snapshot. Returns true when writes were queued.
    fn sync<Q: CommandQueue + ?Sized>(&mut self, queue: &Q, subtitles: &SubtitleSettings) -> bool {
        if self.applied.as_ref() == Some(subtitles) {
            return false;
        }
        self.applied = Some(subtitles.clone());
        for (setting, options) in subtitle_layout_options(subtitles) {
            queue_validated(queue, setting, options);
        }
        true
    }
}

/// Settings-driven writes that mpv reads when a file opens (M2-06, M2-07, M2-16, M2-22). Each value
/// comes from a builder that checks its allowlist entry, so a refused value is reported and not sent.
fn pre_load_options(
    audio: &AudioSettings,
    playback: &PlaybackSettings,
    video: &VideoSettings,
    sync_play_speed_locked: bool,
) -> Vec<(&'static str, Result<Vec<ValidatedOption>, MpvOptionError>)> {
    vec![
        (
            "audio.channels",
            validate(
                "audio-channels",
                OptionValue::Text(audio_channels_for_layout(audio.channels)),
            )
            .map(|option| vec![option]),
        ),
        (
            // `auto` and an empty field both mean "let mpv choose". A name that is not in the
            // allowed shape is refused and logged, and mpv keeps its current device.
            "audio.device",
            validate(
                "audio-device",
                OptionValue::Text(match audio.device.trim() {
                    "" => "auto",
                    device => device,
                }),
            )
            .map(|option| vec![option]),
        ),
        (
            "audio.normalize",
            validate(
                "audio-normalize-downmix",
                OptionValue::Flag(audio.normalize),
            )
            .map(|option| vec![option]),
        ),
        ("audio.filters", audio_filter_options(audio)),
        (
            "playback.frame_drop",
            validate(
                "framedrop",
                OptionValue::Text(framedrop_for_setting(playback.frame_drop)),
            )
            .map(|option| vec![option]),
        ),
        (
            "playback.default_speed",
            validate(
                "speed",
                OptionValue::Float(default_speed_for_setting(if sync_play_speed_locked {
                    1.0
                } else {
                    playback.default_speed
                })),
            )
            .map(|option| vec![option]),
        ),
        (
            "playback.cache_mb",
            demuxer_options(BufferSettings {
                cache_mb: playback.cache_mb,
                backbuffer_mb: playback.demuxer_backbuffer_mb,
                readahead_secs: playback.demuxer_readahead_secs,
            }),
        ),
        (
            "audio.gapless",
            gapless_audio_option(audio.gapless).map(|option| vec![option]),
        ),
        (
            "audio.exclusive",
            validate("audio-exclusive", OptionValue::Flag(audio.exclusive)).map(|o| vec![o]),
        ),
        (
            "audio.max_volume_percent",
            validate(
                "volume-max",
                OptionValue::Int(i64::from(audio.max_volume_percent)),
            )
            .map(|option| vec![option]),
        ),
        (
            "video.deinterlace",
            validate("deinterlace", OptionValue::Flag(video.deinterlace)).map(|o| vec![o]),
        ),
        (
            "video.tone_mapping",
            validate(
                "tone-mapping",
                OptionValue::Text(video.tone_mapping.mpv_value()),
            )
            .map(|o| vec![o]),
        ),
    ]
}

/// Why the M2-21 re-select did not finish. The text names no value.
#[derive(Debug)]
enum ReselectError {
    /// The allowlist refused a write. Nothing was queued.
    Rejected(MpvOptionError),
    /// `sid=no` was not admitted, so the track is still on.
    OffNotQueued(MpvError),
    /// `sid=N` was not admitted. The previous track was queued again at once.
    TrackRestored(MpvError),
    /// `sid=N` and its restore were not admitted. The host retries the restore on later frames,
    /// so the track stays off until one is admitted.
    RestorePending(MpvError),
}

impl std::fmt::Display for ReselectError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Rejected(error) => {
                write!(f, "Could not re-select the subtitle track: {error}")
            }
            Self::OffNotQueued(error) => {
                write!(f, "Could not re-select the subtitle track: {error}")
            }
            Self::TrackRestored(error) => write!(
                f,
                "Subtitle re-select was interrupted; the previous track was restored: {error}"
            ),
            Self::RestorePending(error) => write!(
                f,
                "Subtitle re-select was interrupted; the subtitle stays off until its restore is queued: {error}"
            ),
        }
    }
}

/// Run the M2-21 re-select for one position event: `sid=no`, then `sid=N`, both from the one-shot
/// allowlist. The pair is not one libmpv message, so a refused second write would leave subtitles
/// off. In that case `sid=N` is queued again at once; if the queue still refuses it, the restore is
/// kept in `pending_restore` for the host to retry.
fn run_subtitle_reselect<Q: CommandQueue>(
    queue: &Q,
    gate: &mut SubtitleReselectGate,
    pending_restore: &mut Option<ValidatedOption>,
    observation: ReselectObservation,
) -> Result<(), ReselectError> {
    let writes =
        reselect_sid_writes(gate.observe_position(observation)).map_err(ReselectError::Rejected)?;
    // NoAction produces no writes. A re-select is always exactly the off write, then the track.
    let [off, track] = writes.as_slice() else {
        return Ok(());
    };
    queue
        .enqueue(&["set", off.name, off.value.as_str()])
        .map_err(ReselectError::OffNotQueued)?;
    let Err(error) = queue.enqueue(&["set", track.name, track.value.as_str()]) else {
        return Ok(());
    };
    if queue
        .enqueue(&["set", track.name, track.value.as_str()])
        .is_ok()
    {
        return Err(ReselectError::TrackRestored(error));
    }
    *pending_restore = Some(track.clone());
    Err(ReselectError::RestorePending(error))
}

/// Retry a restore the queue refused earlier. Called once per frame until the queue admits it.
fn retry_pending_restore<Q: CommandQueue>(
    queue: &Q,
    pending_restore: &mut Option<ValidatedOption>,
) {
    let Some(restore) = pending_restore.as_ref() else {
        return;
    };
    if queue
        .enqueue(&["set", restore.name, restore.value.as_str()])
        .is_ok()
    {
        *pending_restore = None;
    }
}

#[derive(Clone, Copy)]
pub(crate) enum TrackMenuKind {
    Audio,
    Subtitle,
}

impl TrackMenuKind {
    fn label(self) -> &'static str {
        match self {
            Self::Audio => "audio",
            Self::Subtitle => "subtitle",
        }
    }

    fn track_kind(self) -> TrackKind {
        match self {
            Self::Audio => TrackKind::Audio,
            Self::Subtitle => TrackKind::Subtitle,
        }
    }
}

/// One audio or subtitle menu entry. The value is the track selection the host applies.
pub(crate) type TrackMenuOption = TrackChoice<TrackSelection>;

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct PlaybackChapter {
    pub(crate) index: usize,
    pub(crate) title: String,
    pub(crate) time: Duration,
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct PlaybackControlsSnapshot<'a> {
    pub(crate) position_seconds: Option<f64>,
    pub(crate) duration_seconds: Option<f64>,
    pub(crate) paused: Option<bool>,
    pub(crate) speed_multiplier: Option<f64>,
    /// Observed mpv `volume` in percent, before the boost cap is applied.
    pub(crate) volume_percent: Option<f64>,
    /// Observed mpv `mute`. Session-only (M2-16).
    pub(crate) muted: Option<bool>,
    pub(crate) chapters: &'a [PlaybackChapter],
}

#[derive(Default)]
struct PlaybackControlsState {
    position_seconds: Option<f64>,
    duration_seconds: Option<f64>,
    paused: Option<bool>,
    speed_multiplier: Option<f64>,
    volume_percent: Option<f64>,
    muted: Option<bool>,
    cache_paused: Option<bool>,
    chapters: Vec<PlaybackChapter>,
}

impl PlaybackControlsState {
    fn clear(&mut self) {
        *self = Self::default();
    }

    fn snapshot(&self) -> PlaybackControlsSnapshot<'_> {
        PlaybackControlsSnapshot {
            position_seconds: self.position_seconds,
            duration_seconds: self.duration_seconds,
            paused: self.paused,
            speed_multiplier: self.speed_multiplier,
            volume_percent: self.volume_percent,
            muted: self.muted,
            chapters: &self.chapters,
        }
    }

    fn duration(&self) -> Option<Duration> {
        duration_from_seconds(self.duration_seconds?)
    }

    fn apply_observation(&mut self, property: PlaybackProperty, value: PlaybackPropertyValue) {
        match (property, value) {
            (PlaybackProperty::TimePosition, PlaybackPropertyValue::TimePosition(seconds)) => {
                self.position_seconds =
                    seconds.filter(|value| duration_from_seconds(*value).is_some());
            }
            (PlaybackProperty::Duration, PlaybackPropertyValue::Duration(seconds)) => {
                self.duration_seconds =
                    seconds.filter(|value| duration_from_seconds(*value).is_some());
            }
            (PlaybackProperty::Paused, PlaybackPropertyValue::Paused(paused)) => {
                self.paused = paused;
            }
            (PlaybackProperty::Speed, PlaybackPropertyValue::Speed(speed)) => {
                self.speed_multiplier = speed.filter(|value| value.is_finite() && *value > 0.0);
            }
            (PlaybackProperty::Volume, PlaybackPropertyValue::Volume(percent)) => {
                self.volume_percent = percent.filter(|value| value.is_finite() && *value >= 0.0);
            }
            (PlaybackProperty::Mute, PlaybackPropertyValue::Muted(muted)) => {
                self.muted = muted;
            }
            (PlaybackProperty::CachePaused, PlaybackPropertyValue::CachePaused(paused)) => {
                self.cache_paused = paused;
            }
            _ => {}
        }
    }
}

fn duration_from_seconds(seconds: f64) -> Option<Duration> {
    (seconds.is_finite() && seconds >= 0.0)
        .then(|| Duration::try_from_secs_f64(seconds).ok())
        .flatten()
}

fn resume_position_seconds(ticks: Option<i64>) -> Option<f64> {
    ticks
        .filter(|ticks| *ticks > 0)
        .map(|ticks| ticks as f64 / 10_000_000.0)
}

/// The allowlisted mpv `start` write for a pre-load resume position. `None` resets the option so
/// a later non-resume file does not inherit the previous file's resume time.
fn start_time_option(seconds: Option<f64>) -> Result<ValidatedOption, MpvOptionError> {
    match seconds {
        Some(seconds) => validate("start", OptionValue::Float(seconds)),
        None => validate("start", OptionValue::Text("none")),
    }
}

fn queue_start_time<Q: CommandQueue + ?Sized>(
    queue: &Q,
    seconds: Option<f64>,
) -> Result<(), &'static str> {
    let option = start_time_option(seconds).map_err(|_| "The saved resume position is invalid.")?;
    queue
        .enqueue(&["set", option.name, &option.value])
        .map_err(|_| "Could not apply the saved resume position.")
}

fn resume_position_reached(position: Option<f64>, target: f64) -> bool {
    // A pre-load `start` seek can land slightly ahead of the target (keyframe/snap) and
    // playback only moves forward; treating a past target as settled avoids blocking the
    // playback report forever.
    position.is_some_and(|position| position >= target - 1.0)
}

fn resume_target_past_duration(target: f64, duration_seconds: Option<f64>) -> bool {
    duration_seconds.is_some_and(|duration| duration > 0.0 && target >= duration - 1.0)
}

/// Whether the pre-load resume wait is over. The position check covers the normal landing;
/// the duration check covers a saved target past the end of the file, where the position can
/// never reach the target. The duration arm matters when the Duration property arrived
/// before FileLoaded settled the position (or before the pending resume was recorded), so
/// no later Duration change fires to clear the wait: the settle at FileLoaded and the
/// three-second deadline in `expire_resume_deadline` are the fallbacks for that order.
fn resume_settled(
    position_seconds: Option<f64>,
    duration_seconds: Option<f64>,
    target: f64,
) -> bool {
    resume_position_reached(position_seconds, target)
        || resume_target_past_duration(target, duration_seconds)
}

fn take_track_reply(
    pending: &mut Vec<(u64, TrackMenuKind)>,
    memory: &mut Vec<(u64, TrackMemoryEvent)>,
    request_id: u64,
) -> Option<(TrackMenuKind, Option<TrackMemoryEvent>)> {
    let index = pending.iter().position(|(id, _)| *id == request_id)?;
    let (_, kind) = pending.remove(index);
    let event = memory
        .iter()
        .position(|(id, _)| *id == request_id)
        .map(|index| memory.remove(index).1);
    Some((kind, event))
}

fn playback_end_status(error: i32) -> String {
    if error < 0 {
        format!("Playback ended with libmpv error {error}")
    } else {
        "Playback ended".to_owned()
    }
}

fn playback_end_failed(reason: EndFileReason) -> bool {
    reason == EndFileReason::Error
}

/// A quality replacement normally keeps the Jellyfin report session across the end/start pair.
/// An error end stops it instead, so a failed replacement cannot leave the report open.
fn end_preserves_report(preserve_report: bool, reason: EndFileReason) -> bool {
    preserve_report && !playback_end_failed(reason)
}

fn playback_can_start_report(
    paused: Option<bool>,
    file_loaded: bool,
    playback_restart_seen: bool,
    resume_pending: bool,
) -> bool {
    paused == Some(false) && file_loaded && playback_restart_seen && !resume_pending
}

fn position_ticks_clamped(
    position_seconds: Option<f64>,
    duration_seconds: Option<f64>,
) -> Option<JellyfinTicks> {
    let seconds = position_seconds?;
    if !seconds.is_finite() || seconds < 0.0 {
        return None;
    }
    let duration = duration_seconds
        .filter(|duration| duration.is_finite() && *duration >= 0.0)
        .unwrap_or(seconds);
    JellyfinTicks::from_duration(Duration::try_from_secs_f64(seconds.min(duration)).ok()?)
}

// mpv keeps pause across files. A queued stream replacement owns its own pause plan.
fn reset_pause_after_end(paused: Option<bool>, load_pending: bool) -> bool {
    paused != Some(false) && !load_pending
}

fn stop_reset_speed() -> f64 {
    PlaybackSpeed::Normal.multiplier()
}

fn relative_seek_delta(
    current: Option<Duration>,
    duration: Duration,
    requested_seconds: i64,
) -> f64 {
    let Some(current) = current else {
        return requested_seconds as f64;
    };
    let current = current.min(duration.saturating_sub(Duration::from_secs(1)));
    seek_target(
        current,
        Some(duration),
        SeekRequest::RelativeSeconds(requested_seconds),
    )
    .map(|target| target.as_secs_f64() - current.as_secs_f64())
    .unwrap_or(requested_seconds as f64)
}

fn playback_chapters(
    chapters: impl IntoIterator<Item = (Option<String>, f64)>,
) -> Vec<PlaybackChapter> {
    chapters
        .into_iter()
        .enumerate()
        .filter_map(|(index, (title, seconds))| {
            let time = duration_from_seconds(seconds)?;
            let title = title
                .filter(|title| !title.trim().is_empty())
                .unwrap_or_else(|| format!("Chapter {}", index.saturating_add(1)));
            Some(PlaybackChapter { index, title, time })
        })
        .take(MAX_CONTROL_CHAPTERS)
        .collect()
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ControlsFeedback {
    pub(crate) message: String,
    pub(crate) is_error: bool,
}

impl ControlsFeedback {
    fn info(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
            is_error: false,
        }
    }

    fn error(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
            is_error: true,
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum SyncFeedbackTone {
    Guidance,
    Pending,
    Success,
    Error,
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct SyncFeedback {
    tone: SyncFeedbackTone,
    message: String,
}

impl SyncFeedback {
    fn guidance(message: impl Into<String>) -> Self {
        Self {
            tone: SyncFeedbackTone::Guidance,
            message: message.into(),
        }
    }

    fn pending(message: impl Into<String>) -> Self {
        Self {
            tone: SyncFeedbackTone::Pending,
            message: message.into(),
        }
    }

    fn success(message: impl Into<String>) -> Self {
        Self {
            tone: SyncFeedbackTone::Success,
            message: message.into(),
        }
    }

    fn error(message: impl Into<String>) -> Self {
        Self {
            tone: SyncFeedbackTone::Error,
            message: message.into(),
        }
    }

    pub(crate) fn display(&self) -> (&str, SyncFeedbackTone) {
        (&self.message, self.tone)
    }
}

/// A viewer's explicit track choice, recorded in the per-series language memory (M2-10).
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) enum TrackMemoryEvent {
    Audio(TrackLanguage),
    Subtitle(TrackLanguage),
    SubtitlesOff,
}

/// Settings and per-series memory handed to the host when an item is queued.
pub(crate) struct ItemLoadSettings<'a> {
    pub(crate) audio: &'a AudioSettings,
    pub(crate) playback: &'a PlaybackSettings,
    pub(crate) subtitles: &'a SubtitleSettings,
    pub(crate) video: &'a VideoSettings,
    pub(crate) series_id: Option<String>,
    pub(crate) language_memory: SeriesLanguageMemory,
    pub(crate) external_subtitles: Vec<DownloadedSubtitle>,
    pub(crate) default_embedded_subtitle_ordinal: Option<usize>,
}

/// One-shot state for applying remembered audio after the first track inventory. The item record
/// with the series ID can arrive after the inventory, so an attempt without a series stays open
/// until the series arrives or the viewer picks a track.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum RememberedAudioState {
    #[default]
    Pending,
    AppliedWithoutSeries,
    Applied,
    UserChose,
}

impl RememberedAudioState {
    fn begin_apply(&mut self, has_series: bool) -> bool {
        match self {
            Self::AppliedWithoutSeries if !has_series => false,
            Self::Pending | Self::AppliedWithoutSeries => {
                *self = if has_series {
                    Self::Applied
                } else {
                    Self::AppliedWithoutSeries
                };
                true
            }
            Self::Applied | Self::UserChose => false,
        }
    }

    fn awaiting_series(&self) -> bool {
        matches!(self, Self::Pending | Self::AppliedWithoutSeries)
    }

    fn lock_user_choice(&mut self) {
        *self = Self::UserChose;
    }
}

/// Per-item state for segment skip (M2-08) and remembered tracks (M2-10). Reset on each load.
#[derive(Default)]
struct ItemPlaybackState {
    /// mpv may clear time-pos between accepting Stop and sending EndFile.
    stopped_position_ticks: Option<i64>,
    /// The item whose segments the skipper holds. Segments for any other item are dropped.
    segment_item_id: Option<String>,
    segment_skipper: SegmentSkipper,
    /// Series GUID for an episode. `None` for movies and other non-series items.
    series_id: Option<String>,
    language_memory: SeriesLanguageMemory,
    remembered_audio: RememberedAudioState,
    /// The user's track choice waiting for its libmpv reply: (command id, event).
    pending_track_memory: Vec<(u64, TrackMemoryEvent)>,
    /// Accepted user choices waiting for the item's late series record; dropped with the item.
    deferred_track_memory: Vec<TrackMemoryEvent>,
    /// External subtitle files from Jellyfin PlaybackInfo, queued via `sub-add` on load.
    external_subtitles: Vec<DownloadedSubtitle>,
    /// Whether an external subtitle was marked as selected by Jellyfin's default index.
    had_selected_external_subtitle: bool,
    /// 0-based embedded subtitle ordinal when Jellyfin specifies a default embedded subtitle.
    default_embedded_subtitle_ordinal: Option<usize>,
}

struct PendingMediaLoad<T> {
    command_id: u64,
    generation: Option<u64>,
    relay: Option<T>,
    resume_seconds: Option<f64>,
    post_load_paused: Option<bool>,
    item: ItemPlaybackState,
    /// Reporting metadata for the file this load will start. It travels with the load so a
    /// `StartFile` for one entry can never consume another entry's metadata.
    report_metadata: Option<PlaybackReportMetadata>,
    /// Quality replacements keep the same Jellyfin viewing session across the mpv end/start pair.
    preserve_report: bool,
}

struct MediaLoadState<T> {
    active: Option<T>,
    pending: Option<PendingMediaLoad<T>>,
    active_entry_id: Option<i64>,
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum StreamOpening {
    #[default]
    Idle,
    Waiting(Instant),
    TimedOut,
}

impl StreamOpening {
    fn delay(self, now: Instant) -> Option<Duration> {
        match self {
            Self::Waiting(deadline) => Some(deadline.saturating_duration_since(now)),
            Self::Idle | Self::TimedOut => None,
        }
    }

    fn finish(&mut self, reason: EndFileReason) -> EndFileReason {
        match std::mem::take(self) {
            Self::TimedOut => EndFileReason::Error,
            _ => reason,
        }
    }
}

fn replacement_pause_plan(preserve_paused: Option<bool>) -> (Option<bool>, Option<bool>) {
    match preserve_paused {
        Some(paused) => (Some(true), (!paused).then_some(false)),
        None => (None, None),
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum RelayLoadError {
    Busy,
    Failed(&'static str),
}

pub(crate) struct RelayLoadOptions {
    pub(crate) direct_file_bytes: Option<i64>,
    pub(crate) generation: u64,
    pub(crate) preserve_paused: Option<bool>,
    pub(crate) preserve_report: bool,
}

pub(crate) enum PlaybackLifecycle {
    Loaded(u64),
    CloseUnreportedLiveStream(String),
    End(PlaybackEnd),
    ReplacementLoadFailed { generation: Option<u64> },
}

pub(crate) struct PlaybackEnd {
    pub(crate) reason: EndFileReason,
    pub(crate) item_id: Option<String>,
    pub(crate) was_live: bool,
    pub(crate) generation: Option<u64>,
    pub(crate) was_loaded: bool,
    pub(crate) command_submission_failed: bool,
    /// Last observed position, for reopening a file that failed mid-stream.
    pub(crate) position_ticks: Option<i64>,
}

impl<T> Default for MediaLoadState<T> {
    fn default() -> Self {
        Self {
            active: None,
            pending: None,
            active_entry_id: None,
        }
    }
}

impl<T> MediaLoadState<T> {
    fn started(&mut self, entry_id: Option<i64>) -> Option<PendingMediaLoad<T>> {
        let mut load = self.pending.take();
        if let Some(load) = load.as_mut() {
            self.active = load.relay.take();
        }
        self.active_entry_id = entry_id;
        load
    }

    fn ended(&mut self, entry_id: Option<i64>) -> bool {
        if let (Some(active), Some(ended)) = (self.active_entry_id, entry_id)
            && active != ended
        {
            return false;
        }
        self.active_entry_id = None;
        self.active = None;
        true
    }

    fn reject_command(&mut self, command_id: u64) -> Option<PendingMediaLoad<T>> {
        if self
            .pending
            .as_ref()
            .is_none_or(|load| load.command_id != command_id)
        {
            return None;
        }
        self.pending.take()
    }

    fn load_segments(
        &mut self,
        active: &mut ItemPlaybackState,
        item_id: &str,
        segments: Vec<MediaSegment>,
    ) {
        if let Some(pending) = self.pending.as_mut()
            && pending.item.segment_item_id.as_deref() == Some(item_id)
        {
            pending.item.segment_skipper.load(item_id, segments);
        } else if active.segment_item_id.as_deref() == Some(item_id) {
            active.segment_skipper.load(item_id, segments);
        }
    }
}

pub(crate) struct MpvHost<'session> {
    session: Option<&'session MpvSession>,
    renderer: Option<MpvRenderer<'session>>,
    media_load: MediaLoadState<RelayHandle>,
    status: String,
    file_loaded: bool,
    file_loading: bool,
    first_frame_rendered: bool,
    playback_events: std::collections::VecDeque<PlaybackLifecycle>,
    active_generation: Option<u64>,
    stream_opening: StreamOpening,
    playback_restart_seen: bool,
    subtitle_track_observation: Option<ObservationId>,
    subtitle_delay_observation: Option<ObservationId>,
    playback_position_observation: Option<ObservationId>,
    playback_paused_observation: Option<ObservationId>,
    playback_duration_observation: Option<ObservationId>,
    playback_speed_observation: Option<ObservationId>,
    playback_volume_observation: Option<ObservationId>,
    playback_mute_observation: Option<ObservationId>,
    playback_cache_observation: Option<ObservationId>,
    subtitle_track_id: Option<i64>,
    /// The subtitle track kept selected while subtitles are hidden. Hiding writes
    /// `sub-visibility`, not `sid`, so showing again does not rebuffer.
    subtitle_visibility: SubtitleVisibility,
    subtitle_delay_seconds: Option<f64>,
    controls: PlaybackControlsState,
    chapter_list_request: Option<u64>,
    /// The `screenshot-to-file` command whose reply has not arrived yet.
    screenshot_command: Option<u64>,
    /// libmpv's reply code for the last requested screenshot; taken by the host for its notice.
    screenshot_result: Option<i32>,
    controls_feedback: Option<ControlsFeedback>,
    sync_play_speed_locked: bool,
    track_inventory: Option<TrackInventory>,
    track_inventory_request: Option<u64>,
    track_inventory_attempts: u8,
    track_feedback: Option<String>,
    pending_track_selection: Vec<(u64, TrackMenuKind)>,
    /// A `sub-add` of a downloaded subtitle; its reply refreshes the track list.
    pending_subtitle_add: Option<u64>,
    /// Set only at launch by the debug QA host; normal product sessions report as usual.
    reporting_enabled: bool,
    report_metadata: Option<PlaybackReportMetadata>,
    report_session: Option<PlaybackReportSessionId>,
    report_started_at: Option<Instant>,
    report_nonzero_sent: bool,
    pending_resume_seconds: Option<f64>,
    /// After FileLoaded, stop waiting for the pre-load seek to reach the saved position.
    resume_settle_deadline: Option<Instant>,
    pending_post_load_paused: Option<bool>,
    pending_retry_track: Option<(TrackMenuKind, TrackSelection)>,
    playback_seek_pending: bool,
    next_report_generation: u64,
    report_scheduler: Option<PlaybackReportScheduler>,
    report_actions: ReportHandoff,
    sync_controller: SubtitleSyncController,
    sync_feedback: SyncFeedback,
    capability_snapshot_request: Option<u64>,
    media_info: MediaInfoState,
    /// Set while the saved settings ask for refresh-rate matching: whether to avoid 25 and 30 Hz.
    display_match: Option<bool>,
    /// The stream snapshot read that finds the frame rate for display matching.
    content_rate_request: Option<u64>,
    /// The frame rate found for the current file, taken once by the host.
    content_rate: Option<(f64, bool)>,
    /// The stream snapshot read that finds the native video frame size for 1:1 sizing.
    video_frame_request: Option<u64>,
    /// The native frame size of the current file, once read. Cleared when a file starts.
    video_frame_size: Option<(u32, u32)>,
    /// A completed frame-size read the host has not taken; `Some(None)` means it was unknown.
    video_frame_result: Option<Option<(u32, u32)>>,
    device_profile: Option<DeviceProfile>,
    /// Output devices mpv listed in the capability probe, handed to the Settings page once.
    audio_devices: Option<Vec<String>>,
    /// Last equalizer and filter values written to the player, so a settings change writes only
    /// what moved, and when (a slider drag is applied at most every [`AUDIO_FILTER_APPLY_GAP`]).
    audio_filters: AudioFilterSync,
    /// The subtitle settings snapshot already queued for the current file.
    subtitle_style: SubtitleStyleSync,
    capability_warning: Option<ProbeWarning>,
    gpu_identity: String,
    driver_identity: String,
    /// What libmpv reported about itself, for the About page.
    identity: Option<RuntimeIdentity>,
    policy: PlaybackPolicyState,
    item: ItemPlaybackState,
    /// Track choices the viewer made, with the series they belong to. Drained once per frame.
    track_memory_events: Vec<(Option<String>, TrackMemoryEvent)>,
}

/// Per-item subtitle and track state that the playback policy needs between mpv events.
#[derive(Default)]
struct PlaybackPolicyState {
    /// The offset requested by the last `[` or `]` press. mpv's own `sub-delay` may lag behind
    /// it, so the next press starts from this value. Cleared once mpv reports the same delay.
    pending_subtitle_offset: Option<SubtitleOffset>,
    /// One-shot re-select gate for the current item.
    reselect_gate: SubtitleReselectGate,
    /// True once the viewer picked a subtitle track for this item.
    subtitle_user_choice: bool,
    /// The secondary subtitle track, when one is set.
    secondary_subtitle: Option<SubtitleTrackId>,
    secondary_known: bool,
    pending_secondary: Option<(u64, Option<u64>, Option<SubtitleTrackId>)>,
    secondary_read: Option<(u64, Option<u64>)>,
    /// `sid` = the track, queued again after a refused M2-21 write. Retried each frame until the
    /// queue admits it. Cleared when the viewer picks a subtitle or the item changes.
    pending_sid_restore: Option<ValidatedOption>,
    /// Stateful two-anchor framerate drift calibrator for the current item.
    drift_calibrator: TwoAnchorDriftCalibrator,
    /// Active `sub-speed` multiplier when different from `1.0`.
    subtitle_speed: Option<f64>,
}

impl PlaybackPolicyState {
    fn finish_secondary_read(
        &mut self,
        request_id: u64,
        generation: Option<u64>,
        value: Result<Option<i64>, ()>,
    ) -> Option<bool> {
        if self.secondary_read.is_none_or(|(id, _)| id != request_id) {
            return None;
        }
        let (_, read_generation) = self.secondary_read.take()?;
        if read_generation != generation {
            return None;
        }
        match value {
            Ok(id) => {
                self.secondary_subtitle = id.map(SubtitleTrackId::new);
                self.secondary_known = true;
                Some(true)
            }
            Err(()) => {
                self.secondary_subtitle = None;
                self.secondary_known = false;
                Some(false)
            }
        }
    }

    fn reset_item(&mut self) {
        self.pending_subtitle_offset = None;
        self.reselect_gate = SubtitleReselectGate::new();
        self.subtitle_user_choice = false;
        self.secondary_subtitle = None;
        self.secondary_known = false;
        self.pending_secondary = None;
        self.secondary_read = None;
        self.pending_sid_restore = None;
        self.drift_calibrator.reset();
        self.subtitle_speed = None;
    }
}

/// The answer to a request for the native video frame size used by 1:1 window sizing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum VideoFrameSizeRequest {
    /// The current file's decoded frame size, in pixels.
    Known((u32, u32)),
    /// libmpv is reading the size; the result arrives through the event queue.
    Pending,
    /// Nothing is loaded, or the size cannot be read.
    Unavailable,
}

/// The `loadfile` arguments for an admitted stream address. The full address goes only to
/// libmpv; UI state and logs use [`StreamUrl::redacted`].
fn stream_url_load_arguments(url: &StreamUrl) -> [&str; 3] {
    ["loadfile", url.as_str(), "replace"]
}

/// User-visible status for a direct stream load. It never includes the path or query.
fn stream_url_load_status(url: &StreamUrl) -> String {
    format!("Loading stream {}", url.redacted())
}

/// Queues the stream address's `loadfile` and returns its libmpv command id. `MpvSession`
/// implements it; tests use a recording queue to check the exact arguments without libmpv.
trait StreamUrlQueue {
    fn queue_loadfile(&self, arguments: &[&str]) -> Result<u64, MpvError>;
}

impl StreamUrlQueue for MpvSession {
    fn queue_loadfile(&self, arguments: &[&str]) -> Result<u64, MpvError> {
        self.command(arguments).map(CommandId::get)
    }
}

fn queue_stream_url_load<Q: StreamUrlQueue + ?Sized>(
    queue: &Q,
    url: &StreamUrl,
) -> Result<u64, &'static str> {
    queue
        .queue_loadfile(&stream_url_load_arguments(url))
        .map_err(|_| "Could not queue the stream address in libmpv.")
}

impl<'session> MpvHost<'session> {
    pub(crate) fn session(&self) -> Option<&'session MpvSession> {
        self.session
    }

    pub(crate) fn inactive(runtime_error: Option<String>) -> Self {
        let capability_warning = runtime_error
            .as_ref()
            .map(|_| ProbeWarning::RuntimeUnavailable);
        Self {
            session: None,
            renderer: None,
            media_load: MediaLoadState::default(),
            status: runtime_error.unwrap_or_default(),
            file_loaded: false,
            file_loading: false,
            first_frame_rendered: false,
            playback_events: std::collections::VecDeque::new(),
            active_generation: None,
            stream_opening: StreamOpening::Idle,
            playback_restart_seen: false,
            subtitle_track_observation: None,
            subtitle_delay_observation: None,
            playback_position_observation: None,
            playback_paused_observation: None,
            playback_duration_observation: None,
            playback_speed_observation: None,
            playback_volume_observation: None,
            playback_mute_observation: None,
            playback_cache_observation: None,
            subtitle_track_id: None,
            subtitle_visibility: SubtitleVisibility::default(),
            subtitle_delay_seconds: None,
            controls: PlaybackControlsState::default(),
            chapter_list_request: None,
            screenshot_command: None,
            screenshot_result: None,
            controls_feedback: None,
            sync_play_speed_locked: false,
            track_inventory: None,
            track_inventory_request: None,
            track_inventory_attempts: 0,
            track_feedback: None,
            pending_track_selection: Vec::new(),
            pending_subtitle_add: None,
            reporting_enabled: true,
            report_metadata: None,
            report_session: None,
            report_started_at: None,
            report_nonzero_sent: false,
            pending_resume_seconds: None,
            resume_settle_deadline: None,
            pending_post_load_paused: None,
            pending_retry_track: None,
            playback_seek_pending: false,
            next_report_generation: 0,
            report_scheduler: playback_report_scheduler(true),
            report_actions: ReportHandoff::default(),
            sync_controller: SubtitleSyncController::new(),
            sync_feedback: SyncFeedback::guidance(
                "Load media with a selectable subtitle track to sync it.",
            ),
            capability_snapshot_request: None,
            media_info: MediaInfoState::default(),
            display_match: None,
            content_rate_request: None,
            content_rate: None,
            video_frame_request: None,
            video_frame_size: None,
            video_frame_result: None,
            device_profile: None,
            audio_devices: None,
            audio_filters: AudioFilterSync::default(),
            subtitle_style: SubtitleStyleSync::default(),
            capability_warning,
            gpu_identity: String::new(),
            driver_identity: String::new(),
            identity: None,
            policy: PlaybackPolicyState::default(),
            item: ItemPlaybackState::default(),
            track_memory_events: Vec::new(),
        }
    }

    pub(crate) fn new(
        session: &'session MpvSession,
        provider: Arc<HostGlContextProvider>,
        repaint_proxy: EventLoopProxy<crate::HostEvent>,
        gpu_identity: String,
        driver_identity: String,
    ) -> Self {
        let subtitle_track_observation = session
            .observe_property(PlaybackProperty::SubtitleTrackId)
            .ok();
        let subtitle_delay_observation = session
            .observe_property(PlaybackProperty::SubtitleDelay)
            .ok();
        let playback_position_observation = session
            .observe_property(PlaybackProperty::TimePosition)
            .ok();
        let playback_paused_observation = session.observe_property(PlaybackProperty::Paused).ok();
        let playback_duration_observation =
            session.observe_property(PlaybackProperty::Duration).ok();
        let playback_speed_observation = session.observe_property(PlaybackProperty::Speed).ok();
        let playback_volume_observation = session.observe_property(PlaybackProperty::Volume).ok();
        let playback_mute_observation = session.observe_property(PlaybackProperty::Mute).ok();
        let playback_cache_observation =
            session.observe_property(PlaybackProperty::CachePaused).ok();
        let capability_snapshot_request = session.request_capability_snapshot().ok();
        let capability_warning = capability_snapshot_request
            .is_none()
            .then_some(ProbeWarning::RuntimeUnavailable);

        let notifier: Arc<dyn RepaintNotifier> = Arc::new(move || {
            let _ = repaint_proxy.send_event(crate::HostEvent::MpvRepaint);
        });
        let renderer = match MpvRenderer::create(
            session,
            provider,
            notifier,
            BackendSelection::OpenGlLibMpv,
        ) {
            Ok(renderer) => renderer,
            Err(error) => {
                tracing::warn!("libmpv OpenGL renderer unavailable: {error}");
                return Self {
                    session: Some(session),
                    renderer: None,
                    media_load: MediaLoadState::default(),
                    status: format!("libmpv OpenGL renderer unavailable: {error}"),
                    file_loaded: false,
                    file_loading: false,
                    first_frame_rendered: false,
                    playback_events: std::collections::VecDeque::new(),
                    active_generation: None,
                    stream_opening: StreamOpening::Idle,
                    playback_restart_seen: false,
                    subtitle_track_observation,
                    subtitle_delay_observation,
                    playback_position_observation,
                    playback_paused_observation,
                    playback_duration_observation,
                    playback_speed_observation,
                    playback_volume_observation,
                    playback_mute_observation,
                    playback_cache_observation,
                    subtitle_track_id: None,
                    subtitle_visibility: SubtitleVisibility::default(),
                    subtitle_delay_seconds: None,
                    controls: PlaybackControlsState::default(),
                    chapter_list_request: None,
                    screenshot_command: None,
                    screenshot_result: None,
                    controls_feedback: None,
                    sync_play_speed_locked: false,
                    track_inventory: None,
                    track_inventory_request: None,
                    track_inventory_attempts: 0,
                    track_feedback: None,
                    pending_track_selection: Vec::new(),
                    pending_subtitle_add: None,
                    reporting_enabled: true,
                    report_metadata: None,
                    report_session: None,
                    report_started_at: None,
                    report_nonzero_sent: false,
                    pending_resume_seconds: None,
                    resume_settle_deadline: None,
                    pending_post_load_paused: None,
                    pending_retry_track: None,
                    playback_seek_pending: false,
                    next_report_generation: 0,
                    report_scheduler: playback_report_scheduler(true),
                    report_actions: ReportHandoff::default(),
                    sync_controller: SubtitleSyncController::new(),
                    sync_feedback: SyncFeedback::guidance(
                        "Load media with a selectable subtitle track to sync it.",
                    ),
                    capability_snapshot_request,
                    media_info: MediaInfoState::default(),
                    display_match: None,
                    content_rate_request: None,
                    content_rate: None,
                    video_frame_request: None,
                    video_frame_size: None,
                    video_frame_result: None,
                    device_profile: None,
                    audio_devices: None,
                    audio_filters: AudioFilterSync::default(),
                    subtitle_style: SubtitleStyleSync::default(),
                    capability_warning,
                    gpu_identity,
                    driver_identity,
                    identity: None,
                    policy: PlaybackPolicyState::default(),
                    item: ItemPlaybackState::default(),
                    track_memory_events: Vec::new(),
                };
            }
        };

        Self {
            session: Some(session),
            renderer: Some(renderer),
            media_load: MediaLoadState::default(),
            status: "OpenGL video surface ready; no media loaded".into(),
            file_loaded: false,
            file_loading: false,
            first_frame_rendered: false,
            playback_events: std::collections::VecDeque::new(),
            active_generation: None,
            stream_opening: StreamOpening::Idle,
            playback_restart_seen: false,
            subtitle_track_observation,
            subtitle_delay_observation,
            playback_position_observation,
            playback_paused_observation,
            playback_duration_observation,
            playback_speed_observation,
            playback_volume_observation,
            playback_mute_observation,
            playback_cache_observation,
            subtitle_track_id: None,
            subtitle_visibility: SubtitleVisibility::default(),
            subtitle_delay_seconds: None,
            controls: PlaybackControlsState::default(),
            chapter_list_request: None,
            screenshot_command: None,
            screenshot_result: None,
            controls_feedback: None,
            sync_play_speed_locked: false,
            track_inventory: None,
            track_inventory_request: None,
            track_inventory_attempts: 0,
            track_feedback: None,
            pending_track_selection: Vec::new(),
            pending_subtitle_add: None,
            reporting_enabled: true,
            report_metadata: None,
            report_session: None,
            report_started_at: None,
            report_nonzero_sent: false,
            pending_resume_seconds: None,
            resume_settle_deadline: None,
            pending_post_load_paused: None,
            pending_retry_track: None,
            playback_seek_pending: false,
            next_report_generation: 0,
            report_scheduler: playback_report_scheduler(true),
            report_actions: ReportHandoff::default(),
            sync_controller: SubtitleSyncController::new(),
            sync_feedback: SyncFeedback::guidance(
                "Load media with a selectable subtitle track to sync it.",
            ),
            capability_snapshot_request,
            media_info: MediaInfoState::default(),
            display_match: None,
            content_rate_request: None,
            content_rate: None,
            video_frame_request: None,
            video_frame_size: None,
            video_frame_result: None,
            device_profile: None,
            audio_devices: None,
            audio_filters: AudioFilterSync::default(),
            subtitle_style: SubtitleStyleSync::default(),
            capability_warning,
            gpu_identity,
            driver_identity,
            identity: None,
            policy: PlaybackPolicyState::default(),
            item: ItemPlaybackState::default(),
            track_memory_events: Vec::new(),
        }
    }

    /// Queue a local file: the command-line file at startup, or a committed download when
    /// `generation` is set.
    ///
    /// The decode and layout settings come from the same accessors as the relay path. hwdec
    /// and the layout writes are queued before loadfile because mpv reads them when the file
    /// opens (M2-20, M2-22). A `generation` correlates the later FileLoaded and EndFile events
    /// with the app request; it does not add reporting metadata, so local playback never
    /// starts a server report.
    pub(crate) fn load_local_media(
        &mut self,
        local_media: Result<Option<String>, String>,
        generation: Option<u64>,
        resume_ticks: Option<i64>,
        relay: Option<RelayHandle>,
        video: &VideoSettings,
        subtitles: &SubtitleSettings,
    ) -> Result<(), &'static str> {
        match local_media {
            Ok(Some(path)) => {
                let Some(session) = self.session else {
                    return Err("The player is not available.");
                };
                if self.media_load.pending.is_some() {
                    self.status = "A media load is already pending.".into();
                    return Err("A media load is already pending.");
                }
                if let Err(error) = self.sync_controller.reset_subtitle_delay(session) {
                    self.sync_feedback = subtitle_delay_error(error);
                }
                queue_hwdec(session, video.decode_mode);
                queue_stream_buffer(session, None);
                let resume_seconds = resume_position_seconds(resume_ticks);
                if let Err(error) = queue_start_time(session, resume_seconds) {
                    self.status = error.into();
                    return Err(error);
                }
                for (setting, options) in local_file_layout_options(video, subtitles) {
                    queue_validated(session, setting, options);
                }
                self.subtitle_style.seed(subtitles);
                match session.command(&["loadfile", &path, "replace"]) {
                    Ok(command) => {
                        self.media_load.pending = Some(PendingMediaLoad {
                            command_id: command.get(),
                            generation,
                            relay,
                            resume_seconds,
                            post_load_paused: None,
                            item: ItemPlaybackState::default(),
                            report_metadata: None,
                            preserve_report: false,
                        });
                        self.file_loading = true;
                        self.first_frame_rendered = false;
                        self.status = "Loading local media".into();
                        Ok(())
                    }
                    Err(error) => {
                        self.status = format!("Could not queue local media: {error}");
                        Err("Could not queue local media.")
                    }
                }
            }
            Ok(None) => Ok(()),
            Err(error) => {
                self.status = error;
                Err("The local media path was rejected.")
            }
        }
    }

    /// Queues every settings-driven write that mpv reads when a file opens: passthrough, subtitle
    /// timing, sync mode, audio, video and subtitle layout, and hwdec.
    fn queue_load_settings(
        &mut self,
        session: &MpvSession,
        load: &ItemLoadSettings<'_>,
        resume_seconds: Option<f64>,
    ) -> Result<(), &'static str> {
        queue_start_time(session, resume_seconds)?;
        self.display_match = load
            .video
            .refresh_rate_auto_switch
            .then_some(load.video.refresh_rate_avoid_25_30_hz);
        session
            .apply_audio_passthrough(load.audio)
            .map_err(|_| "Could not apply audio passthrough settings before playback.")?;
        self.sync_controller
            .reset_subtitle_delay(session)
            .map_err(|_| "Could not reset subtitle timing before playback.")?;
        self.policy.drift_calibrator.reset();
        self.policy.subtitle_speed = None;
        let _ = queue_subtitle_speed(session, 1.0);
        // The secondary position is a global mpv option, so it is set before the file loads.
        // A refusal is logged, not shown: the feedback line is cleared when the file starts.
        if let Err(error) = session.apply_secondary_subtitle_position(Some(i64::from(
            load.subtitles.secondary_position_percent,
        ))) {
            tracing::warn!(%error, "secondary subtitle position was not queued");
        }
        // The sync mode is a global mpv option too (M2-22). The setting's spelling passes the
        // video-sync allowlist entry before it is queued, so a refused value is logged, not sent.
        match validate(
            "video-sync",
            OptionValue::Text(video_sync_for_sync_mode(load.playback.sync_mode)),
        ) {
            Ok(option) => {
                if let Err(error) = session.command(&["set", option.name, &option.value]) {
                    tracing::warn!(%error, "video sync mode was not queued");
                }
            }
            Err(error) => tracing::warn!(%error, "video sync mode rejected by the mpv allowlist"),
        }
        for (setting, options) in pre_load_options(
            load.audio,
            load.playback,
            load.video,
            self.sync_play_speed_locked,
        ) {
            queue_validated(session, setting, options);
        }
        for (setting, options) in video_layout_options(load.video) {
            queue_validated(session, setting, options);
        }
        for (setting, options) in subtitle_layout_options(load.subtitles) {
            queue_validated(session, setting, options);
        }
        self.subtitle_style.seed(load.subtitles);
        queue_hwdec(session, load.video.decode_mode);
        Ok(())
    }

    /// Plays a typed stream address directly. It is not a Jellyfin item: no relay, no playback
    /// reports, no segments and no remembered tracks. The address was checked by
    /// [`StreamUrl::parse`] (https, or http to a private host, no credentials) and the player's
    /// own start-up options already refuse redirects and scripts.
    pub(crate) fn load_stream_url(
        &mut self,
        url: &StreamUrl,
        load: ItemLoadSettings<'_>,
    ) -> Result<(), &'static str> {
        if self.renderer.is_none() {
            return Err("The libmpv video renderer is unavailable.");
        }
        if self.media_load.pending.is_some() {
            return Err("A media load is already pending. Try again shortly.");
        }
        let Some(session) = self.session else {
            return Err("libmpv is unavailable.");
        };
        self.queue_load_settings(session, &load, None)?;
        queue_stream_buffer(session, None);
        let command_id = queue_stream_url_load(session, url)?;
        self.media_load.pending = Some(PendingMediaLoad {
            command_id,
            generation: None,
            relay: None,
            resume_seconds: None,
            post_load_paused: None,
            item: ItemPlaybackState::default(),
            report_metadata: None,
            preserve_report: false,
        });
        self.file_loading = true;
        self.first_frame_rendered = false;
        self.status = stream_url_load_status(url);
        self.sync_controller.reset();
        self.policy.reset_item();
        self.pending_retry_track = None;
        self.subtitle_track_id = None;
        self.subtitle_visibility = SubtitleVisibility::default();
        self.subtitle_delay_seconds = None;
        Ok(())
    }

    pub(crate) fn load_relay(
        &mut self,
        url: RelayPlaybackUrl,
        relay: RelayHandle,
        report_metadata: PlaybackReportMetadata,
        resume_position_ticks: Option<i64>,
        options: RelayLoadOptions,
        load: ItemLoadSettings<'_>,
    ) -> Result<(), RelayLoadError> {
        if self.renderer.is_none() {
            return Err(RelayLoadError::Failed(
                "The libmpv video renderer is unavailable.",
            ));
        }
        if self.media_load.pending.is_some() {
            return Err(RelayLoadError::Busy);
        }
        let Some(session) = self.session else {
            return Err(RelayLoadError::Failed("libmpv is unavailable."));
        };
        let resume_seconds = if report_metadata.live_stream_id.is_none() {
            resume_position_seconds(resume_position_ticks)
        } else {
            None
        };
        queue_stream_buffer(session, options.direct_file_bytes);
        self.queue_load_settings(session, &load, resume_seconds)
            .map_err(RelayLoadError::Failed)?;
        let (pause_before_load, pause_after_load) = replacement_pause_plan(options.preserve_paused);
        if pause_before_load.is_some() {
            session.set_paused(true).map_err(|_| {
                RelayLoadError::Failed("Could not preserve the playback pause state.")
            })?;
            if pause_after_load.is_some() {
                self.controls_feedback = Some(ControlsFeedback::info(
                    "Updating stream quality; resuming playback…",
                ));
            }
        }
        let command = match session.command(&["loadfile", url.as_str(), "replace"]) {
            Ok(command) => command,
            Err(_) => {
                if pause_after_load.is_some() {
                    let _ = session.set_paused(false);
                }
                return Err(RelayLoadError::Failed(
                    "Could not queue the server stream in libmpv.",
                ));
            }
        };
        self.media_load.pending = Some(PendingMediaLoad {
            command_id: command.get(),
            generation: Some(options.generation),
            relay: Some(relay),
            resume_seconds,
            post_load_paused: pause_after_load,
            item: ItemPlaybackState {
                segment_item_id: Some(report_metadata.item_id.clone()),
                series_id: load.series_id,
                language_memory: load.language_memory,
                had_selected_external_subtitle: load
                    .external_subtitles
                    .iter()
                    .any(|subtitle| subtitle.select),
                external_subtitles: load.external_subtitles,
                default_embedded_subtitle_ordinal: load.default_embedded_subtitle_ordinal,
                ..ItemPlaybackState::default()
            },
            report_metadata: Some(report_metadata),
            preserve_report: options.preserve_report,
        });
        self.file_loading = true;
        self.first_frame_rendered = false;
        self.status = "Loading the Jellyfin stream through the local relay".into();
        self.sync_controller.reset();
        self.policy.reset_item();
        self.pending_retry_track = None;
        self.subtitle_track_id = None;
        self.subtitle_visibility = SubtitleVisibility::default();
        self.subtitle_delay_seconds = None;
        Ok(())
    }

    pub(crate) fn render_if_due(&mut self, target: FboTarget) -> Result<FrameDecision, MpvError> {
        match self.renderer.as_mut() {
            Some(renderer) => renderer.render_if_due(target),
            None => Ok(FrameDecision::NoFrame),
        }
    }

    pub(crate) fn report_swap(&mut self) -> Result<(), MpvError> {
        match self.renderer.as_mut() {
            Some(renderer) => renderer.report_swap(),
            None => Ok(()),
        }
    }

    pub(crate) fn poll_events(&mut self) {
        let Some(session) = self.session else {
            return;
        };
        self.expire_resume_deadline();
        retry_pending_restore(session, &mut self.policy.pending_sid_restore);
        self.refresh_media_info(session);
        while let Some(event) = session.try_event() {
            match event.kind {
                EventKind::StreamSnapshotReady
                    if Some(event.request_id) == self.video_frame_request =>
                {
                    self.video_frame_request = None;
                    self.video_frame_size = session
                        .take_stream_snapshot(event.request_id)
                        .as_ref()
                        .and_then(stream_video_frame_size);
                    self.video_frame_result = Some(self.video_frame_size);
                }
                EventKind::StreamSnapshotReady
                    if Some(event.request_id) == self.content_rate_request =>
                {
                    self.content_rate_request = None;
                    let avoid = self.display_match;
                    let rate =
                        session
                            .take_stream_snapshot(event.request_id)
                            .and_then(|snapshot| {
                                mpv_render_proof::available_text(&snapshot.frame_rate)
                                    .and_then(|text| text.trim().parse::<f64>().ok())
                            });
                    if let (Some(avoid), Some(rate)) = (avoid, rate) {
                        self.content_rate = Some((rate, avoid));
                    }
                }
                EventKind::StreamSnapshotReady
                    if self.media_info.is_waiting_for(event.request_id) =>
                {
                    let snapshot = session.take_stream_snapshot(event.request_id);
                    self.media_info.read_finished(snapshot);
                }
                EventKind::FileLoaded if self.stream_opening != StreamOpening::TimedOut => {
                    self.stream_opening = StreamOpening::Idle;
                    self.file_loaded = true;
                    self.file_loading = false;
                    if let Some(generation) = self.active_generation {
                        self.playback_events
                            .push_back(PlaybackLifecycle::Loaded(generation));
                    }
                    self.status = if self.report_metadata.is_some() {
                        "Jellyfin stream is loaded".into()
                    } else {
                        "Media is loaded in libmpv".into()
                    };
                    self.settle_resume_position();
                    if self.pending_resume_seconds.is_some()
                        && self.resume_settle_deadline.is_none()
                    {
                        self.resume_settle_deadline = Some(Instant::now() + Duration::from_secs(3));
                    }
                    self.apply_pending_post_load_paused(session);
                    self.maybe_start_playback_report();
                    if self.display_match.is_some() {
                        self.content_rate_request = session.request_stream_snapshot().ok();
                    }
                    self.request_track_inventory();
                    for subtitle in std::mem::take(&mut self.item.external_subtitles) {
                        self.queue_external_subtitle(
                            session,
                            &subtitle.path,
                            subtitle.title.as_deref(),
                            subtitle.language.as_deref(),
                            subtitle.select,
                            false,
                        );
                    }
                    self.request_chapter_list();
                    // StartFile cleared the controls. Pause, speed, volume and mute keep their
                    // values across a file load, so mpv sends no change event; read them once so
                    // the pause button, speed menu, volume slider and mute button know their state.
                    for property in [
                        PlaybackProperty::Paused,
                        PlaybackProperty::Speed,
                        PlaybackProperty::Volume,
                        PlaybackProperty::Mute,
                        PlaybackProperty::CachePaused,
                    ] {
                        let _ = session.request_property(property);
                    }
                }
                EventKind::PropertyReadReply { property, value }
                    if matches!(
                        property,
                        PlaybackProperty::Paused
                            | PlaybackProperty::Speed
                            | PlaybackProperty::Volume
                            | PlaybackProperty::Mute
                            | PlaybackProperty::CachePaused
                    ) =>
                {
                    #[cfg(debug_assertions)]
                    crate::debug_harness::log_if_changed(
                        &format!("mpv read {property:?}"),
                        &format!("{value:?} error={}", event.error),
                    );
                    if event.error >= 0 {
                        self.controls.apply_observation(property, value);
                    }
                }
                EventKind::StartFile { playlist_entry_id } => {
                    let preserve_report = self
                        .media_load
                        .pending
                        .as_ref()
                        .is_some_and(|load| load.preserve_report);
                    self.file_loaded = false;
                    self.file_loading = true;
                    self.first_frame_rendered = false;
                    self.media_info.clear_snapshot();
                    self.content_rate_request = None;
                    self.content_rate = None;
                    // The frame size belongs to one file; never size the next window with it.
                    self.video_frame_request = None;
                    self.video_frame_size = None;
                    self.video_frame_result = None;
                    self.playback_restart_seen = false;
                    if !preserve_report {
                        self.stop_playback_report(false);
                    }
                    if let Some(load) = self.media_load.started(playlist_entry_id) {
                        self.active_generation = load.generation;
                        self.pending_resume_seconds = load.resume_seconds;
                        self.resume_settle_deadline = None;
                        self.pending_post_load_paused = load.post_load_paused;
                        self.item = load.item;
                        self.report_metadata = load.report_metadata;
                    } else {
                        self.active_generation = None;
                        self.pending_post_load_paused = None;
                        self.report_metadata = None;
                    }
                    self.stream_opening = if self.media_load.active.is_some() {
                        StreamOpening::Waiting(Instant::now() + SERVER_OPEN_TIMEOUT)
                    } else {
                        StreamOpening::Idle
                    };
                    if !preserve_report {
                        self.report_session = self.next_report_session();
                        self.report_started_at = None;
                        self.report_nonzero_sent = false;
                    }
                    self.playback_seek_pending = false;
                    self.controls.clear();
                    self.chapter_list_request = None;
                    self.controls_feedback = None;
                    self.track_inventory = None;
                    self.pending_retry_track = None;
                    self.track_inventory_request = None;
                    self.track_inventory_attempts = 0;
                    self.track_feedback = None;
                    self.pending_track_selection.clear();
                    self.item.pending_track_memory.clear();
                    self.reset_subtitle_state();
                }
                EventKind::EndFile {
                    reason,
                    playlist_entry_id,
                } => {
                    let preserve_report = self
                        .media_load
                        .pending
                        .as_ref()
                        .is_some_and(|load| load.preserve_report);
                    if !self.media_load.ended(playlist_entry_id) {
                        continue;
                    }
                    let open_timed_out = self.stream_opening == StreamOpening::TimedOut;
                    let reason = self.stream_opening.finish(reason);
                    let end = PlaybackEnd {
                        reason,
                        generation: self.active_generation.take(),
                        was_loaded: self.file_loaded,
                        command_submission_failed: false,
                        position_ticks: self.item.stopped_position_ticks.take().or_else(|| {
                            self.file_loaded
                                .then(|| self.playback_position_ticks())
                                .flatten()
                                .map(JellyfinTicks::as_ticks)
                        }),
                        item_id: self
                            .report_metadata
                            .as_ref()
                            .map(|metadata| metadata.item_id.clone()),
                        was_live: self
                            .report_metadata
                            .as_ref()
                            .is_some_and(|metadata| metadata.live_stream_id.is_some()),
                    };
                    self.playback_events.push_back(PlaybackLifecycle::End(end));
                    if !open_timed_out {
                        self.status = playback_end_status(event.error);
                    }
                    self.media_info.close();
                    // EndFile is the point at which mpv has stopped consuming
                    // the relay URL. Dropping the handle requests listener shutdown.
                    self.file_loaded = false;
                    self.file_loading = false;
                    self.first_frame_rendered = false;
                    self.playback_restart_seen = false;
                    let failed = playback_end_failed(reason);
                    if !end_preserves_report(preserve_report, reason) {
                        self.stop_playback_report(failed);
                    }
                    if failed && let Some(load) = self.media_load.pending.as_mut() {
                        // The preserved session was stopped; a later start must open a fresh one.
                        load.preserve_report = false;
                    }
                    self.pending_resume_seconds = None;
                    self.resume_settle_deadline = None;
                    self.playback_seek_pending = false;
                    let reset_pause = reset_pause_after_end(
                        self.controls.paused,
                        self.media_load.pending.is_some(),
                    );
                    self.controls.clear();
                    self.chapter_list_request = None;
                    self.controls_feedback = None;
                    self.reset_speed_after_end();
                    if reset_pause {
                        self.set_paused(false);
                    }
                    self.track_inventory = None;
                    self.pending_retry_track = None;
                    self.track_inventory_request = None;
                    self.track_inventory_attempts = 0;
                    self.track_feedback = None;
                    self.pending_track_selection.clear();
                    self.item.pending_track_memory.clear();
                    self.reset_subtitle_state();
                }
                EventKind::CommandReply | EventKind::CommandSubmissionFailed
                    if Some(event.request_id) == self.screenshot_command =>
                {
                    self.screenshot_command = None;
                    self.screenshot_result = Some(event.error);
                }
                EventKind::CommandReply | EventKind::CommandSubmissionFailed
                    if self
                        .media_load
                        .pending
                        .as_ref()
                        .is_some_and(|load| load.command_id == event.request_id)
                        && (matches!(event.kind, EventKind::CommandSubmissionFailed)
                            || event.error < 0) =>
                {
                    let generation = self
                        .media_load
                        .pending
                        .as_ref()
                        .and_then(|load| load.generation);
                    let old_stream_alive = self.media_load.active.is_some() && self.file_loaded;
                    let rejected = self.media_load.reject_command(event.request_id);
                    if let Some(live_stream_id) = rejected
                        .as_ref()
                        .and_then(|load| load.report_metadata.as_ref())
                        .and_then(|metadata| metadata.live_stream_id.clone())
                    {
                        self.playback_events.push_back(
                            PlaybackLifecycle::CloseUnreportedLiveStream(live_stream_id),
                        );
                    }
                    if old_stream_alive {
                        if rejected.as_ref().and_then(|load| load.post_load_paused) == Some(false) {
                            let _ = session.set_paused(false);
                        }
                        self.playback_events
                            .push_back(PlaybackLifecycle::ReplacementLoadFailed { generation });
                        self.file_loading = false;
                        self.status = format!(
                            "Could not switch stream (libmpv error {}); kept current playback.",
                            event.error
                        );
                    } else {
                        let metadata = rejected
                            .as_ref()
                            .and_then(|load| load.report_metadata.clone());
                        self.playback_events
                            .push_back(PlaybackLifecycle::End(PlaybackEnd {
                                reason: EndFileReason::Error,
                                generation,
                                was_loaded: self.file_loaded,
                                command_submission_failed: true,
                                position_ticks: None,
                                item_id: metadata.as_ref().map(|item| item.item_id.clone()),
                                was_live: metadata
                                    .as_ref()
                                    .is_some_and(|item| item.live_stream_id.is_some()),
                            }));
                        self.file_loading = false;
                        self.status =
                            format!("Could not start media (libmpv error {}).", event.error);
                    }
                }
                EventKind::CommandReply | EventKind::CommandSubmissionFailed
                    if self
                        .policy
                        .pending_secondary
                        .is_some_and(|(id, _, _)| id == event.request_id) =>
                {
                    if let Some((_, generation, _)) = self.policy.pending_secondary.take()
                        && generation == self.active_generation
                    {
                        if matches!(event.kind, EventKind::CommandReply) && event.error >= 0 {
                            match session
                                .request_property(PlaybackProperty::SecondarySubtitleTrackId)
                            {
                                Ok(id) => self.policy.secondary_read = Some((id, generation)),
                                Err(error) => {
                                    self.policy.secondary_subtitle = None;
                                    self.policy.secondary_known = false;
                                    self.track_feedback =
                                        Some(format!("Secondary subtitle unknown: {error}"));
                                }
                            }
                        } else {
                            self.track_feedback = Some(format!(
                                "Could not select the secondary subtitle (libmpv error {}).",
                                event.error
                            ));
                        }
                    }
                }
                EventKind::PropertyReadReply {
                    property: PlaybackProperty::SecondarySubtitleTrackId,
                    value,
                } if self
                    .policy
                    .secondary_read
                    .is_some_and(|(id, _)| id == event.request_id) =>
                {
                    let result = match (event.error >= 0, value) {
                        (true, PlaybackPropertyValue::SecondarySubtitleTrackId(id)) => Ok(id),
                        _ => Err(()),
                    };
                    match self.policy.finish_secondary_read(
                        event.request_id,
                        self.active_generation,
                        result,
                    ) {
                        Some(true) => self.reconcile_subtitle_selection(session),
                        Some(false) => {
                            self.track_feedback =
                                Some("Secondary subtitle state is unknown.".into())
                        }
                        None => {}
                    }
                }
                EventKind::CommandReply
                    if self
                        .pending_track_selection
                        .iter()
                        .any(|(request_id, _)| *request_id == event.request_id) =>
                {
                    self.complete_track_selection(event.request_id, event.error, false);
                }
                EventKind::CommandSubmissionFailed
                    if self
                        .pending_track_selection
                        .iter()
                        .any(|(request_id, _)| *request_id == event.request_id) =>
                {
                    self.complete_track_selection(event.request_id, event.error, true);
                }
                EventKind::CommandReply | EventKind::CommandSubmissionFailed
                    if self.pending_subtitle_add == Some(event.request_id) =>
                {
                    self.pending_subtitle_add = None;
                    if matches!(event.kind, EventKind::CommandSubmissionFailed) || event.error < 0 {
                        tracing::warn!(error = event.error, "downloaded subtitle was not loaded");
                    }
                    self.request_track_inventory();
                }
                EventKind::TrackInventoryReady => {
                    self.complete_track_inventory(event.request_id, session);
                }
                EventKind::ChapterListReady
                    if Some(event.request_id) == self.chapter_list_request =>
                {
                    self.complete_chapter_list(event.request_id, session);
                }
                EventKind::CapabilitySnapshotReady
                    if Some(event.request_id) == self.capability_snapshot_request =>
                {
                    if let Some(snapshot) = session.take_capability_snapshot(event.request_id) {
                        let identity = RuntimeIdentity {
                            mpv_version: match &snapshot.mpv_version {
                                CapabilityValue::Available(value) => value.clone(),
                                CapabilityValue::Unavailable(_) => String::new(),
                            },
                            ffmpeg_version: match &snapshot.ffmpeg_version {
                                CapabilityValue::Available(value) => Some(value.clone()),
                                CapabilityValue::Unavailable(_) => None,
                            },
                            operating_system: RuntimeIdentity::current_os(),
                            gpu: (!self.gpu_identity.trim().is_empty())
                                .then(|| self.gpu_identity.clone()),
                            driver: (!self.driver_identity.trim().is_empty())
                                .then(|| self.driver_identity.clone()),
                        };
                        self.identity = Some(identity.clone());
                        let observed = RuntimeCapabilitySnapshot {
                            identity: identity.clone(),
                            decoder_names: probe_value(snapshot.decoders, "decoder-list"),
                            demuxer_names: probe_value(snapshot.demuxers, "demuxer-lavf-list"),
                            configured_hwdec: probe_value(snapshot.configured_hwdec, "hwdec"),
                            active_hwdec: probe_value(snapshot.active_hwdec, "hwdec-current"),
                            hwdec_interop: probe_value(snapshot.hwdec_interop, "hwdec-interop"),
                            audio_devices: probe_value(snapshot.audio_devices, "audio-device-list"),
                            warning: None,
                        };
                        let cached = cached_runtime_capabilities(&identity);
                        let runtime = cached.as_ref().unwrap_or(&observed);
                        let decoders = match &runtime.decoder_names {
                            ProbeValue::Available(values) => Some(values.as_slice()),
                            ProbeValue::Unavailable(_) => None,
                        };
                        let demuxers = match &runtime.demuxer_names {
                            ProbeValue::Available(values) => Some(values.as_slice()),
                            ProbeValue::Unavailable(_) => None,
                        };
                        self.device_profile =
                            Some(device_profile_from_runtime_inventory(decoders, demuxers));
                        self.audio_devices = match &runtime.audio_devices {
                            ProbeValue::Available(devices) => Some(devices.clone()),
                            ProbeValue::Unavailable(_) => None,
                        };
                        self.capability_warning = if decoders.is_none() {
                            Some(ProbeWarning::PropertyUnavailable {
                                property: "decoder-list".into(),
                            })
                        } else if demuxers.is_none() {
                            Some(ProbeWarning::PropertyUnavailable {
                                property: "demuxer-lavf-list".into(),
                            })
                        } else {
                            None
                        };
                        let _ = cache_runtime_capabilities(observed);
                    } else {
                        self.device_profile =
                            Some(device_profile_from_runtime_inventory(None, None));
                        self.capability_warning = Some(ProbeWarning::RuntimeUnavailable);
                    }
                }
                EventKind::Seek => {
                    self.sync_controller.reset();
                    if self.pending_resume_seconds.is_none() {
                        self.playback_seek_pending = true;
                    }
                }
                EventKind::PlaybackRestart => {
                    self.playback_restart_seen = true;
                    self.sync_controller.reset();
                    self.maybe_start_playback_report();
                }
                EventKind::PropertyChange(change)
                    if Some(change.observation_id) == self.subtitle_track_observation
                        && change.property == PlaybackProperty::SubtitleTrackId =>
                {
                    let PlaybackPropertyValue::SubtitleTrackId(next_track_id) = change.value else {
                        continue;
                    };
                    if self.subtitle_track_id != next_track_id {
                        self.sync_controller.reset();
                        self.sync_feedback = SyncFeedback::guidance("");
                        self.subtitle_track_id = next_track_id;
                        if self.subtitle_visibility.observe_track(next_track_id)
                            && next_track_id.is_some()
                        {
                            // A new `sid` does not reset mpv's `sub-visibility`; show it.
                            let _ = session.set_subtitle_visibility(true);
                        }
                        self.reconcile_subtitle_selection(session);
                    }
                }
                EventKind::PropertyChange(change)
                    if Some(change.observation_id) == self.subtitle_delay_observation
                        && change.property == PlaybackProperty::SubtitleDelay =>
                {
                    if let PlaybackPropertyValue::SubtitleDelay(delay) = change.value {
                        self.subtitle_delay_seconds = delay.filter(|value| value.is_finite());
                        let observed = observed_subtitle_offset(self.subtitle_delay_seconds);
                        if self.policy.pending_subtitle_offset == Some(observed) {
                            self.policy.pending_subtitle_offset = None;
                        }
                    }
                }
                EventKind::PropertyChange(change)
                    if Some(change.observation_id) == self.playback_position_observation
                        && change.property == PlaybackProperty::TimePosition =>
                {
                    self.controls
                        .apply_observation(change.property, change.value);
                    if let PlaybackPropertyValue::TimePosition(seconds) = change.value
                        && let Some(target) = self.pending_resume_seconds
                        && resume_position_reached(seconds, target)
                    {
                        self.pending_resume_seconds = None;
                        self.resume_settle_deadline = None;
                        self.playback_seek_pending = false;
                    }
                    self.maybe_start_playback_report();
                    if self.playback_seek_pending {
                        self.record_playback_seek_snapshot();
                        self.playback_seek_pending = false;
                    } else {
                        self.record_playback_report_snapshot();
                    }
                }
                EventKind::PropertyChange(change)
                    if Some(change.observation_id) == self.playback_paused_observation
                        && change.property == PlaybackProperty::Paused =>
                {
                    self.controls
                        .apply_observation(change.property, change.value);
                    self.maybe_start_playback_report();
                    self.record_playback_report_snapshot();
                }
                EventKind::PropertyChange(change)
                    if Some(change.observation_id) == self.playback_duration_observation
                        && change.property == PlaybackProperty::Duration =>
                {
                    self.controls
                        .apply_observation(change.property, change.value);
                    if let Some(target) = self.pending_resume_seconds
                        && resume_settled(
                            self.controls.position_seconds,
                            self.controls
                                .duration()
                                .map(|duration| duration.as_secs_f64()),
                            target,
                        )
                    {
                        self.pending_resume_seconds = None;
                        self.resume_settle_deadline = None;
                        self.playback_seek_pending = false;
                        self.maybe_start_playback_report();
                    }
                }
                EventKind::PropertyChange(change)
                    if Some(change.observation_id) == self.playback_speed_observation
                        && change.property == PlaybackProperty::Speed =>
                {
                    self.controls
                        .apply_observation(change.property, change.value);
                    if self.sync_play_speed_locked
                        && self
                            .controls
                            .speed_multiplier
                            .is_some_and(|speed| (speed - 1.0).abs() > 0.001)
                    {
                        self.set_playback_speed(PlaybackSpeed::Normal);
                    }
                }
                EventKind::PropertyChange(change)
                    if change.property == PlaybackProperty::Volume
                        && Some(change.observation_id) == self.playback_volume_observation =>
                {
                    self.controls
                        .apply_observation(change.property, change.value);
                }
                EventKind::PropertyChange(change)
                    if change.property == PlaybackProperty::Mute
                        && Some(change.observation_id) == self.playback_mute_observation =>
                {
                    self.controls
                        .apply_observation(change.property, change.value);
                }
                EventKind::PropertyChange(change)
                    if change.property == PlaybackProperty::CachePaused
                        && Some(change.observation_id) == self.playback_cache_observation =>
                {
                    self.controls
                        .apply_observation(change.property, change.value);
                }
                _ => {}
            }

            if let Some(update) = self.sync_controller.process_event(event, session) {
                self.sync_feedback = describe_sync_update(update);
            }
        }
        let now = Instant::now();
        // If a replacement is already queued, it will end this file itself. A stop
        // submitted now could cancel the replacement instead.
        if self.media_load.pending.is_none()
            && self.stream_opening.delay(now) == Some(Duration::ZERO)
        {
            if session.stop_playback().is_ok() {
                self.stream_opening = StreamOpening::TimedOut;
                self.media_load.active = None;
                self.status = "Timed out opening the Jellyfin stream".into();
            } else {
                self.stream_opening = StreamOpening::Waiting(now + OPEN_STOP_RETRY_DELAY);
            }
        }
    }

    pub(crate) fn stream_open_retry_delay(&self, now: Instant) -> Option<Duration> {
        if self.media_load.pending.is_some() {
            return None;
        }
        self.stream_opening.delay(now)
    }

    /// Applies a changed equalizer or audio filter setting to the running player. Returns true
    /// when a change is waiting because the last one was applied too recently; the caller asks
    /// for another frame after [`AUDIO_FILTER_APPLY_GAP`].
    pub(crate) fn sync_audio_filters(&mut self, audio: &AudioSettings, now: Instant) -> bool {
        let Some(session) = self.session else {
            return false;
        };
        self.audio_filters.sync(session, audio, now)
    }

    /// The output devices from the latest capability probe, once.
    pub(crate) fn take_audio_devices(&mut self) -> Option<Vec<String>> {
        self.audio_devices.take()
    }

    pub(crate) fn take_device_profile(&mut self) -> Option<DeviceProfile> {
        self.device_profile.take()
    }

    pub(crate) fn capability_warning(&self) -> Option<&ProbeWarning> {
        self.capability_warning.as_ref()
    }

    pub(crate) fn controls_snapshot(&self) -> PlaybackControlsSnapshot<'_> {
        self.controls.snapshot()
    }

    /// Ask for the decoded video frame size so the host can size its window 1:1. The size comes
    /// from the same stream snapshot the media info panel uses; a read is queued only once per
    /// file and the reply is collected by [`Self::take_video_frame_size_result`].
    pub(crate) fn request_video_frame_size(&mut self) -> VideoFrameSizeRequest {
        if let Some(size) = self.video_frame_size {
            return VideoFrameSizeRequest::Known(size);
        }
        // Before FileLoaded most video properties are unavailable, so a read would only waste a
        // queue slot and produce a misleading notice.
        if !self.file_loaded {
            return VideoFrameSizeRequest::Unavailable;
        }
        if let Some(size) = self.media_info.snapshot().and_then(stream_video_frame_size) {
            self.video_frame_size = Some(size);
            return VideoFrameSizeRequest::Known(size);
        }
        if self.video_frame_request.is_none() {
            let Some(session) = self.session else {
                return VideoFrameSizeRequest::Unavailable;
            };
            match session.request_stream_snapshot() {
                Ok(request_id) => self.video_frame_request = Some(request_id),
                Err(_) => return VideoFrameSizeRequest::Unavailable,
            }
        }
        VideoFrameSizeRequest::Pending
    }

    /// Take a completed frame-size read. `None` means no read finished yet; `Some(None)` means
    /// libmpv did not report a usable size.
    pub(crate) fn take_video_frame_size_result(&mut self) -> Option<Option<(u32, u32)>> {
        self.video_frame_result.take()
    }

    pub(crate) fn controls_feedback(&self) -> Option<&ControlsFeedback> {
        self.controls_feedback.as_ref()
    }

    pub(crate) fn playing_item_id(&self) -> Option<&str> {
        self.report_metadata
            .as_ref()
            .map(|metadata| metadata.item_id.as_str())
    }

    /// Reporting metadata of the load that has not reached `StartFile` yet, if any.
    fn pending_report_metadata(&self) -> Option<&PlaybackReportMetadata> {
        self.media_load
            .pending
            .as_ref()
            .and_then(|load| load.report_metadata.as_ref())
    }

    fn pending_report_metadata_mut(&mut self) -> Option<&mut PlaybackReportMetadata> {
        self.media_load
            .pending
            .as_mut()
            .and_then(|load| load.report_metadata.as_mut())
    }

    pub(crate) fn live_stream_active(&self) -> bool {
        self.report_metadata
            .as_ref()
            .or_else(|| self.pending_report_metadata())
            .is_some_and(|metadata| metadata.live_stream_id.is_some())
    }

    pub(crate) fn take_live_tune_elapsed(&mut self) -> Option<Duration> {
        let metadata = if let Some(metadata) = self.report_metadata.as_mut() {
            metadata
        } else {
            self.pending_report_metadata_mut()?
        };
        let started_at = metadata.live_tune_started_at.take()?;
        Some(started_at.elapsed())
    }

    pub(crate) fn set_paused(&mut self, paused: bool) {
        let Some(session) = self.session else {
            self.controls_feedback = Some(ControlsFeedback::error("libmpv is unavailable."));
            return;
        };
        self.record_control_result(session.set_paused(paused).map(|_| ()), "pause state");
    }

    pub(crate) fn toggle_paused(&mut self) {
        let Some(paused) = self.controls.paused else {
            self.controls_feedback = Some(ControlsFeedback::error(
                "Playback pause state is not available yet.",
            ));
            return;
        };
        self.set_paused(!paused);
    }

    pub(crate) fn seek_relative(&mut self, delta_seconds: i64) {
        let Some(duration) = self.controls.duration().filter(|value| !value.is_zero()) else {
            self.controls_feedback = Some(ControlsFeedback::error(
                "Seeking is unavailable for live or unknown-length media.",
            ));
            return;
        };
        let current = self
            .controls
            .position_seconds
            .and_then(duration_from_seconds);
        let delta = relative_seek_delta(current, duration, delta_seconds);
        let Some(session) = self.session else {
            self.controls_feedback = Some(ControlsFeedback::error("libmpv is unavailable."));
            return;
        };
        self.record_control_result(session.seek_relative(delta).map(|_| ()), "seek");
    }

    pub(crate) fn seek_absolute(&mut self, target: Duration) {
        let Some(duration) = self.controls.duration().filter(|value| !value.is_zero()) else {
            self.controls_feedback = Some(ControlsFeedback::error(
                "Seeking is unavailable for live or unknown-length media.",
            ));
            return;
        };
        let current = self
            .controls
            .position_seconds
            .and_then(duration_from_seconds)
            .unwrap_or_default();
        let Some(target) = seek_target(current, Some(duration), SeekRequest::Absolute(target))
        else {
            self.controls_feedback = Some(ControlsFeedback::error(
                "The requested seek position is unavailable.",
            ));
            return;
        };
        let Some(session) = self.session else {
            self.controls_feedback = Some(ControlsFeedback::error("libmpv is unavailable."));
            return;
        };
        self.record_control_result(
            session.seek_absolute(target.as_secs_f64()).map(|_| ()),
            "seek",
        );
    }

    /// Current SyncPlay timing is based on 1x. Keep the local default and manual
    /// controls from fighting group drift correction, without changing saved settings.
    pub(crate) fn set_sync_play_speed_locked(&mut self, locked: bool) {
        if self.sync_play_speed_locked == locked {
            return;
        }
        self.sync_play_speed_locked = locked;
        if locked {
            self.set_playback_speed(PlaybackSpeed::Normal);
        }
    }

    pub(crate) fn set_playback_speed(&mut self, speed: PlaybackSpeed) {
        if self.sync_play_speed_locked && speed != PlaybackSpeed::Normal {
            self.controls_feedback = Some(ControlsFeedback::info(
                "Playback speed is synchronized by Watch Together.",
            ));
            return;
        }
        let Some(session) = self.session else {
            self.controls_feedback = Some(ControlsFeedback::error("libmpv is unavailable."));
            return;
        };
        self.record_control_result(
            session.set_playback_speed(speed.multiplier()).map(|_| ()),
            "playback speed",
        );
    }

    /// Apply a video aspect mode to the live player through the same validated writes the load
    /// path queues before loadfile, so a selection during playback matches what the next file
    /// starts with. Persistence is owned by the caller that holds the settings store.
    pub(crate) fn apply_video_aspect_mode(&mut self, mode: AspectMode) {
        let Some(session) = self.session else {
            self.controls_feedback = Some(ControlsFeedback::error("libmpv is unavailable."));
            return;
        };
        queue_validated(session, "video.aspect", aspect_options(mode));
        self.controls_feedback = Some(ControlsFeedback::info(format!(
            "Aspect ratio: {}",
            mode.label()
        )));
    }

    pub(crate) fn stop_playback(&mut self) {
        let Some(session) = self.session else {
            self.controls_feedback = Some(ControlsFeedback::error("libmpv is unavailable."));
            return;
        };
        if let Err(error) = self.sync_controller.reset_subtitle_delay(session) {
            self.sync_feedback = subtitle_delay_error(error);
        }
        let result = session.stop_playback().map(|_| ());
        if result.is_ok() {
            if self.file_loaded && self.item.stopped_position_ticks.is_none() {
                self.item.stopped_position_ticks =
                    self.playback_position_ticks().map(JellyfinTicks::as_ticks);
            }
            self.file_loading = false;
            self.first_frame_rendered = false;
            self.stop_playback_report(false);
        }
        self.record_control_result(result, "stop playback");
    }

    /// Apply one action from the egui client's remote-control path (M4-13). Each action
    /// reuses the same call the local controls make, so there is one playback owner. Stop
    /// goes through `stop_playback`, the path the Stop control uses, so the stop report is
    /// the same one a local stop sends.
    pub(crate) fn apply_remote_action(&mut self, action: RemoteAction) {
        match action {
            RemoteAction::Play => self.set_paused(false),
            RemoteAction::Pause => self.set_paused(true),
            RemoteAction::Seek { position_ms } => {
                self.seek_absolute(Duration::from_millis(position_ms));
            }
            RemoteAction::SetVolume { percent } => self.set_remote_volume(percent),
            RemoteAction::Stop => self.stop_playback(),
            // Loading a new item needs the API worker, so the app handles this action and starts
            // the item through its own playback path; the player never sees it.
            RemoteAction::PlayItems { .. } => {}
        }
    }

    fn set_remote_volume(&mut self, percent: u32) {
        let Some(session) = self.session else {
            self.controls_feedback = Some(ControlsFeedback::error("libmpv is unavailable."));
            return;
        };
        match remote_volume_write(percent) {
            Ok(option) => {
                let result = session
                    .command(&["set", option.name, &option.value])
                    .map(|_| ());
                self.record_control_result(result, "volume");
            }
            Err(error) => {
                tracing::warn!(setting = "volume", %error, "remote volume refused by the allowlist");
                self.controls_feedback = Some(ControlsFeedback::error(
                    "Could not apply volume: value refused.",
                ));
            }
        }
    }

    /// One press of the muted control (M2-16). Mute is session-only: it is never written to
    /// settings, so a later run starts unmuted.
    pub(crate) fn toggle_mute(&mut self) {
        let Some(session) = self.session else {
            self.controls_feedback = Some(ControlsFeedback::error("libmpv is unavailable."));
            return;
        };
        let muted = self.controls.muted.unwrap_or(false);
        let write = match validate("mute", OptionValue::Flag(!muted)) {
            Ok(option) => option,
            Err(error) => {
                tracing::warn!(setting = "mute", %error, "mute refused by the mpv allowlist");
                self.controls_feedback = Some(ControlsFeedback::error(
                    "Could not apply mute: value refused.",
                ));
                return;
            }
        };
        let result = session
            .command(&["set", write.name, &write.value])
            .map(|_| ());
        self.record_control_result(result, "mute");
    }

    /// Set the playback volume in percent, clamped to the configured boost cap. The slider
    /// and the remote-control path both end up here.
    pub(crate) fn set_volume_percent(&mut self, percent: u32, max_percent: u32) {
        let Some(session) = self.session else {
            self.controls_feedback = Some(ControlsFeedback::error("libmpv is unavailable."));
            return;
        };
        let clamped = clamp_volume(percent, max_percent);
        let write = match validate("volume", OptionValue::Int(i64::from(clamped))) {
            Ok(option) => option,
            Err(error) => {
                tracing::warn!(setting = "volume", %error, "volume refused by the mpv allowlist");
                self.controls_feedback = Some(ControlsFeedback::error(
                    "Could not apply volume: value refused.",
                ));
                return;
            }
        };
        // The settings cap can change after load, and local files bypass stream setup.
        let Ok(cap) = validate("volume-max", OptionValue::Int(i64::from(max_percent))) else {
            self.controls_feedback = Some(ControlsFeedback::error("Invalid volume limit."));
            return;
        };
        let result = session
            .command(&["set", cap.name, &cap.value])
            .and_then(|_| session.command(&["set", write.name, &write.value]))
            .map(|_| ());
        self.record_control_result(result, "volume");
    }

    fn record_control_result(&mut self, result: Result<(), impl std::fmt::Display>, action: &str) {
        self.controls_feedback = result
            .err()
            .map(|error| ControlsFeedback::error(format!("Could not apply {action}: {error}")));
    }

    fn reset_speed_after_end(&mut self) {
        let Some(session) = self.session else {
            return;
        };
        self.record_control_result(
            session.set_playback_speed(stop_reset_speed()).map(|_| ()),
            "reset playback speed",
        );
    }

    /// Attach a series ID from the item record that arrived after the host took playback.
    /// Future track choices then record against the series, and a not-yet-applied memory can use it.
    pub(crate) fn update_series_id(&mut self, generation: u64, series_id: String) {
        if self.active_generation == Some(generation) {
            if self.item.series_id.is_none() {
                self.item.series_id = Some(series_id.clone());
                let deferred = std::mem::take(&mut self.item.deferred_track_memory);
                for event in deferred {
                    self.track_memory_events
                        .push((Some(series_id.clone()), event));
                }
                if self.item.remembered_audio.awaiting_series()
                    && let Some(session) = self.session
                {
                    self.apply_remembered_tracks(session);
                }
            }
        } else if let Some(load) = self.media_load.pending.as_mut()
            && load.generation == Some(generation)
            && load.item.series_id.is_none()
        {
            load.item.series_id = Some(series_id);
        }
    }

    fn reset_subtitle_state(&mut self) {
        self.sync_controller.reset();
        self.policy.reset_item();
        self.pending_retry_track = None;
        self.subtitle_track_id = None;
        self.subtitle_visibility = SubtitleVisibility::default();
        self.subtitle_delay_seconds = None;
    }

    fn request_track_inventory(&mut self) {
        self.track_inventory_attempts = 0;
        self.queue_track_inventory_request();
    }

    /// Apply embedded audio fallback once, allowing a late series ID to restore its remembered
    /// choice. Recheck subtitle memory as external tracks arrive until the viewer chooses one.
    fn apply_remembered_tracks(&mut self, session: &MpvSession) {
        let Some(inventory) = self.track_inventory.as_ref() else {
            return;
        };
        let apply_audio = inventory.audio_tracks().next().is_some()
            && self
                .item
                .remembered_audio
                .begin_apply(self.item.series_id.is_some());
        let audio_apply = if apply_audio {
            match initial_audio_selection(
                inventory,
                &self.item.language_memory,
                self.item.series_id.as_deref(),
            ) {
                Some(selection @ TrackSelection::Track(id))
                    if inventory.audio_selection() != TrackSelectionState::Track(id) =>
                {
                    Some(selection)
                }
                _ => None,
            }
        } else {
            None
        };
        let subtitle_apply = if self.policy.subtitle_user_choice {
            None
        } else {
            let subtitles = track_candidates(inventory, TrackKind::Subtitle);
            let subtitle_languages: Vec<TrackLanguage> = subtitles
                .iter()
                .map(|(_, language)| language.clone())
                .collect();
            let subtitle_choice =
                self.item
                    .series_id
                    .as_deref()
                    .map_or(SubtitleChoice::KeepDefault, |series| {
                        self.item
                            .language_memory
                            .choose_subtitle(series, &subtitle_languages)
                    });
            let desired = match subtitle_choice {
                SubtitleChoice::Track(index) => {
                    subtitles.get(index).map(|(selection, _)| *selection)
                }
                SubtitleChoice::Off => Some(TrackSelection::Disabled),
                SubtitleChoice::KeepDefault => {
                    if !self.item.had_selected_external_subtitle
                        && let Some(ordinal) = self.item.default_embedded_subtitle_ordinal
                        && let Some(track) = inventory
                            .subtitle_tracks()
                            .filter(|track| track.external != Some(true))
                            .nth(ordinal)
                    {
                        Some(TrackSelection::Track(track.id))
                    } else {
                        None
                    }
                }
            };
            desired.filter(|selection| {
                !selection_matches_state(inventory.subtitle_selection(), *selection)
            })
        };
        if let Some(selection) = audio_apply {
            self.apply_remembered_selection(session, TrackMenuKind::Audio, selection);
        }
        if let Some(selection) = subtitle_apply {
            self.apply_remembered_selection(session, TrackMenuKind::Subtitle, selection);
        }
    }

    /// Queue one remembered track. Unlike a viewer's pick, it is not recorded again.
    fn apply_remembered_selection(
        &mut self,
        session: &MpvSession,
        kind: TrackMenuKind,
        selection: TrackSelection,
    ) {
        let Some(inventory) = self.track_inventory.as_ref() else {
            return;
        };
        let result = match kind {
            TrackMenuKind::Audio => session.select_audio_track(inventory, selection),
            TrackMenuKind::Subtitle => session.select_subtitle_track(inventory, selection),
        };
        match result {
            // The reply refreshes the inventory through complete_track_selection.
            Ok(command_id) => self.pending_track_selection.push((command_id.get(), kind)),
            Err(error) => {
                tracing::warn!(?error, "remembered track was not queued");
                self.track_feedback = Some(format!(
                    "Could not apply the remembered {} track.",
                    kind.label()
                ));
            }
        }
    }

    fn request_chapter_list(&mut self) {
        self.controls.chapters.clear();
        self.chapter_list_request = None;
        let Some(session) = self.session else {
            return;
        };
        match session.request_chapter_list() {
            Ok(request_id) => self.chapter_list_request = Some(request_id),
            Err(error) => {
                self.controls_feedback = Some(ControlsFeedback::error(format!(
                    "Could not request chapters: {error}"
                )));
            }
        }
    }

    fn complete_chapter_list(&mut self, request_id: u64, session: &MpvSession) {
        if self.chapter_list_request != Some(request_id) {
            return;
        }
        self.chapter_list_request = None;
        match session.take_chapter_list(request_id) {
            Ok(chapters) => {
                self.controls.chapters = playback_chapters(
                    chapters
                        .into_iter()
                        .map(|chapter| (chapter.title, chapter.time_seconds)),
                );
            }
            Err(error) => {
                self.controls.chapters.clear();
                self.controls_feedback = Some(ControlsFeedback::error(format!(
                    "Could not load chapters: {error}"
                )));
            }
        }
    }

    fn queue_track_inventory_request(&mut self) {
        let Some(session) = self.session else {
            self.track_feedback = Some("libmpv is unavailable.".into());
            return;
        };
        // Keep the existing track_inventory intact during refreshes so open Audio/Subtitle
        // menus do not collapse to "Loading..." or reject rapid track selections.
        if self.track_inventory.is_none() {
            self.track_feedback = Some("Loading audio and subtitle tracks…".into());
        }
        match session.request_track_inventory() {
            Ok(request_id) => {
                self.track_inventory_request = Some(request_id);
                self.track_inventory_attempts = self.track_inventory_attempts.saturating_add(1);
            }
            Err(error) => {
                self.track_inventory_request = None;
                self.track_feedback = Some(format!("Could not read the track list: {error}"));
            }
        }
    }

    fn complete_track_inventory(&mut self, request_id: u64, session: &MpvSession) {
        let result = session.take_track_inventory(request_id);
        if self.track_inventory_request != Some(request_id) {
            return;
        }
        self.track_inventory_request = None;
        match result {
            Some(Ok(inventory)) => {
                self.track_inventory = Some(inventory);
                self.track_inventory_attempts = 0;
                self.track_feedback = None;
                self.reconcile_subtitle_selection(session);
                self.apply_remembered_tracks(session);
                if let Some((kind, selection)) = self.pending_retry_track.take() {
                    self.select_track_inner(kind, selection, false);
                }
            }
            Some(Err(TrackInventoryError::StaleSnapshot)) if self.track_inventory_attempts < 8 => {
                if self.track_inventory.is_none() {
                    self.track_feedback = Some("Tracks changed while loading; refreshing…".into());
                }
                self.queue_track_inventory_request();
            }
            Some(Err(error)) => {
                self.track_feedback = Some(format!("Could not read the track list: {error:?}"));
            }
            None => {
                self.track_feedback = Some("Track-list result was no longer available.".into());
            }
        }
    }

    fn complete_track_selection(&mut self, request_id: u64, error: i32, submission_failed: bool) {
        let Some((kind, memory)) = take_track_reply(
            &mut self.pending_track_selection,
            &mut self.item.pending_track_memory,
            request_id,
        ) else {
            return;
        };
        if submission_failed || error < 0 {
            if submission_failed {
                self.request_track_inventory();
            }
            self.track_feedback = Some(format!(
                "Could not select the {} track (libmpv error {error}).",
                kind.label()
            ));
            return;
        }
        // Only a choice libmpv accepted is remembered.
        if let Some(event) = memory {
            if let Some(series) = self.item.series_id.clone() {
                self.track_memory_events.push((Some(series), event));
            } else {
                self.item.deferred_track_memory.push(event);
            }
        }
        if let Some(metadata) = self.report_metadata.as_mut() {
            match kind {
                TrackMenuKind::Audio => metadata.audio_stream_index = None,
                TrackMenuKind::Subtitle => metadata.subtitle_stream_index = None,
            }
        }
        self.track_feedback = None;
        self.request_track_inventory();
    }

    fn select_track(&mut self, kind: TrackMenuKind, selection: TrackSelection) {
        self.select_track_inner(kind, selection, true);
    }

    fn select_track_inner(
        &mut self,
        kind: TrackMenuKind,
        selection: TrackSelection,
        allow_retry: bool,
    ) {
        let Some(session) = self.session else {
            self.track_feedback = Some("libmpv is unavailable.".into());
            return;
        };
        let Some(inventory) = self.track_inventory.as_ref() else {
            self.track_feedback = Some("Wait for the current track list to finish loading.".into());
            return;
        };
        if matches!(kind, TrackMenuKind::Audio)
            && let Err(error) = audio_track_gate(selection, inventory)
        {
            tracing::warn!(%error, "audio track selection rejected by the mpv allowlist");
            self.track_feedback = Some("Could not select the audio track.".into());
            return;
        }
        if matches!(kind, TrackMenuKind::Subtitle)
            && let Err(error) = subtitle_track_gate(selection, inventory)
        {
            tracing::warn!(%error, "subtitle track selection rejected by the mpv allowlist");
            self.track_feedback = Some("Could not select the subtitle track.".into());
            return;
        }
        let memory_event = track_memory_event(kind, selection, inventory);
        let result = match kind {
            TrackMenuKind::Audio => session.select_audio_track(inventory, selection),
            TrackMenuKind::Subtitle => session.select_subtitle_track(inventory, selection),
        };
        match result {
            Ok(command_id) => {
                self.pending_track_selection.push((command_id.get(), kind));
                if let Some(event) = memory_event {
                    self.item
                        .pending_track_memory
                        .push((command_id.get(), event));
                }
                self.track_feedback = None;
                if matches!(kind, TrackMenuKind::Audio) {
                    // A viewer's audio pick must not be replaced by remembered audio later.
                    self.item.remembered_audio.lock_user_choice();
                }
                if matches!(kind, TrackMenuKind::Subtitle) {
                    self.policy.subtitle_user_choice = true;
                    // A viewer's choice must not be overwritten by a restore queued earlier.
                    self.policy.pending_sid_restore = None;
                }
            }
            Err(TrackSelectionError::StaleInventory) if allow_retry => {
                self.pending_retry_track = Some((kind, selection));
                self.track_feedback = None;
                self.request_track_inventory();
            }
            Err(TrackSelectionError::StaleInventory) => {
                self.track_feedback =
                    Some("The track list changed; please select the track again.".into());
            }
            Err(error) => {
                self.track_feedback = Some(format!("Could not select the track: {error:?}"));
            }
        }
    }

    fn next_report_session(&mut self) -> Option<PlaybackReportSessionId> {
        self.next_report_generation = self.next_report_generation.checked_add(1)?;
        Some(PlaybackReportSessionId::new(self.next_report_generation))
    }

    fn apply_pending_post_load_paused(&mut self, session: &MpvSession) {
        let Some(paused) = self.pending_post_load_paused.take() else {
            return;
        };
        if !paused && session.set_paused(false).is_err() {
            self.controls_feedback = Some(ControlsFeedback::error(
                "The updated stream loaded paused; press Play to continue.",
            ));
        }
    }

    /// The pre-load `start` option puts mpv at the saved position without a second seek. Once
    /// mpv reports a position within one second of the target, or the known duration shows
    /// the target is past the end of the file, the resume wait is done. Called at FileLoaded;
    /// the duration arm covers a Duration property that arrived before FileLoaded (and
    /// therefore before this settle) with no later Duration change to clear the wait.
    fn settle_resume_position(&mut self) {
        let Some(target) = self.pending_resume_seconds else {
            return;
        };
        if resume_settled(
            self.controls.position_seconds,
            self.controls
                .duration()
                .map(|duration| duration.as_secs_f64()),
            target,
        ) {
            self.pending_resume_seconds = None;
            self.resume_settle_deadline = None;
            self.playback_seek_pending = false;
        }
    }

    /// When the resume settle deadline expires, so the event loop can wake for it even while
    /// paused and idle (no frames are scheduled). `None` when no resume wait is pending.
    pub(crate) fn resume_deadline(&self) -> Option<Instant> {
        self.resume_settle_deadline
    }

    fn expire_resume_deadline(&mut self) {
        let Some(deadline) = self.resume_settle_deadline else {
            return;
        };
        if Instant::now() >= deadline {
            self.pending_resume_seconds = None;
            self.resume_settle_deadline = None;
            self.playback_seek_pending = false;
            self.maybe_start_playback_report();
        }
    }

    fn maybe_start_playback_report(&mut self) {
        if playback_can_start_report(
            self.controls.paused,
            self.file_loaded,
            self.playback_restart_seen,
            self.pending_resume_seconds.is_some(),
        ) {
            self.start_playback_report();
        }
    }

    fn start_playback_report(&mut self) {
        if self.report_started_at.is_some() {
            return;
        }
        let (Some(session), Some(metadata)) = (self.report_session, self.report_metadata.as_ref())
        else {
            return;
        };
        let position_ticks = self.playback_position_ticks();
        let report = metadata.progress_info(position_ticks, self.controls.paused);
        let Some(scheduler) = self.report_scheduler.as_mut() else {
            return;
        };
        if self.report_actions.apply(
            scheduler,
            PlaybackReportInput::Snapshot {
                session,
                at: Duration::ZERO,
                report,
            },
        ) {
            self.report_started_at = Some(Instant::now());
            self.report_nonzero_sent = position_ticks.is_some_and(|t| t.as_ticks() > 0);
        }
    }

    fn record_playback_seek_snapshot(&mut self) {
        let (Some(session), Some(started_at), Some(metadata)) = (
            self.report_session,
            self.report_started_at,
            self.report_metadata.as_ref(),
        ) else {
            return;
        };
        let report = metadata.progress_info(self.playback_position_ticks(), self.controls.paused);
        let Some(scheduler) = self.report_scheduler.as_mut() else {
            return;
        };
        self.report_actions.apply(
            scheduler,
            PlaybackReportInput::Seek {
                session,
                at: started_at.elapsed(),
                report,
            },
        );
    }

    fn record_playback_report_snapshot(&mut self) {
        let (Some(session), Some(started_at), Some(metadata)) = (
            self.report_session,
            self.report_started_at,
            self.report_metadata.as_ref(),
        ) else {
            return;
        };
        let position_ticks = self.playback_position_ticks();
        let report = metadata.progress_info(position_ticks, self.controls.paused);
        let Some(scheduler) = self.report_scheduler.as_mut() else {
            return;
        };
        let first_nonzero =
            !self.report_nonzero_sent && position_ticks.is_some_and(|t| t.as_ticks() > 0);
        let input = if first_nonzero {
            self.report_nonzero_sent = true;
            PlaybackReportInput::Seek {
                session,
                at: started_at.elapsed(),
                report,
            }
        } else {
            PlaybackReportInput::Snapshot {
                session,
                at: started_at.elapsed(),
                report,
            }
        };
        self.report_actions.apply(scheduler, input);
    }

    fn stop_playback_report(&mut self, failed: bool) {
        if self.report_started_at.is_none()
            && let Some(live_stream_id) = self
                .report_metadata
                .as_mut()
                .and_then(|metadata| metadata.live_stream_id.take())
        {
            self.playback_events
                .push_back(PlaybackLifecycle::CloseUnreportedLiveStream(live_stream_id));
        }
        if let (Some(session), Some(metadata)) =
            (self.report_session, self.report_metadata.as_ref())
        {
            let input = PlaybackReportInput::Stop {
                session,
                item_id: metadata.item_id.clone(),
                final_position: self.playback_position_ticks(),
                failed,
            };
            // With reporting off there is no lifecycle to close, so the state is cleared below.
            if let Some(scheduler) = self.report_scheduler.as_mut()
                && !self.report_actions.apply(scheduler, input)
            {
                return;
            }
        }
        self.report_session = None;
        self.report_metadata = None;
        self.report_started_at = None;
        self.report_nonzero_sent = false;
    }

    fn playback_position_ticks(&self) -> Option<JellyfinTicks> {
        position_ticks_clamped(
            self.controls.position_seconds,
            self.controls.duration_seconds,
        )
    }

    pub(crate) fn flush_report_actions(
        &mut self,
        now: Duration,
        submit: impl FnMut(PlaybackReportAction) -> Result<u64, PlaybackReportSubmitError>,
    ) {
        self.report_actions.flush(now, submit);
    }

    pub(crate) fn report_retry_delay(&self, now: Duration) -> Option<Duration> {
        self.report_actions.retry_delay(now)
    }

    pub(crate) fn has_pending_reports(&self) -> bool {
        self.report_actions.has_pending()
    }

    pub(crate) fn pending_report_counts(&self) -> ReportCounts {
        self.report_actions.counts()
    }

    pub(crate) fn report_handoff_feedback(&self) -> Option<String> {
        self.report_actions.feedback()
    }

    pub(crate) fn take_unreported_live_stream(&mut self) -> Option<String> {
        let position = self
            .playback_events
            .iter()
            .position(|event| matches!(event, PlaybackLifecycle::CloseUnreportedLiveStream(_)))?;
        match self.playback_events.remove(position)? {
            PlaybackLifecycle::CloseUnreportedLiveStream(id) => Some(id),
            _ => None,
        }
    }

    pub(crate) fn finish_playback_reporting(&mut self) {
        self.stop_playback_report(false);
        if let Some(load) = self.media_load.pending.as_mut()
            && let Some(metadata) = load.report_metadata.take()
            && let Some(id) = metadata.live_stream_id
        {
            self.playback_events
                .push_back(PlaybackLifecycle::CloseUnreportedLiveStream(id));
        }
    }

    /// Debug-only stream validation must never create a reporting lifecycle on the owner's
    /// server. Configure this before loading anything; never discard an admitted lifecycle.
    ///
    /// The accessor compiles in every profile: the release player UI reads it, and release
    /// builds always report.
    pub(crate) fn reporting_enabled(&self) -> bool {
        self.reporting_enabled
    }

    #[cfg(debug_assertions)]
    pub(crate) fn disable_reporting_for_validation(&mut self) -> Result<(), &'static str> {
        if self.has_reporting_context() || self.has_pending_reports() {
            return Err("Stream-only validation must be selected before playback starts.");
        }
        self.reporting_enabled = false;
        self.report_scheduler = None;
        Ok(())
    }

    pub(crate) fn clear_reporting_for_connection_change(&mut self) -> ReportCounts {
        self.report_session = None;
        self.report_metadata = None;
        if let Some(load) = self.media_load.pending.as_mut() {
            load.report_metadata = None;
        }
        self.report_started_at = None;
        self.report_nonzero_sent = false;
        self.report_scheduler = playback_report_scheduler(self.reporting_enabled);
        self.report_actions.clear_for_connection_change()
    }

    pub(crate) fn has_reporting_context(&self) -> bool {
        self.report_session.is_some()
            || self.report_metadata.is_some()
            || self.pending_report_metadata().is_some()
            || self.report_actions.has_pending()
    }

    pub(crate) fn track_menu_options(&self, kind: TrackMenuKind) -> Option<Vec<TrackMenuOption>> {
        let inventory = self.track_inventory.as_ref()?;
        if matches!(kind, TrackMenuKind::Audio)
            && !inventory
                .tracks()
                .iter()
                .any(|track| track.kind == TrackKind::Audio)
        {
            return Some(Vec::new());
        }
        let selected = match kind {
            TrackMenuKind::Audio => inventory.audio_selection(),
            TrackMenuKind::Subtitle => inventory.subtitle_selection(),
        };
        let is_selected = |selection| match (selected, selection) {
            (TrackSelectionState::Automatic, TrackSelection::Automatic)
            | (TrackSelectionState::Disabled, TrackSelection::Disabled) => true,
            (TrackSelectionState::Track(current), TrackSelection::Track(candidate)) => {
                current == candidate
            }
            _ => false,
        };
        let mut options = Vec::new();
        if matches!(kind, TrackMenuKind::Subtitle) {
            options.extend([
                TrackMenuOption {
                    value: TrackSelection::Automatic,
                    label: PlayerLabel::Automatic.text().into(),
                    selected: is_selected(TrackSelection::Automatic),
                },
                TrackMenuOption {
                    value: TrackSelection::Disabled,
                    label: PlayerLabel::Off.text().into(),
                    selected: is_selected(TrackSelection::Disabled),
                },
            ]);
        }
        for track in inventory
            .tracks()
            .iter()
            .filter(|track| track.kind == kind.track_kind())
        {
            options.push(TrackMenuOption {
                value: TrackSelection::Track(track.id),
                label: track_menu_label(track),
                selected: is_selected(TrackSelection::Track(track.id)),
            });
        }
        Some(options)
    }

    pub(crate) fn has_video_track(&self) -> Option<bool> {
        self.track_inventory.as_ref().map(|inventory| {
            inventory
                .tracks()
                .iter()
                .any(|track| track.kind == TrackKind::Video)
        })
    }

    pub(crate) fn track_feedback(&self) -> Option<&str> {
        self.track_feedback.as_deref()
    }

    /// Recover from a stale device, exclusive mode, or passthrough without changing preferences.
    pub(crate) fn restore_default_audio(&mut self) {
        let Some(session) = self.session else {
            return;
        };
        let result = session
            .command(&["set", "audio-spdif", ""])
            .and_then(|_| session.command(&["set", "audio-exclusive", "no"]))
            .and_then(|_| session.command(&["set", "audio-device", "auto"]))
            .and_then(|_| session.command(&["set", "aid", "auto"]))
            .and_then(|_| session.command(&["set", "mute", "no"]));
        let queued = result.is_ok();
        self.record_control_result(result.map(|_| ()), "default audio output");
        if queued {
            self.request_track_inventory();
            self.controls_feedback = Some(ControlsFeedback::info(
                "Requested default audio output. If silent, check Audio for a track and Windows Volume Mixer for the output device.",
            ));
        }
    }

    pub(crate) fn select_audio_track(&mut self, selection: TrackSelection) {
        self.select_track(TrackMenuKind::Audio, selection);
    }

    /// Whether the current playback already burns a server subtitle into the video.
    fn burn_in_active(&self) -> bool {
        self.report_metadata
            .as_ref()
            .or_else(|| self.pending_report_metadata())
            .is_some_and(|metadata| {
                metadata.play_method == jellyfin_api::PlayMethod::Transcode
                    && metadata.subtitle_stream_index.is_some()
            })
    }

    /// Load a subtitle file downloaded for the playing item, selecting it when requested, then
    /// refresh the track list. The file is local, so libmpv still sees no server address or
    /// credential. During active server burn-in the new subtitle is loaded as cached only, so
    /// selecting it in mpv cannot render a second subtitle over the burned-in one.
    pub(crate) fn add_external_subtitle(
        &mut self,
        path: &std::path::Path,
        title: Option<&str>,
        language: Option<&str>,
        select: bool,
        user_choice: bool,
    ) {
        let Some(session) = self.session else {
            return;
        };
        let burn_in = self.burn_in_active();
        let select = select && !burn_in;
        if burn_in && user_choice {
            self.track_feedback = Some(
                "Subtitles are burned into this video. Choose the burned subtitle from the subtitle menu."
                    .into(),
            );
        }
        self.queue_external_subtitle(session, path, title, language, select, user_choice);
    }

    fn queue_external_subtitle(
        &mut self,
        session: &MpvSession,
        path: &std::path::Path,
        title: Option<&str>,
        language: Option<&str>,
        select: bool,
        user_choice: bool,
    ) {
        let Some(path) = path.to_str() else {
            return;
        };
        // `sub-add <file> <select|cached> [<title> [<lang>]]`; an empty title is still sent when
        // only the language is known, since the arguments are positional.
        let mode = if select { "select" } else { "cached" };
        let mut arguments = vec!["sub-add", path, mode];
        match (
            title.filter(|t| !t.is_empty()),
            language.filter(|l| !l.is_empty()),
        ) {
            (Some(title), Some(language)) => arguments.extend([title, language]),
            (Some(title), None) => arguments.push(title),
            (None, Some(language)) => arguments.extend(["", language]),
            (None, None) => {}
        }
        match session.command(&arguments) {
            Ok(command_id) => {
                self.pending_subtitle_add = Some(command_id.get());
                if user_choice {
                    // The viewer chose this subtitle; a remembered choice must not replace it.
                    self.policy.subtitle_user_choice = true;
                }
                self.policy.pending_sid_restore = None;
            }
            Err(error) => tracing::warn!(%error, "external subtitle was not queued"),
        }
    }

    pub(crate) fn select_subtitle_track(&mut self, selection: TrackSelection) {
        self.select_track(TrackMenuKind::Subtitle, selection);
    }

    pub(crate) fn capture_sync_marker(&mut self, marker: CalibrationMarker) {
        if self.subtitle_track_id.is_none() {
            self.sync_feedback = SyncFeedback::guidance("Select a subtitle track before syncing.");
            return;
        }
        let Some(session) = self.session else {
            self.sync_feedback = SyncFeedback::error("libmpv is unavailable.");
            return;
        };
        match self.sync_controller.capture_marker(marker, session) {
            Ok(_) => {
                self.sync_feedback = match marker {
                    CalibrationMarker::VoiceHeard => {
                        SyncFeedback::pending("Capturing the spoken-line time…")
                    }
                    CalibrationMarker::TextSeen => {
                        SyncFeedback::pending("Capturing the subtitle time…")
                    }
                };
            }
            Err(_) => {
                let message = match marker {
                    CalibrationMarker::VoiceHeard => {
                        "Could not capture the spoken-line time. Keep playback running and try again."
                    }
                    CalibrationMarker::TextSeen => {
                        "Could not capture the subtitle time. Keep playback running and try again."
                    }
                };
                self.sync_feedback = SyncFeedback::error(message);
            }
        }
    }

    pub(crate) fn nudge_subtitle_delay(&mut self, delta_seconds: f64) {
        if self.subtitle_track_id.is_none() {
            self.sync_feedback =
                SyncFeedback::guidance("Select a subtitle track before adjusting its delay.");
            return;
        }
        let Some(session) = self.session else {
            self.sync_feedback = SyncFeedback::error("libmpv is unavailable.");
            return;
        };
        self.policy.pending_subtitle_offset = None;
        match self
            .sync_controller
            .nudge_subtitle_delay(delta_seconds, session)
        {
            Ok(()) => {
                self.sync_feedback = SyncFeedback::pending("Applying the subtitle adjustment…")
            }
            Err(error) => self.sync_feedback = subtitle_delay_error(error),
        }
    }

    /// Move the subtitle offset by one `[` or `]` step through the client-core [`SubtitleOffset`]
    /// model. The step starts from the last requested offset, so quick presses are not lost
    /// while mpv is still reporting the previous value.
    pub(crate) fn nudge_subtitle_offset(&mut self, direction: OffsetDirection, step: OffsetStep) {
        if self.subtitle_track_id.is_none() {
            self.sync_feedback =
                SyncFeedback::guidance("Select a subtitle track before adjusting its timing.");
            return;
        }
        let Some(session) = self.session else {
            self.sync_feedback = SyncFeedback::error("libmpv is unavailable.");
            return;
        };
        let base = self
            .policy
            .pending_subtitle_offset
            .unwrap_or_else(|| observed_subtitle_offset(self.subtitle_delay_seconds));
        let next = base.nudge(direction, step);
        match session.apply_subtitle_offset(next) {
            Ok(_) => {
                self.policy.pending_subtitle_offset = Some(next);
                self.sync_feedback =
                    SyncFeedback::pending(format!("Subtitle timing {}", next.osd_text()));
            }
            Err(error) => self.sync_feedback = subtitle_delay_error(error),
        }
    }

    /// Keep the secondary subtitle consistent with the primary track and the inventory, and let
    /// the one-shot re-select act on an automatically chosen track. Called after every inventory
    /// read and every change of the primary track.
    fn reconcile_subtitle_selection(&mut self, session: &MpvSession) {
        let Some(inventory) = self.track_inventory.as_ref() else {
            return;
        };
        let subtitle_tracks: Vec<(SubtitleTrackId, bool)> = inventory
            .tracks()
            .iter()
            .filter(|track| track.kind == TrackKind::Subtitle)
            .map(|track| {
                let flagged = track.default == Some(true) || track.forced == Some(true);
                (SubtitleTrackId::new(track.id.get()), flagged)
            })
            .collect();
        let ids: Vec<SubtitleTrackId> = subtitle_tracks.iter().map(|(id, _)| *id).collect();
        let primary = self.subtitle_track_id.map(SubtitleTrackId::new);

        if let Some(secondary) = self.policy.secondary_subtitle
            && self.policy.pending_secondary.is_none()
            && self.policy.secondary_read.is_none()
            && reconcile_secondary(primary, Some(secondary), &ids).is_none()
        {
            self.clear_secondary_subtitle(session);
        }

        let Some(selected) = primary else {
            return;
        };
        // `subtitles.autoReselect` is not in kattri-settings yet. Its legacy default is on.
        let auto_flagged = subtitle_tracks
            .iter()
            .any(|(id, flagged)| *id == selected && *flagged);
        let origin = if self.policy.subtitle_user_choice {
            SelectionOrigin::UserChoice
        } else {
            SelectionOrigin::Automatic
        };
        // Startup auto-reselect (`sid=no` -> `sid=N`) forces an immediate demuxer re-sync
        // during initial playback. Embedded MKV subtitle cues are now handled natively by
        // `demuxer-mkv-subtitle-preroll=yes` without stalling startup.
        let observation = ReselectObservation {
            enabled: false,
            selected: Some(selected),
            auto_flagged,
            origin,
        };
        if let Err(error) = run_subtitle_reselect(
            session,
            &mut self.policy.reselect_gate,
            &mut self.policy.pending_sid_restore,
            observation,
        ) {
            self.track_feedback = Some(error.to_string());
        }
    }

    /// Set or clear the secondary subtitle track. The request is checked against the file's
    /// inventory first; a refused request leaves the current secondary in place.
    pub(crate) fn select_secondary_subtitle(&mut self, track: Option<i64>) {
        let Some(session) = self.session else {
            self.track_feedback = Some("libmpv is unavailable.".into());
            return;
        };
        let ids = self.subtitle_inventory_ids();
        let primary = self.subtitle_track_id.map(SubtitleTrackId::new);
        let requested = track.map(SubtitleTrackId::new);
        let selection = match choose_secondary_in_inventory(primary, &ids, requested) {
            Ok(selection) => selection,
            Err(refusal) => {
                self.track_feedback = Some(secondary_refusal_message(refusal).into());
                return;
            }
        };
        match session.apply_secondary_subtitle(selection) {
            Ok(Some(command)) => {
                let target = match selection {
                    SecondarySelection::Track(id) => Some(id),
                    _ => None,
                };
                self.policy.secondary_read = None;
                self.policy.pending_secondary =
                    Some((command.get(), self.active_generation, target));
            }
            Ok(None) => {}
            Err(error) => self.track_feedback = Some(secondary_error(error)),
        }
    }

    /// The secondary selector's choices: subtitle tracks other than the primary, in inventory
    /// order. Empty when the file has fewer than two subtitle tracks.
    pub(crate) fn secondary_subtitle_choices(&self) -> Vec<SecondarySubtitleChoice> {
        let Some(inventory) = self.track_inventory.as_ref() else {
            return Vec::new();
        };
        let primary = self.subtitle_track_id.map(SubtitleTrackId::new);
        secondary_candidates(primary, &self.subtitle_inventory_ids())
            .into_iter()
            .filter_map(|candidate| {
                let track = inventory.tracks().iter().find(|track| {
                    secondary_track_matches(&track.kind, track.id.get(), candidate.get())
                })?;
                Some(SecondarySubtitleChoice {
                    track: candidate.get(),
                    title: track_menu_label(track),
                })
            })
            .collect()
    }

    /// Unknown until a read succeeds; the inner None means confirmed off.
    pub(crate) fn secondary_subtitle_selected(&self) -> Option<Option<i64>> {
        self.policy
            .secondary_known
            .then(|| self.policy.secondary_subtitle.map(SubtitleTrackId::get))
    }

    fn subtitle_inventory_ids(&self) -> Vec<SubtitleTrackId> {
        self.track_inventory
            .as_ref()
            .map(|inventory| {
                inventory
                    .tracks()
                    .iter()
                    .filter(|track| track.kind == TrackKind::Subtitle)
                    .map(|track| SubtitleTrackId::new(track.id.get()))
                    .collect()
            })
            .unwrap_or_default()
    }

    /// The skipper for the current item. The host passes it to the player controls each frame.
    pub(crate) fn segment_skipper_mut(&mut self) -> &mut SegmentSkipper {
        &mut self.item.segment_skipper
    }

    /// Hand the item's fetched segments to the skipper. Segments for another item are dropped,
    /// so a late response cannot skip the wrong item (M2-08).
    pub(crate) fn load_media_segments(&mut self, item_id: &str, segments: Vec<MediaSegment>) {
        self.media_load
            .load_segments(&mut self.item, item_id, segments);
    }

    /// Choices the viewer made since the last call, each with its series (M2-10).
    pub(crate) fn take_track_memory_events(&mut self) -> Vec<(Option<String>, TrackMemoryEvent)> {
        std::mem::take(&mut self.track_memory_events)
    }

    fn clear_secondary_subtitle(&mut self, session: &MpvSession) {
        match session.apply_secondary_subtitle(SecondarySelection::Off) {
            Ok(Some(command)) => {
                self.policy.secondary_read = None;
                self.policy.pending_secondary = Some((command.get(), self.active_generation, None));
            }
            Ok(None) => {}
            Err(error) => self.track_feedback = Some(secondary_error(error)),
        }
    }

    /// Apply a changed subtitle settings snapshot to the running player. The load path seeds the
    /// snapshot, so only a change made after the file opened writes, and nothing is written while
    /// no session exists.
    pub(crate) fn sync_subtitle_style(&mut self, subtitles: &SubtitleSettings) -> bool {
        let Some(session) = self.session else {
            return false;
        };
        self.subtitle_style.sync(session, subtitles)
    }

    /// Route one playback key to its control. Keys are ignored while no file is loaded.
    pub(crate) fn dispatch_playback_key(&mut self, action: PlaybackKeyAction) {
        if !self.file_loaded {
            return;
        }
        let Some(session) = self.session else {
            return;
        };
        match action {
            PlaybackKeyAction::Stop => self.stop_playback(),
            PlaybackKeyAction::ToggleSubtitles => self.toggle_subtitles(),
            PlaybackKeyAction::SubtitleOffset { direction, step } => {
                self.nudge_subtitle_offset(direction, step);
            }
            PlaybackKeyAction::FrameStep { backward } => {
                let is_playing = self.controls.paused == Some(false);
                if plan_frame_step(is_playing).pause_first
                    && let Err(error) = session.set_paused(true)
                {
                    self.controls_feedback = Some(ControlsFeedback::error(format!(
                        "Could not pause for frame step: {error}"
                    )));
                    return;
                }
                self.record_control_result(session.step_frame(backward).map(|_| ()), "frame step");
            }
            PlaybackKeyAction::Chapter(step) => {
                let position = self
                    .controls
                    .position_seconds
                    .and_then(duration_from_seconds)
                    .unwrap_or_default();
                let target = match step {
                    ChapterStep::Next => self
                        .controls
                        .chapters
                        .iter()
                        .find(|chapter| chapter.time > position),
                    ChapterStep::Previous => self.controls.chapters.iter().rev().find(|chapter| {
                        chapter.time.saturating_add(Duration::from_millis(500)) < position
                    }),
                }
                .map(|chapter| chapter.time);
                if let Some(target) = target {
                    self.seek_absolute(target);
                }
            }
            PlaybackKeyAction::SeekSeconds(seconds) => self.seek_relative(seconds),
            PlaybackKeyAction::JumpToPercent(percent) => {
                if let Some(duration) = self.controls.duration().filter(|value| !value.is_zero()) {
                    let target = duration.mul_f64(f64::from(percent.min(90)) / 100.0);
                    self.seek_absolute(target);
                }
            }
            PlaybackKeyAction::MediaInfo => self.media_info.toggle(),
            // The host intercepts this before dispatch so the settings store can persist the new
            // mode; reaching here means no settings owner was available, so there is nothing to
            // cycle against and the picture is left unchanged.
            PlaybackKeyAction::CycleAspect => {}
        }
    }

    /// The frame rate of the file that just loaded and whether to avoid 25 and 30 Hz, once, when
    /// refresh-rate matching is on. `None` when it is off or the rate is unknown.
    pub(crate) fn take_content_rate(&mut self) -> Option<(f64, bool)> {
        self.content_rate.take()
    }

    pub(crate) fn media_info_open(&self) -> bool {
        self.media_info.is_open()
    }

    pub(crate) fn close_media_info(&mut self) {
        self.media_info.close();
    }

    pub(crate) fn set_media_info_hover(&mut self, hovered: bool) {
        self.media_info.set_hover(hovered);
    }

    pub(crate) fn audio_output_warning(&self) -> Option<&'static str> {
        let snapshot = self.media_info.snapshot()?;
        let inventory = self.track_inventory.as_ref()?;
        (matches!(inventory.audio_selection(), TrackSelectionState::Track(_))
            && mpv_render_proof::available_text(&snapshot.audio_output).is_none())
        .then_some("An audio track is selected, but libmpv reports no active audio output. Check your system output device.")
    }

    pub(crate) fn delivery_label(&self) -> Option<&'static str> {
        Some(match self.report_metadata.as_ref()?.play_method {
            jellyfin_api::PlayMethod::DirectPlay => "Direct Play",
            jellyfin_api::PlayMethod::DirectStream => "Direct Stream",
            jellyfin_api::PlayMethod::Transcode => "Transcoding",
        })
    }

    pub(crate) fn playback_verification(
        &self,
        predicted: Option<kattri_client_core::playback_plan::PlaybackMethod>,
    ) -> Option<kattri_client_core::playback_plan::PlaybackVerification> {
        let actual = self
            .report_metadata
            .as_ref()
            .map(|meta| match meta.play_method {
                jellyfin_api::PlayMethod::DirectPlay => {
                    kattri_client_core::playback_plan::PlaybackMethod::DirectPlay
                }
                jellyfin_api::PlayMethod::DirectStream => {
                    kattri_client_core::playback_plan::PlaybackMethod::DirectStream
                }
                jellyfin_api::PlayMethod::Transcode => {
                    kattri_client_core::playback_plan::PlaybackMethod::Transcode
                }
            });
        let hwdec = self
            .media_info
            .snapshot()
            .and_then(|snapshot| mpv_render_proof::available_text(&snapshot.hardware_decoder));
        kattri_client_core::playback_plan::verify_playback_delivery(predicted, actual, hwdec)
    }

    /// The rows of the media info panel, or `None` while it is closed. Until the first read of
    /// the player's properties lands, every value reads "Unavailable".
    pub(crate) fn media_info_view(&self) -> Option<MediaInfo> {
        if !self.media_info.is_open() {
            return None;
        }
        let input = match self.media_info.snapshot() {
            Some(snapshot) => {
                let (audio, subtitles) = self.track_inventory.as_ref().map_or_else(
                    || (Vec::new(), Vec::new()),
                    |inventory| {
                        (
                            inventory
                                .audio_tracks()
                                .map(MpvTrack::media_values)
                                .collect(),
                            inventory
                                .subtitle_tracks()
                                .map(MpvTrack::media_values)
                                .collect(),
                        )
                    },
                );
                media_input_from_mpv(&snapshot.stream_values(), &audio, &subtitles)
            }
            None => MediaInput::default(),
        };
        Some(MediaInfo::from_input(&input))
    }

    /// Queue the next read of the player's properties while the media info panel is open.
    fn refresh_media_info(&mut self, session: &MpvSession) {
        let now = Instant::now();
        if !self.file_loaded || !self.media_info.read_due(now) {
            return;
        }
        match session.request_stream_snapshot() {
            Ok(request_id) => self.media_info.read_queued(request_id, now),
            Err(_) => self.media_info.read_failed(now),
        }
    }

    pub(crate) fn reset_subtitle_delay(&mut self) {
        if self.subtitle_track_id.is_none() {
            self.sync_feedback =
                SyncFeedback::guidance("Select a subtitle track before resetting its delay.");
            return;
        }
        let Some(session) = self.session else {
            self.sync_feedback = SyncFeedback::error("libmpv is unavailable.");
            return;
        };
        self.policy.pending_subtitle_offset = None;
        self.policy.drift_calibrator.reset();
        self.policy.subtitle_speed = None;
        let _ = queue_subtitle_speed(session, 1.0);
        self.sync_controller.reset();
        match self.sync_controller.reset_subtitle_delay(session) {
            Ok(()) => {
                self.sync_feedback = SyncFeedback::pending("Resetting the subtitle delay to zero…")
            }
            Err(error) => self.sync_feedback = subtitle_delay_error(error),
        }
    }

    pub(crate) fn drift_ui_state(&self) -> DriftUiState {
        DriftUiState {
            has_first_anchor: self.policy.drift_calibrator.first_anchor().is_some(),
            preview_text: self
                .policy
                .drift_calibrator
                .preview()
                .map(|cal| cal.preview_text()),
            speed: self.policy.subtitle_speed.unwrap_or(1.0),
        }
    }

    /// Capture one two-anchor drift calibration point at the current playback position using the
    /// active subtitle delay (`text_seen = position - delay`). The first point arms the
    /// calibrator; the second solves linear drift and previews it live via validated allowlist
    /// options, or declines unreliable/different-cut pairs cleanly.
    pub(crate) fn record_drift_anchor(&mut self) {
        if self.subtitle_track_id.is_none() {
            self.sync_feedback =
                SyncFeedback::guidance("Select a subtitle track before calibrating drift.");
            return;
        }
        let Some(session) = self.session else {
            self.sync_feedback = SyncFeedback::error("libmpv is unavailable.");
            return;
        };
        let Some(position_secs) = self
            .controls
            .position_seconds
            .filter(|v| v.is_finite() && *v >= 0.0)
        else {
            self.sync_feedback =
                SyncFeedback::guidance("Wait for playback position before setting a drift anchor.");
            return;
        };
        let current_delay = self
            .policy
            .pending_subtitle_offset
            .map(|o| f64::from(o.millis()) / 1000.0)
            .or(self.subtitle_delay_seconds)
            .filter(|v| v.is_finite())
            .unwrap_or(0.0);
        let current_speed = self.policy.subtitle_speed.unwrap_or(1.0);
        let voice = Duration::from_secs_f64(position_secs);
        let text_secs = (position_secs - current_delay).max(0.0);
        let text = Duration::from_secs_f64(text_secs);
        let anchor = DriftAnchor::new(voice, text);
        match self
            .policy
            .drift_calibrator
            .record_anchor(anchor, current_delay, current_speed)
        {
            Ok(None) => {
                self.sync_feedback = SyncFeedback::pending(
                    "Drift anchor 1 saved. Seek at least 60 s ahead, align subtitles, then set anchor 2.",
                );
            }
            Ok(Some(solved)) => {
                let speed_ok = solved
                    .mpv_sub_speed()
                    .is_ok_and(|speed| queue_subtitle_speed(session, speed));
                let delay_ok = solved
                    .mpv_sub_delay_seconds()
                    .is_ok_and(|delay| queue_subtitle_delay_seconds(session, delay));
                if speed_ok && delay_ok {
                    self.policy.subtitle_speed = Some(solved.sub_speed);
                    self.subtitle_delay_seconds = Some(solved.sub_delay_seconds);
                    self.policy.pending_subtitle_offset = None;
                    self.sync_feedback = SyncFeedback::success(format!(
                        "Previewing {} — Apply to keep or Revert to undo.",
                        solved.preview_text()
                    ));
                } else {
                    let _ = self.policy.drift_calibrator.revert_preview();
                    self.sync_feedback = SyncFeedback::error(
                        "Computed drift adjustment exceeded the safe subtitle option limits.",
                    );
                }
            }
            Err(error) => {
                self.sync_feedback = SyncFeedback::error(error.to_string());
            }
        }
    }

    pub(crate) fn commit_drift_preview(&mut self) {
        if let Some(solved) = self.policy.drift_calibrator.commit_preview() {
            self.sync_feedback =
                SyncFeedback::success(format!("Applied {}.", solved.preview_text()));
        }
    }

    pub(crate) fn revert_drift_preview(&mut self) {
        let Some((prev_delay, prev_speed)) = self.policy.drift_calibrator.revert_preview() else {
            return;
        };
        if let Some(session) = self.session {
            let _ = queue_subtitle_speed(session, prev_speed);
            let _ = queue_subtitle_delay_seconds(session, prev_delay);
        }
        self.policy.subtitle_speed = ((prev_speed - 1.0).abs() > 1e-6).then_some(prev_speed);
        self.subtitle_delay_seconds = Some(prev_delay);
        self.policy.pending_subtitle_offset = None;
        self.sync_feedback = SyncFeedback::guidance("Reverted subtitle drift preview.");
    }

    pub(crate) fn subtitle_track_selected(&self) -> bool {
        self.subtitle_track_id.is_some()
    }

    pub(crate) fn is_buffering_paused(&self) -> bool {
        self.controls.cache_paused == Some(true)
    }

    /// Whether subtitles are shown, or `None` when no subtitle track is selected. The host
    /// uses this for exact "Subtitles on" / "Subtitles off" toast text.
    pub(crate) fn subtitles_visible(&self) -> Option<bool> {
        subtitle_visibility_state(&self.subtitle_visibility)
    }

    /// Hide or show subtitles without changing `sid`. The selected track stays
    /// open in mpv, so showing subtitles again does not rebuffer.
    pub(crate) fn toggle_subtitles(&mut self) {
        let Some(session) = self.session else {
            self.track_feedback = Some("libmpv is unavailable.".into());
            return;
        };
        let Some(visible) = self.subtitle_visibility.toggled() else {
            self.track_feedback = Some("Select a subtitle track first.".into());
            return;
        };
        match session.set_subtitle_visibility(visible) {
            Ok(_) => {
                self.subtitle_visibility.set_visible(visible);
                self.track_feedback = None;
            }
            Err(error) => {
                self.track_feedback = Some(format!("Could not toggle subtitles: {error}"));
            }
        }
    }

    pub(crate) fn subtitle_delay_seconds(&self) -> Option<f64> {
        self.subtitle_delay_seconds
    }

    pub(crate) fn sync_feedback(&self) -> &SyncFeedback {
        &self.sync_feedback
    }

    pub(crate) fn close(&mut self) -> Result<(), MpvError> {
        if let Some(renderer) = self.renderer.as_mut() {
            renderer.close()?;
        }
        self.renderer.take();
        self.unobserve_properties();
        Ok(())
    }

    fn unobserve_properties(&mut self) {
        let mut observations = [
            self.subtitle_track_observation.take(),
            self.subtitle_delay_observation.take(),
            self.playback_position_observation.take(),
            self.playback_paused_observation.take(),
            self.playback_duration_observation.take(),
            self.playback_speed_observation.take(),
            self.playback_volume_observation.take(),
            self.playback_mute_observation.take(),
            self.playback_cache_observation.take(),
        ];
        if let Some(session) = self.session {
            drain_observations(&mut observations, |observation| {
                let _ = session.unobserve_property(observation);
            });
        }
    }

    pub(crate) fn status(&self) -> &str {
        &self.status
    }

    /// True while a file is loaded and has not reached its end or an error.
    pub(crate) fn is_playing(&self) -> bool {
        self.file_loaded
    }

    /// Track a queued `screenshot-to-file` command so its reply can be reported.
    pub(crate) fn expect_screenshot(&mut self, command: CommandId) {
        self.screenshot_command = Some(command.get());
        self.screenshot_result = None;
    }

    /// The reply code for the last requested screenshot, once libmpv answers. `None` while the
    /// command is still queued, or when no screenshot was requested.
    pub(crate) fn take_screenshot_result(&mut self) -> Option<i32> {
        self.screenshot_result.take()
    }

    pub(crate) fn take_playback_event(&mut self) -> Option<PlaybackLifecycle> {
        self.playback_events.pop_front()
    }

    pub(crate) fn sync_play_sample(&self) -> crate::syncplay_bridge::PlaybackSample {
        crate::syncplay_bridge::PlaybackSample {
            generation: self.active_generation,
            loaded: self.file_loaded,
            restarted: self.playback_restart_seen,
            resume_pending: self.pending_resume_seconds.is_some(),
            cache_paused: self.controls.cache_paused,
            paused: self.controls.paused,
            position_ticks: self
                .playback_position_ticks()
                .and_then(|ticks| u64::try_from(ticks.as_ticks()).ok()),
        }
    }

    /// Runtime identity libmpv reported, once the capability probe finished. Taken once, because
    /// the host hands it to the app and never needs it again.
    pub(crate) fn take_runtime_identity(&mut self) -> Option<RuntimeIdentity> {
        self.identity.take()
    }

    pub(crate) fn has_renderer(&self) -> bool {
        self.renderer.is_some()
    }

    pub(crate) fn mark_frame_rendered(&mut self) {
        self.first_frame_rendered = true;
    }

    pub(crate) fn has_media(&self) -> bool {
        self.file_loaded || self.file_loading || self.pending_report_metadata().is_some()
    }

    pub(crate) fn is_loading(&self) -> bool {
        self.media_load.pending.is_some()
            || self.file_loading
            || (self.file_loaded
                && !self.first_frame_rendered
                && self.has_video_track() != Some(false))
    }
}

impl Drop for MpvHost<'_> {
    fn drop(&mut self) {
        // The host may be replaced or dropped without the window's explicit close path.
        // Unregister even if GL teardown fails; MpvRenderer::drop handles that case separately.
        let _ = self.close();
        self.unobserve_properties();
    }
}

/// Generic over the id so the test can use plain integers; `ObservationId` cannot be built
/// outside mpv-render.
fn drain_observations<T>(observations: &mut [Option<T>], mut unobserve: impl FnMut(T)) {
    for observation in observations.iter_mut().filter_map(Option::take) {
        unobserve(observation);
    }
}

fn probe_value<T>(value: CapabilityValue<T>, property: &str) -> ProbeValue<T> {
    match value {
        CapabilityValue::Available(value) => ProbeValue::Available(value),
        CapabilityValue::Unavailable(
            CapabilityUnavailable::MalformedNode
            | CapabilityUnavailable::InvalidUtf8
            | CapabilityUnavailable::MissingTerminator
            | CapabilityUnavailable::LimitExceeded,
        ) => ProbeValue::Unavailable(ProbeWarning::MalformedProperty {
            property: property.to_owned(),
        }),
        CapabilityValue::Unavailable(_) => {
            ProbeValue::Unavailable(ProbeWarning::PropertyUnavailable {
                property: property.to_owned(),
            })
        }
    }
}

fn track_menu_label(track: &MpvTrack) -> String {
    let title = track
        .title
        .as_deref()
        .filter(|value| !value.trim().is_empty())
        .map(compact_track_text);
    let language = track
        .language
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty() && !value.eq_ignore_ascii_case("und"))
        .map(|value| {
            LanguageCode::parse(value)
                .map_or_else(|| compact_track_text(value), |code| code.display_name())
        });
    let mut label = match (title, language) {
        (Some(title), Some(language))
            if !title.eq_ignore_ascii_case(&language)
                && !language
                    .split(" / ")
                    .any(|name| name.eq_ignore_ascii_case(&title)) =>
        {
            format!("\u{200E}{title} \u{200E}({language})")
        }
        (Some(title), _) => format!("\u{200E}{title}"),
        (None, Some(language)) => format!("\u{200E}{language}"),
        (None, None) => format!(
            "\u{200E}{}",
            track
                .codec
                .as_deref()
                .map(compact_track_text)
                .unwrap_or_else(|| "Track".into())
        ),
    };
    if let Some(codec) = track
        .codec
        .as_deref()
        .filter(|value| !value.trim().is_empty())
        && !label.contains(codec)
    {
        label.push_str(" · ");
        label.push_str(&compact_track_text(codec));
    }
    if let Some(channels) = track.channels.as_deref() {
        label.push_str(" · ");
        label.push_str(&compact_track_text(channels));
    }
    if let Some(rate) = track.sample_rate_hz {
        label.push_str(&format!(" · {} Hz", rate));
    }
    for (enabled, badge) in [
        (track.default == Some(true), "Default"),
        (track.forced == Some(true), "Forced"),
        (track.hearing_impaired == Some(true), "SDH"),
        (track.visual_impaired == Some(true), "AD"),
        (track.external == Some(true), "External"),
    ] {
        if enabled {
            label.push_str(" · ");
            label.push_str(badge);
        }
    }
    label.push_str(&format!(" · ID {}", track.id.get()));
    label
}

fn compact_track_text(value: &str) -> String {
    const MAX_CHARS: usize = 72;
    let mut chars = value.chars();
    let mut compact: String = chars.by_ref().take(MAX_CHARS).collect();
    if chars.next().is_some() {
        compact.push('…');
    }
    compact
}

fn describe_sync_update(update: SubtitleSyncUpdate) -> SyncFeedback {
    match update {
        SubtitleSyncUpdate::AwaitingOtherMarker {
            marker,
            replaced_previous,
        } => {
            let action = if replaced_previous {
                "updated"
            } else {
                "captured"
            };
            match marker {
                CalibrationMarker::VoiceHeard => SyncFeedback::guidance(format!(
                    "Spoken-line marker {action}. Now press ‘I see the subtitle’ when its text appears."
                )),
                CalibrationMarker::TextSeen => SyncFeedback::guidance(format!(
                    "Subtitle marker {action}. Now press ‘I hear the spoken line’ when it is spoken."
                )),
            }
        }
        SubtitleSyncUpdate::Applying {
            correction_seconds,
            target_delay_seconds,
        } => SyncFeedback::pending(format!(
            "Adjusting subtitle timing by {correction_seconds:+.3} s; target delay {target_delay_seconds:+.3} s…"
        )),
        SubtitleSyncUpdate::Confirmed { delay_seconds } => SyncFeedback::success(format!(
            "Subtitle delay confirmed at {delay_seconds:+.3} s."
        )),
        SubtitleSyncUpdate::Failed(failure) => SyncFeedback::error(match failure {
            SubtitleSyncFailure::PositionUnavailable { marker, .. } => match marker {
                CalibrationMarker::VoiceHeard => {
                    "Could not read the spoken-line time. Keep playback running and try again."
                }
                CalibrationMarker::TextSeen => {
                    "Could not read the subtitle time. Keep playback running and try again."
                }
            },
            SubtitleSyncFailure::CurrentDelayUnavailable { .. } => {
                "Could not read the current subtitle delay; no timing change was applied."
            }
            SubtitleSyncFailure::DelayCommandRejected { .. } => {
                "libmpv rejected the subtitle-delay change."
            }
            SubtitleSyncFailure::DelayConfirmationUnavailable { .. } => {
                "Could not confirm the subtitle-delay change; check the current delay before continuing."
            }
            SubtitleSyncFailure::DelayOutOfRange => {
                "The calculated subtitle delay is outside libmpv’s supported range."
            }
        }),
    }
}

fn subtitle_delay_error(error: SubtitleDelayError) -> SyncFeedback {
    if error.is_non_finite_input() {
        SyncFeedback::error("Subtitle delay must be finite.")
    } else {
        SyncFeedback::error("Could not queue the subtitle-delay control.")
    }
}

/// The confirmed subtitle visibility, or `None` when no subtitle track is selected.
fn subtitle_visibility_state(visibility: &SubtitleVisibility) -> Option<bool> {
    visibility.selected_track().map(|_| visibility.is_visible())
}

fn secondary_refusal_message(refusal: SecondaryRefusal) -> &'static str {
    match refusal {
        SecondaryRefusal::SelectorHidden => {
            "A second subtitle needs a file with at least two subtitle tracks."
        }
        SecondaryRefusal::SameAsPrimary => {
            "The secondary subtitle cannot be the primary subtitle track."
        }
        SecondaryRefusal::NotInInventory => "That subtitle track is not in this file.",
    }
}

/// The tracks of one kind, in inventory order, with the selection that picks each one and its
/// language for the per-series memory.
fn selection_matches_state(state: TrackSelectionState, selection: TrackSelection) -> bool {
    match (state, selection) {
        (TrackSelectionState::Automatic, TrackSelection::Automatic)
        | (TrackSelectionState::Disabled, TrackSelection::Disabled) => true,
        (TrackSelectionState::Track(current), TrackSelection::Track(candidate)) => {
            current == candidate
        }
        _ => false,
    }
}

fn track_language_from_mpv(track: &MpvTrack) -> TrackLanguage {
    TrackLanguage::from_raw(track.language.as_deref(), track.title.as_deref()).with_accessibility(
        track.forced == Some(true),
        track.hearing_impaired == Some(true),
        track.visual_impaired == Some(true),
    )
}

fn initial_audio_selection(
    inventory: &TrackInventory,
    memory: &SeriesLanguageMemory,
    series: Option<&str>,
) -> Option<TrackSelection> {
    // A selected sidecar takes precedence even when the series ID arrives late.
    if inventory.audio_selection() == TrackSelectionState::Disabled
        || inventory.audio_tracks().any(|t| {
            t.external == Some(true)
                && (t.selected == Some(true)
                    || inventory.audio_selection() == TrackSelectionState::Track(t.id))
        })
    {
        return None;
    }
    if let Some(series) = series.filter(|id| memory.entry_for(id).is_some()) {
        let languages: Vec<_> = inventory
            .audio_tracks()
            .map(track_language_from_mpv)
            .collect();
        if let AudioChoice::Track(index) = memory.choose_audio(series, &languages) {
            return inventory
                .audio_tracks()
                .nth(index)
                .map(|t| TrackSelection::Track(t.id));
        }
    }
    // Leave mpv's choice alone when the file gives us no signal.
    inventory.audio_tracks().nth(1)?;
    let embedded = || {
        inventory
            .audio_tracks()
            .filter(|t| t.external != Some(true))
    };
    let candidates: Vec<_> = embedded()
        .map(|t| {
            AudioTrackCandidate::from_raw(
                t.language.as_deref(),
                t.title.as_deref(),
                t.default == Some(true),
            )
        })
        .collect();
    if !candidates
        .iter()
        .any(|t| t.is_default || t.is_commentary || t.is_dub)
    {
        return None;
    }
    let index = choose_default_audio_fallback(&candidates, None, None)?;
    embedded().nth(index).map(|t| TrackSelection::Track(t.id))
}

fn track_candidates(
    inventory: &TrackInventory,
    kind: TrackKind,
) -> Vec<(TrackSelection, TrackLanguage)> {
    inventory
        .tracks()
        .iter()
        .filter(|track| track.kind == kind)
        .map(|track| {
            (
                TrackSelection::Track(track.id),
                track_language_from_mpv(track),
            )
        })
        .collect()
}

/// The memory event for a viewer's pick. Audio off and automatic selection are not language
/// choices, so they record nothing.
fn track_memory_event(
    kind: TrackMenuKind,
    selection: TrackSelection,
    inventory: &TrackInventory,
) -> Option<TrackMemoryEvent> {
    match (kind, selection) {
        (_, TrackSelection::Automatic) | (TrackMenuKind::Audio, TrackSelection::Disabled) => None,
        (TrackMenuKind::Subtitle, TrackSelection::Disabled) => Some(TrackMemoryEvent::SubtitlesOff),
        (kind, TrackSelection::Track(id)) => {
            // mpv scopes track ids by kind; a bare id may name two different tracks.
            let track = inventory.find_track(&kind.track_kind(), id)?;
            let language = track_language_from_mpv(track);
            Some(match kind {
                TrackMenuKind::Audio => TrackMemoryEvent::Audio(language),
                TrackMenuKind::Subtitle => TrackMemoryEvent::Subtitle(language),
            })
        }
    }
}

fn secondary_track_matches(kind: &TrackKind, id: i64, candidate: i64) -> bool {
    *kind == TrackKind::Subtitle && id == candidate
}

fn secondary_error(error: SubtitleSelectionError) -> String {
    format!("Could not set the secondary subtitle: {error}")
}

/// The offset that mpv's observed `sub-delay` represents, in whole milliseconds. Missing or
/// non-finite values read as zero.
fn observed_subtitle_offset(seconds: Option<f64>) -> SubtitleOffset {
    let millis = seconds
        .filter(|value| value.is_finite())
        .map_or(0, |value| (value * 1000.0).round() as i64);
    SubtitleOffset::from_millis_clamped(millis)
}

/// The decoded frame size from a stream snapshot, when both dimensions are positive integers.
/// mpv reports them as `video-params/w` and `video-params/h` strings.
fn stream_video_frame_size(snapshot: &StreamSnapshot) -> Option<(u32, u32)> {
    let dimension = |value: &CapabilityValue<String>| {
        mpv_render_proof::available_text(value)?
            .trim()
            .parse::<u32>()
            .ok()
            .filter(|value| *value > 0)
    };
    Some((dimension(&snapshot.width)?, dimension(&snapshot.height)?))
}

/// A playback control reached from a key press.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum PlaybackKeyAction {
    Stop,
    /// Hide or show subtitles without changing the selected track.
    ToggleSubtitles,
    SubtitleOffset {
        direction: OffsetDirection,
        step: OffsetStep,
    },
    FrameStep {
        backward: bool,
    },
    Chapter(ChapterStep),
    /// Seek relative to the current position in seconds (`J`/`L`, `Shift+J`/`Shift+L`).
    SeekSeconds(i64),
    /// Jump to a percentage of the known duration (`0`-`9`).
    JumpToPercent(u8),
    /// Show or hide the media info panel (M6-14).
    MediaInfo,
    /// Cycle the video aspect ratio. The caller that owns the settings store persists the new
    /// mode and applies it live; `dispatch_playback_key` only reaches this when no such caller
    /// intercepted it, so it applies the picture change without a save.
    CycleAspect,
}

/// Map one key to its playback control. `shift` selects the coarse subtitle step.
///
/// `X` stops playback. `V` hides or shows subtitles without changing the selected track.
/// `[` and `]` move subtitles earlier and later by the fine step, or the
/// coarse step with Shift. `,` and `.` step one frame back and forward. Page Up and Page Down
/// jump to the next and previous chapter. `I` shows or hides the media info
/// panel. Most follow mpv's defaults.
pub(crate) fn playback_key_action(key: Key, shift: bool) -> Option<PlaybackKeyAction> {
    let step = if shift {
        OffsetStep::Coarse
    } else {
        OffsetStep::Fine
    };
    match key {
        Key::X => Some(PlaybackKeyAction::Stop),
        Key::V => Some(PlaybackKeyAction::ToggleSubtitles),
        Key::OpenBracket => Some(PlaybackKeyAction::SubtitleOffset {
            direction: OffsetDirection::Earlier,
            step,
        }),
        Key::CloseBracket => Some(PlaybackKeyAction::SubtitleOffset {
            direction: OffsetDirection::Later,
            step,
        }),
        Key::Comma => Some(PlaybackKeyAction::FrameStep { backward: true }),
        Key::Period => Some(PlaybackKeyAction::FrameStep { backward: false }),
        Key::PageUp => Some(PlaybackKeyAction::Chapter(ChapterStep::Next)),
        Key::PageDown => Some(PlaybackKeyAction::Chapter(ChapterStep::Previous)),
        Key::J => Some(PlaybackKeyAction::SeekSeconds(if shift {
            -30
        } else {
            -10
        })),
        Key::L => Some(PlaybackKeyAction::SeekSeconds(if shift { 30 } else { 10 })),
        Key::Num0 if !shift => Some(PlaybackKeyAction::JumpToPercent(0)),
        Key::Num1 if !shift => Some(PlaybackKeyAction::JumpToPercent(10)),
        Key::Num2 if !shift => Some(PlaybackKeyAction::JumpToPercent(20)),
        Key::Num3 if !shift => Some(PlaybackKeyAction::JumpToPercent(30)),
        Key::Num4 if !shift => Some(PlaybackKeyAction::JumpToPercent(40)),
        Key::Num5 if !shift => Some(PlaybackKeyAction::JumpToPercent(50)),
        Key::Num6 if !shift => Some(PlaybackKeyAction::JumpToPercent(60)),
        Key::Num7 if !shift => Some(PlaybackKeyAction::JumpToPercent(70)),
        Key::Num8 if !shift => Some(PlaybackKeyAction::JumpToPercent(80)),
        Key::Num9 if !shift => Some(PlaybackKeyAction::JumpToPercent(90)),
        Key::I => Some(PlaybackKeyAction::MediaInfo),
        Key::A => Some(PlaybackKeyAction::CycleAspect),
        _ => None,
    }
}

/// The playback actions for the pressed keys in one frame of input, in event order. Releases
/// are ignored. Repeats count, so holding a key keeps stepping.
/// Fullscreen wheel seek: one vertical notch is five seconds, wheel up forward. Unrelated
/// pointer movement and horizontal-only wheels produce no seek.
pub(crate) fn wheel_seek_seconds(events: &[egui::Event]) -> Option<i64> {
    let notches: i64 = events
        .iter()
        .filter_map(|event| match event {
            egui::Event::MouseWheel { delta, .. } if delta.y > 0.0 => Some(1),
            egui::Event::MouseWheel { delta, .. } if delta.y < 0.0 => Some(-1),
            _ => None,
        })
        .sum();
    (notches != 0).then_some(notches * 5)
}

pub(crate) fn playback_key_actions(events: &[egui::Event]) -> Vec<PlaybackKeyAction> {
    events
        .iter()
        .filter_map(|event| match event {
            egui::Event::Key {
                key,
                pressed: true,
                modifiers,
                ..
            } => {
                // Playback shortcuts are bare keys except for Shift (the documented step
                // modifier). Ctrl/Alt/Cmd chords belong to the app and must not stop playback
                // or change tracks.
                if modifiers.ctrl || modifiers.alt || modifiers.mac_cmd || modifiers.command {
                    return None;
                }
                playback_key_action(*key, modifiers.shift)
            }
            _ => None,
        })
        .collect()
}

/// The one local media file this proof opens. `arguments` are the words left after the
/// host's own flags (`--profile`) are removed.
pub(crate) fn local_media_path(arguments: Vec<OsString>) -> Result<Option<String>, String> {
    let mut arguments = arguments.into_iter();
    let Some(argument) = arguments.next() else {
        return Ok(None);
    };
    if arguments.next().is_some() {
        return Err("pass at most one local media file to this host proof".into());
    }

    let argument = argument
        .into_string()
        .map_err(|_| "the local media path must be valid UTF-8 for mpv's command API".to_owned())?;
    if argument.contains("://") || argument.starts_with("\\\\") || argument.starts_with("//") {
        return Err(
            "network URLs and network shares are not accepted by the mpv host proof".into(),
        );
    }

    let path = PathBuf::from(argument);
    let canonical = path
        .canonicalize()
        .map_err(|error| format!("could not resolve local media file: {error}"))?;
    if !canonical.is_file() {
        return Err("the mpv host proof accepts only an existing local media file".into());
    }
    Ok(Some(canonical.to_string_lossy().into_owned()))
}

#[cfg(test)]
mod tests {
    #[test]
    fn subtitle_replacement_pauses_before_load_and_restores_only_when_needed() {
        assert_eq!(super::replacement_pause_plan(None), (None, None));
        assert_eq!(
            super::replacement_pause_plan(Some(true)),
            (Some(true), None)
        );
        assert_eq!(
            super::replacement_pause_plan(Some(false)),
            (Some(true), Some(false))
        );
    }

    #[test]
    fn observation_cleanup_drains_each_registration_once() {
        let mut observations = [Some(1_u64), None, Some(3)];
        let mut removed = Vec::new();
        super::drain_observations(&mut observations, |id| removed.push(id));

        assert_eq!(removed, [1, 3]);
        assert!(observations.iter().all(Option::is_none));
        super::drain_observations(&mut observations, |id| removed.push(id));
        assert_eq!(removed, [1, 3]);
    }

    #[test]
    fn validation_reporting_policy_stays_disabled_when_schedulers_are_recreated() {
        assert!(super::playback_report_scheduler(true).is_some());
        assert!(super::playback_report_scheduler(false).is_none());
        // The same policy is used on connection-generation changes, not just first launch.
        assert!(super::playback_report_scheduler(false).is_none());
    }

    use super::*;

    #[test]
    fn subtitles_visible_is_none_without_a_track_and_follows_toggles() {
        let mut visibility = SubtitleVisibility::default();
        assert_eq!(subtitle_visibility_state(&visibility), None);

        visibility.observe_track(Some(3));
        assert_eq!(subtitle_visibility_state(&visibility), Some(true));

        visibility.set_visible(false);
        assert_eq!(subtitle_visibility_state(&visibility), Some(false));

        visibility.set_visible(true);
        assert_eq!(subtitle_visibility_state(&visibility), Some(true));

        visibility.observe_track(None);
        assert_eq!(subtitle_visibility_state(&visibility), None);
    }

    #[test]
    fn stream_open_timeout_schedules_one_wakeup_and_turns_stop_into_failure() {
        let now = Instant::now();
        let mut opening = StreamOpening::Waiting(now + SERVER_OPEN_TIMEOUT);
        assert_eq!(opening.delay(now), Some(SERVER_OPEN_TIMEOUT));
        assert_eq!(
            opening.delay(now + SERVER_OPEN_TIMEOUT + Duration::from_secs(1)),
            Some(Duration::ZERO)
        );

        opening = StreamOpening::TimedOut;
        assert_eq!(opening.delay(now), None);
        assert_eq!(opening.finish(EndFileReason::Stop), EndFileReason::Error);
        assert!(opening == StreamOpening::Idle);
        assert_eq!(opening.finish(EndFileReason::Stop), EndFileReason::Stop);
    }

    #[test]
    fn remote_volume_writes_are_range_checked_by_the_allowlist() {
        let max = kattri_client_core::volume::VOLUME_BOOST_MAX_PERCENT;
        let low = remote_volume_write(0).expect("zero volume is allowed");
        assert_eq!((low.name, low.value.as_str()), ("volume", "0"));
        let top = remote_volume_write(max).expect("boost maximum is allowed");
        assert_eq!(top.value, max.to_string());
        assert!(remote_volume_write(max + 1).is_err());
    }

    #[test]
    fn decode_modes_map_to_checked_hwdec_writes_and_refusals_name_no_value() {
        for (mode, expected) in [
            (DecodeMode::Auto, "auto"),
            (DecodeMode::Off, "no"),
            (DecodeMode::D3d11va, "d3d11va"),
            (DecodeMode::Nvdec, "nvdec"),
            (DecodeMode::Vaapi, "vaapi"),
            (DecodeMode::Videotoolbox, "videotoolbox"),
        ] {
            assert_eq!(
                hwdec_write(hwdec_for_decode_mode(mode)).map(|option| (option.name, option.value)),
                Ok(("hwdec", expected.to_owned())),
                "{mode:?}"
            );
        }

        assert_eq!(
            hwdec_write(hwdec_for_decode_mode(DecodeMode::Vulkan)),
            Err(HwdecRefusal::NoMpvValue)
        );

        let refused = hwdec_write(Some("vaapi-egl"));
        assert_eq!(
            refused,
            Err(HwdecRefusal::Rejected(MpvOptionError::NotAllowedValue {
                name: "hwdec"
            }))
        );
        let text = refused.err().map(|refusal| refusal.to_string());
        assert_eq!(
            text.as_deref(),
            Some("mpv option `hwdec` is not an allowed value")
        );
    }

    #[test]
    fn end_file_status_reports_completion_or_the_libmpv_error_code() {
        assert_eq!(playback_end_status(0), "Playback ended");
        assert_eq!(
            playback_end_status(-12),
            "Playback ended with libmpv error -12"
        );
        assert_eq!(playback_end_status(12), "Playback ended");
    }

    #[test]
    fn only_error_end_reason_marks_playback_report_failed() {
        assert!(playback_end_failed(EndFileReason::Error));
        for reason in [
            EndFileReason::Eof,
            EndFileReason::Stop,
            EndFileReason::Quit,
            EndFileReason::Redirect,
            EndFileReason::Unknown(123),
        ] {
            assert!(!playback_end_failed(reason), "{reason:?}");
        }
    }

    #[test]
    fn failed_replacement_end_stops_the_preserved_report() {
        assert!(!end_preserves_report(true, EndFileReason::Error));
        assert!(end_preserves_report(true, EndFileReason::Stop));
        assert!(end_preserves_report(true, EndFileReason::Eof));
        assert!(!end_preserves_report(false, EndFileReason::Stop));
    }

    #[test]
    fn remembered_audio_retries_after_a_late_series_until_the_viewer_chooses() {
        use super::RememberedAudioState;

        let mut state = RememberedAudioState::default();
        // The first inventory can apply a fallback. Subtitle refreshes must not repeat it.
        assert!(state.begin_apply(false));
        assert_eq!(state, RememberedAudioState::AppliedWithoutSeries);
        assert!(!state.begin_apply(false));
        assert!(state.awaiting_series());
        // The late series ID retries remembered audio exactly once.
        assert!(state.begin_apply(true));
        assert_eq!(state, RememberedAudioState::Applied);
        assert!(!state.awaiting_series());
        assert!(!state.begin_apply(true));

        let mut chosen = RememberedAudioState::default();
        assert!(chosen.begin_apply(false));
        chosen.lock_user_choice();
        assert!(!chosen.awaiting_series());
        assert!(!chosen.begin_apply(true));
        assert_eq!(chosen, RememberedAudioState::UserChose);
    }

    #[test]
    fn handoff_lifecycle_queue_preserves_end_before_loaded_across_frames() {
        for batched in [false, true] {
            let mut state = MediaLoadState {
                active: Some("old"),
                active_entry_id: Some(11),
                pending: Some(PendingMediaLoad {
                    command_id: 42,
                    generation: Some(10),
                    relay: Some("new"),
                    resume_seconds: None,
                    post_load_paused: None,
                    item: ItemPlaybackState::default(),
                    report_metadata: None,
                    preserve_report: false,
                }),
            };
            let mut events = std::collections::VecDeque::new();
            assert!(state.ended(Some(11)));
            events.push_back(PlaybackLifecycle::End(PlaybackEnd {
                reason: EndFileReason::Eof,
                item_id: Some("movie".into()),
                was_live: false,
                generation: Some(10),
                was_loaded: true,
                command_submission_failed: false,
                position_ticks: None,
            }));
            let mut delivered = Vec::new();
            if !batched {
                assert!(matches!(
                    events.pop_front(),
                    Some(PlaybackLifecycle::End(_))
                ));
                delivered.push("end");
            }
            state.started(Some(12)).unwrap();
            events.push_back(PlaybackLifecycle::Loaded(10));
            while let Some(event) = events.pop_front() {
                delivered.push(match event {
                    PlaybackLifecycle::End(_) => "end",
                    PlaybackLifecycle::Loaded(_) => "loaded",
                    PlaybackLifecycle::ReplacementLoadFailed { .. } => "replacement_failed",
                    PlaybackLifecycle::CloseUnreportedLiveStream(_) => "close_live",
                });
            }
            assert_eq!(delivered, ["end", "loaded"]);
            assert_eq!(state.active, Some("new"));
            assert!(!state.ended(Some(11)));
            assert_eq!(state.active, Some("new"));
        }
    }

    #[test]
    fn secondary_read_correlation_rejects_stale_and_clears_failed_selection() {
        let mut policy = PlaybackPolicyState {
            secondary_subtitle: Some(SubtitleTrackId::new(1)),
            secondary_read: Some((20, Some(7))),
            ..Default::default()
        };
        assert_eq!(policy.finish_secondary_read(19, Some(7), Ok(Some(2))), None);
        assert_eq!(policy.secondary_subtitle, Some(SubtitleTrackId::new(1)));
        assert_eq!(policy.finish_secondary_read(20, Some(8), Ok(Some(2))), None);
        assert_eq!(policy.secondary_subtitle, Some(SubtitleTrackId::new(1)));
        policy.secondary_read = Some((21, Some(7)));
        assert_eq!(
            policy.finish_secondary_read(21, Some(7), Err(())),
            Some(false)
        );
        assert_eq!(policy.secondary_subtitle, None);
    }

    #[test]
    fn secondary_read_reconciles_primary_changed_during_pending_read() {
        let mut policy = PlaybackPolicyState {
            secondary_read: Some((20, Some(7))),
            ..Default::default()
        };
        assert_eq!(
            policy.finish_secondary_read(20, Some(7), Ok(Some(2))),
            Some(true)
        );
        let primary = Some(SubtitleTrackId::new(2));
        let inventory = [SubtitleTrackId::new(1), SubtitleTrackId::new(2)];
        assert!(reconcile_secondary(primary, policy.secondary_subtitle, &inventory).is_none());
    }

    #[test]
    fn secondary_label_uses_subtitle_when_track_ids_overlap() {
        let tracks = [
            (TrackKind::Audio, 2, "audio"),
            (TrackKind::Subtitle, 2, "subtitle"),
        ];
        let label = tracks
            .iter()
            .find(|(kind, id, _)| secondary_track_matches(kind, *id, 2))
            .map(|(_, _, label)| *label);
        assert_eq!(label, Some("subtitle"));
    }

    #[test]
    fn audio_fallback_skips_commentary_and_obeys_explicit_series_memory() {
        use mpv_render_proof::{MpvTrack, MpvTrackId, TrackKind};
        let audio = |id, language: &str, title: &str, default| MpvTrack {
            id: MpvTrackId::new(id),
            kind: TrackKind::Audio,
            title: Some(title.to_owned()),
            language: Some(language.to_owned()),
            default: Some(default),
            codec: None,
            decoder: None,
            selected: None,
            external: None,
            forced: None,
            visual_impaired: None,
            hearing_impaired: None,
            channels: None,
            sample_rate_hz: None,
        };
        let inventory = TrackInventory::from_tracks(vec![
            audio(7, "eng", "Commentary", true),
            audio(9, "jpn", "Original", false),
            audio(12, "nld", "Main", true),
        ]);
        let mut memory = super::SeriesLanguageMemory::default();
        let series = Some("11111111111111111111111111111111");
        assert_eq!(
            super::initial_audio_selection(&inventory, &memory, series),
            Some(TrackSelection::Track(MpvTrackId::new(12)))
        );
        memory.record_audio(series, &TrackLanguage::from_raw(Some("ja"), None));
        assert_eq!(
            super::initial_audio_selection(&inventory, &memory, series),
            Some(TrackSelection::Track(MpvTrackId::new(9)))
        );
        let mut external = audio(15, "eng", "Separate audio", false);
        external.external = Some(true);
        external.selected = Some(true);
        let inventory =
            TrackInventory::from_tracks(vec![audio(9, "jpn", "Original", true), external]);
        assert_eq!(
            super::initial_audio_selection(&inventory, &memory, series),
            None
        );
    }

    #[test]
    fn track_accessibility_flags_are_recorded_restored_and_badged() {
        use mpv_render_proof::{MpvTrack, MpvTrackId, TrackKind};

        let mut ad_audio = MpvTrack {
            id: MpvTrackId::new(2),
            kind: TrackKind::Audio,
            title: Some("Audio Description".into()),
            language: Some("eng".into()),
            codec: Some("aac".into()),
            decoder: None,
            selected: None,
            external: None,
            default: None,
            forced: None,
            visual_impaired: Some(true),
            hearing_impaired: None,
            channels: None,
            sample_rate_hz: None,
        };
        let plain_audio = MpvTrack {
            id: MpvTrackId::new(1),
            title: Some("Main".into()),
            visual_impaired: Some(false),
            default: Some(true),
            ..ad_audio.clone()
        };
        let sdh_sub = MpvTrack {
            id: MpvTrackId::new(4),
            kind: TrackKind::Subtitle,
            title: Some("English SDH".into()),
            language: Some("eng".into()),
            codec: Some("subrip".into()),
            decoder: None,
            selected: None,
            external: None,
            default: None,
            forced: Some(false),
            visual_impaired: None,
            hearing_impaired: Some(true),
            channels: None,
            sample_rate_hz: None,
        };
        let plain_sub = MpvTrack {
            id: MpvTrackId::new(3),
            title: Some("English".into()),
            hearing_impaired: Some(false),
            ..sdh_sub.clone()
        };
        assert!(super::track_menu_label(&ad_audio).contains("· AD"));
        let inv1 = TrackInventory::from_tracks(vec![
            plain_audio.clone(),
            ad_audio.clone(),
            plain_sub.clone(),
            sdh_sub.clone(),
        ]);
        let mut memory = super::SeriesLanguageMemory::default();
        let series_id = "22222222222222222222222222222222";
        let series = Some(series_id);
        if let Some(TrackMemoryEvent::Audio(lang)) = super::track_memory_event(
            TrackMenuKind::Audio,
            TrackSelection::Track(ad_audio.id),
            &inv1,
        ) {
            memory.record_audio(series, &lang);
        } else {
            panic!("expected recorded audio event");
        }
        if let Some(TrackMemoryEvent::Subtitle(lang)) = super::track_memory_event(
            TrackMenuKind::Subtitle,
            TrackSelection::Track(sdh_sub.id),
            &inv1,
        ) {
            memory.record_subtitle(series, &lang);
        } else {
            panic!("expected recorded subtitle event");
        }
        // Next episode reorders tracks and renames titles, keeping accessibility flags.
        ad_audio.id = MpvTrackId::new(7);
        ad_audio.title = Some("Descriptive".into());
        let renamed_sdh = MpvTrack {
            id: MpvTrackId::new(9),
            title: Some("CC".into()),
            ..sdh_sub
        };
        let inv2 = TrackInventory::from_tracks(vec![
            ad_audio.clone(),
            plain_audio,
            plain_sub,
            renamed_sdh.clone(),
        ]);
        assert_eq!(
            super::initial_audio_selection(&inv2, &memory, series),
            Some(TrackSelection::Track(ad_audio.id))
        );
        let subs = super::track_candidates(&inv2, TrackKind::Subtitle);
        let sub_langs: Vec<_> = subs.iter().map(|(_, lang)| lang.clone()).collect();
        assert_eq!(
            memory.choose_subtitle(series_id, &sub_langs),
            super::SubtitleChoice::Track(1)
        );
    }

    #[test]
    fn track_memory_event_uses_the_selected_kind_when_ids_overlap() {
        use mpv_render_proof::{MpvTrack, MpvTrackId, TrackKind};

        let shared_id = MpvTrackId::new(1);
        let track = |kind: TrackKind, language: &str| MpvTrack {
            id: shared_id,
            kind,
            title: None,
            language: Some(language.to_owned()),
            codec: None,
            decoder: None,
            selected: None,
            external: None,
            default: None,
            forced: None,
            visual_impaired: None,
            hearing_impaired: None,
            channels: None,
            sample_rate_hz: None,
        };
        let inventory = TrackInventory::from_tracks(vec![
            track(TrackKind::Audio, "de"),
            track(TrackKind::Subtitle, "eng"),
        ]);
        let event = super::track_memory_event(
            TrackMenuKind::Subtitle,
            TrackSelection::Track(shared_id),
            &inventory,
        );
        assert_eq!(
            event,
            Some(TrackMemoryEvent::Subtitle(TrackLanguage::from_raw(
                Some("eng"),
                None
            )))
        );
    }

    #[test]
    fn concurrent_audio_and_subtitle_replies_keep_their_own_memory() {
        for subtitle_first in [true, false] {
            let mut pending = vec![(1, TrackMenuKind::Audio), (2, TrackMenuKind::Subtitle)];
            let mut memory = vec![
                (
                    1,
                    TrackMemoryEvent::Audio(TrackLanguage::from_raw(Some("en"), None)),
                ),
                (2, TrackMemoryEvent::SubtitlesOff),
            ];
            let first = if subtitle_first { 2 } else { 1 };
            let second = 3 - first;
            let (kind, event) = take_track_reply(&mut pending, &mut memory, first).unwrap();
            assert!(matches!(
                (kind, event),
                (TrackMenuKind::Audio, Some(TrackMemoryEvent::Audio(_)))
                    | (
                        TrackMenuKind::Subtitle,
                        Some(TrackMemoryEvent::SubtitlesOff)
                    )
            ));
            assert_eq!(pending.len(), 1);
            assert_eq!(memory.len(), 1);
            let (kind, event) = take_track_reply(&mut pending, &mut memory, second).unwrap();
            assert!(matches!(
                (kind, event),
                (TrackMenuKind::Audio, Some(TrackMemoryEvent::Audio(_)))
                    | (
                        TrackMenuKind::Subtitle,
                        Some(TrackMemoryEvent::SubtitlesOff)
                    )
            ));
            assert!(pending.is_empty());
            assert!(memory.is_empty());
        }
    }

    #[test]
    fn replacement_keeps_the_new_relay_until_its_matching_entry_ends() {
        let mut state = MediaLoadState {
            active: Some("old relay"),
            active_entry_id: Some(11),
            pending: Some(PendingMediaLoad {
                command_id: 42,
                generation: Some(10),
                relay: Some("new relay"),
                resume_seconds: Some(8.0),
                post_load_paused: None,
                item: ItemPlaybackState::default(),
                report_metadata: None,
                preserve_report: false,
            }),
        };
        assert!(state.ended(Some(11)));
        assert_eq!(state.active, None);
        assert_eq!(
            state.pending.as_ref().and_then(|load| load.relay),
            Some("new relay")
        );
        let started = state.started(Some(12)).expect("queued replacement");
        assert_eq!(started.resume_seconds, Some(8.0));
        assert_eq!(state.active, Some("new relay"));
        assert!(
            !state.ended(Some(11)),
            "late old end cannot close new relay"
        );
        assert_eq!(state.active, Some("new relay"));
        assert!(state.ended(Some(12)));
        assert_eq!(state.active, None);
    }

    #[test]
    fn replacing_a_relay_with_local_media_releases_it_even_before_old_end() {
        for old_ends_first in [false, true] {
            let mut state = MediaLoadState {
                active: Some("old"),
                active_entry_id: Some(11),
                pending: Some(PendingMediaLoad {
                    command_id: 42,
                    generation: Some(10),
                    relay: None,
                    resume_seconds: None,
                    post_load_paused: None,
                    item: ItemPlaybackState::default(),
                    report_metadata: None,
                    preserve_report: false,
                }),
            };
            if old_ends_first {
                assert!(state.ended(Some(11)));
            }
            assert!(state.started(Some(12)).is_some());
            assert_eq!(state.active, None);
            assert!(!state.ended(Some(11)));
            assert_eq!(state.active_entry_id, Some(12));
        }
    }

    #[test]
    fn failed_load_clears_only_its_pending_relay() {
        let mut state = MediaLoadState {
            active: Some("currently playing"),
            active_entry_id: Some(11),
            pending: Some(PendingMediaLoad {
                command_id: 42,
                generation: Some(10),
                relay: Some("queued relay"),
                resume_seconds: None,
                post_load_paused: None,
                item: ItemPlaybackState::default(),
                report_metadata: None,
                preserve_report: false,
            }),
        };
        assert!(state.reject_command(41).is_none());
        assert!(state.pending.is_some());
        assert!(state.reject_command(42).is_some());
        assert!(state.pending.is_none());
        assert_eq!(state.active, Some("currently playing"));
        assert_eq!(state.active_entry_id, Some(11));
    }

    #[test]
    fn a_started_load_carries_its_own_report_metadata() {
        let metadata = PlaybackReportMetadata {
            item_id: "new-item".into(),
            media_source_id: None,
            live_stream_id: None,
            live_tune_started_at: None,
            audio_stream_index: None,
            subtitle_stream_index: None,
            play_session_id: None,
            play_method: jellyfin_api::PlayMethod::DirectPlay,
            can_seek: None,
            repeat_mode: None,
            playback_order: None,
            now_playing_queue: None,
        };
        let mut state = MediaLoadState::<()> {
            active: None,
            active_entry_id: None,
            pending: Some(PendingMediaLoad {
                command_id: 1,
                generation: Some(7),
                relay: None,
                resume_seconds: None,
                post_load_paused: None,
                item: ItemPlaybackState::default(),
                report_metadata: Some(metadata),
                preserve_report: false,
            }),
        };

        let load = state.started(Some(3)).expect("matching load");
        assert_eq!(
            load.report_metadata.map(|metadata| metadata.item_id),
            Some("new-item".to_owned())
        );
        assert_eq!(state.active_entry_id, Some(3));
        assert!(state.started(Some(4)).is_none(), "one start per load");
    }

    #[test]
    fn segments_are_delivered_to_the_matching_pending_or_active_item() {
        let mut active = ItemPlaybackState {
            segment_item_id: Some("old".into()),
            ..Default::default()
        };
        let mut state = MediaLoadState::<()> {
            active: None,
            active_entry_id: Some(11),
            pending: Some(PendingMediaLoad {
                command_id: 42,
                generation: Some(10),
                relay: None,
                resume_seconds: None,
                post_load_paused: None,
                item: ItemPlaybackState {
                    segment_item_id: Some("new".into()),
                    ..Default::default()
                },
                report_metadata: None,
                preserve_report: false,
            }),
        };
        state.load_segments(&mut active, "new", vec![]);
        assert_eq!(
            state
                .pending
                .as_ref()
                .and_then(|load| load.item.segment_skipper.item_id()),
            Some("new")
        );
        assert_eq!(active.segment_skipper.item_id(), None);
        state.load_segments(&mut active, "old", vec![]);
        assert_eq!(active.segment_skipper.item_id(), Some("old"));
        state.load_segments(&mut active, "unrelated", vec![]);
        assert_eq!(active.segment_skipper.item_id(), Some("old"));
        assert_eq!(
            state
                .pending
                .as_ref()
                .and_then(|load| load.item.segment_skipper.item_id()),
            Some("new")
        );
    }

    #[test]
    fn resume_target_uses_positive_ticks_and_report_start_waits_for_playing_and_seek() {
        assert_eq!(resume_position_seconds(None), None);
        assert_eq!(resume_position_seconds(Some(0)), None);
        assert_eq!(resume_position_seconds(Some(-1)), None);
        assert_eq!(resume_position_seconds(Some(80_000_000)), Some(8.0));

        assert!(playback_can_start_report(Some(false), true, true, false));
        assert!(!playback_can_start_report(Some(true), true, true, false));
        assert!(!playback_can_start_report(None, true, true, false));
        assert!(!playback_can_start_report(Some(false), false, true, false));
        assert!(!playback_can_start_report(Some(false), true, false, false));
        assert!(!playback_can_start_report(Some(false), true, true, true));
    }

    #[test]
    fn pre_load_start_option_is_allowlisted_and_clears_with_none() {
        let resume = start_time_option(Some(8.0)).expect("resume start is valid");
        assert_eq!(resume.name, "start");
        assert_eq!(resume.value, "+8.000");
        let cleared = start_time_option(None).expect("start=none is valid");
        assert_eq!(cleared.name, "start");
        assert_eq!(cleared.value, "none");
        assert!(start_time_option(Some(-1.0)).is_err());
        assert!(start_time_option(Some(f64::NAN)).is_err());
        assert!(resume_position_reached(Some(8.0), 8.0));
        assert!(resume_position_reached(Some(8.9), 8.0));
        assert!(resume_position_reached(Some(9.5), 8.0));
        assert!(!resume_position_reached(Some(6.9), 8.0));
        assert!(!resume_position_reached(None, 8.0));
        assert!(resume_target_past_duration(99.0, Some(100.0)));
        assert!(!resume_target_past_duration(8.0, Some(100.0)));
        assert!(!resume_target_past_duration(99.0, None));
        assert!(!resume_target_past_duration(0.0, Some(0.0)));
    }

    #[test]
    fn resume_settle_covers_target_past_duration_when_duration_arrives_first() {
        // Regression for the Duration-before-FileLoaded order (PB-01 probe): the duration is
        // already known at settle time and no later Duration change will fire, while the
        // position can never reach a target beyond the end of the file.
        assert!(resume_settled(Some(100.0), Some(100.0), 130.0));
        assert!(resume_settled(None, Some(100.0), 130.0));
        assert!(resume_settled(Some(0.0), Some(100.0), 99.5));
        // A target inside the file still waits for its position.
        assert!(!resume_settled(Some(0.0), Some(100.0), 50.0));
        assert!(!resume_settled(None, Some(100.0), 50.0));
        assert!(!resume_settled(None, None, 50.0));
        // Unknown duration and an unreached position keep waiting for the settle deadline.
        assert!(!resume_settled(Some(10.0), None, 50.0));
        assert!(resume_settled(Some(49.5), None, 50.0));
    }

    #[test]
    fn playback_reports_clamp_positions_to_known_duration() {
        assert!(
            position_ticks_clamped(Some(130.0), Some(120.0))
                == Some(JellyfinTicks::from_ticks(1_200_000_000)),
            "position above duration should clamp to the duration in ticks"
        );
        assert!(
            position_ticks_clamped(Some(0.0), Some(120.0)) == Some(JellyfinTicks::from_ticks(0)),
            "zero position should map to 0 ticks"
        );
        assert!(
            position_ticks_clamped(Some(f64::NAN), Some(120.0)).is_none(),
            "NaN position should produce no ticks"
        );
    }

    #[test]
    fn marker_button_labels_map_to_the_matching_calibration_markers() {
        assert_eq!(
            SYNC_MARKER_BUTTONS,
            [
                (CalibrationMarker::VoiceHeard, "I hear the spoken line"),
                (CalibrationMarker::TextSeen, "I see the subtitle"),
            ]
        );
    }

    #[test]
    fn first_marker_feedback_names_the_other_accessible_action() {
        let heard = describe_sync_update(SubtitleSyncUpdate::AwaitingOtherMarker {
            marker: CalibrationMarker::VoiceHeard,
            replaced_previous: false,
        });
        let (message, tone) = heard.display();
        assert_eq!(tone, SyncFeedbackTone::Guidance);
        assert!(message.contains("I see the subtitle"));

        let seen = describe_sync_update(SubtitleSyncUpdate::AwaitingOtherMarker {
            marker: CalibrationMarker::TextSeen,
            replaced_previous: true,
        });
        let (message, tone) = seen.display();
        assert_eq!(tone, SyncFeedbackTone::Guidance);
        assert!(message.contains("updated"));
        assert!(message.contains("I hear the spoken line"));
    }

    #[test]
    fn calculated_offset_and_readback_have_distinct_feedback_states() {
        let applying = describe_sync_update(SubtitleSyncUpdate::Applying {
            correction_seconds: -0.375,
            target_delay_seconds: 0.125,
        });
        let (message, tone) = applying.display();
        assert_eq!(tone, SyncFeedbackTone::Pending);
        assert!(message.contains("-0.375 s"));
        assert!(message.contains("+0.125 s"));

        let confirmed = describe_sync_update(SubtitleSyncUpdate::Confirmed {
            delay_seconds: 0.125,
        });
        let (message, tone) = confirmed.display();
        assert_eq!(tone, SyncFeedbackTone::Success);
        assert!(message.contains("confirmed"));
        assert!(message.contains("+0.125 s"));
    }

    #[test]
    fn controller_failures_are_presented_as_actionable_errors() {
        let failed = describe_sync_update(SubtitleSyncUpdate::Failed(
            SubtitleSyncFailure::PositionUnavailable {
                marker: CalibrationMarker::TextSeen,
                mpv_error: None,
            },
        ));
        let (message, tone) = failed.display();
        assert_eq!(tone, SyncFeedbackTone::Error);
        assert!(message.contains("subtitle time"));
        assert!(message.contains("Keep playback running"));
    }

    #[test]
    fn controls_snapshot_carries_observed_values_and_lifecycle_clear_resets_them() {
        let mut controls = PlaybackControlsState::default();
        controls.apply_observation(
            PlaybackProperty::TimePosition,
            PlaybackPropertyValue::TimePosition(Some(42.5)),
        );
        controls.apply_observation(
            PlaybackProperty::Duration,
            PlaybackPropertyValue::Duration(Some(300.0)),
        );
        controls.apply_observation(
            PlaybackProperty::Paused,
            PlaybackPropertyValue::Paused(Some(true)),
        );
        controls.apply_observation(
            PlaybackProperty::Speed,
            PlaybackPropertyValue::Speed(Some(1.25)),
        );
        controls.chapters.push(PlaybackChapter {
            index: 0,
            title: "Opening".into(),
            time: Duration::from_secs(12),
        });

        {
            let snapshot = controls.snapshot();
            assert_eq!(snapshot.position_seconds, Some(42.5));
            assert_eq!(snapshot.duration_seconds, Some(300.0));
            assert_eq!(snapshot.paused, Some(true));
            assert_eq!(snapshot.speed_multiplier, Some(1.25));
            assert_eq!(snapshot.chapters[0].title, "Opening");
        }

        controls.clear();
        let snapshot = controls.snapshot();
        assert_eq!(snapshot.position_seconds, None);
        assert_eq!(snapshot.duration_seconds, None);
        assert_eq!(snapshot.paused, None);
        assert_eq!(snapshot.speed_multiplier, None);
        assert!(snapshot.chapters.is_empty());
    }

    #[test]
    fn ending_paused_playback_resets_pause_unless_another_load_is_pending() {
        assert!(super::reset_pause_after_end(Some(true), false));
        assert!(super::reset_pause_after_end(None, false));
        assert!(!super::reset_pause_after_end(Some(false), false));
        for paused in [Some(true), Some(false), None] {
            assert!(!super::reset_pause_after_end(paused, true));
        }
    }

    #[test]
    fn playback_end_reset_uses_normal_speed() {
        assert_eq!(stop_reset_speed(), 1.0);
    }

    #[test]
    fn invalid_property_observations_clear_only_the_matching_value() {
        let mut controls = PlaybackControlsState::default();
        controls.apply_observation(
            PlaybackProperty::Duration,
            PlaybackPropertyValue::Duration(Some(120.0)),
        );
        controls.apply_observation(
            PlaybackProperty::Speed,
            PlaybackPropertyValue::Speed(Some(1.0)),
        );
        controls.apply_observation(
            PlaybackProperty::Duration,
            PlaybackPropertyValue::Duration(Some(f64::NAN)),
        );
        controls.apply_observation(
            PlaybackProperty::Speed,
            PlaybackPropertyValue::Speed(Some(0.0)),
        );
        assert_eq!(controls.duration_seconds, None);
        assert_eq!(controls.speed_multiplier, None);
    }

    #[test]
    fn duration_conversion_rejects_unavailable_or_invalid_values() {
        assert_eq!(duration_from_seconds(0.0), Some(Duration::ZERO));
        assert_eq!(
            duration_from_seconds(1.25),
            Some(Duration::from_millis(1250))
        );
        assert_eq!(duration_from_seconds(-1.0), None);
        assert_eq!(duration_from_seconds(f64::NAN), None);
        assert_eq!(duration_from_seconds(f64::INFINITY), None);
    }

    #[test]
    fn relative_seek_delta_clamps_to_media_bounds_and_preserves_relative_seek() {
        let duration = Duration::from_secs(100);
        assert_eq!(
            relative_seek_delta(Some(Duration::from_secs(5)), duration, -10),
            -5.0
        );
        assert_eq!(
            relative_seek_delta(Some(Duration::from_secs(95)), duration, 10),
            4.0
        );
        assert_eq!(relative_seek_delta(None, duration, 10), 10.0);
    }

    #[test]
    fn chapter_choices_are_bounded_titled_and_skip_invalid_times() {
        let mut source = vec![
            (Some("Opening".into()), 12.5),
            (Some("  ".into()), 35.0),
            (Some("Invalid".into()), f64::NAN),
        ];
        source.extend((0..MAX_CONTROL_CHAPTERS + 2).map(|index| (Some(format!("C{index}")), 50.0)));

        let chapters = playback_chapters(source);
        assert_eq!(chapters.len(), MAX_CONTROL_CHAPTERS);
        assert_eq!(chapters[0].index, 0);
        assert_eq!(chapters[0].title, "Opening");
        assert_eq!(chapters[0].time, Duration::from_millis(12_500));
        assert_eq!(chapters[1].index, 1);
        assert_eq!(chapters[1].title, "Chapter 2");
        assert_eq!(chapters[2].index, 3);
    }

    #[test]
    fn fullscreen_wheel_notches_seek_in_five_second_steps() {
        let wheel = |dx: f32, dy: f32| {
            vec![egui::Event::MouseWheel {
                unit: egui::MouseWheelUnit::Point,
                delta: egui::vec2(dx, dy),
                phase: egui::TouchPhase::Move,
                source: egui::MouseWheelSource::Unknown,
                modifiers: egui::Modifiers::NONE,
            }]
        };
        assert_eq!(wheel_seek_seconds(&wheel(0.0, 1.0)), Some(5));
        assert_eq!(wheel_seek_seconds(&wheel(0.0, -1.0)), Some(-5));
        assert_eq!(wheel_seek_seconds(&wheel(0.0, 0.0)), None);
        assert_eq!(wheel_seek_seconds(&wheel(2.0, 0.0)), None);
        assert_eq!(wheel_seek_seconds(&[]), None);
    }

    #[test]
    fn playback_keys_map_to_their_controls() {
        assert_eq!(
            playback_key_action(Key::X, false),
            Some(PlaybackKeyAction::Stop)
        );
        assert_eq!(
            playback_key_action(Key::V, false),
            Some(PlaybackKeyAction::ToggleSubtitles)
        );
        assert_eq!(
            playback_key_action(Key::OpenBracket, false),
            Some(PlaybackKeyAction::SubtitleOffset {
                direction: OffsetDirection::Earlier,
                step: OffsetStep::Fine,
            })
        );
        assert_eq!(
            playback_key_action(Key::CloseBracket, true),
            Some(PlaybackKeyAction::SubtitleOffset {
                direction: OffsetDirection::Later,
                step: OffsetStep::Coarse,
            })
        );
        assert_eq!(
            playback_key_action(Key::Comma, false),
            Some(PlaybackKeyAction::FrameStep { backward: true })
        );
        assert_eq!(
            playback_key_action(Key::Period, false),
            Some(PlaybackKeyAction::FrameStep { backward: false })
        );
        assert_eq!(
            playback_key_action(Key::PageUp, false),
            Some(PlaybackKeyAction::Chapter(ChapterStep::Next))
        );
        assert_eq!(
            playback_key_action(Key::PageDown, false),
            Some(PlaybackKeyAction::Chapter(ChapterStep::Previous))
        );
        assert_eq!(
            playback_key_action(Key::I, false),
            Some(PlaybackKeyAction::MediaInfo)
        );
        assert_eq!(
            playback_key_action(Key::A, false),
            Some(PlaybackKeyAction::CycleAspect)
        );
        assert_eq!(playback_key_action(Key::Space, false), None);
    }

    #[test]
    fn key_events_yield_actions_only_for_presses_in_order() {
        use egui::{Event, Modifiers};
        let press = |key, modifiers| Event::Key {
            key,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers,
        };
        let events = [
            press(Key::CloseBracket, Modifiers::NONE),
            Event::Key {
                key: Key::CloseBracket,
                physical_key: None,
                pressed: false,
                repeat: false,
                modifiers: Modifiers::NONE,
            },
            press(Key::OpenBracket, Modifiers::SHIFT),
            press(Key::Space, Modifiers::NONE),
        ];
        assert_eq!(
            playback_key_actions(&events),
            vec![
                PlaybackKeyAction::SubtitleOffset {
                    direction: OffsetDirection::Later,
                    step: OffsetStep::Fine,
                },
                PlaybackKeyAction::SubtitleOffset {
                    direction: OffsetDirection::Earlier,
                    step: OffsetStep::Coarse,
                },
            ]
        );
    }

    #[test]
    fn observed_offset_reads_mpv_seconds_in_whole_milliseconds() {
        assert_eq!(observed_subtitle_offset(None), SubtitleOffset::ZERO);
        assert_eq!(
            observed_subtitle_offset(Some(f64::NAN)),
            SubtitleOffset::ZERO
        );
        assert_eq!(observed_subtitle_offset(Some(-0.25)).millis(), -250);
        assert_eq!(observed_subtitle_offset(Some(0.05)).millis(), 50);
        assert_eq!(observed_subtitle_offset(Some(60.0)).millis(), 5_000);
    }

    #[test]
    fn drift_option_helpers_enforce_allowlist_and_reset_cleanly() {
        #[derive(Default)]
        struct DriftQueue(std::cell::RefCell<Vec<String>>);
        impl super::CommandQueue for DriftQueue {
            fn enqueue(&self, arguments: &[&str]) -> Result<(), MpvError> {
                self.0.borrow_mut().push(arguments.join(" "));
                Ok(())
            }
        }
        let queue = DriftQueue::default();
        assert!(super::queue_subtitle_speed(&queue, 0.95904));
        assert!(!super::queue_subtitle_speed(&queue, 2.5));
        assert!(super::queue_subtitle_delay_seconds(&queue, -1.25));
        assert!(!super::queue_subtitle_delay_seconds(&queue, 99.0));
        let writes = queue.0.borrow();
        assert_eq!(writes.len(), 2);
        assert!(writes[0].contains("sub-speed"), "{writes:?}");
        assert!(writes[1].contains("sub-delay"), "{writes:?}");

        let mut policy = super::PlaybackPolicyState {
            subtitle_speed: Some(0.95904),
            ..Default::default()
        };
        let a1 = super::DriftAnchor::new(Duration::from_secs(100), Duration::from_millis(104_271));
        assert!(policy.drift_calibrator.record_anchor(a1, 0.0, 1.0).is_ok());
        policy.reset_item();
        assert!(policy.subtitle_speed.is_none());
        assert!(policy.drift_calibrator.first_anchor().is_none());
    }

    #[test]
    fn quick_nudges_accumulate_from_the_requested_offset() {
        // Two presses before mpv reports anything: the second starts from the first.
        let first = SubtitleOffset::ZERO.nudge(OffsetDirection::Later, OffsetStep::Fine);
        let second = first.nudge(OffsetDirection::Later, OffsetStep::Fine);
        assert_eq!(second.millis(), 100);
        let back = second.nudge(OffsetDirection::Earlier, OffsetStep::Coarse);
        assert_eq!(back.millis(), -400);
    }
}

#[cfg(test)]
mod reselect_queue_tests {
    use super::*;
    use std::cell::RefCell;
    use std::collections::VecDeque;

    /// Records every attempt as (command, admitted). Each attempt consumes one script entry; an
    /// empty script admits everything, like a queue with room.
    #[derive(Default)]
    struct ScriptedQueue {
        admit: RefCell<VecDeque<bool>>,
        attempts: RefCell<Vec<(String, bool)>>,
    }

    impl ScriptedQueue {
        fn with_script(script: &[bool]) -> Self {
            Self {
                admit: RefCell::new(script.iter().copied().collect()),
                attempts: RefCell::default(),
            }
        }

        fn attempted(&self) -> Vec<(String, bool)> {
            self.attempts.borrow().clone()
        }
    }

    impl CommandQueue for ScriptedQueue {
        fn enqueue(&self, arguments: &[&str]) -> Result<(), MpvError> {
            let admitted = self.admit.borrow_mut().pop_front().unwrap_or(true);
            self.attempts
                .borrow_mut()
                .push((arguments.join(" "), admitted));
            if admitted {
                Ok(())
            } else {
                Err(MpvError::CommandQueueFull)
            }
        }
    }

    #[test]
    fn audio_filter_sync_retries_only_failed_options_and_handles_reverts() {
        let mut sync = super::AudioFilterSync::default();
        let queue = ScriptedQueue::with_script(&[true, false, true, true, false, true]);
        let mut audio = super::AudioSettings::default();
        let now = std::time::Instant::now();
        let gap = super::AUDIO_FILTER_APPLY_GAP;
        assert!(sync.sync(&queue, &audio, now));
        assert!(sync.sync(&queue, &audio, now));
        assert_eq!(queue.attempted().len(), 2);
        assert!(!sync.sync(&queue, &audio, now + gap));
        assert_eq!(queue.attempted()[2].0, queue.attempted()[1].0);
        assert!(!sync.sync(&queue, &audio, now + gap * 2));
        assert_eq!(queue.attempted().len(), 3);
        audio.dynamic_range_compression = true;
        audio.pitch_correction = !audio.pitch_correction;
        assert!(sync.sync(&queue, &audio, now + gap * 2));
        assert_eq!(queue.attempted().len(), 5);
        assert!(!sync.sync(&queue, &super::AudioSettings::default(), now + gap * 3));
        assert_eq!(queue.attempted().len(), 6);
        assert_eq!(queue.attempted()[5].0, queue.attempted()[0].0);
    }

    fn observation(track: i64) -> ReselectObservation {
        ReselectObservation {
            enabled: true,
            selected: Some(SubtitleTrackId::new(track)),
            auto_flagged: true,
            origin: SelectionOrigin::Automatic,
        }
    }

    fn sid(track: i64) -> ValidatedOption {
        ValidatedOption {
            name: "sid",
            value: track.to_string(),
        }
    }

    fn attempt(command: &str, admitted: bool) -> (String, bool) {
        (command.to_owned(), admitted)
    }

    #[test]
    fn both_writes_are_queued_in_order_when_the_queue_has_room() {
        let queue = ScriptedQueue::default();
        let mut gate = SubtitleReselectGate::new();
        let mut pending = None;
        let result = run_subtitle_reselect(&queue, &mut gate, &mut pending, observation(3));
        assert!(result.is_ok(), "{result:?}");
        assert_eq!(
            queue.attempted(),
            vec![attempt("set sid no", true), attempt("set sid 3", true)]
        );
        assert_eq!(pending, None);
    }

    #[test]
    fn refused_second_write_restores_the_previous_track_at_once() {
        // The off write is admitted, the track write is refused, and the restore is admitted.
        let queue = ScriptedQueue::with_script(&[true, false, true]);
        let mut gate = SubtitleReselectGate::new();
        let mut pending = None;
        let result = run_subtitle_reselect(&queue, &mut gate, &mut pending, observation(3));
        assert!(
            matches!(
                result,
                Err(ReselectError::TrackRestored(MpvError::CommandQueueFull))
            ),
            "{result:?}"
        );
        assert_eq!(
            queue.attempted(),
            vec![
                attempt("set sid no", true),
                attempt("set sid 3", false),
                attempt("set sid 3", true),
            ]
        );
        // The last admitted write is the track, so subtitles end on, and nothing is pending.
        assert_eq!(pending, None);
    }

    #[test]
    fn refused_restore_is_kept_and_retried_until_the_queue_admits_it() {
        let queue = ScriptedQueue::with_script(&[true, false, false]);
        let mut gate = SubtitleReselectGate::new();
        let mut pending = None;
        let result = run_subtitle_reselect(&queue, &mut gate, &mut pending, observation(3));
        assert!(
            matches!(result, Err(ReselectError::RestorePending(_))),
            "{result:?}"
        );
        assert_eq!(pending, Some(sid(3)));

        // Still refused on the next frame: the restore stays pending.
        queue.admit.borrow_mut().push_back(false);
        retry_pending_restore(&queue, &mut pending);
        assert_eq!(pending, Some(sid(3)));

        // The queue has room on a later frame: the restore is sent and cleared.
        retry_pending_restore(&queue, &mut pending);
        assert_eq!(pending, None);
        assert_eq!(queue.attempted().last(), Some(&attempt("set sid 3", true)));
    }

    #[test]
    fn refused_first_write_leaves_the_track_on_and_sends_nothing_else() {
        let queue = ScriptedQueue::with_script(&[false]);
        let mut gate = SubtitleReselectGate::new();
        let mut pending = None;
        let result = run_subtitle_reselect(&queue, &mut gate, &mut pending, observation(3));
        assert!(
            matches!(result, Err(ReselectError::OffNotQueued(_))),
            "{result:?}"
        );
        assert_eq!(queue.attempted(), vec![attempt("set sid no", false)]);
        assert_eq!(pending, None);
    }

    #[test]
    fn a_user_choice_writes_nothing() {
        let queue = ScriptedQueue::default();
        let mut gate = SubtitleReselectGate::new();
        let mut pending = None;
        let mut user_choice = observation(3);
        user_choice.origin = SelectionOrigin::UserChoice;
        user_choice.auto_flagged = false;
        let result = run_subtitle_reselect(&queue, &mut gate, &mut pending, user_choice);
        assert!(result.is_ok(), "{result:?}");
        assert!(queue.attempted().is_empty());
    }

    #[test]
    fn an_item_change_drops_a_pending_restore() {
        let mut policy = PlaybackPolicyState {
            pending_sid_restore: Some(sid(3)),
            ..PlaybackPolicyState::default()
        };
        policy.reset_item();
        assert_eq!(policy.pending_sid_restore, None);
    }
}

#[cfg(test)]
mod pre_load_tests {
    use super::*;
    use kattri_client_core::mpv_options::spec_for;
    use kattri_settings::ChannelLayout;

    #[test]
    fn sync_play_uses_normal_speed_without_changing_the_saved_default() {
        let playback = PlaybackSettings {
            default_speed: 1.5,
            ..PlaybackSettings::default()
        };
        let speed = pre_load_options(
            &AudioSettings::default(),
            &playback,
            &VideoSettings::default(),
            true,
        )
        .into_iter()
        .flat_map(|(_, options)| options.expect("valid defaults"))
        .find(|option| option.name == "speed")
        .expect("pre-load speed");
        assert_eq!(speed.value, "1");
        assert_eq!(playback.default_speed, 1.5);
    }

    fn written(
        audio: &AudioSettings,
        playback: &PlaybackSettings,
        video: &VideoSettings,
    ) -> Vec<(&'static str, String)> {
        let mut out = Vec::new();
        for (setting, options) in pre_load_options(audio, playback, video, false) {
            let options = options.unwrap_or_else(|error| panic!("{setting}: {error}"));
            out.extend(
                options
                    .into_iter()
                    .map(|option| (option.name, option.value)),
            );
        }
        out
    }

    #[test]
    fn settings_values_reach_their_allowlisted_options() {
        let audio = AudioSettings {
            gapless: false,
            exclusive: true,
            max_volume_percent: 300,
            channels: ChannelLayout::Surround51,
            device: "alsa/default".to_owned(),
            normalize: false,
            ..AudioSettings::default()
        };
        let playback = PlaybackSettings {
            cache_mb: 16,
            demuxer_backbuffer_mb: 0,
            demuxer_readahead_secs: 1,
            frame_drop: false,
            default_speed: 1.5,
            ..PlaybackSettings::default()
        };
        let video = VideoSettings {
            deinterlace: true,
            tone_mapping: kattri_settings::ToneMapping::Hable,
            ..VideoSettings::default()
        };

        let got = written(&audio, &playback, &video);
        let expected = [
            ("demuxer-max-bytes", (16_u64 * 1024 * 1024).to_string()),
            ("demuxer-max-back-bytes", "0".to_owned()),
            ("demuxer-readahead-secs", "1".to_owned()),
            ("gapless-audio", "no".to_owned()),
            ("audio-exclusive", "yes".to_owned()),
            ("volume-max", "300".to_owned()),
            ("deinterlace", "yes".to_owned()),
            ("tone-mapping", "hable".to_owned()),
            ("audio-channels", "5.1".to_owned()),
            ("audio-device", "alsa/default".to_owned()),
            ("audio-normalize-downmix", "no".to_owned()),
            ("framedrop", "no".to_owned()),
            ("speed", "1.5".to_owned()),
        ];
        for (name, value) in expected {
            assert!(
                got.contains(&(name, value.clone())),
                "{name}={value} not in {got:?}"
            );
        }
        for (name, _) in &got {
            assert!(spec_for(name).is_some(), "{name} is not on the allowlist");
        }
    }

    #[test]
    fn default_settings_produce_valid_writes_for_every_pre_load_option() {
        let got = written(
            &AudioSettings::default(),
            &PlaybackSettings::default(),
            &VideoSettings::default(),
        );
        assert!(got.contains(&("gapless-audio", "yes".to_owned())));
        assert!(got.contains(&("volume-max", "100".to_owned())));
        assert!(got.contains(&("deinterlace", "no".to_owned())));
        assert!(got.contains(&("tone-mapping", "auto".to_owned())));
        assert!(got.contains(&("audio-channels", "stereo".to_owned())));
        assert!(got.contains(&("audio-device", "auto".to_owned())));
        assert!(got.contains(&("audio-normalize-downmix", "yes".to_owned())));
        assert!(got.contains(&("framedrop", "vo".to_owned())));
        assert!(got.contains(&("speed", "1".to_owned())));
        assert!(got.contains(&("af", String::new())));
        assert!(got.contains(&("audio-pitch-correction", "yes".to_owned())));
        assert!(got.iter().any(|(name, _)| *name == "demuxer-max-bytes"));
    }

    /// The writes the local-file path queues, flattened, failing on any refused value.
    fn local_file_written(
        video: &VideoSettings,
        subtitles: &SubtitleSettings,
    ) -> Vec<(&'static str, String)> {
        let mut out = Vec::new();
        for (setting, options) in local_file_layout_options(video, subtitles) {
            let options = options.unwrap_or_else(|error| panic!("{setting}: {error}"));
            out.extend(
                options
                    .into_iter()
                    .map(|option| (option.name, option.value)),
            );
        }
        out
    }

    #[test]
    fn local_file_queues_the_subtitle_layout_the_relay_path_queues() {
        let subtitles = SubtitleSettings {
            placement: Some("left,top".into()),
            size: 40,
            color: Some("#FF8800".into()),
            background_color: Some("#202020".into()),
            background_transparency: Some("25%".into()),
            ..SubtitleSettings::default()
        };
        let got = local_file_written(&VideoSettings::default(), &subtitles);
        for expected in [
            ("sub-align-x", "left".to_owned()),
            ("sub-pos", "10".to_owned()),
            ("sub-color", "#FFFF8800".to_owned()),
            ("sub-back-color", "#BF202020".to_owned()),
        ] {
            assert!(got.contains(&expected), "{expected:?} not in {got:?}");
        }
        assert!(got.iter().any(|(name, _)| *name == "sub-scale"));
        for (name, _) in &got {
            assert!(spec_for(name).is_some(), "{name} is not on the allowlist");
        }
    }

    #[test]
    fn local_file_preserves_color_only_background_alpha() {
        let subtitles = SubtitleSettings {
            background_color: Some("#20202080".into()),
            ..SubtitleSettings::default()
        };
        let got = local_file_written(&VideoSettings::default(), &subtitles);
        assert!(
            got.contains(&("sub-back-color", "#80202020".to_owned())),
            "color-only background alpha was lost: {got:?}"
        );
    }

    #[test]
    fn default_subtitle_settings_write_the_font_ass_scaling_and_authored_override() {
        // The defaults (size -1, no colour, no placement, outline -1) mean "player default", so
        // mpv keeps its own values. The font, the ASS scaling choice, and the resolved ASS/SSA
        // override are always written, so a setting changed back to its default takes effect on
        // the next file and authored ASS/SSA styles are kept until the user opts in. The helper
        // fails the test if any default builder refuses.
        let got = local_file_written(&VideoSettings::default(), &SubtitleSettings::default());
        let subtitle_writes: Vec<_> = got
            .iter()
            .filter(|(name, _)| name.starts_with("sub-"))
            .collect();
        assert_eq!(
            subtitle_writes,
            [
                &(
                    "sub-ass-style-overrides",
                    "ScaledBorderAndShadow=yes".to_owned()
                ),
                &("sub-ass-override", "no".to_owned()),
                &("sub-font", "sans-serif".to_owned()),
                &("sub-bold", "no".to_owned()),
                &("sub-back-color", "#00000000".to_owned())
            ],
            "unexpected subtitle writes in {got:?}"
        );
        assert_eq!(
            AssStyleOverride::DEFAULT_FOR_ASS_AND_SSA.mpv_value(),
            "no",
            "the typed ASS/SSA default must be the keep-authored mode"
        );
    }

    #[test]
    fn an_explicit_ass_override_still_wins_over_the_authored_default() {
        for stored in ["force", "yes", "no", "scale", "strip"] {
            let subtitles = SubtitleSettings {
                ass_style_override: Some(stored.to_owned()),
                ..SubtitleSettings::default()
            };
            let got = local_file_written(&VideoSettings::default(), &subtitles);
            assert!(
                got.contains(&("sub-ass-override", stored.to_owned())),
                "{stored:?} did not win: {got:?}"
            );
        }
    }

    #[test]
    fn an_unknown_stored_ass_override_falls_back_to_the_authored_default() {
        let subtitles = SubtitleSettings {
            ass_style_override: Some("force;vo=null".to_owned()),
            ..SubtitleSettings::default()
        };
        let got = local_file_written(&VideoSettings::default(), &subtitles);
        assert!(
            got.contains(&("sub-ass-override", "no".to_owned())),
            "the authored default was not written: {got:?}"
        );
        assert!(
            got.iter()
                .all(|(_, value)| !value.contains("force;vo=null")),
            "a refused stored value reached the writes: {got:?}"
        );
        for (name, _) in &got {
            assert!(spec_for(name).is_some(), "{name} is not on the allowlist");
        }
    }

    #[test]
    fn ass_override_is_trimmed_and_the_scale_border_choice_is_written() {
        let subtitles = SubtitleSettings {
            ass_scale_border_and_shadow: false,
            ass_style_override: Some("  strip  ".to_owned()),
            ..SubtitleSettings::default()
        };
        let got = local_file_written(&VideoSettings::default(), &subtitles);
        assert!(
            got.contains(&(
                "sub-ass-style-overrides",
                "ScaledBorderAndShadow=no".to_owned()
            )),
            "scale-border choice missing from {got:?}"
        );
        assert!(
            got.contains(&("sub-ass-override", "strip".to_owned())),
            "trimmed override missing from {got:?}"
        );
        assert!(
            got.iter().all(|(_, value)| !value.contains("  strip  ")),
            "untrimmed override reached the writes: {got:?}"
        );
    }

    /// A command queue that records writes instead of talking to libmpv.
    #[derive(Default)]
    struct RecordingQueue {
        writes: std::cell::RefCell<Vec<String>>,
    }

    impl RecordingQueue {
        fn writes(&self) -> Vec<String> {
            self.writes.borrow().clone()
        }
    }

    impl CommandQueue for RecordingQueue {
        fn enqueue(&self, arguments: &[&str]) -> Result<(), MpvError> {
            self.writes.borrow_mut().push(arguments.join(" "));
            Ok(())
        }
    }

    #[test]
    fn audio_filter_sync_observes_equalizer_and_normalization_changes() {
        let mut sync = super::AudioFilterSync::default();
        let queue = RecordingQueue::default();
        let mut audio = super::AudioSettings::default();
        let now = std::time::Instant::now();
        let gap = super::AUDIO_FILTER_APPLY_GAP;
        assert!(!sync.sync(&queue, &audio, now));
        audio.equalizer_gains_db = vec![1.0; kattri_settings::EQUALIZER_BANDS];
        assert!(!sync.sync(&queue, &audio, now + gap));
        audio.loudness_normalization = true;
        assert!(!sync.sync(&queue, &audio, now + gap * 2));
        audio.loudness_target_lufs = -18;
        assert!(!sync.sync(&queue, &audio, now + gap * 3));
        assert_eq!(queue.writes().len(), 5);
    }

    #[test]
    fn subtitle_style_sync_writes_a_changed_snapshot_and_nothing_for_an_unchanged_one() {
        let baseline = SubtitleSettings::default();
        let mut sync = SubtitleStyleSync::default();
        sync.seed(&baseline);

        let queue = RecordingQueue::default();
        assert!(!sync.sync(&queue, &baseline));
        assert!(queue.writes().is_empty(), "unchanged snapshot wrote");

        let changed = SubtitleSettings {
            bold: true,
            size: 40,
            ..baseline.clone()
        };
        assert!(sync.sync(&queue, &changed));
        let writes = queue.writes();
        assert!(
            writes.iter().any(|write| write == "set sub-bold yes"),
            "bold write missing from {writes:?}"
        );
        assert!(
            writes
                .iter()
                .any(|write| write.starts_with("set sub-scale ")),
            "size write missing from {writes:?}"
        );

        // The changed snapshot is now the applied one, so a later frame is quiet.
        let written = queue.writes().len();
        assert!(!sync.sync(&queue, &changed));
        assert_eq!(queue.writes().len(), written);
    }

    #[test]
    fn runtime_ass_override_change_writes_the_override_option() {
        let baseline = SubtitleSettings::default();
        let mut sync = SubtitleStyleSync::default();
        sync.seed(&baseline);
        let queue = RecordingQueue::default();
        let changed = SubtitleSettings {
            ass_style_override: Some("force".to_owned()),
            ..baseline.clone()
        };
        assert!(sync.sync(&queue, &changed));
        let writes = queue.writes();
        assert!(
            writes
                .iter()
                .any(|write| write == "set sub-ass-override force"),
            "override write missing from {writes:?}"
        );
        assert!(
            writes
                .iter()
                .any(|write| write == "set sub-ass-style-overrides ScaledBorderAndShadow=yes"),
            "scale-border write missing from {writes:?}"
        );
    }

    #[test]
    fn pre_load_resume_start_is_written_through_the_allowlist() {
        let queue = RecordingQueue::default();
        queue_start_time(&queue, Some(12.5)).expect("resume start admitted");
        queue_start_time(&queue, None).expect("start reset admitted");
        assert_eq!(queue.writes(), vec!["set start +12.500", "set start none"]);
        assert!(queue_start_time(&queue, Some(-1.0)).is_err());
    }
}

#[cfg(test)]
mod stream_url_tests {
    use super::*;
    use kattri_client_core::stream_url::StreamUrlError;
    use std::cell::RefCell;
    use std::net::TcpListener;

    #[derive(Default)]
    struct RecordingStreamQueue {
        queued: RefCell<Vec<Vec<String>>>,
    }

    impl RecordingStreamQueue {
        fn queued(&self) -> Vec<Vec<String>> {
            self.queued.borrow().clone()
        }
    }

    impl StreamUrlQueue for RecordingStreamQueue {
        fn queue_loadfile(&self, arguments: &[&str]) -> Result<u64, MpvError> {
            self.queued.borrow_mut().push(
                arguments
                    .iter()
                    .map(|argument| (*argument).to_owned())
                    .collect(),
            );
            Ok(42)
        }
    }

    struct RefusingStreamQueue;

    impl StreamUrlQueue for RefusingStreamQueue {
        fn queue_loadfile(&self, _arguments: &[&str]) -> Result<u64, MpvError> {
            Err(MpvError::CommandQueueFull)
        }
    }

    #[test]
    fn stream_url_errors_and_debug_never_echo_userinfo_or_query_secrets() {
        let cases = [
            (
                "https://alice:hunter2@media.example/Videos/7?api_key=querysecret",
                StreamUrlError::Userinfo,
            ),
            (
                "https://media.example/Videos/7?access_token=tokensecret",
                StreamUrlError::CredentialParameter,
            ),
            (
                "file:///private/media.mkv",
                StreamUrlError::UnsupportedScheme,
            ),
            (
                "rtsp://camera.example/live",
                StreamUrlError::UnsupportedScheme,
            ),
            (
                "http://media.example/live",
                StreamUrlError::InsecureRemoteHttp,
            ),
        ];
        for (input, expected) in cases {
            let error = StreamUrl::parse(input).expect_err("address must be refused");
            assert_eq!(error, expected, "{input}");
            let display = error.to_string();
            assert!(!display.contains(input));
            for secret in [
                "alice",
                "hunter2",
                "querysecret",
                "tokensecret",
                "api_key",
                "access_token",
                "media.example",
                "camera.example",
                "/private/media.mkv",
                "/Videos/7",
            ] {
                assert!(
                    !display.contains(secret),
                    "{secret:?} leaked in error for {input}: {display}"
                );
            }
        }
        let refused_redirect =
            StreamUrl::parse("https://media.example/redirect?to=https://other.example/stream")
                .expect_err("embedded URLs are refused");
        assert_eq!(refused_redirect, StreamUrlError::UrlInParameter);
        assert!(!refused_redirect.to_string().contains("other.example"));
    }

    #[test]
    fn stream_url_debug_and_status_use_the_redacted_form() {
        let url =
            StreamUrl::parse("https://media.example:8920/Videos/42/stream?static=true&start=10")
                .expect("valid stream address");
        assert_eq!(url.redacted(), "https://media.example:8920/…");
        let debug = format!("{url:?}");
        assert_eq!(debug, "StreamUrl(https://media.example:8920/…)");
        let status = stream_url_load_status(&url);
        assert_eq!(status, "Loading stream https://media.example:8920/…");
        for hidden in ["Videos", "42", "static=true", "start=10"] {
            assert!(!debug.contains(hidden), "{hidden:?} leaked in {debug}");
            assert!(!status.contains(hidden), "{hidden:?} leaked in {status}");
        }
    }

    #[test]
    fn loopback_http_stream_url_is_admitted_and_queues_loadfile_with_redacted_state() {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind loopback test listener");
        let port = listener
            .local_addr()
            .expect("loopback listener address")
            .port();
        let raw = format!("http://127.0.0.1:{port}/Videos/secret-item/stream?static=true&start=10");
        let url = StreamUrl::parse(&raw).expect("loopback HTTP is admitted");
        assert_eq!(url.scheme(), "http");
        assert_eq!(url.host(), "127.0.0.1");
        assert_eq!(url.port(), Some(port));

        let queue = RecordingStreamQueue::default();
        let command_id = queue_stream_url_load(&queue, &url).expect("loadfile queued");
        assert_eq!(command_id, 42);
        assert_eq!(
            queue.queued(),
            vec![vec![
                "loadfile".to_owned(),
                raw.clone(),
                "replace".to_owned()
            ]]
        );

        let status = stream_url_load_status(&url);
        assert_eq!(status, format!("Loading stream http://127.0.0.1:{port}/…"));
        let debug = format!("{url:?}");
        for hidden in ["Videos", "secret-item", "static=true", "start=10"] {
            assert!(
                !status.contains(hidden),
                "{hidden:?} leaked in status: {status}"
            );
            assert!(
                !debug.contains(hidden),
                "{hidden:?} leaked in debug: {debug}"
            );
        }
    }

    #[test]
    fn queue_refusal_uses_a_fixed_message_without_echoing_the_address() {
        let url = StreamUrl::parse("http://127.0.0.1:8096/Videos/42/stream?static=true")
            .expect("loopback HTTP is admitted");
        let error = queue_stream_url_load(&RefusingStreamQueue, &url)
            .expect_err("queue refusal must be reported");
        assert_eq!(error, "Could not queue the stream address in libmpv.");
        for secret in ["127.0.0.1", "8096", "Videos", "42", "static=true"] {
            assert!(!error.contains(secret), "{secret:?} leaked in {error}");
        }
    }
}
