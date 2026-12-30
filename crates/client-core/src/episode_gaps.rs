//! Pure season episode-gap detection for Series detail pages.
//!
//! Operates solely on the episode numbers the user's server already returned for the
//! currently opened season. Never performs external lookups, automatic requests, or
//! cross-library reads.

use std::collections::BTreeSet;

/// Upper bound on scanned episode numbers so malformed server metadata cannot cause
/// unbounded iteration or allocation.
pub const MAX_EPISODE_NUMBER_SCAN: u32 = 2_000;

/// Compact summary of missing episode numbers inside a season.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SeasonGapSummary {
    /// Inclusive `(start, end)` ranges of missing episode numbers, sorted ascending.
    pub missing_ranges: Vec<(u32, u32)>,
    /// Total count of missing episodes across all ranges.
    pub total_missing: usize,
}

impl SeasonGapSummary {
    /// Format missing ranges concisely, e.g. `E04, E07-E08`.
    pub fn ranges_text(&self) -> String {
        let mut parts = Vec::new();
        for &(start, end) in self.missing_ranges.iter().take(6) {
            if start == end {
                parts.push(format!("E{start:02}"));
            } else {
                parts.push(format!("E{start:02}-E{end:02}"));
            }
        }
        if self.missing_ranges.len() > 6 {
            parts.push("…".to_owned());
        }
        parts.join(", ")
    }

    /// Human-readable one-line summary for a season banner.
    pub fn label(&self, season_name: Option<&str>) -> String {
        let noun = if self.total_missing == 1 {
            "missing episode"
        } else {
            "missing episodes"
        };
        match season_name.map(str::trim).filter(|name| !name.is_empty()) {
            Some(name) => format!(
                "{} {noun} in {name}: {}",
                self.total_missing,
                self.ranges_text()
            ),
            None => format!("{} {noun}: {}", self.total_missing, self.ranges_text()),
        }
    }
}

/// Detect missing episode numbers in `1..=upper` for one season.
///
/// Episode `0` (specials) and numbers above [`MAX_EPISODE_NUMBER_SCAN`] are ignored.
/// Returns `None` when the season has no episodes or has no gaps.
pub fn detect_season_episode_gaps(
    present_numbers: &[u32],
    expected_total: Option<u32>,
) -> Option<SeasonGapSummary> {
    let mut present = BTreeSet::new();
    for &num in present_numbers {
        if (1..=MAX_EPISODE_NUMBER_SCAN).contains(&num) {
            present.insert(num);
        }
    }
    let highest_present = *present.iter().next_back()?;
    let upper = expected_total
        .map(|total| total.min(MAX_EPISODE_NUMBER_SCAN))
        .unwrap_or(highest_present)
        .max(highest_present);

    let mut missing_ranges = Vec::new();
    let mut total_missing = 0usize;
    let mut run_start: Option<u32> = None;
    for ep in 1..=upper {
        if !present.contains(&ep) {
            total_missing += 1;
            if run_start.is_none() {
                run_start = Some(ep);
            }
        } else if let Some(start) = run_start.take() {
            missing_ranges.push((start, ep - 1));
        }
    }
    if let Some(start) = run_start {
        missing_ranges.push((start, upper));
    }

    if total_missing == 0 {
        None
    } else {
        Some(SeasonGapSummary {
            missing_ranges,
            total_missing,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn contiguous_season_has_no_gaps() {
        assert_eq!(detect_season_episode_gaps(&[1, 2, 3, 4], None), None);
        assert_eq!(detect_season_episode_gaps(&[], None), None);
        assert_eq!(detect_season_episode_gaps(&[0], None), None);
    }

    #[test]
    fn internal_and_trailing_gaps_collapse_into_compact_ranges() {
        let gap = detect_season_episode_gaps(&[1, 2, 3, 5, 6, 9], Some(10)).expect("gaps");
        assert_eq!(gap.missing_ranges, vec![(4, 4), (7, 8), (10, 10)]);
        assert_eq!(gap.total_missing, 4);
        assert_eq!(gap.ranges_text(), "E04, E07-E08, E10");
        assert_eq!(
            gap.label(Some("Season 2")),
            "4 missing episodes in Season 2: E04, E07-E08, E10"
        );
    }

    #[test]
    fn huge_episode_numbers_are_bounded_safely() {
        let gap = detect_season_episode_gaps(&[1, u32::MAX, 3], Some(u32::MAX)).expect("gap");
        assert_eq!(
            gap.missing_ranges,
            vec![(2, 2), (4, MAX_EPISODE_NUMBER_SCAN)]
        );
    }
}
