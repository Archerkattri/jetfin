//! Button-driven subtitle synchronization calibration.
//!
//! Capture the media position when the viewer hears the spoken line and when
//! its subtitle appears. The resulting signed adjustment is intended to be
//! added to mpv's `sub-delay` property.

use std::time::Duration;

use crate::mpv_options::{MpvOptionError, OptionValue, validate};

/// The sign of a signed duration.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum DurationSign {
    Negative,
    Zero,
    Positive,
}

/// A non-overflowing signed duration represented by a sign and magnitude.
///
/// The fields are private so zero is always represented with [`DurationSign::Zero`]
/// and a zero magnitude. No fixed subtitle-delay range is imposed.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub struct SignedDuration {
    sign: DurationSign,
    magnitude: Duration,
}

impl SignedDuration {
    /// Construct a signed duration from two nonnegative media timestamps.
    /// The result is `positive - negative`, without converting through a
    /// potentially overflowing integer or floating-point representation.
    pub fn difference(positive: Duration, negative: Duration) -> Self {
        match positive.cmp(&negative) {
            std::cmp::Ordering::Less => Self {
                sign: DurationSign::Negative,
                magnitude: negative - positive,
            },
            std::cmp::Ordering::Equal => Self::ZERO,
            std::cmp::Ordering::Greater => Self {
                sign: DurationSign::Positive,
                magnitude: positive - negative,
            },
        }
    }

    pub const ZERO: Self = Self {
        sign: DurationSign::Zero,
        magnitude: Duration::ZERO,
    };

    pub const fn sign(self) -> DurationSign {
        self.sign
    }

    pub const fn magnitude(self) -> Duration {
        self.magnitude
    }

    /// Return the signed value in seconds, suitable for mpv's `sub-delay`.
    ///
    /// The conversion is finite for every `Duration`; the magnitude is far
    /// below `f64::MAX` even at the largest representable duration.
    pub fn as_seconds_f64(self) -> f64 {
        let magnitude = self.magnitude.as_secs_f64();
        match self.sign {
            DurationSign::Negative => -magnitude,
            DurationSign::Zero => 0.0,
            DurationSign::Positive => magnitude,
        }
    }
}

/// Which calibration marker the viewer is recording.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum CalibrationMarker {
    VoiceHeard,
    TextSeen,
}

/// Result of recording a marker.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CaptureOutcome {
    /// One marker is stored; tap the other marker to complete the calibration.
    AwaitingOtherMarker {
        captured: CalibrationMarker,
        /// True when this tap replaced an earlier tap of the same marker.
        /// Replacing re-arms the pair around the latest timestamp.
        replaced_previous: bool,
    },
    /// Both markers were captured. The pending pair has been cleared and is
    /// ready for another calibration.
    Calibrated(SignedDuration),
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
struct PendingMarkers {
    voice_heard: Option<Duration>,
    text_seen: Option<Duration>,
}

/// Collects the two VLC-style “Voice heard” / “Text seen” taps.
///
/// Markers may arrive in either order. A duplicate marker replaces its
/// previous timestamp and keeps the calibration armed for the other marker.
/// Once both are present, the pair is consumed and the model resets itself.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct SubtitleSyncCalibration {
    pending: Option<PendingMarkers>,
}

impl SubtitleSyncCalibration {
    pub const fn new() -> Self {
        Self { pending: None }
    }

    /// Record the media time at which the viewer hears the voice.
    pub fn capture_voice_heard(&mut self, media_time: Duration) -> CaptureOutcome {
        self.capture(CalibrationMarker::VoiceHeard, media_time)
    }

    /// Record the media time at which the corresponding text appears.
    pub fn capture_text_seen(&mut self, media_time: Duration) -> CaptureOutcome {
        self.capture(CalibrationMarker::TextSeen, media_time)
    }

    /// Discard any partial pair. Returns true if a pending marker was cleared.
    pub fn reset(&mut self) -> bool {
        self.pending.take().is_some()
    }

    pub const fn is_pending(&self) -> bool {
        self.pending.is_some()
    }

    fn capture(&mut self, marker: CalibrationMarker, media_time: Duration) -> CaptureOutcome {
        let pending = self.pending.get_or_insert_with(PendingMarkers::default);
        let slot = match marker {
            CalibrationMarker::VoiceHeard => &mut pending.voice_heard,
            CalibrationMarker::TextSeen => &mut pending.text_seen,
        };
        let replaced_previous = slot.replace(media_time).is_some();

        if let (Some(voice_time), Some(text_time)) = (pending.voice_heard, pending.text_seen) {
            self.pending = None;
            // mpv's positive sub-delay moves subtitles later. Therefore the
            // correction is voice_time - text_time: text seen after speech
            // produces a negative adjustment (advance the subtitles).
            CaptureOutcome::Calibrated(SignedDuration::difference(voice_time, text_time))
        } else {
            CaptureOutcome::AwaitingOtherMarker {
                captured: marker,
                replaced_previous,
            }
        }
    }
}

/// Largest subtitle offset in either direction, in milliseconds (M2-11). Product choice.
pub const SUB_OFFSET_LIMIT_MS: i32 = 5_000;

/// Minimum speech separation between two drift-calibration anchors so tap jitter does not
/// produce an unreliable linear slope.
pub const MIN_DRIFT_ANCHOR_SPAN: Duration = Duration::from_secs(60);

/// Tightest and widest accepted subtitle speed multipliers for linear framerate drift
/// (covers 23.976 / 24 / 25 / 29.97 / 30 fps ratios while rejecting different cuts).
pub const SUB_SPEED_MIN: f64 = 0.90;
pub const SUB_SPEED_MAX: f64 = 1.10;

/// Speed delta below which drift is treated as a pure constant offset rather than linear skew.
const LINEAR_DRIFT_DEADBAND: f64 = 0.0005;

/// One matched speech/subtitle observation used by two-anchor drift calibration.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub struct DriftAnchor {
    pub voice_heard: Duration,
    pub text_seen: Duration,
}

impl DriftAnchor {
    pub const fn new(voice_heard: Duration, text_seen: Duration) -> Self {
        Self {
            voice_heard,
            text_seen,
        }
    }

    pub fn offset(self) -> SignedDuration {
        SignedDuration::difference(self.voice_heard, self.text_seen)
    }
}

/// Whether two anchors indicate a constant delay or a linear framerate/clock drift.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum DriftCalibrationKind {
    FixedOffset,
    LinearDrift,
}

/// Reason a two-anchor drift fit was declined instead of applying an unreliable correction.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum DriftCalibrationError {
    /// The two anchors are too close in time to distinguish drift from tap jitter.
    AnchorsTooClose,
    /// Subtitle timestamps did not advance monotonically between the two anchors.
    NonMonotonicAnchors,
    /// Implied speed ratio is outside `SUB_SPEED_MIN..=SUB_SPEED_MAX` (likely a different cut).
    SkewTooLarge,
    /// Computed base delay exceeds the allowlisted `sub-delay` bounds.
    DelayOutOfRange,
}

impl std::fmt::Display for DriftCalibrationError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let msg = match self {
            Self::AnchorsTooClose => {
                "capture two subtitle anchors at least 60 seconds apart to measure drift"
            }
            Self::NonMonotonicAnchors => {
                "subtitle timestamps moved backwards between anchors; check if this is a different edit"
            }
            Self::SkewTooLarge => {
                "implied subtitle speed drift exceeds 10%; this looks like a different cut rather than linear drift"
            }
            Self::DelayOutOfRange => "computed subtitle delay exceeds the allowed +/-5 s range",
        };
        f.write_str(msg)
    }
}

impl std::error::Error for DriftCalibrationError {}

/// Solved linear subtitle timing adjustment (`displayed = sub_time * sub_speed + sub_delay`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DriftCalibration {
    pub kind: DriftCalibrationKind,
    pub sub_speed: f64,
    pub sub_delay_seconds: f64,
    pub anchor_span: Duration,
}

impl DriftCalibration {
    /// Fit a fixed offset or linear drift from two anchors, declining uncertain or different-cut
    /// pairs. Anchors may be supplied in either chronological order.
    pub fn from_anchors(
        first: DriftAnchor,
        second: DriftAnchor,
    ) -> Result<Self, DriftCalibrationError> {
        let (early, late) = if first.voice_heard <= second.voice_heard {
            (first, second)
        } else {
            (second, first)
        };
        let voice_span = late.voice_heard.saturating_sub(early.voice_heard);
        if voice_span < MIN_DRIFT_ANCHOR_SPAN {
            return Err(DriftCalibrationError::AnchorsTooClose);
        }
        if late.text_seen <= early.text_seen {
            return Err(DriftCalibrationError::NonMonotonicAnchors);
        }
        let text_span = late.text_seen.saturating_sub(early.text_seen);
        let raw_speed = voice_span.as_secs_f64() / text_span.as_secs_f64();
        if !raw_speed.is_finite() || !(SUB_SPEED_MIN..=SUB_SPEED_MAX).contains(&raw_speed) {
            return Err(DriftCalibrationError::SkewTooLarge);
        }
        let (kind, sub_speed, sub_delay_seconds) = if (raw_speed - 1.0).abs()
            < LINEAR_DRIFT_DEADBAND
        {
            let avg_delay =
                0.5 * (early.offset().as_seconds_f64() + late.offset().as_seconds_f64());
            (DriftCalibrationKind::FixedOffset, 1.0, avg_delay)
        } else {
            let delay = early.voice_heard.as_secs_f64() - early.text_seen.as_secs_f64() * raw_speed;
            (DriftCalibrationKind::LinearDrift, raw_speed, delay)
        };
        let limit_secs = f64::from(SUB_OFFSET_LIMIT_MS) / 1000.0;
        if !sub_delay_seconds.is_finite() || sub_delay_seconds.abs() > limit_secs {
            return Err(DriftCalibrationError::DelayOutOfRange);
        }
        Ok(Self {
            kind,
            sub_speed,
            sub_delay_seconds,
            anchor_span: voice_span,
        })
    }

    /// Validated `sub-speed` option value for libmpv.
    pub fn mpv_sub_speed(self) -> Result<f64, MpvOptionError> {
        validate("sub-speed", OptionValue::Float(self.sub_speed))?;
        Ok(self.sub_speed)
    }

    /// Validated `sub-delay` option value for libmpv.
    pub fn mpv_sub_delay_seconds(self) -> Result<f64, MpvOptionError> {
        validate("sub-delay", OptionValue::Float(self.sub_delay_seconds))?;
        Ok(self.sub_delay_seconds)
    }

    /// Concise preview line for the OSD before committing or reverting.
    pub fn preview_text(self) -> String {
        let delay_ms = (self.sub_delay_seconds * 1000.0).round() as i64;
        match self.kind {
            DriftCalibrationKind::FixedOffset => {
                format!("Fixed offset {:+} ms (1.0000x)", delay_ms)
            }
            DriftCalibrationKind::LinearDrift => {
                format!("Linear drift {:.4}x, {:+} ms", self.sub_speed, delay_ms)
            }
        }
    }
}

/// Stateful two-anchor drift calibrator with reversible preview.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct TwoAnchorDriftCalibrator {
    first: Option<DriftAnchor>,
    preview: Option<DriftCalibration>,
    previous_delay_seconds: f64,
    previous_speed: f64,
}

impl TwoAnchorDriftCalibrator {
    pub const fn new() -> Self {
        Self {
            first: None,
            preview: None,
            previous_delay_seconds: 0.0,
            previous_speed: 1.0,
        }
    }

    pub const fn first_anchor(&self) -> Option<DriftAnchor> {
        self.first
    }

    pub const fn preview(&self) -> Option<DriftCalibration> {
        self.preview
    }

    /// Record an anchor. The first anchor arms the calibrator; the second computes a reversible
    /// preview against `(current_delay_seconds, current_speed)`.
    pub fn record_anchor(
        &mut self,
        anchor: DriftAnchor,
        current_delay_seconds: f64,
        current_speed: f64,
    ) -> Result<Option<DriftCalibration>, DriftCalibrationError> {
        let Some(first) = self.first else {
            self.first = Some(anchor);
            self.preview = None;
            return Ok(None);
        };
        let solved = DriftCalibration::from_anchors(first, anchor)?;
        self.previous_delay_seconds = current_delay_seconds;
        self.previous_speed = current_speed;
        self.preview = Some(solved);
        Ok(Some(solved))
    }

    /// Revert an active preview and return the prior `(sub-delay, sub-speed)` pair.
    pub fn revert_preview(&mut self) -> Option<(f64, f64)> {
        self.preview.take()?;
        self.first = None;
        Some((self.previous_delay_seconds, self.previous_speed))
    }

    /// Accept the active preview and clear the anchor buffer.
    pub fn commit_preview(&mut self) -> Option<DriftCalibration> {
        let solved = self.preview.take()?;
        self.first = None;
        Some(solved)
    }

    pub fn reset(&mut self) {
        self.first = None;
        self.preview = None;
    }
}

/// Size of one `[` / `]` nudge, in milliseconds (M2-11 requirement 2).
pub const FINE_STEP_MS: i32 = 50;

/// Size of one Shift plus `[` / `]` nudge, in milliseconds (M2-11 requirement 2).
pub const COARSE_STEP_MS: i32 = 500;

/// Direction of a nudge. `Later` increases the offset, which moves subtitles later.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum OffsetDirection {
    Earlier,
    Later,
}

/// Step size of a nudge.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum OffsetStep {
    Fine,
    Coarse,
}

/// Subtitle timing offset for the current item, in whole milliseconds.
///
/// Sign convention matches mpv's `sub-delay`: a positive value delays subtitles
/// (they appear later) and a negative value advances them. The value is always
/// inside `-SUB_OFFSET_LIMIT_MS..=SUB_OFFSET_LIMIT_MS`. The offset is in memory
/// only: it is never persisted, and it returns to zero on stop and on item change.
#[derive(Clone, Copy, Debug, Default, Eq, Hash, PartialEq)]
pub struct SubtitleOffset {
    millis: i32,
}

impl SubtitleOffset {
    pub const ZERO: Self = Self { millis: 0 };

    pub const fn millis(self) -> i32 {
        self.millis
    }

    pub const fn is_zero(self) -> bool {
        self.millis == 0
    }

    /// Build an offset from any millisecond value, clamped to the allowed range.
    pub fn from_millis_clamped(millis: i64) -> Self {
        let limit = i64::from(SUB_OFFSET_LIMIT_MS);
        let clamped = millis.clamp(-limit, limit);
        Self {
            millis: i32::try_from(clamped).unwrap_or(SUB_OFFSET_LIMIT_MS),
        }
    }

    /// Move the offset by one step in `direction`. The result is clamped to the limit,
    /// so repeated nudges at the limit are no-ops.
    pub fn nudge(self, direction: OffsetDirection, step: OffsetStep) -> Self {
        let size = match step {
            OffsetStep::Fine => FINE_STEP_MS,
            OffsetStep::Coarse => COARSE_STEP_MS,
        };
        let delta = match direction {
            OffsetDirection::Earlier => -size,
            OffsetDirection::Later => size,
        };
        Self::from_millis_clamped(i64::from(self.millis) + i64::from(delta))
    }

    /// Convert a calibration result into an offset. The fractional millisecond is truncated
    /// toward zero, and the result is clamped to the limit.
    pub fn from_calibration(calibration: SignedDuration) -> Self {
        let magnitude = i64::try_from(calibration.magnitude().as_millis()).unwrap_or(i64::MAX);
        let signed = match calibration.sign() {
            DurationSign::Negative => -magnitude,
            DurationSign::Zero => 0,
            DurationSign::Positive => magnitude,
        };
        Self::from_millis_clamped(signed)
    }

    /// Return to zero. Call on playback stop and before the next item loads.
    pub const fn reset(self) -> Self {
        Self::ZERO
    }

    /// Value for mpv's `sub-delay` property, in seconds.
    ///
    /// The value is checked by `mpv_options::validate` against the `sub-delay` allowlist entry.
    /// Only a value the allowlist accepts is returned, so a caller cannot send an offset that
    /// bypasses the allowlist.
    pub fn as_mpv_seconds(self) -> Result<f64, MpvOptionError> {
        let seconds = f64::from(self.millis) / 1000.0;
        validate("sub-delay", OptionValue::Float(seconds))?;
        Ok(seconds)
    }

    /// Text for the OSD while adjusting, for example `+50 ms`, `-500 ms`, or `0 ms`.
    pub fn osd_text(self) -> String {
        if self.millis == 0 {
            "0 ms".to_owned()
        } else {
            format!("{:+} ms", self.millis)
        }
    }
}

#[cfg(test)]
mod offset_tests {
    use super::*;

    fn ms(value: u64) -> Duration {
        Duration::from_millis(value)
    }

    #[test]
    fn fine_and_coarse_steps_move_by_their_size() {
        let up = SubtitleOffset::ZERO.nudge(OffsetDirection::Later, OffsetStep::Fine);
        assert_eq!(up.millis(), 50);
        let down = SubtitleOffset::ZERO.nudge(OffsetDirection::Earlier, OffsetStep::Fine);
        assert_eq!(down.millis(), -50);
        let coarse = SubtitleOffset::ZERO.nudge(OffsetDirection::Later, OffsetStep::Coarse);
        assert_eq!(coarse.millis(), 500);
        let coarse_down = SubtitleOffset::ZERO.nudge(OffsetDirection::Earlier, OffsetStep::Coarse);
        assert_eq!(coarse_down.millis(), -500);
    }

    #[test]
    fn nudges_clamp_at_the_positive_limit() {
        let near = SubtitleOffset::from_millis_clamped(4_990);
        let at_limit = near.nudge(OffsetDirection::Later, OffsetStep::Fine);
        assert_eq!(at_limit.millis(), SUB_OFFSET_LIMIT_MS);
        let still = at_limit.nudge(OffsetDirection::Later, OffsetStep::Coarse);
        assert_eq!(still.millis(), SUB_OFFSET_LIMIT_MS);
    }

    #[test]
    fn nudges_clamp_at_the_negative_limit() {
        let near = SubtitleOffset::from_millis_clamped(-4_990);
        let at_limit = near.nudge(OffsetDirection::Earlier, OffsetStep::Fine);
        assert_eq!(at_limit.millis(), -SUB_OFFSET_LIMIT_MS);
        let still = at_limit.nudge(OffsetDirection::Earlier, OffsetStep::Coarse);
        assert_eq!(still.millis(), -SUB_OFFSET_LIMIT_MS);
    }

    #[test]
    fn many_nudges_never_leave_the_range() {
        let mut offset = SubtitleOffset::ZERO;
        for index in 0..1_000 {
            let direction = if index % 3 == 0 {
                OffsetDirection::Earlier
            } else {
                OffsetDirection::Later
            };
            let step = if index % 2 == 0 {
                OffsetStep::Coarse
            } else {
                OffsetStep::Fine
            };
            offset = offset.nudge(direction, step);
            assert!((-SUB_OFFSET_LIMIT_MS..=SUB_OFFSET_LIMIT_MS).contains(&offset.millis()));
        }
    }

    #[test]
    fn extreme_inputs_are_clamped_without_overflow() {
        assert_eq!(
            SubtitleOffset::from_millis_clamped(i64::MAX).millis(),
            SUB_OFFSET_LIMIT_MS
        );
        assert_eq!(
            SubtitleOffset::from_millis_clamped(i64::MIN).millis(),
            -SUB_OFFSET_LIMIT_MS
        );
        let calibrated = SubtitleOffset::from_calibration(SignedDuration::difference(
            Duration::MAX,
            Duration::ZERO,
        ));
        assert_eq!(calibrated.millis(), SUB_OFFSET_LIMIT_MS);
    }

    #[test]
    fn calibration_sign_matches_mpv_convention() {
        // Voice at 10.0 s, text appears at 10.5 s: subtitles are late, so advance them.
        let late_text = SignedDuration::difference(ms(10_000), ms(10_500));
        assert_eq!(SubtitleOffset::from_calibration(late_text).millis(), -500);
        // Voice at 10.5 s, text at 10.0 s: subtitles are early, so delay them.
        let early_text = SignedDuration::difference(ms(10_500), ms(10_000));
        assert_eq!(SubtitleOffset::from_calibration(early_text).millis(), 500);
        assert_eq!(
            SubtitleOffset::from_calibration(SignedDuration::ZERO),
            SubtitleOffset::ZERO
        );
    }

    #[test]
    fn calibration_truncates_sub_millisecond_remainder() {
        let fraction = SignedDuration::difference(Duration::from_micros(1_999), Duration::ZERO);
        assert_eq!(SubtitleOffset::from_calibration(fraction).millis(), 1);
    }

    #[test]
    fn reset_returns_to_zero_from_any_value() {
        let offset = SubtitleOffset::from_millis_clamped(-1_234);
        assert!(!offset.is_zero());
        assert_eq!(offset.reset(), SubtitleOffset::ZERO);
        assert!(offset.reset().is_zero());
    }

    #[test]
    fn mpv_seconds_use_the_same_sign_as_the_millisecond_value() {
        assert_eq!(
            SubtitleOffset::from_millis_clamped(1_500)
                .as_mpv_seconds()
                .ok(),
            Some(1.5)
        );
        assert_eq!(
            SubtitleOffset::from_millis_clamped(-250)
                .as_mpv_seconds()
                .ok(),
            Some(-0.25)
        );
        assert_eq!(SubtitleOffset::ZERO.as_mpv_seconds().ok(), Some(0.0));
    }

    #[test]
    fn mpv_seconds_pass_the_sub_delay_allowlist_at_both_limits() {
        let limit = i64::from(SUB_OFFSET_LIMIT_MS);
        assert_eq!(
            SubtitleOffset::from_millis_clamped(limit)
                .as_mpv_seconds()
                .ok(),
            Some(5.0)
        );
        assert_eq!(
            SubtitleOffset::from_millis_clamped(-limit)
                .as_mpv_seconds()
                .ok(),
            Some(-5.0)
        );
        // Every offset the nudge path can reach passes the allowlist.
        let mut offset = SubtitleOffset::ZERO;
        for _ in 0..200 {
            offset = offset.nudge(OffsetDirection::Later, OffsetStep::Coarse);
            assert!(offset.as_mpv_seconds().is_ok());
        }
    }

    #[test]
    fn mpv_seconds_refuse_an_offset_outside_the_allowlist() {
        // The field is private, so this builds the out-of-range value the clamp prevents. It
        // proves the allowlist gate is in the path, not only the clamp.
        let past_limit = SubtitleOffset {
            millis: SUB_OFFSET_LIMIT_MS + 1,
        };
        assert!(matches!(
            past_limit.as_mpv_seconds(),
            Err(MpvOptionError::OutOfRange { name: "sub-delay" })
        ));
    }

    #[test]
    fn osd_text_shows_signed_milliseconds() {
        assert_eq!(SubtitleOffset::ZERO.osd_text(), "0 ms");
        assert_eq!(SubtitleOffset::from_millis_clamped(50).osd_text(), "+50 ms");
        assert_eq!(
            SubtitleOffset::from_millis_clamped(-500).osd_text(),
            "-500 ms"
        );
    }

    #[test]
    fn two_anchor_calibration_solves_pal_ntsc_linear_drift_and_fixed_offset() {
        // 23.976 fps subtitles played against a 25.000 fps video: speed ratio ~ 0.95904.
        let a1 = DriftAnchor::new(Duration::from_secs(100), Duration::from_millis(104_271));
        let a2 = DriftAnchor::new(Duration::from_secs(1000), Duration::from_millis(1_042_708));
        let solved = DriftCalibration::from_anchors(a1, a2).expect("linear drift");
        assert_eq!(solved.kind, DriftCalibrationKind::LinearDrift);
        assert!((solved.sub_speed - 0.95904).abs() < 0.0002, "{solved:?}");
        assert!(solved.sub_delay_seconds.abs() < 0.02, "{solved:?}");
        assert!(solved.mpv_sub_speed().is_ok());
        assert!(solved.mpv_sub_delay_seconds().is_ok());
        assert!(solved.preview_text().contains("Linear drift"));

        // Reversed anchor order produces the exact same fit.
        let reversed = DriftCalibration::from_anchors(a2, a1).expect("reversed");
        assert_eq!(reversed.kind, solved.kind);
        assert!((reversed.sub_speed - solved.sub_speed).abs() < 1e-9);

        // Constant +1.2 s offset with no drift classifies as FixedOffset.
        let f1 = DriftAnchor::new(Duration::from_millis(101_200), Duration::from_secs(100));
        let f2 = DriftAnchor::new(Duration::from_millis(701_200), Duration::from_secs(700));
        let fixed = DriftCalibration::from_anchors(f1, f2).expect("fixed offset");
        assert_eq!(fixed.kind, DriftCalibrationKind::FixedOffset);
        assert_eq!(fixed.sub_speed, 1.0);
        assert!((fixed.sub_delay_seconds - 1.2).abs() < 1e-6);
    }

    #[test]
    fn two_anchor_calibration_declines_close_non_monotonic_and_different_edit_pairs() {
        let too_close = DriftCalibration::from_anchors(
            DriftAnchor::new(Duration::from_secs(100), Duration::from_secs(100)),
            DriftAnchor::new(Duration::from_secs(130), Duration::from_secs(131)),
        );
        assert_eq!(too_close, Err(DriftCalibrationError::AnchorsTooClose));

        let non_mono = DriftCalibration::from_anchors(
            DriftAnchor::new(Duration::from_secs(100), Duration::from_secs(500)),
            DriftAnchor::new(Duration::from_secs(300), Duration::from_secs(400)),
        );
        assert_eq!(non_mono, Err(DriftCalibrationError::NonMonotonicAnchors));

        // 25% jump (commercial break / director's cut) must be declined.
        let diff_cut = DriftCalibration::from_anchors(
            DriftAnchor::new(Duration::from_secs(100), Duration::from_secs(100)),
            DriftAnchor::new(Duration::from_secs(300), Duration::from_secs(240)),
        );
        assert_eq!(diff_cut, Err(DriftCalibrationError::SkewTooLarge));
    }

    #[test]
    fn two_anchor_calibrator_supports_reversible_preview() {
        let mut cal = TwoAnchorDriftCalibrator::new();
        let a1 = DriftAnchor::new(Duration::from_secs(100), Duration::from_millis(104_271));
        let a2 = DriftAnchor::new(Duration::from_secs(1000), Duration::from_millis(1_042_708));
        assert_eq!(cal.record_anchor(a1, 0.25, 1.0), Ok(None));
        assert!(cal.first_anchor().is_some());
        let preview = cal
            .record_anchor(a2, 0.25, 1.0)
            .expect("valid")
            .expect("preview");
        assert_eq!(preview.kind, DriftCalibrationKind::LinearDrift);
        assert_eq!(cal.revert_preview(), Some((0.25, 1.0)));
        assert!(cal.preview().is_none());
        assert!(cal.first_anchor().is_none());
    }
}
