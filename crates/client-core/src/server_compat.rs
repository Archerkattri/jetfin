//! Jellyfin server version compatibility policy (FM-14).
//!
//! Pure: no network, filesystem, clock or UI. The caller reads the version
//! from `GET /System/Info/Public` and decides what to show.
//!
//! The shipped policy records only what repository evidence establishes: no
//! hard minimum is declared, recorded live validation exists for 12.0.0 and
//! 12.4.0, and anything outside that range is a warning, never a refusal. An
//! unparseable version is also a warning, so a future server version format
//! cannot lock a user out.

use std::cmp::Ordering;
use std::fmt;

/// Longest version string accepted. Jellyfin versions are short; the bound
/// keeps a broken or hostile server from making the parser work on a huge
/// string.
pub const MAX_VERSION_BYTES: usize = 128;

/// A parsed Jellyfin server version.
///
/// Jellyfin reports `major.minor.patch[.build]` with an optional SemVer
/// pre-release (`-beta.1`) and build metadata (`+abcdef`). One to four numeric
/// components are accepted; missing components are zero. Build metadata is
/// ignored, and a pre-release sorts below the same release, per SemVer.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct ServerVersion {
    major: u32,
    minor: u32,
    patch: u32,
    revision: u32,
    pre: Option<String>,
}

/// Stable identity of a reported version, used to match one "Continue anyway"
/// acknowledgment to the exact version it was made for.
///
/// Two spellings of the same version share a key (`12.4` and `12.4.0`,
/// `12.4.0` and `12.4.0+build`), while a pre-release differs from its release.
/// An unreadable or missing version has no key, so it can never be suppressed
/// by an acknowledgment stored for a readable version.
pub fn version_key(reported: Option<&str>) -> Option<String> {
    reported
        .and_then(|text| ServerVersion::parse(text).ok())
        .map(|version| version.to_string())
}

impl ServerVersion {
    /// A plain release version without pre-release text. Usable in constants.
    pub const fn release(major: u32, minor: u32, patch: u32) -> Self {
        Self {
            major,
            minor,
            patch,
            revision: 0,
            pre: None,
        }
    }

    /// Parses `12.0.0`, `12.4.0`, `10.8.13.0`, `12.0.0-beta.1` or
    /// `12.0.0+abcdef`. Surrounding whitespace is ignored. Errors carry no
    /// input text, so a version string can never leak through an error.
    pub fn parse(text: &str) -> Result<Self, ServerVersionError> {
        if text.len() > MAX_VERSION_BYTES {
            return Err(ServerVersionError::TooLong);
        }
        let text = text.trim();
        if text.is_empty() {
            return Err(ServerVersionError::Empty);
        }
        // Build metadata follows the pre-release, so cut it first.
        let without_build = text.split_once('+').map_or(text, |(head, _)| head);
        let (core, pre) = match without_build.split_once('-') {
            Some((core, pre)) => (core, Some(pre)),
            None => (without_build, None),
        };
        let pre = match pre {
            Some(pre) => Some(validate_pre_release(pre)?),
            None => None,
        };

        let mut numbers = [0u32; 4];
        let mut count = 0;
        for component in core.split('.') {
            if count == numbers.len() {
                return Err(ServerVersionError::TooManyComponents);
            }
            if component.is_empty() || !component.bytes().all(|byte| byte.is_ascii_digit()) {
                return Err(ServerVersionError::InvalidComponent);
            }
            numbers[count] = component
                .parse::<u32>()
                .map_err(|_| ServerVersionError::InvalidComponent)?;
            count += 1;
        }
        if count == 0 {
            return Err(ServerVersionError::Empty);
        }
        Ok(Self {
            major: numbers[0],
            minor: numbers[1],
            patch: numbers[2],
            revision: numbers[3],
            pre,
        })
    }

    pub const fn major(&self) -> u32 {
        self.major
    }

    pub const fn minor(&self) -> u32 {
        self.minor
    }

    pub const fn patch(&self) -> u32 {
        self.patch
    }

    pub const fn revision(&self) -> u32 {
        self.revision
    }

    pub fn pre_release(&self) -> Option<&str> {
        self.pre.as_deref()
    }

    fn core(&self) -> (u32, u32, u32, u32) {
        (self.major, self.minor, self.patch, self.revision)
    }
}

fn validate_pre_release(pre: &str) -> Result<String, ServerVersionError> {
    if pre.is_empty() {
        return Err(ServerVersionError::InvalidPreRelease);
    }
    for identifier in pre.split('.') {
        if identifier.is_empty()
            || !identifier
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
        {
            return Err(ServerVersionError::InvalidPreRelease);
        }
    }
    Ok(pre.to_owned())
}

impl fmt::Display for ServerVersion {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "{}.{}.{}", self.major, self.minor, self.patch)?;
        if self.revision != 0 {
            write!(formatter, ".{}", self.revision)?;
        }
        if let Some(pre) = &self.pre {
            write!(formatter, "-{pre}")?;
        }
        Ok(())
    }
}

impl PartialOrd for ServerVersion {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for ServerVersion {
    fn cmp(&self, other: &Self) -> Ordering {
        self.core().cmp(&other.core()).then_with(|| {
            match (&self.pre, &other.pre) {
                (None, None) => Ordering::Equal,
                // A release is newer than any of its pre-releases.
                (None, Some(_)) => Ordering::Greater,
                (Some(_), None) => Ordering::Less,
                (Some(left), Some(right)) => compare_pre_release(left, right),
            }
        })
    }
}

fn compare_pre_release(left: &str, right: &str) -> Ordering {
    let mut left = left.split('.');
    let mut right = right.split('.');
    loop {
        match (left.next(), right.next()) {
            (None, None) => return Ordering::Equal,
            // A shorter identifier list sorts first when it is a prefix.
            (None, Some(_)) => return Ordering::Less,
            (Some(_), None) => return Ordering::Greater,
            (Some(left), Some(right)) => {
                let order = compare_pre_identifier(left, right);
                if order != Ordering::Equal {
                    return order;
                }
            }
        }
    }
}

fn compare_pre_identifier(left: &str, right: &str) -> Ordering {
    let left_numeric = left.bytes().all(|byte| byte.is_ascii_digit());
    let right_numeric = right.bytes().all(|byte| byte.is_ascii_digit());
    match (left_numeric, right_numeric) {
        (true, true) => compare_numeric_text(left, right),
        // Numeric identifiers sort before alphanumeric ones.
        (true, false) => Ordering::Less,
        (false, true) => Ordering::Greater,
        (false, false) => left.cmp(right),
    }
}

/// Compares digit strings as numbers without parsing them, so an oversized
/// identifier from a hostile server cannot overflow.
fn compare_numeric_text(left: &str, right: &str) -> Ordering {
    let left = left.trim_start_matches('0');
    let right = right.trim_start_matches('0');
    left.len().cmp(&right.len()).then_with(|| left.cmp(right))
}

/// Why a version string could not be parsed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ServerVersionError {
    Empty,
    TooLong,
    TooManyComponents,
    InvalidComponent,
    InvalidPreRelease,
}

impl fmt::Display for ServerVersionError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        let message = match self {
            Self::Empty => "the version is empty",
            Self::TooLong => "the version is too long",
            Self::TooManyComponents => "the version has more than four numeric components",
            Self::InvalidComponent => "a version component is not a number",
            Self::InvalidPreRelease => "the pre-release text is malformed",
        };
        formatter.write_str(message)
    }
}

impl std::error::Error for ServerVersionError {}

/// A compatibility policy for Jellyfin servers.
///
/// `minimum` is a hard floor only when the project has evidence for one; the
/// shipped policy leaves it unset. `oldest_tested` and `max_tested` bound the
/// versions with recorded validation. Outside that range the client warns and
/// still connects.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ServerCompatibility {
    minimum: Option<ServerVersion>,
    oldest_tested: ServerVersion,
    max_tested: ServerVersion,
}

impl ServerCompatibility {
    /// Builds a policy. The tested range must not be inverted, and a hard
    /// minimum must not sit above it.
    pub fn new(
        minimum: Option<ServerVersion>,
        oldest_tested: ServerVersion,
        max_tested: ServerVersion,
    ) -> Result<Self, CompatibilityPolicyError> {
        if oldest_tested > max_tested {
            return Err(CompatibilityPolicyError::InvertedTestedRange);
        }
        if minimum.as_ref().is_some_and(|min| *min > max_tested) {
            return Err(CompatibilityPolicyError::MinimumAboveTestedRange);
        }
        Ok(Self {
            minimum,
            oldest_tested,
            max_tested,
        })
    }

    /// The policy established by repository evidence: no hard minimum, and
    /// recorded live validation from Jellyfin 12.0.0 through 12.4.0.
    pub fn shipped() -> Self {
        Self {
            minimum: None,
            oldest_tested: ServerVersion::release(12, 0, 0),
            max_tested: ServerVersion::release(12, 4, 0),
        }
    }

    pub fn minimum(&self) -> Option<&ServerVersion> {
        self.minimum.as_ref()
    }

    pub fn oldest_tested(&self) -> &ServerVersion {
        &self.oldest_tested
    }

    pub fn max_tested(&self) -> &ServerVersion {
        &self.max_tested
    }

    /// Versions above this are reported as newer than tested. It equals
    /// `max_tested`: no separate threshold is established by evidence.
    pub fn warn_above(&self) -> &ServerVersion {
        &self.max_tested
    }

    /// Classifies a version as reported by the server. A missing or malformed
    /// version is `Unknown`, never a refusal.
    pub fn classify(&self, reported: Option<&str>) -> CompatibilityAssessment {
        let parsed = reported.and_then(|text| ServerVersion::parse(text).ok());
        let verdict = match &parsed {
            None => CompatibilityVerdict::Unknown,
            Some(version) => {
                if self.minimum.as_ref().is_some_and(|min| version < min) {
                    CompatibilityVerdict::BelowMinimum
                } else if *version < self.oldest_tested {
                    CompatibilityVerdict::OlderThanTested
                } else if *version > self.max_tested {
                    CompatibilityVerdict::NewerThanTested
                } else {
                    CompatibilityVerdict::Tested
                }
            }
        };
        CompatibilityAssessment { verdict, parsed }
    }
}

/// What one server version means under a policy.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CompatibilityVerdict {
    /// Inside the range with recorded validation.
    Tested,
    /// Older than the oldest tested version. Warn, never block by itself.
    OlderThanTested,
    /// Newer than the newest tested version. Warn, never block.
    NewerThanTested,
    /// Below an explicitly configured hard minimum.
    BelowMinimum,
    /// Missing or unparseable. Warn, never block.
    Unknown,
}

impl CompatibilityVerdict {
    /// Whether the policy refuses the connection. Only an explicit hard
    /// minimum does; the shipped policy has none.
    pub fn blocks_connection(self) -> bool {
        matches!(self, Self::BelowMinimum)
    }

    /// Whether the client should show a warning before continuing.
    pub fn is_warning(self) -> bool {
        matches!(
            self,
            Self::OlderThanTested | Self::NewerThanTested | Self::Unknown
        )
    }

    /// Whether a "Continue anyway" action is safe to offer.
    pub fn can_continue_anyway(self) -> bool {
        self.is_warning()
    }
}

/// The verdict plus the parsed version, when one could be read.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CompatibilityAssessment {
    verdict: CompatibilityVerdict,
    parsed: Option<ServerVersion>,
}

impl CompatibilityAssessment {
    pub fn verdict(&self) -> CompatibilityVerdict {
        self.verdict
    }

    pub fn parsed(&self) -> Option<&ServerVersion> {
        self.parsed.as_ref()
    }
}

/// Why a policy was refused.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CompatibilityPolicyError {
    InvertedTestedRange,
    MinimumAboveTestedRange,
}

impl fmt::Display for CompatibilityPolicyError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        let message = match self {
            Self::InvertedTestedRange => "the oldest tested version is above the newest",
            Self::MinimumAboveTestedRange => "the minimum is above the newest tested version",
        };
        formatter.write_str(message)
    }
}

impl std::error::Error for CompatibilityPolicyError {}

#[cfg(test)]
mod tests {
    use super::*;

    fn version(text: &str) -> ServerVersion {
        ServerVersion::parse(text).expect("fixture version")
    }

    #[test]
    fn parses_the_versions_jellyfin_reports() {
        let v = version("12.0.0");
        assert_eq!(
            (v.major(), v.minor(), v.patch(), v.revision()),
            (12, 0, 0, 0)
        );
        assert_eq!(v.pre_release(), None);
        assert_eq!(version(" 10.8.13.0 ").to_string(), "10.8.13");
        assert_eq!(version("12.4").to_string(), "12.4.0");
        assert_eq!(version("12").to_string(), "12.0.0");
    }

    #[test]
    fn build_metadata_is_ignored_and_pre_release_is_kept() {
        assert_eq!(version("12.4.0+abcdef"), version("12.4.0"));
        assert_eq!(version("12.4.0-beta.1+abcdef"), version("12.4.0-beta.1"));
        assert_eq!(
            version("12.4.0-beta.1").pre_release(),
            Some("beta.1"),
            "the pre-release text is retained for display"
        );
    }

    #[test]
    fn version_keys_are_exact_but_normalize_equivalent_spellings() {
        assert_eq!(version_key(Some("12.4")), version_key(Some("12.4.0")));
        assert_eq!(
            version_key(Some("12.4.0+build.7")),
            version_key(Some("12.4.0"))
        );
        assert_eq!(version_key(Some(" 12.4.0 ")), version_key(Some("12.4.0")));
        assert_ne!(
            version_key(Some("12.4.0-beta.1")),
            version_key(Some("12.4.0")),
            "a pre-release is not its release"
        );
        assert_ne!(
            version_key(Some("12.4.0")),
            version_key(Some("12.4.1")),
            "a changed version must produce a different key"
        );
        for unknown in [None, Some(""), Some("dev"), Some("12.x.0")] {
            assert_eq!(version_key(unknown), None, "{unknown:?}");
        }
    }

    #[test]
    fn pre_releases_sort_below_their_release() {
        assert!(version("12.4.0-beta.1") < version("12.4.0"));
        assert!(version("12.4.0-beta.2") < version("12.4.0-rc.1"));
        assert!(version("12.4.0-beta.2") > version("12.4.0-beta.1"));
        assert!(version("12.4.0-alpha") < version("12.4.0-alpha.1"));
        assert_eq!(version("12.4.0-beta"), version("12.4.0-beta"));
    }

    #[test]
    fn numeric_pre_release_identifiers_compare_as_numbers_without_overflow() {
        assert!(version("12.0.0-rc.9") < version("12.0.0-rc.10"));
        let huge = "9".repeat(40);
        assert!(
            version(&format!("12.0.0-rc.{huge}")) > version("12.0.0-rc.9"),
            "an oversized numeric identifier must not be treated as text"
        );
        assert!(
            version("12.0.0-rc.2") < version("12.0.0-rc.alpha"),
            "numeric identifiers sort before alphanumeric ones"
        );
    }

    #[test]
    fn orders_by_core_components_first() {
        assert!(version("12.0.0") < version("12.0.1"));
        assert!(version("12.0.1") < version("12.1.0"));
        assert!(version("12.1.0") < version("13.0.0"));
        assert_eq!(version("12.0.0.0"), version("12.0.0"));
        assert!(version("12.0.0.1") > version("12.0.0"));
    }

    #[test]
    fn rejects_malformed_versions_without_echoing_them() {
        for bad in [
            "",
            "   ",
            "dev",
            "12.",
            ".12",
            "12.a.0",
            "1.2.3.4.5",
            "-beta",
        ] {
            let error = ServerVersion::parse(bad).expect_err(bad);
            assert!(
                !error.to_string().contains(bad) || bad.trim().is_empty(),
                "the error must not echo {bad:?}"
            );
        }
        assert_eq!(ServerVersion::parse(""), Err(ServerVersionError::Empty));
        assert_eq!(
            ServerVersion::parse("1.2.3.4.5"),
            Err(ServerVersionError::TooManyComponents)
        );
        assert_eq!(
            ServerVersion::parse("12.x.0"),
            Err(ServerVersionError::InvalidComponent)
        );
        assert_eq!(
            ServerVersion::parse("12.0.0-beta..1"),
            Err(ServerVersionError::InvalidPreRelease)
        );
        assert_eq!(
            ServerVersion::parse("12.0.0-"),
            Err(ServerVersionError::InvalidPreRelease)
        );
        assert_eq!(
            ServerVersion::parse(&"1".repeat(MAX_VERSION_BYTES + 1)),
            Err(ServerVersionError::TooLong)
        );
    }

    #[test]
    fn the_shipped_policy_matches_the_recorded_evidence() {
        let policy = ServerCompatibility::shipped();
        assert_eq!(policy.minimum(), None, "no minimum is established");
        assert_eq!(policy.oldest_tested().to_string(), "12.0.0");
        assert_eq!(policy.max_tested().to_string(), "12.4.0");
        assert_eq!(policy.warn_above(), policy.max_tested());
    }

    #[test]
    fn versions_inside_the_tested_range_are_supported() {
        let policy = ServerCompatibility::shipped();
        for text in ["12.0.0", "12.1.5", "12.4.0", "12.4", "12.0.0+abc"] {
            let assessment = policy.classify(Some(text));
            assert_eq!(assessment.verdict(), CompatibilityVerdict::Tested, "{text}");
            assert!(!assessment.verdict().is_warning(), "{text}");
            assert!(!assessment.verdict().blocks_connection(), "{text}");
        }
    }

    #[test]
    fn newer_than_tested_warns_but_never_blocks() {
        let policy = ServerCompatibility::shipped();
        for text in ["12.4.1", "12.5.0", "13.0.0", "13.0.0-beta.1"] {
            let verdict = policy.classify(Some(text)).verdict();
            assert_eq!(verdict, CompatibilityVerdict::NewerThanTested, "{text}");
            assert!(verdict.is_warning(), "{text}");
            assert!(!verdict.blocks_connection(), "{text}");
            assert!(verdict.can_continue_anyway(), "{text}");
        }
    }

    #[test]
    fn older_than_tested_warns_but_never_blocks() {
        let policy = ServerCompatibility::shipped();
        for text in ["11.9.0", "10.10.7", "10.8.13"] {
            let verdict = policy.classify(Some(text)).verdict();
            assert_eq!(verdict, CompatibilityVerdict::OlderThanTested, "{text}");
            assert!(verdict.is_warning(), "{text}");
            assert!(!verdict.blocks_connection(), "{text}");
            assert!(verdict.can_continue_anyway(), "{text}");
        }
    }

    #[test]
    fn unknown_or_missing_versions_warn_and_never_block() {
        let policy = ServerCompatibility::shipped();
        for reported in [None, Some(""), Some("dev"), Some("12.x.0"), Some("unknown")] {
            let assessment = policy.classify(reported);
            assert_eq!(
                assessment.verdict(),
                CompatibilityVerdict::Unknown,
                "{reported:?}"
            );
            assert!(assessment.verdict().is_warning(), "{reported:?}");
            assert!(!assessment.verdict().blocks_connection(), "{reported:?}");
            assert!(assessment.parsed().is_none(), "{reported:?}");
        }
    }

    #[test]
    fn a_configured_minimum_refuses_only_versions_below_it() {
        let policy = ServerCompatibility::new(
            Some(version("12.0.0")),
            version("12.0.0"),
            version("12.4.0"),
        )
        .expect("valid policy");
        let below = policy.classify(Some("11.9.0")).verdict();
        assert_eq!(below, CompatibilityVerdict::BelowMinimum);
        assert!(below.blocks_connection());
        assert!(!below.can_continue_anyway());
        assert_eq!(
            policy.classify(Some("12.0.0")).verdict(),
            CompatibilityVerdict::Tested,
            "the minimum is inclusive"
        );
        assert_eq!(
            policy.classify(Some("dev")).verdict(),
            CompatibilityVerdict::Unknown,
            "an unreadable version is still only a warning"
        );
    }

    #[test]
    fn a_minimum_inside_the_warning_range_wins_over_the_older_warning() {
        let policy = ServerCompatibility::new(
            Some(version("11.0.0")),
            version("12.0.0"),
            version("12.4.0"),
        )
        .expect("valid policy");
        assert_eq!(
            policy.classify(Some("10.9.0")).verdict(),
            CompatibilityVerdict::BelowMinimum
        );
        assert_eq!(
            policy.classify(Some("11.5.0")).verdict(),
            CompatibilityVerdict::OlderThanTested
        );
    }

    #[test]
    fn the_tested_boundaries_are_inclusive() {
        let policy = ServerCompatibility::shipped();
        assert_eq!(
            policy.classify(Some("12.0.0")).verdict(),
            CompatibilityVerdict::Tested
        );
        assert_eq!(
            policy.classify(Some("11.999.999")).verdict(),
            CompatibilityVerdict::OlderThanTested
        );
        assert_eq!(
            policy.classify(Some("12.4.0")).verdict(),
            CompatibilityVerdict::Tested
        );
        assert_eq!(
            policy.classify(Some("12.4.0.1")).verdict(),
            CompatibilityVerdict::NewerThanTested
        );
    }

    #[test]
    fn an_inverted_or_contradictory_policy_is_refused() {
        assert_eq!(
            ServerCompatibility::new(None, version("12.4.0"), version("12.0.0")),
            Err(CompatibilityPolicyError::InvertedTestedRange)
        );
        assert_eq!(
            ServerCompatibility::new(
                Some(version("13.0.0")),
                version("12.0.0"),
                version("12.4.0")
            ),
            Err(CompatibilityPolicyError::MinimumAboveTestedRange)
        );
    }
}
