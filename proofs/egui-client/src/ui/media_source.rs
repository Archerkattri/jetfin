//! The details page's Media info section: what one media source holds, in a few lines.
//! Built from the PlaybackInfo the page already has. The file path is never shown.

use super::ui_text;
use jellyfin_api::{
    DeviceProfile, MediaSourceInfo, MediaStreamInfo, PlaybackInfoResponse, PlaybackRequestOverrides,
};
use kattri_client_core::LanguageCode;
use kattri_client_core::language_memory::{
    AudioChoice, SeriesLanguageMemory, SubtitleChoice, TrackLanguage, title_indicates_commentary,
    title_indicates_dub,
};
use kattri_client_core::playback_plan::{DirectPlayConstraint, PlaybackMethod, SourceAssessment};
use kattri_client_core::playback_plan::{PlaybackSelection, playback_info_candidates_for_request};
use kattri_i18n::ids;

/// Only describe the negotiated flags, never infer a server transcode reason.
pub(crate) fn delivery_preview(assessment: SourceAssessment) -> String {
    let method = match assessment.capabilities.preferred_method() {
        Some(PlaybackMethod::DirectPlay) => ids::DETAIL_ROUTE_PLAY,
        Some(PlaybackMethod::DirectStream) => ids::DETAIL_ROUTE_STREAM,
        Some(PlaybackMethod::Transcode) => ids::DETAIL_ROUTE_TRANSCODE,
        None => ids::DETAIL_ROUTE_UNAVAILABLE,
    };
    let mut parts = vec![ui_text(method)];
    if let Some(reason) = assessment.direct_play_constraint {
        parts.push(ui_text(match reason {
            DirectPlayConstraint::BitrateCap => ids::DETAIL_ROUTE_CAP,
            DirectPlayConstraint::ForcedTranscode => ids::DETAIL_ROUTE_FORCED,
            DirectPlayConstraint::Profile => ids::DETAIL_ROUTE_PROFILE,
            DirectPlayConstraint::Container => ids::DETAIL_ROUTE_CONTAINER,
            DirectPlayConstraint::Server => ids::DETAIL_ROUTE_SERVER,
        }));
    }
    if assessment.bitrate_unknown_under_cap {
        parts.push(ui_text(ids::DETAIL_ROUTE_UNKNOWN_RATE));
    }
    parts.join(" · ")
}

fn track_label(stream: &MediaStreamInfo) -> String {
    let mut label = stream
        .language
        .as_deref()
        .and_then(LanguageCode::parse)
        .map_or_else(
            || ui_text(ids::DETAIL_ROUTE_UNKNOWN).to_owned(),
            |code| code.as_str().to_owned(),
        );
    let audio = stream.stream_type.as_deref() == Some("Audio");
    let title = stream.title.as_deref().or(stream.display_title.as_deref());
    for (present, id) in [
        (stream.is_forced, ids::SUBTITLE_SEARCH_FORCED),
        (stream.is_hearing_impaired, ids::DETAIL_ROUTE_SDH),
        (
            audio && title_indicates_commentary(title),
            ids::DETAIL_ROUTE_COMMENTARY,
        ),
        (audio && title_indicates_dub(title), ids::DETAIL_ROUTE_DUB),
        (stream.is_external, ids::DETAIL_ROUTE_EXTERNAL),
    ] {
        if present {
            label.push(' ');
            label.push_str(ui_text(id));
        }
    }
    label
}

/// Show server track availability. A local mpv inventory may differ after negotiation.
pub(crate) fn track_preview(
    source: &MediaSourceInfo,
    memory: &SeriesLanguageMemory,
    series: Option<&str>,
) -> String {
    let saved = series.and_then(|id| memory.entry_for(id));
    let mut lines = Vec::new();
    for (kind, name) in [
        ("Audio", ids::SETTINGS_TAB_AUDIO),
        ("Subtitle", ids::SETTINGS_TAB_SUBTITLES),
    ] {
        let audio = kind == "Audio";
        let mut labels = Vec::new();
        let streams = source
            .media_streams
            .iter()
            .flatten()
            .filter(|stream| stream.stream_type.as_deref() == Some(kind));
        let wanted = saved.and_then(|entry| {
            if audio {
                entry.audio_language()
            } else {
                entry.subtitle_language()
            }
        });
        if !audio && saved.is_some_and(|entry| entry.subtitle_disabled()) {
            labels.push(ui_text(ids::MEMORY_LANGUAGE_OFF).to_owned());
        } else if let (Some(wanted), Some(id)) = (wanted, series) {
            let offered: Vec<_> = streams.collect();
            let tracks: Vec<_> = offered
                .iter()
                .map(|stream| {
                    TrackLanguage::from_raw(
                        stream.language.as_deref(),
                        stream.display_title.as_deref().or(stream.title.as_deref()),
                    )
                    .with_accessibility(
                        stream.is_forced,
                        stream.is_hearing_impaired,
                        false,
                    )
                })
                .collect();
            let index = if audio {
                match memory.choose_audio(id, &tracks) {
                    AudioChoice::Track(index) => Some(index),
                    AudioChoice::KeepDefault => None,
                }
            } else {
                match memory.choose_subtitle(id, &tracks) {
                    SubtitleChoice::Track(index) => Some(index),
                    SubtitleChoice::KeepDefault | SubtitleChoice::Off => None,
                }
            };
            if let Some(stream) = index.and_then(|index| offered.get(index)) {
                let exact = stream
                    .language
                    .as_deref()
                    .and_then(LanguageCode::parse)
                    .is_some_and(|code| wanted.matches_exact_variant(&code));
                let status = if exact {
                    ids::DETAIL_ROUTE_SAVED
                } else {
                    ids::DETAIL_ROUTE_FALLBACK
                };
                labels.push(format!("{} ({})", track_label(stream), ui_text(status)));
            } else {
                labels.push(format!(
                    "{} ({})",
                    wanted.as_str(),
                    ui_text(ids::DETAIL_ROUTE_MISSING)
                ));
            }
        } else {
            for stream in streams {
                let label = track_label(stream);
                if labels.contains(&label) {
                    continue;
                }
                if labels.len() == 4 {
                    labels.push("…".to_owned());
                    break;
                }
                labels.push(label);
            }
        }
        if !labels.is_empty() {
            lines.push(format!("{}  {}", ui_text(name), labels.join(", ")));
        }
    }
    lines.join("   ·   ")
}

/// Compact video and audio specifications for one available media source.
/// Only reads fields the server already sent; it never requests extra metadata.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct SourceSpecs {
    resolution: Option<String>,
    video_codec: Option<String>,
    dynamic_range: Option<String>,
    audio: Option<String>,
}

impl SourceSpecs {
    pub(crate) fn from_source(source: &MediaSourceInfo) -> Self {
        Self::from_streams(source.media_streams.as_deref().unwrap_or_default())
    }

    pub(crate) fn from_streams(streams: &[MediaStreamInfo]) -> Self {
        let video = streams.iter().find(|s| stream_is_kind(s, "Video"));
        let audio = streams
            .iter()
            .filter(|s| stream_is_kind(s, "Audio"))
            .min_by_key(|s| !s.is_default);
        Self {
            resolution: video.and_then(compact_resolution_label),
            video_codec: video
                .and_then(|stream| stream.codec.as_deref())
                .and_then(clean_field)
                .map(compact_video_codec),
            dynamic_range: video.and_then(dynamic_range_label),
            audio: audio.and_then(compact_audio_label),
        }
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.resolution.is_none()
            && self.video_codec.is_none()
            && self.dynamic_range.is_none()
            && self.audio.is_none()
    }

    pub(crate) fn quality(&self) -> Option<String> {
        let resolution = self.resolution.as_deref()?;
        Some(match self.dynamic_range.as_deref() {
            Some(range) => format!("{resolution} · {range}"),
            None => resolution.to_owned(),
        })
    }

    /// One readable line, for example `4K · HEVC · HDR10 · E-AC-3 5.1`.
    pub(crate) fn compact(&self) -> Option<String> {
        if self.is_empty() {
            return None;
        }
        let parts: Vec<_> = [
            &self.resolution,
            &self.video_codec,
            &self.dynamic_range,
            &self.audio,
        ]
        .into_iter()
        .filter_map(Option::as_deref)
        .collect();
        Some(parts.join(" · "))
    }
}

fn clean_field(value: &str) -> Option<&str> {
    let trimmed = value.trim();
    (!trimmed.is_empty()
        && !["none", "unknown", "null", "n/a"]
            .iter()
            .any(|s| trimmed.eq_ignore_ascii_case(s)))
    .then_some(trimmed)
}

fn stream_is_kind(stream: &MediaStreamInfo, kind: &str) -> bool {
    stream
        .stream_type
        .as_deref()
        .is_some_and(|value| value.eq_ignore_ascii_case(kind))
}

fn compact_resolution_label(stream: &MediaStreamInfo) -> Option<String> {
    let width = stream.width.filter(|width| *width > 0);
    let height = stream.height.filter(|height| *height > 0);
    match (width, height) {
        (Some(width), Some(height)) if width >= 3800 || height >= 2100 => Some("4K".to_owned()),
        (_, Some(height)) => Some(format!("{height}p")),
        (Some(width), None) => Some(format!("{width}px")),
        (None, None) => None,
    }
}

fn compact_video_codec(codec: &str) -> String {
    let normalized = codec.trim().to_ascii_lowercase();
    match normalized.as_str() {
        "h264" | "avc" | "avc1" => "H.264".to_owned(),
        "hevc" | "h265" | "hev1" | "hvc1" => "HEVC".to_owned(),
        "av1" => "AV1".to_owned(),
        "vp9" => "VP9".to_owned(),
        "vp8" => "VP8".to_owned(),
        "mpeg2video" | "mpeg2" => "MPEG-2".to_owned(),
        "mpeg4" => "MPEG-4".to_owned(),
        "vc1" => "VC-1".to_owned(),
        "theora" => "Theora".to_owned(),
        _ => codec.trim().to_ascii_uppercase(),
    }
}

fn compact_audio_codec(codec: &str) -> String {
    let normalized = codec.trim().to_ascii_lowercase();
    match normalized.as_str() {
        "eac3" => "E-AC-3".to_owned(),
        "ac3" => "AC-3".to_owned(),
        "truehd" => "TrueHD".to_owned(),
        "dts" => "DTS".to_owned(),
        "dtshd" | "dts-hd" => "DTS-HD".to_owned(),
        "aac" => "AAC".to_owned(),
        "flac" => "FLAC".to_owned(),
        "opus" => "Opus".to_owned(),
        "vorbis" => "Vorbis".to_owned(),
        "mp3" => "MP3".to_owned(),
        "alac" => "ALAC".to_owned(),
        value if value.starts_with("pcm") => "PCM".to_owned(),
        _ => codec.trim().to_ascii_uppercase(),
    }
}

fn audio_layout_label(stream: &MediaStreamInfo) -> Option<String> {
    if let Some(layout) = stream.channel_layout.as_deref().and_then(clean_field) {
        return Some(layout.to_owned());
    }
    stream
        .channels
        .filter(|channels| *channels > 0)
        .map(|channels| format!("{channels} ch"))
}

fn compact_audio_label(stream: &MediaStreamInfo) -> Option<String> {
    let mut parts = Vec::new();
    if let Some(codec) = stream.codec.as_deref().and_then(clean_field) {
        parts.push(compact_audio_codec(codec));
    }
    if let Some(layout) = audio_layout_label(stream) {
        parts.push(layout);
    }
    if let Some(spatial) = stream.audio_spatial_format.as_deref().and_then(clean_field) {
        parts.push(spatial.to_owned());
    }
    if parts.is_empty() {
        None
    } else {
        Some(parts.join(" "))
    }
}

fn dynamic_range_label(stream: &MediaStreamInfo) -> Option<String> {
    let raw = stream
        .video_range_type
        .as_deref()
        .and_then(clean_field)
        .or_else(|| stream.video_range.as_deref().and_then(clean_field))?;
    if raw.eq_ignore_ascii_case("HDR10+") {
        return Some("HDR10+".to_owned());
    }
    let normalized: String = raw
        .chars()
        .filter(|ch| ch.is_ascii_alphanumeric())
        .map(|ch| ch.to_ascii_lowercase())
        .collect();
    match normalized.as_str() {
        "dovi" | "dolbyvision" | "dovid" => Some("Dolby Vision".to_owned()),
        value if value.starts_with("doviwith") => Some("Dolby Vision".to_owned()),
        "hdr10plus" => Some("HDR10+".to_owned()),
        "hdr10" => Some("HDR10".to_owned()),
        "hlg" => Some("HLG".to_owned()),
        "hdr" => Some("HDR".to_owned()),
        _ => None,
    }
}

fn format_sample_rate(hertz: i32) -> String {
    if hertz % 1000 == 0 {
        format!("{} kHz", hertz / 1000)
    } else {
        format!("{:.1} kHz", f64::from(hertz) / 1000.0)
    }
}

/// One line for the source itself, then one per stream, in server order.
pub(crate) fn summary_lines(source: &MediaSourceInfo) -> Vec<String> {
    let mut lines = Vec::new();
    let mut parts = Vec::new();
    if let Some(container) = source.container.as_deref().filter(|text| !text.is_empty()) {
        parts.push(container.to_owned());
    }
    if let Some(size) = source.size.filter(|size| *size > 0) {
        parts.push(format_size(size as u64));
    }
    if let Some(bitrate) = source.bitrate.filter(|rate| *rate > 0) {
        parts.push(format_bitrate(bitrate as u64));
    }
    if !parts.is_empty() {
        lines.push(format!("Source: {}", parts.join(" · ")));
    }
    for stream in source.media_streams.iter().flatten() {
        if let Some(line) = stream_line(stream) {
            lines.push(line);
        }
    }
    lines
}

fn stream_line(stream: &MediaStreamInfo) -> Option<String> {
    let kind = stream.stream_type.as_deref()?;
    let mut parts = Vec::new();
    let codec = stream.codec.as_deref().filter(|codec| !codec.is_empty());
    match kind {
        "Video" => {
            if let Some(codec) = codec {
                parts.push(match stream.profile.as_deref() {
                    Some(profile) if !profile.is_empty() => format!("{codec} {profile}"),
                    _ => codec.to_owned(),
                });
            }
            if let (Some(width), Some(height)) = (stream.width, stream.height) {
                parts.push(format!("{width}×{height}"));
            }
            if let Some(rate) = stream
                .real_frame_rate
                .or(stream.average_frame_rate)
                .filter(|rate| *rate > 0.0)
            {
                parts.push(format!("{} fps", trim_rate(rate)));
            }
            if let Some(depth) = stream.bit_depth.filter(|depth| *depth > 8) {
                parts.push(format!("{depth}-bit"));
            }
            if let Some(range) = dynamic_range_label(stream) {
                parts.push(range);
            }
            if let Some(bitrate) = stream.bitrate.filter(|rate| *rate > 0) {
                parts.push(format_bitrate(bitrate as u64));
            }
        }
        "Audio" | "Subtitle" => {
            if let Some(title) = stream
                .display_title
                .as_deref()
                .filter(|title| !title.is_empty())
            {
                parts.push(title.to_owned());
                if kind == "Audio" {
                    let lower_title = title.to_ascii_lowercase();
                    if let Some(spatial) =
                        stream.audio_spatial_format.as_deref().and_then(clean_field)
                        && !lower_title.contains(spatial.to_ascii_lowercase().as_str())
                    {
                        parts.push(spatial.to_owned());
                    }
                    if let Some(rate) = stream.sample_rate.filter(|rate| *rate > 0)
                        && !lower_title.contains("khz")
                    {
                        parts.push(format_sample_rate(rate));
                    }
                }
            } else {
                if let Some(language) = stream.language.as_deref() {
                    parts.push(
                        LanguageCode::parse(language)
                            .map_or_else(|| language.to_owned(), |code| code.display_name()),
                    );
                }
                if let Some(codec) = codec {
                    parts.push(codec.to_owned());
                }
                if kind == "Audio" {
                    if let Some(layout) = audio_layout_label(stream) {
                        parts.push(layout);
                    }
                    if let Some(spatial) =
                        stream.audio_spatial_format.as_deref().and_then(clean_field)
                    {
                        parts.push(spatial.to_owned());
                    }
                    if let Some(rate) = stream.sample_rate.filter(|rate| *rate > 0) {
                        parts.push(format_sample_rate(rate));
                    }
                    if let Some(bitrate) = stream.bitrate.filter(|rate| *rate > 0) {
                        parts.push(format_bitrate(bitrate as u64));
                    }
                }
            }
        }
        _ => return None,
    }
    if parts.is_empty() {
        return None;
    }
    Some(format!("{kind}: {}", parts.join(" · ")))
}

/// The name a version picker shows for one source: the server's name for it, else its
/// resolution and container, else its position.
pub(crate) fn version_label(source: &MediaSourceInfo, index: usize) -> String {
    if let Some(name) = source
        .name
        .as_deref()
        .filter(|name| !name.trim().is_empty())
    {
        return name.to_owned();
    }
    let video = source
        .media_streams
        .iter()
        .flatten()
        .find(|stream| stream.stream_type.as_deref() == Some("Video"));
    let mut parts = Vec::new();
    if let Some(height) = video.and_then(|stream| stream.height) {
        parts.push(format!("{height}p"));
    }
    if let Some(container) = source.container.as_deref().filter(|text| !text.is_empty()) {
        parts.push(container.to_owned());
    }
    if parts.is_empty() {
        format!("Version {}", index + 1)
    } else {
        parts.join(" ")
    }
}

/// Whether `candidate` names the wanted version: both trimmed, ASCII case-insensitive, and
/// never matching an empty name.
pub(crate) fn version_matches(candidate: &str, wanted: &str) -> bool {
    let candidate = candidate.trim();
    let wanted = wanted.trim();
    !candidate.is_empty() && !wanted.is_empty() && candidate.eq_ignore_ascii_case(wanted)
}

/// A compact duration for the picker, using the details page's runtime format.
fn format_duration_ticks(ticks: i64) -> Option<String> {
    crate::ui::detail::format_runtime(Some(ticks))
}

/// Longest version name drawn in the picker, in characters. The stored name is never cut.
const PICKER_NAME_MAX_CHARS: usize = 64;

fn truncate_name(name: &str) -> String {
    if name.chars().count() <= PICKER_NAME_MAX_CHARS {
        return name.to_owned();
    }
    let mut truncated: String = name.chars().take(PICKER_NAME_MAX_CHARS - 1).collect();
    truncated.push('…');
    truncated
}

/// The picker text for one source: its version label plus duration and size when known.
/// `fallback_run_time_ticks` is the item's runtime, used when the source has none.
pub(crate) fn picker_label(
    source: &MediaSourceInfo,
    index: usize,
    fallback_run_time_ticks: Option<i64>,
) -> String {
    let mut parts = vec![truncate_name(&version_label(source, index))];
    if let Some(duration) = source
        .run_time_ticks
        .filter(|ticks| *ticks > 0)
        .or(fallback_run_time_ticks)
        .and_then(format_duration_ticks)
    {
        parts.push(duration);
    }
    if let Some(size) = source.size.filter(|size| *size > 0) {
        parts.push(format_size(size as u64));
    }
    parts.join(" · ")
}

/// The first source this profile can play whose server name is `wanted`. Matching by name
/// keeps the pick valid when the server reorders its sources.
pub(crate) fn pick_named_source(
    info: &PlaybackInfoResponse,
    profile: &DeviceProfile,
    request: PlaybackRequestOverrides,
    wanted: &str,
) -> Option<PlaybackSelection> {
    playback_info_candidates_for_request(info, profile, request).find(|selection| {
        info.media_sources
            .get(selection.source_index)
            .and_then(|source| source.name.as_deref())
            .is_some_and(|name| version_matches(name, wanted))
    })
}

fn trim_rate(rate: f64) -> String {
    let text = format!("{rate:.3}");
    text.trim_end_matches('0').trim_end_matches('.').to_owned()
}

fn format_size(bytes: u64) -> String {
    const GIB: f64 = 1024.0 * 1024.0 * 1024.0;
    const MIB: f64 = 1024.0 * 1024.0;
    let bytes = bytes as f64;
    if bytes >= GIB {
        format!("{:.1} GB", bytes / GIB)
    } else {
        format!("{:.0} MB", (bytes / MIB).max(1.0))
    }
}

fn format_bitrate(bits_per_second: u64) -> String {
    if bits_per_second >= 1_000_000 {
        format!("{:.1} Mbps", bits_per_second as f64 / 1_000_000.0)
    } else {
        format!("{} kbps", (bits_per_second / 1_000).max(1))
    }
}

#[cfg(test)]
mod tests {
    use super::{pick_named_source, picker_label, summary_lines, version_matches};

    fn source(json: serde_json::Value) -> jellyfin_api::MediaSourceInfo {
        serde_json::from_value(json).expect("source fixture")
    }

    fn playable_source(name: &str) -> serde_json::Value {
        serde_json::json!({
            "Id": name, "Name": name, "Container": "mkv",
            "SupportsTranscoding": true, "TranscodingUrl": "/encoded"
        })
    }

    #[test]
    fn comparison_reports_roles_and_language_fallback_without_raw_titles() {
        use kattri_client_core::language_memory::{SeriesLanguageMemory, TrackLanguage};
        let series = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";
        let mut memory = SeriesLanguageMemory::default();
        memory.record_audio(Some(series), &TrackLanguage::from_raw(Some("fr-CA"), None));
        memory.record_subtitle(
            Some(series),
            &TrackLanguage::from_raw(Some("zh-Hant"), None),
        );
        let item = source(serde_json::json!({"MediaStreams":[
            {"Type":"Audio","Language":"fra","Title":"Commentary hidden-marker"},
            {"Type":"Subtitle","Language":"zh-Hans","IsForced":true,"IsHearingImpaired":true,"IsExternal":true}
        ]}));
        // Plain saved dialogue does not silently fall back onto a commentary track.
        let plain_preview = super::track_preview(&item, &memory, Some(series));
        assert!(
            plain_preview.contains("Saved track unavailable"),
            "{plain_preview}"
        );
        assert!(!plain_preview.contains("hidden-marker"));
        // Explicit commentary preference matches a generic-language commentary fallback.
        memory.record_audio(
            Some(series),
            &TrackLanguage::from_raw(Some("fr-CA"), Some("Commentary")),
        );
        let preview = super::track_preview(&item, &memory, Some(series));
        assert!(preview.contains("Language fallback"), "{preview}");
        assert!(preview.contains("Commentary"), "{preview}");
        assert!(preview.contains("Saved track unavailable"), "{preview}");
        assert!(!preview.contains("hidden-marker"));
        let all = super::track_preview(&item, &memory, None);
        assert!(
            all.contains("Forced") && all.contains("Hearing impaired") && all.contains("External")
        );
        memory.record_subtitles_off(Some(series));
        assert!(
            super::track_preview(&item, &memory, Some(series))
                .contains(super::ui_text(super::ids::MEMORY_LANGUAGE_OFF))
        );
    }

    #[test]
    fn track_preview_requires_saved_forced_and_sdh_accessibility_roles() {
        use kattri_client_core::language_memory::{SeriesLanguageMemory, TrackLanguage};
        let series = "cccccccccccccccccccccccccccccccc";
        let mut memory = SeriesLanguageMemory::default();
        memory.record_subtitle(
            Some(series),
            &TrackLanguage::from_raw(Some("eng"), Some("Signs"))
                .with_accessibility(true, false, false),
        );
        let plain_only = source(serde_json::json!({"MediaStreams":[
            {"Type":"Subtitle","Language":"eng","Title":"Full"}
        ]}));
        let with_forced = source(serde_json::json!({"MediaStreams":[
            {"Type":"Subtitle","Language":"eng","Title":"Full"},
            {"Type":"Subtitle","Language":"eng","Title":"Forced","IsForced":true}
        ]}));
        assert!(
            super::track_preview(&plain_only, &memory, Some(series))
                .contains(super::ui_text(super::ids::DETAIL_ROUTE_MISSING))
        );
        let matched = super::track_preview(&with_forced, &memory, Some(series));
        assert!(matched.contains(super::ui_text(super::ids::SUBTITLE_SEARCH_FORCED)));
        assert!(matched.contains(super::ui_text(super::ids::DETAIL_ROUTE_SAVED)));
    }

    #[test]
    fn picker_labels_add_duration_and_size_when_the_server_knows_them() {
        let with_both = source(serde_json::json!({
            "Id": "a", "Name": "4K HDR",
            "RunTimeTicks": 45 * 60 * 10_000_000_i64,
            "Size": 4_509_715_660_i64
        }));
        assert_eq!(picker_label(&with_both, 0, None), "4K HDR · 45m · 4.2 GB");

        let without_size = source(serde_json::json!({
            "Id": "b", "Name": "4K HDR", "RunTimeTicks": 45 * 60 * 10_000_000_i64
        }));
        assert_eq!(picker_label(&without_size, 0, None), "4K HDR · 45m");

        let no_ticks = source(serde_json::json!({"Id": "c", "Name": "4K HDR"}));
        assert_eq!(
            picker_label(&no_ticks, 0, Some(90 * 60 * 10_000_000)),
            "4K HDR · 1h 30m"
        );
        assert_eq!(picker_label(&no_ticks, 0, None), "4K HDR");
    }

    #[test]
    fn long_version_names_are_truncated_for_display() {
        let long_name = "V".repeat(100);
        let long = source(serde_json::json!({"Id": "d", "Name": long_name}));
        let label = picker_label(&long, 0, None);
        assert_eq!(label.chars().count(), 64);
        assert!(label.ends_with('…'), "{label}");
    }

    #[test]
    fn version_matching_trims_case_but_never_matches_empty() {
        assert!(version_matches(" 4K HDR ", "4k hdr"));
        assert!(version_matches("4K HDR", "4K HDR"));
        assert!(!version_matches("4K HDR", "4K"));
        assert!(!version_matches("", "4K HDR"));
        assert!(!version_matches("4K HDR", "  "));
    }

    #[test]
    fn named_source_is_found_by_name_after_reordering() {
        fn info(order: [serde_json::Value; 2]) -> jellyfin_api::PlaybackInfoResponse {
            serde_json::from_value(serde_json::json!({ "MediaSources": order }))
                .expect("options fixture")
        }
        let profile = jellyfin_api::DeviceProfile::default();
        let theatrical = playable_source("Theatrical");
        let extended = playable_source("Extended");

        assert_eq!(
            pick_named_source(
                &info([theatrical.clone(), extended.clone()]),
                &profile,
                Default::default(),
                "extended"
            )
            .expect("match")
            .source_index,
            1
        );
        assert_eq!(
            pick_named_source(
                &info([extended, theatrical]),
                &profile,
                Default::default(),
                "Extended"
            )
            .expect("match")
            .source_index,
            0
        );
    }

    #[test]
    fn named_source_skips_a_matching_but_unplayable_source() {
        let info: jellyfin_api::PlaybackInfoResponse = serde_json::from_value(serde_json::json!({
            "MediaSources": [
                {"Id": "unplayable", "Name": "4K HDR"},
                playable_source("4K HDR")
            ]
        }))
        .expect("options fixture");
        let selection = pick_named_source(
            &info,
            &jellyfin_api::DeviceProfile::default(),
            Default::default(),
            "4K HDR",
        )
        .expect("playable match");
        assert_eq!(selection.source_index, 1);
    }

    #[test]
    fn source_and_streams_read_as_short_lines_without_the_path() {
        let source: jellyfin_api::MediaSourceInfo = serde_json::from_value(serde_json::json!({
            "Id": "s", "Path": "/srv/media/secret/film.mkv", "Container": "mkv",
            "Size": 4_509_715_660_i64, "Bitrate": 12_300_000,
            "MediaStreams": [
                {"Type": "Video", "Codec": "hevc", "Profile": "Main 10", "Width": 3840,
                 "Height": 2160, "RealFrameRate": 23.976, "BitDepth": 10},
                {"Type": "Audio", "Codec": "eac3", "DisplayTitle": "English - Dolby Digital+ - 5.1"},
                {"Type": "Subtitle", "Codec": "subrip", "Language": "eng"},
                {"Type": "Attachment", "Codec": "ttf"}
            ]
        }))
        .expect("source fixture");
        let lines = summary_lines(&source);
        assert_eq!(
            lines,
            [
                "Source: mkv · 4.2 GB · 12.3 Mbps",
                "Video: hevc Main 10 · 3840×2160 · 23.976 fps · 10-bit",
                "Audio: English - Dolby Digital+ - 5.1",
                "Subtitle: English · subrip",
            ]
        );
        assert!(lines.iter().all(|line| !line.contains("/srv")));
    }

    #[test]
    fn versions_are_named_by_the_server_or_by_their_picture() {
        let source = |json: serde_json::Value| -> jellyfin_api::MediaSourceInfo {
            serde_json::from_value(json).expect("source")
        };
        assert_eq!(
            super::version_label(
                &source(serde_json::json!({"Id": "a", "Name": "Director's Cut"})),
                0
            ),
            "Director's Cut"
        );
        assert_eq!(
            super::version_label(
                &source(serde_json::json!({
                    "Id": "b", "Container": "mkv",
                    "MediaStreams": [{"Type": "Video", "Height": 2160}]
                })),
                1
            ),
            "2160p mkv"
        );
        assert_eq!(
            super::version_label(&source(serde_json::json!({"Id": "c"})), 2),
            "Version 3"
        );
    }

    #[test]
    fn a_bare_source_has_no_lines() {
        let source: jellyfin_api::MediaSourceInfo =
            serde_json::from_value(serde_json::json!({"Id": "s"})).expect("bare source");
        assert!(summary_lines(&source).is_empty());
        assert!(super::SourceSpecs::from_source(&source).is_empty());
        assert_eq!(super::SourceSpecs::from_source(&source).compact(), None);
    }

    #[test]
    fn compact_specs_read_resolution_codecs_hdr_and_audio() {
        let source = source(serde_json::json!({
            "Id": "s", "Container": "mkv",
            "MediaStreams": [
                {"Type": "Video", "Codec": "hevc", "Profile": "Main 10",
                 "Width": 3840, "Height": 2160, "BitDepth": 10,
                 "VideoRangeType": "HDR10"},
                {"Type": "Audio", "Codec": "aac", "Channels": 2,
                 "IsDefault": false},
                {"Type": "Audio", "Codec": "eac3", "ChannelLayout": "5.1",
                 "Channels": 6, "IsDefault": true}
            ]
        }));
        let specs = super::SourceSpecs::from_source(&source);
        assert_eq!(
            specs.compact().as_deref(),
            Some("4K · HEVC · HDR10 · E-AC-3 5.1")
        );
        assert!(!specs.is_empty());
    }

    #[test]
    fn spatial_placeholders_never_appear_as_formats() {
        for absent in ["None", " unknown ", "NULL", "N/A"] {
            let src = source(serde_json::json!({"MediaStreams":[
                {"Type":"Video","Width":1920,"Height":1080,"Codec":"hevc"},
                {"Type":"Audio","Codec":"eac3","ChannelLayout":"5.1","AudioSpatialFormat":absent}
            ]}));
            let specs = super::SourceSpecs::from_source(&src);
            assert_eq!(
                specs.compact().as_deref(),
                Some("1080p · HEVC · E-AC-3 5.1")
            );
            assert_eq!(specs.quality().as_deref(), Some("1080p"));
        }
    }

    #[test]
    fn compact_specs_use_first_audio_when_no_track_is_default() {
        let source = source(serde_json::json!({
            "Id": "s",
            "MediaStreams": [
                {"Type": "Video", "Codec": "h264", "Width": 1920, "Height": 1080},
                {"Type": "Audio", "Codec": "ac3", "Channels": 6,
                 "AudioSpatialFormat": "Dolby Atmos"}
            ]
        }));
        assert_eq!(
            super::SourceSpecs::from_source(&source)
                .compact()
                .as_deref(),
            Some("1080p · H.264 · AC-3 6 ch Dolby Atmos")
        );
    }

    #[test]
    fn hdr_labels_cover_common_server_values_and_ignore_sdr() {
        let range = |value: &str| {
            super::SourceSpecs::from_source(&source(serde_json::json!({
                "Id": "s",
                "MediaStreams": [{"Type": "Video", "Codec": "hevc",
                                  "VideoRangeType": value}]
            })))
            .dynamic_range
        };
        assert_eq!(range("HDR10").as_deref(), Some("HDR10"));
        assert_eq!(range("HDR10Plus").as_deref(), Some("HDR10+"));
        assert_eq!(range("HDR10+").as_deref(), Some("HDR10+"));
        assert_eq!(range("HLG").as_deref(), Some("HLG"));
        assert_eq!(range("DolbyVision").as_deref(), Some("Dolby Vision"));
        assert_eq!(range("DOVIWithHDR10").as_deref(), Some("Dolby Vision"));
        assert_eq!(range("SDR"), None);
        assert_eq!(range("Unknown"), None);

        let legacy = source(serde_json::json!({
            "Id": "s",
            "MediaStreams": [{"Type": "Video", "Codec": "hevc",
                              "VideoRange": "DOVID"}]
        }));
        assert_eq!(
            super::SourceSpecs::from_source(&legacy)
                .compact()
                .as_deref(),
            Some("HEVC · Dolby Vision")
        );
    }

    #[test]
    fn detailed_lines_include_hdr_and_structured_audio_details() {
        let source = source(serde_json::json!({
            "Id": "s", "Container": "mkv",
            "MediaStreams": [
                {"Type": "Video", "Codec": "hevc", "Profile": "Main 10",
                 "Width": 3840, "Height": 2160, "BitDepth": 10,
                 "VideoRangeType": "HDR10Plus"},
                {"Type": "Audio", "Codec": "truehd", "Language": "eng",
                 "Channels": 8, "ChannelLayout": "7.1", "SampleRate": 48000,
                 "Bitrate": 4_500_000, "AudioSpatialFormat": "Dolby Atmos"}
            ]
        }));
        assert_eq!(
            summary_lines(&source),
            [
                "Source: mkv",
                "Video: hevc Main 10 · 3840×2160 · 10-bit · HDR10+",
                "Audio: English · truehd · 7.1 · Dolby Atmos · 48 kHz · 4.5 Mbps",
            ]
        );
    }

    #[test]
    fn display_titles_keep_existing_audio_text_and_add_only_missing_details() {
        let plain = source(serde_json::json!({
            "MediaStreams": [
                {"Type": "Audio", "DisplayTitle": "English - AAC - Stereo", "SampleRate": 44100}
            ]
        }));
        assert_eq!(
            summary_lines(&plain),
            ["Audio: English - AAC - Stereo · 44.1 kHz"]
        );

        let titled = source(serde_json::json!({
            "MediaStreams": [
                {"Type": "Audio", "DisplayTitle": "English - Dolby Digital+ - 5.1 - 48 kHz"}
            ]
        }));
        assert_eq!(
            summary_lines(&titled),
            ["Audio: English - Dolby Digital+ - 5.1 - 48 kHz"]
        );
    }
}
