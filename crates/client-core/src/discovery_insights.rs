//! Opt-in, spoiler-safe personal discovery insights and recommendation explanations.
//!
//! Pure domain logic: no network, no I/O, no cross-user aggregation. Every cache or dismissal
//! set is strictly partitioned by [`InsightScope`] (`server_id`, `user_id`, `rating_ceiling`),
//! and every candidate above the active parental rating ceiling is excluded before ranking.

use std::collections::{BTreeMap, HashMap, HashSet};

/// Upper bound on dismissed item IDs remembered per user scope.
pub const MAX_DISMISSED_ITEMS: usize = 500;

/// Maximum explainable recommendations returned per pass.
pub const MAX_RECOMMENDATIONS: usize = 24;

/// Maximum top genres reported in personal watch statistics.
pub const MAX_TOP_GENRES: usize = 8;

/// User-visible placeholder when an unwatched episode's plot synopsis is hidden.
pub const SPOILER_HIDDEN_TEXT: &str = "Plot summary hidden until watched.";

/// Account and parental boundary for personal insights. Changing any field clears dismissals
/// and prevents cross-user or child-profile leakage.
#[derive(Clone, Debug, Eq, Hash, PartialEq)]
pub struct InsightScope {
    pub server_id: String,
    pub user_id: String,
    pub rating_ceiling: Option<u32>,
}

/// Minimal item metadata needed to compute explainable recommendations and watch stats.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct InsightItem {
    pub id: String,
    pub title: String,
    pub genres: Vec<String>,
    /// Optional franchise / collection or parent series name.
    pub franchise: Option<String>,
    /// Numeric parental rating value when known (comparable against `rating_ceiling`).
    pub rating_value: Option<u32>,
    pub is_played: bool,
    pub is_episode: bool,
    pub runtime_minutes: u32,
}

/// Transparent explanation for why a recommendation appeared.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum RecommendationReason {
    ContinueFranchise { franchise: String },
    BecauseYouWatched { source_title: String, genre: String },
    TopGenre { genre: String },
}

impl RecommendationReason {
    pub fn label(&self) -> String {
        match self {
            Self::ContinueFranchise { franchise } => format!("Continue {franchise}"),
            Self::BecauseYouWatched {
                source_title,
                genre,
            } => format!("Because you watched {source_title} ({genre})"),
            Self::TopGenre { genre } => format!("Popular in your {genre} watch history"),
        }
    }
}

/// One explainable, dismissible recommendation.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Recommendation {
    pub item_id: String,
    pub title: String,
    pub reason: RecommendationReason,
}

/// Personal viewing summary scoped strictly to one user.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct PersonalWatchStats {
    pub total_watched_items: usize,
    pub total_watch_minutes: u64,
    pub top_genres: Vec<(String, usize)>,
}

/// Hide plot summaries on unwatched episodes when spoiler protection is enabled.
/// Movies and already-watched episodes keep their original overview.
pub fn spoiler_safe_overview(
    overview: Option<&str>,
    is_episode: bool,
    is_played: bool,
    hide_unwatched_episode_spoilers: bool,
) -> Option<String> {
    let trimmed = overview.map(str::trim).filter(|text| !text.is_empty())?;
    if hide_unwatched_episode_spoilers && is_episode && !is_played {
        Some(SPOILER_HIDDEN_TEXT.to_owned())
    } else {
        Some(trimmed.to_owned())
    }
}

/// Opt-in per-user recommendation and viewing-insights state.
#[derive(Clone, Debug, Default)]
pub struct DiscoveryInsights {
    enabled: bool,
    scope: Option<InsightScope>,
    dismissed: HashSet<String>,
}

impl DiscoveryInsights {
    pub fn new() -> Self {
        Self::default()
    }

    /// Insights are opt-in and default to off.
    pub const fn is_enabled(&self) -> bool {
        self.enabled
    }

    pub fn set_enabled(&mut self, enabled: bool) {
        self.enabled = enabled;
    }

    /// Bind insights to one user/server/parental ceiling. Switching any scope field clears
    /// dismissals so no state bleeds across household accounts.
    pub fn set_scope(&mut self, scope: Option<InsightScope>) {
        if self.scope != scope {
            self.dismissed.clear();
            self.scope = scope;
        }
    }

    /// Dismiss one recommended item for the active user scope.
    pub fn dismiss(&mut self, item_id: &str) -> bool {
        if self.scope.is_none() || item_id.trim().is_empty() {
            return false;
        }
        if self.dismissed.len() >= MAX_DISMISSED_ITEMS && !self.dismissed.contains(item_id) {
            return false;
        }
        self.dismissed.insert(item_id.to_owned())
    }

    pub fn is_dismissed(&self, item_id: &str) -> bool {
        self.dismissed.contains(item_id)
    }

    /// Compute personal watch statistics for the active user (empty when opted out or unscoped).
    pub fn watch_stats(&self, items: &[InsightItem]) -> PersonalWatchStats {
        let Some(scope) = self.scope.as_ref().filter(|_| self.enabled) else {
            return PersonalWatchStats::default();
        };
        let mut total_watched_items = 0usize;
        let mut total_watch_minutes = 0u64;
        let mut genre_counts: BTreeMap<String, usize> = BTreeMap::new();
        for item in items {
            if !item.is_played || !within_ceiling(item.rating_value, scope.rating_ceiling) {
                continue;
            }
            total_watched_items += 1;
            total_watch_minutes =
                total_watch_minutes.saturating_add(u64::from(item.runtime_minutes));
            for genre in &item.genres {
                let name = genre.trim();
                if !name.is_empty() {
                    *genre_counts.entry(name.to_owned()).or_insert(0) += 1;
                }
            }
        }
        let mut top_genres: Vec<(String, usize)> = genre_counts.into_iter().collect();
        top_genres.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
        top_genres.truncate(MAX_TOP_GENRES);
        PersonalWatchStats {
            total_watched_items,
            total_watch_minutes,
            top_genres,
        }
    }

    /// Rank explainable, non-dismissed, ceiling-compliant recommendations from the user's own
    /// library items. Returns empty when opted out or unscoped.
    pub fn recommend(&self, items: &[InsightItem], limit: usize) -> Vec<Recommendation> {
        let Some(scope) = self.scope.as_ref().filter(|_| self.enabled) else {
            return Vec::new();
        };
        let cap = limit.min(MAX_RECOMMENDATIONS);
        if cap == 0 {
            return Vec::new();
        }
        let mut watched_franchises: HashSet<&str> = HashSet::new();
        let mut genre_counts: HashMap<&str, usize> = HashMap::new();
        let mut genre_source: HashMap<&str, &str> = HashMap::new();
        for item in items {
            if !item.is_played || !within_ceiling(item.rating_value, scope.rating_ceiling) {
                continue;
            }
            if let Some(franchise) = item
                .franchise
                .as_deref()
                .map(str::trim)
                .filter(|f| !f.is_empty())
            {
                watched_franchises.insert(franchise);
            }
            for genre in &item.genres {
                let g = genre.trim();
                if !g.is_empty() {
                    *genre_counts.entry(g).or_insert(0) += 1;
                    genre_source.entry(g).or_insert(item.title.as_str());
                }
            }
        }

        let mut scored: Vec<(usize, usize, Recommendation)> = Vec::new();
        for (index, item) in items.iter().enumerate() {
            if item.is_played
                || self.dismissed.contains(&item.id)
                || !within_ceiling(item.rating_value, scope.rating_ceiling)
            {
                continue;
            }
            if let Some(franchise) = item
                .franchise
                .as_deref()
                .map(str::trim)
                .filter(|f| !f.is_empty() && watched_franchises.contains(*f))
            {
                scored.push((
                    10_000,
                    index,
                    Recommendation {
                        item_id: item.id.clone(),
                        title: item.title.clone(),
                        reason: RecommendationReason::ContinueFranchise {
                            franchise: franchise.to_owned(),
                        },
                    },
                ));
                continue;
            }
            let best_genre = item
                .genres
                .iter()
                .map(String::as_str)
                .map(str::trim)
                .filter_map(|g| genre_counts.get(g).map(|&count| (count, g)))
                .max_by(|a, b| a.0.cmp(&b.0).then_with(|| b.1.cmp(a.1)));
            if let Some((count, genre)) = best_genre {
                let reason = match genre_source.get(genre) {
                    Some(&source_title) => RecommendationReason::BecauseYouWatched {
                        source_title: source_title.to_owned(),
                        genre: genre.to_owned(),
                    },
                    None => RecommendationReason::TopGenre {
                        genre: genre.to_owned(),
                    },
                };
                scored.push((
                    count,
                    index,
                    Recommendation {
                        item_id: item.id.clone(),
                        title: item.title.clone(),
                        reason,
                    },
                ));
            }
        }
        scored.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
        scored
            .into_iter()
            .take(cap)
            .map(|(_, _, rec)| rec)
            .collect()
    }
}

fn within_ceiling(rating_value: Option<u32>, ceiling: Option<u32>) -> bool {
    match ceiling {
        None => true,
        Some(max_allowed) => rating_value.is_some_and(|rating| rating <= max_allowed),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scope(user: &str, ceiling: Option<u32>) -> InsightScope {
        InsightScope {
            server_id: "srv-1".to_owned(),
            user_id: user.to_owned(),
            rating_ceiling: ceiling,
        }
    }

    fn movie(
        id: &str,
        title: &str,
        genres: &[&str],
        franchise: Option<&str>,
        rating: Option<u32>,
        played: bool,
    ) -> InsightItem {
        InsightItem {
            id: id.to_owned(),
            title: title.to_owned(),
            genres: genres.iter().map(|g| (*g).to_owned()).collect(),
            franchise: franchise.map(str::to_owned),
            rating_value: rating,
            is_played: played,
            is_episode: false,
            runtime_minutes: 110,
        }
    }

    #[test]
    fn insights_are_opt_in_and_strictly_respect_parental_ceiling_and_dismissals() {
        let items = vec![
            movie(
                "1",
                "Dune: Part One",
                &["Sci-Fi"],
                Some("Dune"),
                Some(13),
                true,
            ),
            movie(
                "2",
                "Dune: Part Two",
                &["Sci-Fi"],
                Some("Dune"),
                Some(13),
                false,
            ),
            movie("3", "Alien", &["Sci-Fi", "Horror"], None, Some(18), false),
            movie("4", "Arrival", &["Sci-Fi"], None, Some(13), false),
        ];

        let mut engine = DiscoveryInsights::new();
        engine.set_scope(Some(scope("kid", Some(13))));
        // Opted out by default.
        assert!(engine.recommend(&items, 10).is_empty());

        engine.set_enabled(true);
        let recs = engine.recommend(&items, 10);
        // Franchise continuation ranks first; R-rated "Alien" (18 > 13) is strictly excluded.
        assert_eq!(recs.len(), 2);
        assert_eq!(recs[0].item_id, "2");
        assert_eq!(recs[0].reason.label(), "Continue Dune");
        assert_eq!(recs[1].item_id, "4");
        assert_eq!(
            recs[1].reason.label(),
            "Because you watched Dune: Part One (Sci-Fi)"
        );

        // Dismissing removes only that item for the current user.
        assert!(engine.dismiss("2"));
        let after_dismiss = engine.recommend(&items, 10);
        assert_eq!(after_dismiss.len(), 1);
        assert_eq!(after_dismiss[0].item_id, "4");

        // Switching accounts clears dismissals and applies the new user's scope.
        engine.set_scope(Some(scope("adult", None)));
        assert!(!engine.is_dismissed("2"));
        assert_eq!(engine.recommend(&items, 10).len(), 3);
    }

    #[test]
    fn spoiler_protection_hides_only_unwatched_episode_overviews() {
        assert_eq!(
            spoiler_safe_overview(Some("The butler did it."), true, false, true).as_deref(),
            Some(SPOILER_HIDDEN_TEXT)
        );
        assert_eq!(
            spoiler_safe_overview(Some("The butler did it."), true, true, true).as_deref(),
            Some("The butler did it.")
        );
        assert_eq!(
            spoiler_safe_overview(Some("A sci-fi epic."), false, false, true).as_deref(),
            Some("A sci-fi epic.")
        );
        assert_eq!(
            spoiler_safe_overview(Some("The butler did it."), true, false, false).as_deref(),
            Some("The butler did it.")
        );
    }

    #[test]
    fn watch_stats_aggregate_only_played_items_within_ceiling() {
        let items = vec![
            movie("1", "A", &["Sci-Fi", "Drama"], None, Some(13), true),
            movie("2", "B", &["Sci-Fi"], None, Some(18), true),
            movie("3", "C", &["Comedy"], None, Some(13), false),
        ];
        let mut engine = DiscoveryInsights::new();
        engine.set_enabled(true);
        engine.set_scope(Some(scope("kid", Some(13))));
        let stats = engine.watch_stats(&items);
        assert_eq!(stats.total_watched_items, 1);
        assert_eq!(stats.total_watch_minutes, 110);
        assert_eq!(
            stats.top_genres,
            vec![("Drama".to_owned(), 1), ("Sci-Fi".to_owned(), 1)]
        );
    }
}
