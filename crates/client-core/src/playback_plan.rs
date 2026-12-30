//! Deterministic playback-method selection from Jellyfin's negotiated sources.
//!
//! The server's media-source order is preserved (it carries version/source
//! preference). Within a source, prefer no server-side media work, then stream
//! copy, then transcoding. The caller still owns URL construction, stream
//! authentication, and open-failure fallback.

use jellyfin_api::{
    DeviceProfile, MediaSourceInfo, PlaybackInfoResponse, PlaybackRequestOverrides,
    playback_container,
};

pub use crate::profile_match::{direct_play_match, direct_stream_profile_match};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PlaybackMethod {
    DirectPlay,
    DirectStream,
    Transcode,
}

/// Result of matching a media source's exact container/codec tuple against a
/// validated MPV profile. Unknown, failed, or untested tuples are never
/// eligible for direct play.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum DirectPlayProfileMatch {
    ValidatedPass,
    ValidatedFail,
    Untested,
    #[default]
    Unknown,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct PlaybackSourceCapabilities {
    pub supports_direct_play: bool,
    pub supports_direct_stream: bool,
    /// True only when codecs are profile-supported but this container needs remuxing.
    pub direct_stream_profile_match: bool,
    pub supports_transcoding: bool,
    /// Must be `ValidatedPass` for this source's exact tuple before direct
    /// play can be selected. The default is deliberately conservative.
    pub direct_play_profile_match: DirectPlayProfileMatch,
    /// A transcode is selectable only when the server supplied its negotiated
    /// transcoding URL. Direct play/stream URLs are built separately.
    pub has_transcoding_url: bool,
}

impl PlaybackSourceCapabilities {
    pub const fn preferred_method(self) -> Option<PlaybackMethod> {
        if self.supports_direct_play
            && matches!(
                self.direct_play_profile_match,
                DirectPlayProfileMatch::ValidatedPass
            )
        {
            Some(PlaybackMethod::DirectPlay)
        } else if self.supports_direct_stream && self.direct_stream_profile_match {
            Some(PlaybackMethod::DirectStream)
        } else if self.supports_transcoding && self.has_transcoding_url {
            Some(PlaybackMethod::Transcode)
        } else {
            None
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct PlaybackSelection {
    /// Index into the original ordered `MediaSources` response.
    pub source_index: usize,
    pub method: PlaybackMethod,
}

/// A selection from Jellyfin's playback-info response that borrows the chosen
/// source metadata without copying or exposing its potentially sensitive URLs.
#[derive(Clone, Copy)]
pub struct PlaybackInfoSelection<'a> {
    pub source_index: usize,
    pub method: PlaybackMethod,
    pub media_source: &'a MediaSourceInfo,
}

/// Choose the first server-ordered source the client can play. The selected
/// method is the least server-intensive negotiated mode supported by that
/// source. Does not inspect or expose potentially sensitive source URLs.
pub fn select_playback_source(sources: &[PlaybackSourceCapabilities]) -> Option<PlaybackSelection> {
    sources
        .iter()
        .copied()
        .enumerate()
        .find_map(|(source_index, capabilities)| {
            capabilities
                .preferred_method()
                .map(|method| PlaybackSelection {
                    source_index,
                    method,
                })
        })
}

/// Select the first playable source in Jellyfin's response order. Direct
/// methods are eligible only when their container passes the same safety
/// constraint used by `jellyfin-api`'s playback-source builder. Transcoding
/// requires both server support and a nonblank negotiated URL.
pub fn select_playback_info_source(
    response: &PlaybackInfoResponse,
) -> Option<PlaybackInfoSelection<'_>> {
    select_playback_info_source_with_profile(response, DirectPlayProfileMatch::Unknown)
}

/// Select a negotiated source using the caller's match result for the exact
/// media-source tuple. Callers must provide `ValidatedPass` only when the
/// container, video codec, and audio codec match a validated/pass profile
/// entry; Jellyfin's `SupportsDirectPlay` flag alone is not that evidence.
pub fn select_playback_info_source_with_profile(
    response: &PlaybackInfoResponse,
    direct_play_profile_match: DirectPlayProfileMatch,
) -> Option<PlaybackInfoSelection<'_>> {
    response
        .media_sources
        .iter()
        .enumerate()
        .find_map(|(source_index, media_source)| {
            let has_safe_container = media_source
                .container
                .as_deref()
                .and_then(playback_container)
                .is_some();
            let method = PlaybackSourceCapabilities {
                supports_direct_play: media_source.supports_direct_play && has_safe_container,
                supports_direct_stream: media_source.supports_direct_stream && has_safe_container,
                // The caller must explicitly match the source against its profile.
                direct_stream_profile_match: false,
                supports_transcoding: media_source.supports_transcoding,
                direct_play_profile_match,
                has_transcoding_url: media_source
                    .transcoding_url
                    .as_deref()
                    .is_some_and(|url| !url.trim().is_empty()),
            }
            .preferred_method()?;
            Some(PlaybackInfoSelection {
                source_index,
                method,
                media_source,
            })
        })
}

/// A requested bitrate cap used to keep direct delivery honest.
///
/// This is a *requested* limit, not a measurement of delivered quality. It only
/// gates direct methods when both the cap and a source bitrate are known, so an
/// unknown source bitrate never silently claims the cap is being enforced.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct StreamBitrateCap {
    /// Bits per second the viewer requested; `None` means original quality.
    pub bits_per_second: Option<u64>,
}

impl StreamBitrateCap {
    /// Whether direct delivery of `source` would exceed the requested cap.
    /// Unknown cap or unknown/zero source bitrate does not claim enforcement.
    pub fn blocks_direct(&self, source: &MediaSourceInfo) -> bool {
        let Some(cap) = self.bits_per_second.filter(|value| *value > 0) else {
            return false;
        };
        let Some(bitrate) = source.bitrate.filter(|value| *value > 0) else {
            return false;
        };
        bitrate as u64 > cap
    }
}

/// Select a negotiated source using exact per-source profile validation.
/// Direct methods require a safe container; stream copy additionally requires
/// supported codecs with a profile container mismatch. Transcoding requires a URL.
pub fn select_playback_info_source_for_profile<'a>(
    response: &'a PlaybackInfoResponse,
    profile: &DeviceProfile,
) -> Option<PlaybackInfoSelection<'a>> {
    select_playback_info_source_for_profile_with_cap(response, profile, StreamBitrateCap::default())
}

/// Select a source under an explicit bitrate cap.
///
/// Direct play/stream are refused for a source whose known bitrate exceeds the
/// cap; the server's transcoded source is used instead. An unknown bitrate is not
/// asserted to be over the cap.
pub fn select_playback_info_source_for_profile_with_cap<'a>(
    response: &'a PlaybackInfoResponse,
    profile: &DeviceProfile,
    cap: StreamBitrateCap,
) -> Option<PlaybackInfoSelection<'a>> {
    let selection = playback_info_candidates_for_profile_with_cap(response, profile, cap).next()?;
    Some(PlaybackInfoSelection {
        source_index: selection.source_index,
        method: selection.method,
        media_source: &response.media_sources[selection.source_index],
    })
}

/// Enumerate eligible methods once per source, preserving server source order.
/// Each source prefers direct play, then remux, then transcode. Consumers may
/// retain the remaining selections for bounded retries after an open failure.
/// Eligibility uses the same profile and URL requirements as initial selection.
pub fn playback_info_candidates_for_profile<'a>(
    response: &'a PlaybackInfoResponse,
    profile: &'a DeviceProfile,
) -> impl Iterator<Item = PlaybackSelection> + 'a {
    playback_info_candidates_for_profile_with_cap(response, profile, StreamBitrateCap::default())
}

/// A local explanation of direct-play eligibility, not a server transcode reason.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum DirectPlayConstraint {
    ForcedTranscode,
    BitrateCap,
    Container,
    Server,
    Profile,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct SourceAssessment {
    pub capabilities: PlaybackSourceCapabilities,
    pub direct_play_constraint: Option<DirectPlayConstraint>,
    pub bitrate_unknown_under_cap: bool,
}

/// Use the same checks for a version preview and the actual fallback order.
/// Neither the source URL nor the server's free-form metadata leaves this function.
pub fn assess_source(
    source: &MediaSourceInfo,
    profile: &DeviceProfile,
    request: PlaybackRequestOverrides,
) -> SourceAssessment {
    let cap = StreamBitrateCap {
        bits_per_second: request.max_streaming_bitrate,
    };
    let direct_play_profile_match = direct_play_match(profile, source);
    let safe_container = source
        .container
        .as_deref()
        .and_then(playback_container)
        .is_some();
    let over_cap = cap.blocks_direct(source);
    let allow_direct = safe_container && !over_cap && !request.force_transcode;
    let capabilities = PlaybackSourceCapabilities {
        supports_direct_play: source.supports_direct_play && allow_direct,
        supports_direct_stream: source.supports_direct_stream && allow_direct,
        direct_stream_profile_match: direct_stream_profile_match(profile, source),
        supports_transcoding: source.supports_transcoding,
        direct_play_profile_match,
        has_transcoding_url: source
            .transcoding_url
            .as_deref()
            .is_some_and(|url| !url.trim().is_empty()),
    };
    let direct_play_constraint = if request.force_transcode {
        Some(DirectPlayConstraint::ForcedTranscode)
    } else if over_cap {
        Some(DirectPlayConstraint::BitrateCap)
    } else if !safe_container {
        Some(DirectPlayConstraint::Container)
    } else if !source.supports_direct_play {
        Some(DirectPlayConstraint::Server)
    } else if direct_play_profile_match != DirectPlayProfileMatch::ValidatedPass {
        Some(DirectPlayConstraint::Profile)
    } else {
        None
    };
    SourceAssessment {
        capabilities,
        direct_play_constraint,
        bitrate_unknown_under_cap: cap.bits_per_second.is_some_and(|bps| bps > 0)
            && source.bitrate.is_none_or(|bps| bps <= 0),
    }
}

/// Post-start comparison between pre-play prediction and observed delivery/decoding.
///
/// Server delivery method (`DirectPlay` / `DirectStream` / `Transcode`) and client video
/// decoding (`hwdec`) are kept independent: a transcoded stream may still be hardware-decoded
/// on the client, and a direct-played stream may software-decode. Missing reasons stay unknown.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PlaybackVerification {
    pub delivery_summary: String,
    pub decoder_summary: String,
    pub matched_prediction: Option<bool>,
    pub server_transcoding: Option<bool>,
    pub hardware_decoding: Option<bool>,
}

fn playback_method_label(method: PlaybackMethod) -> &'static str {
    match method {
        PlaybackMethod::DirectPlay => "Direct Play",
        PlaybackMethod::DirectStream => "Direct Stream",
        PlaybackMethod::Transcode => "Transcoding",
    }
}

fn sanitized_decoder_name(raw: Option<&str>) -> Option<&str> {
    let text = raw?.trim();
    if text.is_empty()
        || text.len() > 32
        || text.contains("://")
        || !text
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '+'))
    {
        return None;
    }
    Some(text)
}

/// Compare the pre-play predicted method with the active runtime method and decoder.
///
/// Returns `None` only when neither an active delivery method nor a decoder value is available.
pub fn verify_playback_delivery(
    predicted: Option<PlaybackMethod>,
    actual: Option<PlaybackMethod>,
    hwdec_current: Option<&str>,
) -> Option<PlaybackVerification> {
    if actual.is_none() && sanitized_decoder_name(hwdec_current).is_none() {
        return None;
    }
    let matched_prediction = match (predicted, actual) {
        (Some(p), Some(a)) => Some(p == a),
        _ => None,
    };
    let delivery_summary = match (predicted, actual) {
        (Some(p), Some(a)) if p == a => format!(
            "Verified: {} (matches pre-play check)",
            playback_method_label(a)
        ),
        (Some(p), Some(a)) => format!(
            "Changed after start: {} (predicted {})",
            playback_method_label(a),
            playback_method_label(p)
        ),
        (None, Some(a)) => format!("Actual: {}", playback_method_label(a)),
        (Some(p), None) => format!(
            "Predicted: {} (awaiting active stream)",
            playback_method_label(p)
        ),
        (None, None) => "Delivery: Unknown".to_owned(),
    };
    let (hardware_decoding, decoder_summary) = match sanitized_decoder_name(hwdec_current) {
        Some(name) if name.eq_ignore_ascii_case("no") || name.eq_ignore_ascii_case("none") => {
            (Some(false), "Client decode: Software".to_owned())
        }
        Some(name) => (Some(true), format!("Client decode: Hardware ({name})")),
        None => (None, "Client decode: Unknown".to_owned()),
    };
    let server_transcoding = actual.map(|m| m == PlaybackMethod::Transcode);
    Some(PlaybackVerification {
        delivery_summary,
        decoder_summary,
        matched_prediction,
        server_transcoding,
        hardware_decoding,
    })
}

/// Cap-aware candidate enumeration. An explicit cap only blocks direct methods
/// whose source bitrate is known to exceed it; transcoding remains eligible.
pub fn playback_info_candidates_for_profile_with_cap<'a>(
    response: &'a PlaybackInfoResponse,
    profile: &'a DeviceProfile,
    cap: StreamBitrateCap,
) -> impl Iterator<Item = PlaybackSelection> + 'a {
    playback_info_candidates_for_request(
        response,
        profile,
        PlaybackRequestOverrides {
            max_streaming_bitrate: cap.bits_per_second,
            force_transcode: false,
        },
    )
}

/// Keep startup, retries and the version picker on the same negotiation policy.
pub fn playback_info_candidates_for_request<'a>(
    response: &'a PlaybackInfoResponse,
    profile: &'a DeviceProfile,
    request: PlaybackRequestOverrides,
) -> impl Iterator<Item = PlaybackSelection> + 'a {
    response
        .media_sources
        .iter()
        .enumerate()
        .flat_map(move |(source_index, media_source)| {
            let capabilities = assess_source(media_source, profile, request).capabilities;
            [
                (capabilities.supports_direct_play
                    && capabilities.direct_play_profile_match
                        == DirectPlayProfileMatch::ValidatedPass)
                    .then_some(PlaybackMethod::DirectPlay),
                (capabilities.supports_direct_stream && capabilities.direct_stream_profile_match)
                    .then_some(PlaybackMethod::DirectStream),
                (capabilities.supports_transcoding && capabilities.has_transcoding_url)
                    .then_some(PlaybackMethod::Transcode),
            ]
            .into_iter()
            .flatten()
            .map(move |method| PlaybackSelection {
                source_index,
                method,
            })
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    use jellyfin_api::baseline_device_profile;

    #[test]
    fn preview_explains_each_version_without_reordering_or_exposing_urls() {
        let info: PlaybackInfoResponse = serde_json::from_value(serde_json::json!({
            "MediaSources": [
                {"Container":"mkv","Bitrate":30000000,"SupportsDirectPlay":true,
                 "SupportsTranscoding":true,"TranscodingUrl":"/private-path"},
                {"Container":"mp4","SupportsTranscoding":true,"TranscodingUrl":" "},
                {"Container":"../invalid","SupportsDirectPlay":true}
            ]
        }))
        .unwrap();
        let profile = baseline_device_profile();
        let cap = StreamBitrateCap {
            bits_per_second: Some(15_000_000),
        };
        let assessments = info
            .media_sources
            .iter()
            .map(|source| {
                assess_source(
                    source,
                    &profile,
                    PlaybackRequestOverrides {
                        max_streaming_bitrate: cap.bits_per_second,
                        force_transcode: false,
                    },
                )
            })
            .collect::<Vec<_>>();
        assert_eq!(
            assessments[0].direct_play_constraint,
            Some(DirectPlayConstraint::BitrateCap)
        );
        assert_eq!(
            assessments[0].capabilities.preferred_method(),
            Some(PlaybackMethod::Transcode)
        );
        assert!(!assessments[0].bitrate_unknown_under_cap);
        assert!(assessments[1].bitrate_unknown_under_cap);
        assert_eq!(
            assessments[1].direct_play_constraint,
            Some(DirectPlayConstraint::Server)
        );
        assert_eq!(
            assessments[2].direct_play_constraint,
            Some(DirectPlayConstraint::Container)
        );
        assert!(!format!("{assessments:?}").contains("private-path"));
        for (index, assessment) in assessments.iter().enumerate() {
            let first = playback_info_candidates_for_profile_with_cap(&info, &profile, cap)
                .find(|candidate| candidate.source_index == index);
            assert_eq!(
                assessment.capabilities.preferred_method(),
                first.map(|c| c.method)
            );
        }
    }

    #[test]
    fn post_start_verification_separates_server_delivery_from_client_decoder() {
        let verified = verify_playback_delivery(
            Some(PlaybackMethod::DirectPlay),
            Some(PlaybackMethod::DirectPlay),
            Some("d3d11va"),
        )
        .expect("verified");
        assert_eq!(verified.matched_prediction, Some(true));
        assert_eq!(verified.server_transcoding, Some(false));
        assert_eq!(verified.hardware_decoding, Some(true));
        assert_eq!(
            verified.delivery_summary,
            "Verified: Direct Play (matches pre-play check)"
        );
        assert_eq!(
            verified.decoder_summary,
            "Client decode: Hardware (d3d11va)"
        );

        let fallback = verify_playback_delivery(
            Some(PlaybackMethod::DirectPlay),
            Some(PlaybackMethod::Transcode),
            Some("nvdec"),
        )
        .expect("fallback");
        assert_eq!(fallback.matched_prediction, Some(false));
        assert_eq!(fallback.server_transcoding, Some(true));
        assert_eq!(fallback.hardware_decoding, Some(true));
        assert_eq!(
            fallback.delivery_summary,
            "Changed after start: Transcoding (predicted Direct Play)"
        );
        assert_eq!(fallback.decoder_summary, "Client decode: Hardware (nvdec)");

        let sw = verify_playback_delivery(None, Some(PlaybackMethod::DirectPlay), Some("no"))
            .expect("sw");
        assert_eq!(sw.matched_prediction, None);
        assert_eq!(sw.hardware_decoding, Some(false));
        assert_eq!(sw.decoder_summary, "Client decode: Software");

        let redacted = verify_playback_delivery(
            Some(PlaybackMethod::DirectPlay),
            Some(PlaybackMethod::DirectPlay),
            Some("https://secret.example/?api_key=abc"),
        )
        .expect("redacted");
        assert_eq!(redacted.hardware_decoding, None);
        assert_eq!(redacted.decoder_summary, "Client decode: Unknown");
        assert!(!redacted.decoder_summary.contains("secret"));

        assert!(verify_playback_delivery(None, None, None).is_none());
    }

    #[derive(Clone, Copy)]
    struct Case {
        name: &'static str,
        server_direct_play: bool,
        server_direct_stream: bool,
        server_transcode: bool,
        transcode_url: bool,
        profile_match: DirectPlayProfileMatch,
        direct_stream_profile_match: bool,
        expected: Option<PlaybackMethod>,
    }

    #[test]
    fn selects_only_profile_validated_direct_play_and_falls_back_safely() {
        let cases = [
            Case {
                name: "validated pass permits direct play",
                server_direct_play: true,
                server_direct_stream: true,
                server_transcode: true,
                transcode_url: true,
                profile_match: DirectPlayProfileMatch::ValidatedPass,
                direct_stream_profile_match: false,
                expected: Some(PlaybackMethod::DirectPlay),
            },
            Case {
                name: "validated fail falls back to direct stream",
                server_direct_play: true,
                server_direct_stream: true,
                server_transcode: true,
                transcode_url: true,
                profile_match: DirectPlayProfileMatch::ValidatedFail,
                direct_stream_profile_match: true,
                expected: Some(PlaybackMethod::DirectStream),
            },
            Case {
                name: "untested does not permit direct play",
                server_direct_play: true,
                server_direct_stream: false,
                server_transcode: true,
                transcode_url: true,
                profile_match: DirectPlayProfileMatch::Untested,
                direct_stream_profile_match: false,
                expected: Some(PlaybackMethod::Transcode),
            },
            Case {
                name: "unknown does not permit direct play",
                server_direct_play: true,
                server_direct_stream: false,
                server_transcode: true,
                transcode_url: true,
                profile_match: DirectPlayProfileMatch::Unknown,
                direct_stream_profile_match: false,
                expected: Some(PlaybackMethod::Transcode),
            },
            Case {
                name: "server direct stream flag alone is not sufficient",
                server_direct_play: false,
                server_direct_stream: true,
                server_transcode: true,
                transcode_url: true,
                profile_match: DirectPlayProfileMatch::ValidatedPass,
                direct_stream_profile_match: false,
                expected: Some(PlaybackMethod::Transcode),
            },
            Case {
                name: "transcode requires negotiated URL",
                server_direct_play: false,
                server_direct_stream: false,
                server_transcode: true,
                transcode_url: true,
                profile_match: DirectPlayProfileMatch::Unknown,
                direct_stream_profile_match: false,
                expected: Some(PlaybackMethod::Transcode),
            },
            Case {
                name: "transcode without URL is unsupported",
                server_direct_play: false,
                server_direct_stream: false,
                server_transcode: true,
                transcode_url: false,
                profile_match: DirectPlayProfileMatch::ValidatedPass,
                direct_stream_profile_match: false,
                expected: None,
            },
            Case {
                name: "server with no playable mode is unsupported",
                server_direct_play: false,
                server_direct_stream: false,
                server_transcode: false,
                transcode_url: false,
                profile_match: DirectPlayProfileMatch::ValidatedPass,
                direct_stream_profile_match: false,
                expected: None,
            },
            Case {
                name: "direct play alone is rejected for unknown tuple",
                server_direct_play: true,
                server_direct_stream: false,
                server_transcode: false,
                transcode_url: false,
                profile_match: DirectPlayProfileMatch::Unknown,
                direct_stream_profile_match: false,
                expected: None,
            },
            Case {
                name: "direct play alone is rejected for failed tuple",
                server_direct_play: true,
                server_direct_stream: false,
                server_transcode: false,
                transcode_url: false,
                profile_match: DirectPlayProfileMatch::ValidatedFail,
                direct_stream_profile_match: false,
                expected: None,
            },
        ];

        for case in cases {
            let actual = PlaybackSourceCapabilities {
                supports_direct_play: case.server_direct_play,
                supports_direct_stream: case.server_direct_stream,
                direct_stream_profile_match: case.direct_stream_profile_match,
                supports_transcoding: case.server_transcode,
                has_transcoding_url: case.transcode_url,
                direct_play_profile_match: case.profile_match,
            }
            .preferred_method();
            assert_eq!(actual, case.expected, "{}", case.name);
        }
    }

    #[test]
    fn profile_selector_blocks_codec_mismatch_and_allows_supported_remux() {
        let profile = baseline_device_profile();
        let incompatible: PlaybackInfoResponse = serde_json::from_value(serde_json::json!({
            "MediaSources": [{
                "Container": "mkv",
                "SupportsDirectPlay": true,
                "SupportsDirectStream": true,
                "SupportsTranscoding": true,
                "TranscodingUrl": "http://localhost/encoded",
                "MediaStreams": [
                    { "Type": "Video", "Codec": "unsupported", "BitDepth": 8, "VideoRangeType": "SDR" },
                    { "Type": "Audio", "Codec": "aac", "IsDefault": true, "Index": 1 }
                ]
            }]
        }))
        .expect("incompatible source fixture");
        let selected = select_playback_info_source_for_profile(&incompatible, &profile)
            .expect("transcode fallback");
        assert_eq!(selected.method, PlaybackMethod::Transcode);

        let remux: PlaybackInfoResponse = serde_json::from_value(serde_json::json!({
            "MediaSources": [{
                "Container": "custom",
                "SupportsDirectPlay": true,
                "SupportsDirectStream": true,
                "SupportsTranscoding": true,
                "TranscodingUrl": "http://localhost/encoded",
                "MediaStreams": [
                    { "Type": "Video", "Codec": "h264", "BitDepth": 8, "VideoRangeType": "SDR" },
                    { "Type": "Audio", "Codec": "aac", "IsDefault": true, "Index": 1 }
                ]
            }]
        }))
        .expect("remux source fixture");
        let selected = select_playback_info_source_for_profile(&remux, &profile)
            .expect("direct-stream source");
        assert_eq!(selected.method, PlaybackMethod::DirectStream);
    }

    #[test]
    fn failure_candidates_reject_unsafe_or_unsupported_direct_modes_and_blank_transcodes() {
        let response: PlaybackInfoResponse = serde_json::from_value(serde_json::json!({
            "MediaSources": [
                {
                    "Container": "../mkv",
                    "SupportsDirectPlay": true,
                    "SupportsDirectStream": true,
                    "SupportsTranscoding": true,
                    "TranscodingUrl": "  ",
                    "MediaStreams": [
                        { "Type": "Video", "Codec": "h264", "BitDepth": 8, "VideoRangeType": "SDR" },
                        { "Type": "Audio", "Codec": "aac", "IsDefault": true, "Index": 1 }
                    ]
                },
                {
                    "Container": "mkv",
                    "SupportsDirectPlay": true,
                    "SupportsDirectStream": true,
                    "SupportsTranscoding": true,
                    "TranscodingUrl": "/fallback",
                    "MediaStreams": [
                        { "Type": "Video", "Codec": "unsupported", "BitDepth": 8, "VideoRangeType": "SDR" },
                        { "Type": "Audio", "Codec": "aac", "IsDefault": true, "Index": 1 }
                    ]
                },
                {
                    "Container": "mkv",
                    "SupportsDirectPlay": false,
                    "SupportsDirectStream": false,
                    "SupportsTranscoding": false,
                    "TranscodingUrl": "/not-offered"
                }
            ]
        }))
        .expect("invalid source fixtures");
        let profile = baseline_device_profile();
        assert_eq!(
            playback_info_candidates_for_profile(&response, &profile).collect::<Vec<_>>(),
            [PlaybackSelection {
                source_index: 1,
                method: PlaybackMethod::Transcode
            }]
        );
        let empty: PlaybackInfoResponse =
            serde_json::from_str("{}").expect("empty response fixture");
        assert!(
            playback_info_candidates_for_profile(&empty, &profile)
                .next()
                .is_none()
        );
        assert!(select_playback_info_source_for_profile(&empty, &profile).is_none());
    }

    #[test]
    fn failure_candidates_cover_every_method_then_advance_in_server_order() {
        let response: PlaybackInfoResponse = serde_json::from_value(serde_json::json!({
            "MediaSources": [
                {
                    "Container": "mkv",
                    "SupportsDirectPlay": true,
                    "SupportsDirectStream": false,
                    "SupportsTranscoding": true,
                    "TranscodingUrl": "/first-transcode",
                    "MediaStreams": [
                        { "Type": "Video", "Codec": "h264", "BitDepth": 8, "VideoRangeType": "SDR" },
                        { "Type": "Audio", "Codec": "aac", "IsDefault": true, "Index": 1 }
                    ]
                },
                {
                    "Container": "custom",
                    "SupportsDirectPlay": false,
                    "SupportsDirectStream": true,
                    "SupportsTranscoding": true,
                    "TranscodingUrl": "/second-transcode",
                    "MediaStreams": [
                        { "Type": "Video", "Codec": "h264", "BitDepth": 8, "VideoRangeType": "SDR" },
                        { "Type": "Audio", "Codec": "aac", "IsDefault": true, "Index": 1 }
                    ]
                }
            ]
        }))
        .expect("fallback source fixture");
        let candidates: Vec<_> =
            playback_info_candidates_for_profile(&response, &baseline_device_profile()).collect();
        assert_eq!(
            candidates,
            [
                PlaybackSelection {
                    source_index: 0,
                    method: PlaybackMethod::DirectPlay,
                },
                PlaybackSelection {
                    source_index: 0,
                    method: PlaybackMethod::Transcode,
                },
                PlaybackSelection {
                    source_index: 1,
                    method: PlaybackMethod::DirectStream,
                },
                PlaybackSelection {
                    source_index: 1,
                    method: PlaybackMethod::Transcode,
                },
            ]
        );
        assert_eq!(
            candidates.first().copied(),
            select_playback_info_source_for_profile(&response, &baseline_device_profile()).map(
                |selection| PlaybackSelection {
                    source_index: selection.source_index,
                    method: selection.method
                }
            )
        );
    }

    fn bitrate_source(bitrate: Option<i32>) -> PlaybackInfoResponse {
        let mut source = serde_json::json!({
            "Container": "mkv",
            "SupportsDirectPlay": true,
            "SupportsDirectStream": true,
            "SupportsTranscoding": true,
            "TranscodingUrl": "/encoded",
            "MediaStreams": [
                { "Type": "Video", "Codec": "h264", "BitDepth": 8, "VideoRangeType": "SDR" },
                { "Type": "Audio", "Codec": "aac", "IsDefault": true, "Index": 1 }
            ]
        });
        if let Some(rate) = bitrate {
            source["Bitrate"] = serde_json::json!(rate);
        }
        serde_json::from_value(serde_json::json!({ "MediaSources": [source] }))
            .expect("bitrate fixture")
    }

    #[test]
    fn explicit_cap_falls_back_to_transcode_when_bitrate_is_known() {
        let profile = baseline_device_profile();
        let known = bitrate_source(Some(50_000_000));
        let cap = StreamBitrateCap {
            bits_per_second: Some(20_000_000),
        };
        let selection = select_playback_info_source_for_profile_with_cap(&known, &profile, cap)
            .expect("transcode fallback");
        assert_eq!(selection.method, PlaybackMethod::Transcode);

        let candidates: Vec<_> =
            playback_info_candidates_for_profile_with_cap(&known, &profile, cap).collect();
        assert_eq!(candidates.len(), 1, "direct methods must be blocked");
        assert_eq!(candidates[0].method, PlaybackMethod::Transcode);
    }

    #[test]
    fn cap_does_not_claim_enforcement_for_unknown_bitrate_or_no_cap() {
        let profile = baseline_device_profile();
        let unknown = bitrate_source(None);
        let cap = StreamBitrateCap {
            bits_per_second: Some(20_000_000),
        };
        assert_eq!(
            select_playback_info_source_for_profile_with_cap(&unknown, &profile, cap)
                .map(|selection| selection.method),
            Some(PlaybackMethod::DirectPlay),
            "unknown bitrate is not asserted to exceed the cap"
        );

        let known = bitrate_source(Some(50_000_000));
        assert_eq!(
            select_playback_info_source_for_profile_with_cap(
                &known,
                &profile,
                StreamBitrateCap::default()
            )
            .map(|selection| selection.method),
            Some(PlaybackMethod::DirectPlay),
            "no requested cap keeps original-quality default"
        );
    }

    #[test]
    fn cap_at_or_above_source_bitrate_keeps_direct_play() {
        let profile = baseline_device_profile();
        let known = bitrate_source(Some(20_000_000));
        let cap = StreamBitrateCap {
            bits_per_second: Some(20_000_000),
        };
        assert!(!cap.blocks_direct(&known.media_sources[0]));
        assert_eq!(
            select_playback_info_source_for_profile_with_cap(&known, &profile, cap)
                .map(|selection| selection.method),
            Some(PlaybackMethod::DirectPlay)
        );
    }
}
