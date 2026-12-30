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
                if let Some(layout) = stream.channel_layout.as_deref() {
                    parts.push(layout.to_owned());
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
    }
}
