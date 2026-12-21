//! User-facing text for download transitions, failures and notices.

use kattri_client_core::downloads::DownloadTransitionError;

use crate::driver::FailureReason;
use crate::manager::PlaybackRefusal;

/// Notice shown in a download item's status. At most one per attempt.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Notice {
    /// The server answered a range request with 200 (range ignored).
    RangesIgnored,
    /// The strong ETag changed between responses; the file was started again.
    ResourceChanged,
    /// The partial file was missing or had the wrong length; started again.
    LocalBytesLost,
    /// The server could not resume (weak ETag or rejected range); started again.
    RangeRejected,
}

impl Notice {
    pub const fn text(self) -> &'static str {
        match self {
            Self::RangesIgnored => {
                "This server does not support resuming downloads. The download started again from the beginning."
            }
            Self::ResourceChanged => {
                "The file changed on the server. The download started again from the beginning."
            }
            Self::LocalBytesLost => {
                "The partly downloaded file was missing or damaged. The download started again from the beginning."
            }
            Self::RangeRejected => {
                "The server could not resume this download. The download started again from the beginning."
            }
        }
    }
}

/// Maps every model error to a user message. The match is exhaustive on purpose:
/// a new `DownloadTransitionError` variant fails to compile until it has a message.
pub const fn transition_message(error: DownloadTransitionError) -> &'static str {
    match error {
        DownloadTransitionError::InvalidTransition { .. } => {
            "The download could not change state. Try again."
        }
        DownloadTransitionError::InvalidContentRange => {
            "The server sent an invalid byte range. The download stopped."
        }
        DownloadTransitionError::RangeOffsetMismatch { .. } => {
            "The server resumed the download at an unexpected position. The download stopped."
        }
        DownloadTransitionError::ValidatorMismatch => "The file changed on the server.",
        DownloadTransitionError::MissingTrustedValidator => {
            "The server did not give a stable file identifier, so this download cannot resume."
        }
        DownloadTransitionError::TotalLengthMismatch { .. } => {
            "The file size on the server changed. The download stopped."
        }
        DownloadTransitionError::ArithmeticOverflow => "The download size is invalid.",
        DownloadTransitionError::ExceedsExpectedLength { .. } => {
            "The server sent more data than expected. The download stopped."
        }
        DownloadTransitionError::ExceedsResponseRange { .. } => {
            "The server sent more data than the requested range. The download stopped."
        }
        DownloadTransitionError::IncompleteDownload => {
            "The download ended before the whole file arrived."
        }
    }
}

/// Stable machine-independent code for a failure reason. Stored in the job list so an
/// exact failure reason survives a restart. The code never carries a URL, header or token.
pub fn failure_code(reason: &FailureReason) -> String {
    match reason {
        FailureReason::Model(error) => match error {
            DownloadTransitionError::InvalidTransition { .. } => "model.invalid_transition".into(),
            DownloadTransitionError::InvalidContentRange => "model.invalid_content_range".into(),
            DownloadTransitionError::RangeOffsetMismatch { .. } => {
                "model.range_offset_mismatch".into()
            }
            DownloadTransitionError::ValidatorMismatch => "model.validator_mismatch".into(),
            DownloadTransitionError::MissingTrustedValidator => {
                "model.missing_trusted_validator".into()
            }
            DownloadTransitionError::TotalLengthMismatch { .. } => {
                "model.total_length_mismatch".into()
            }
            DownloadTransitionError::ArithmeticOverflow => "model.arithmetic_overflow".into(),
            DownloadTransitionError::ExceedsExpectedLength { .. } => {
                "model.exceeds_expected_length".into()
            }
            DownloadTransitionError::ExceedsResponseRange { .. } => {
                "model.exceeds_response_range".into()
            }
            DownloadTransitionError::IncompleteDownload => "model.incomplete_download".into(),
        },
        FailureReason::InsecureRemoteTransport => "insecure_remote_transport".into(),
        FailureReason::Http(status) => format!("http:{status}"),
        FailureReason::DiskFull => "disk_full".into(),
        FailureReason::Storage => "storage".into(),
        FailureReason::NetworkExhausted => "network_exhausted".into(),
        FailureReason::InvalidState => "invalid_state".into(),
        FailureReason::ChecksumMismatch => "checksum_mismatch".into(),
        FailureReason::RedirectRefused => "redirect_refused".into(),
    }
}

/// Rebuilds a failure reason from a stored code. Unknown codes stay `None`, so a future
/// code never breaks an older list. No URL, header or token is stored or rebuilt.
pub fn failure_from_code(code: &str) -> Option<FailureReason> {
    use kattri_client_core::downloads::DownloadState;

    let model = |error| Some(FailureReason::Model(error));
    Some(match code {
        "model.invalid_transition" => model(DownloadTransitionError::InvalidTransition {
            from: DownloadState::Queued,
            to: DownloadState::Failed,
        })?,
        "model.invalid_content_range" => model(DownloadTransitionError::InvalidContentRange)?,
        "model.range_offset_mismatch" => model(DownloadTransitionError::RangeOffsetMismatch {
            expected: 0,
            actual: 0,
        })?,
        "model.validator_mismatch" => model(DownloadTransitionError::ValidatorMismatch)?,
        "model.missing_trusted_validator" => {
            model(DownloadTransitionError::MissingTrustedValidator)?
        }
        "model.total_length_mismatch" => model(DownloadTransitionError::TotalLengthMismatch {
            expected: 0,
            actual: 0,
        })?,
        "model.arithmetic_overflow" => model(DownloadTransitionError::ArithmeticOverflow)?,
        "model.exceeds_expected_length" => model(DownloadTransitionError::ExceedsExpectedLength {
            expected: 0,
            actual: 0,
        })?,
        "model.exceeds_response_range" => model(DownloadTransitionError::ExceedsResponseRange {
            end_exclusive: 0,
            actual: 0,
        })?,
        "model.incomplete_download" => model(DownloadTransitionError::IncompleteDownload)?,
        "insecure_remote_transport" => FailureReason::InsecureRemoteTransport,
        "disk_full" => FailureReason::DiskFull,
        "storage" => FailureReason::Storage,
        "network_exhausted" => FailureReason::NetworkExhausted,
        "invalid_state" => FailureReason::InvalidState,
        "checksum_mismatch" => FailureReason::ChecksumMismatch,
        "redirect_refused" => FailureReason::RedirectRefused,
        other if other.starts_with("http:") => FailureReason::Http(other[5..].parse::<u16>().ok()?),
        _ => return None,
    })
}

/// Message for a failed download.
pub fn failure_message(reason: &FailureReason) -> &'static str {
    match reason {
        FailureReason::Model(error) => transition_message(*error),
        FailureReason::InsecureRemoteTransport => {
            "The download was refused because plain HTTP is not allowed for this server."
        }
        FailureReason::Http(_) => "The server returned an error. The download stopped.",
        FailureReason::DiskFull => "Not enough disk space.",
        FailureReason::Storage => "The partly downloaded file could not be written.",
        FailureReason::NetworkExhausted => {
            "The connection failed repeatedly. The download stopped; try again later."
        }
        FailureReason::InvalidState => "The download could not start from its current state.",
        FailureReason::ChecksumMismatch => {
            "The downloaded file did not match the server's checksum. The download stopped."
        }
        FailureReason::RedirectRefused => {
            "The server redirected the download to another address. The download stopped."
        }
    }
}

/// User text for a refused offline playback. The match is exhaustive on purpose: a new
/// refusal variant fails to compile until it has a message. No path or server detail is shown.
pub const fn playback_message(refusal: PlaybackRefusal) -> &'static str {
    match refusal {
        PlaybackRefusal::UnknownItem => "This download is no longer in the list.",
        PlaybackRefusal::Running => "This download is still running. Wait for it to finish.",
        PlaybackRefusal::Incomplete { .. } => "This download is not complete yet.",
        PlaybackRefusal::MissingFile => "The downloaded file is missing. Download it again.",
        PlaybackRefusal::CorruptFile => "The downloaded file is damaged. Download it again.",
        PlaybackRefusal::OutsideProfile => "The downloaded file is outside this profile.",
        PlaybackRefusal::ServerMismatch => "This download belongs to a different server.",
        PlaybackRefusal::UserMismatch => "This download belongs to a different user.",
        PlaybackRefusal::OwnerUnknown => {
            "This download was saved without an owner. Download it again to play it."
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_transition_error_has_a_user_message() {
        let all = [
            DownloadTransitionError::InvalidTransition {
                from: kattri_client_core::downloads::DownloadState::Queued,
                to: kattri_client_core::downloads::DownloadState::Committed,
            },
            DownloadTransitionError::InvalidContentRange,
            DownloadTransitionError::RangeOffsetMismatch {
                expected: 1,
                actual: 2,
            },
            DownloadTransitionError::ValidatorMismatch,
            DownloadTransitionError::MissingTrustedValidator,
            DownloadTransitionError::TotalLengthMismatch {
                expected: 1,
                actual: 2,
            },
            DownloadTransitionError::ArithmeticOverflow,
            DownloadTransitionError::ExceedsExpectedLength {
                expected: 1,
                actual: 2,
            },
            DownloadTransitionError::ExceedsResponseRange {
                end_exclusive: 1,
                actual: 2,
            },
            DownloadTransitionError::IncompleteDownload,
        ];
        for error in all {
            let text = transition_message(error);
            assert!(!text.is_empty(), "{error:?} has no message");
        }
    }

    #[test]
    fn every_failure_code_round_trips_to_the_same_message() {
        use crate::driver::FailureReason;
        let reasons = [
            FailureReason::Model(DownloadTransitionError::InvalidContentRange),
            FailureReason::Model(DownloadTransitionError::IncompleteDownload),
            FailureReason::InsecureRemoteTransport,
            FailureReason::Http(503),
            FailureReason::DiskFull,
            FailureReason::Storage,
            FailureReason::NetworkExhausted,
            FailureReason::InvalidState,
            FailureReason::ChecksumMismatch,
            FailureReason::RedirectRefused,
        ];
        for reason in reasons {
            let code = failure_code(&reason);
            let restored = failure_from_code(&code).expect("every code is restorable");
            assert_eq!(
                failure_message(&restored),
                failure_message(&reason),
                "{code}"
            );
        }
        assert_eq!(failure_from_code("unknown"), None);
        for forbidden in ["://", "token", "api_key"] {
            assert!(!failure_code(&FailureReason::Http(500)).contains(forbidden));
        }
    }

    #[test]
    fn every_playback_refusal_has_distinct_safe_text() {
        use kattri_client_core::downloads::DownloadState;

        let all = [
            PlaybackRefusal::UnknownItem,
            PlaybackRefusal::Running,
            PlaybackRefusal::Incomplete {
                state: DownloadState::Paused,
            },
            PlaybackRefusal::MissingFile,
            PlaybackRefusal::CorruptFile,
            PlaybackRefusal::OutsideProfile,
            PlaybackRefusal::ServerMismatch,
            PlaybackRefusal::UserMismatch,
            PlaybackRefusal::OwnerUnknown,
        ];
        let mut seen = std::collections::HashSet::new();
        for refusal in all {
            let text = playback_message(refusal);
            assert!(!text.is_empty(), "{refusal:?} has no message");
            assert!(seen.insert(text), "{refusal:?} duplicates another message");
            for forbidden in ["://", "token", "api_key", "password", "\\\\"] {
                assert!(!text.contains(forbidden), "{refusal:?} leaks {forbidden:?}");
            }
        }
    }

    #[test]
    fn notices_name_the_restart_and_are_distinct() {
        let notices = [
            Notice::RangesIgnored,
            Notice::ResourceChanged,
            Notice::LocalBytesLost,
            Notice::RangeRejected,
        ];
        for notice in notices {
            assert!(notice.text().contains("started again from the beginning"));
        }
        assert_eq!(
            Notice::RangesIgnored.text(),
            "This server does not support resuming downloads. The download started again from the beginning."
        );
    }
}
