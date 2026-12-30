//! Bounded recent-page index for instant library browsing (stale-while-revalidate).
//!
//! Keeps a small LRU set of recently viewed catalog pages in memory so returning to a
//! library, tab, sort, or filter renders immediately on frame 0 while a fresh network read
//! runs in the background.
//!
//! Security and freshness invariants:
//! - Every entry is partitioned under a [`BrowseCacheScope`] (server ID, user ID, and
//!   parental-rating ceiling). Any change to account, server, or parental permissions
//!   immediately clears the entire cache so hidden or other-user items can never appear.
//! - Both the page count ([`MAX_CACHED_PAGES`]) and total item count
//!   ([`MAX_CACHED_ITEMS_TOTAL`]) are strictly capped so even a 50,000-item library cannot
//!   grow memory unboundedly.
//! - Entries past [`MAX_STALE_AGE`] are refused and evicted rather than served.

use std::collections::VecDeque;
use std::time::{Duration, Instant};

/// Maximum distinct library pages kept in the recent-page index.
pub const MAX_CACHED_PAGES: usize = 32;

/// Maximum total items stored across all cached pages combined.
pub const MAX_CACHED_ITEMS_TOTAL: usize = 3_200;

/// Age after which a cached page is considered stale (still usable for instant paint while
/// revalidating in the background).
pub const DEFAULT_FRESH_TTL: Duration = Duration::from_secs(120);

/// Hard upper bound after which a cached page is never served and is dropped on read.
pub const MAX_STALE_AGE: Duration = Duration::from_secs(600);

/// Partition key tying cached catalog pages to one authenticated account and permission state.
#[derive(Clone, Debug, Eq, Hash, PartialEq)]
pub struct BrowseCacheScope {
    pub server_id: String,
    pub user_id: String,
    /// Active parental-rating ceiling (or `None` when unrestricted).
    pub rating_ceiling: Option<u32>,
}

/// Identifies one catalog view slice inside the active scope.
#[derive(Clone, Debug, Eq, Hash, PartialEq)]
pub struct BrowsePageKey {
    pub page_tag: String,
    pub library_id: String,
    pub query_signature: String,
    pub start_index: usize,
}

/// Result of a cache lookup.
#[derive(Debug, PartialEq, Eq)]
pub struct BrowseCacheHit<'a, T> {
    pub items: &'a [T],
    pub total_record_count: Option<usize>,
    /// True when the entry is older than the fresh TTL and should revalidate in background.
    pub stale: bool,
}

struct Entry<T> {
    key: BrowsePageKey,
    items: Vec<T>,
    total_record_count: Option<usize>,
    cached_at: Instant,
}

/// Strictly bounded LRU cache of recent library pages.
pub struct BrowsePageCache<T> {
    scope: Option<BrowseCacheScope>,
    entries: VecDeque<Entry<T>>,
    total_items: usize,
    fresh_ttl: Duration,
}

impl<T> Default for BrowsePageCache<T> {
    fn default() -> Self {
        Self::new()
    }
}

impl<T> BrowsePageCache<T> {
    pub fn new() -> Self {
        Self {
            scope: None,
            entries: VecDeque::new(),
            total_items: 0,
            fresh_ttl: DEFAULT_FRESH_TTL,
        }
    }

    /// Update the active scope. Switching server, user, or parental ceiling clears every
    /// cached page immediately so no cross-account or restricted item can leak.
    pub fn set_scope(&mut self, scope: Option<BrowseCacheScope>) {
        if self.scope != scope {
            self.invalidate_all();
            self.scope = scope;
        }
    }

    pub fn invalidate_all(&mut self) {
        self.entries.clear();
        self.total_items = 0;
    }

    pub fn invalidate_library(&mut self, library_id: &str) {
        self.entries
            .retain(|entry| entry.key.library_id != library_id);
        self.total_items = self.entries.iter().map(|entry| entry.items.len()).sum();
    }

    pub fn page_count(&self) -> usize {
        self.entries.len()
    }

    pub fn total_items(&self) -> usize {
        self.total_items
    }

    /// Look up one page and promote it to MRU on hit. Expired entries past
    /// [`MAX_STALE_AGE`] are evicted and return `None`.
    pub fn get(&mut self, key: &BrowsePageKey, now: Instant) -> Option<BrowseCacheHit<'_, T>> {
        self.scope.as_ref()?;
        let pos = self.entries.iter().position(|entry| &entry.key == key)?;
        let age = now.saturating_duration_since(self.entries[pos].cached_at);
        if age > MAX_STALE_AGE {
            if let Some(removed) = self.entries.remove(pos) {
                self.total_items = self.total_items.saturating_sub(removed.items.len());
            }
            return None;
        }
        if let Some(entry) = self.entries.remove(pos) {
            self.entries.push_back(entry);
        }
        let back = self.entries.back()?;
        Some(BrowseCacheHit {
            items: &back.items,
            total_record_count: back.total_record_count,
            stale: age > self.fresh_ttl,
        })
    }

    /// Insert or replace a page while enforcing [`MAX_CACHED_PAGES`] and
    /// [`MAX_CACHED_ITEMS_TOTAL`]. Silently ignores pages when no scope is active or when a
    /// single page exceeds [`MAX_CACHED_ITEMS_TOTAL`].
    pub fn insert(
        &mut self,
        key: BrowsePageKey,
        items: Vec<T>,
        total_record_count: Option<usize>,
        now: Instant,
    ) {
        if self.scope.is_none() || items.len() > MAX_CACHED_ITEMS_TOTAL {
            return;
        }
        if let Some(existing) = self.entries.iter().position(|entry| entry.key == key)
            && let Some(removed) = self.entries.remove(existing)
        {
            self.total_items = self.total_items.saturating_sub(removed.items.len());
        }
        while self.entries.len() >= MAX_CACHED_PAGES
            || self.total_items.saturating_add(items.len()) > MAX_CACHED_ITEMS_TOTAL
        {
            let Some(evicted) = self.entries.pop_front() else {
                break;
            };
            self.total_items = self.total_items.saturating_sub(evicted.items.len());
        }
        self.total_items = self.total_items.saturating_add(items.len());
        self.entries.push_back(Entry {
            key,
            items,
            total_record_count,
            cached_at: now,
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scope(server: &str, user: &str, ceiling: Option<u32>) -> BrowseCacheScope {
        BrowseCacheScope {
            server_id: server.to_owned(),
            user_id: user.to_owned(),
            rating_ceiling: ceiling,
        }
    }

    fn key(lib: &str, start_index: usize) -> BrowsePageKey {
        BrowsePageKey {
            page_tag: "Movies".to_owned(),
            library_id: lib.to_owned(),
            query_signature: "sort=SortName|asc".to_owned(),
            start_index,
        }
    }

    #[test]
    fn scope_change_invalidates_all_entries_for_account_server_and_parental_changes() {
        let now = Instant::now();
        let mut cache = BrowsePageCache::new();
        cache.set_scope(Some(scope("srv-1", "alice", None)));
        cache.insert(key("movies", 0), vec![1u32, 2, 3], Some(3), now);
        assert_eq!(cache.page_count(), 1);

        // Parental ceiling enabled -> immediate flush.
        cache.set_scope(Some(scope("srv-1", "alice", Some(13))));
        assert_eq!(cache.page_count(), 0);
        assert!(cache.get(&key("movies", 0), now).is_none());

        cache.insert(key("movies", 0), vec![1u32], Some(1), now);
        // Different user -> immediate flush.
        cache.set_scope(Some(scope("srv-1", "bob", Some(13))));
        assert_eq!(cache.page_count(), 0);

        cache.insert(key("movies", 0), vec![2u32], Some(1), now);
        // Sign out -> immediate flush.
        cache.set_scope(None);
        assert_eq!(cache.page_count(), 0);
    }

    #[test]
    fn ttl_distinguishes_fresh_stale_and_expired_pages() {
        let base = Instant::now();
        let mut cache = BrowsePageCache::new();
        cache.set_scope(Some(scope("srv-1", "alice", None)));
        cache.insert(key("movies", 0), vec!["a", "b"], Some(2), base);

        let fresh = cache
            .get(&key("movies", 0), base + Duration::from_secs(30))
            .expect("fresh");
        assert!(!fresh.stale);
        assert_eq!(fresh.items, &["a", "b"]);

        let stale = cache
            .get(
                &key("movies", 0),
                base + DEFAULT_FRESH_TTL + Duration::from_secs(1),
            )
            .expect("stale-while-revalidate");
        assert!(stale.stale);

        let expired = cache.get(
            &key("movies", 0),
            base + MAX_STALE_AGE + Duration::from_secs(1),
        );
        assert!(expired.is_none());
        assert_eq!(cache.page_count(), 0);
        assert_eq!(cache.total_items(), 0);
    }

    #[test]
    fn fifty_thousand_item_library_stays_strictly_within_memory_bounds() {
        let now = Instant::now();
        let mut cache: BrowsePageCache<u32> = BrowsePageCache::new();
        cache.set_scope(Some(scope("srv-1", "alice", None)));
        // Simulate paging across a 50,000-item library in 100-item slices (500 pages).
        for page in 0..500usize {
            let start = page * 100;
            let slice: Vec<u32> = (start as u32..(start + 100) as u32).collect();
            cache.insert(key("movies", start), slice, Some(50_000), now);
            assert!(cache.page_count() <= MAX_CACHED_PAGES);
            assert!(cache.total_items() <= MAX_CACHED_ITEMS_TOTAL);
        }
        // Most recent pages hit instantly; oldest pages were evicted.
        assert!(cache.get(&key("movies", 0), now).is_none());
        let latest = cache
            .get(&key("movies", 49_900), now)
            .expect("latest page cached");
        assert_eq!(latest.items.len(), 100);
        assert_eq!(latest.total_record_count, Some(50_000));
    }
}
