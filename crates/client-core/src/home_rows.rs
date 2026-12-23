//! Pure merging for the home shelf that combines Continue Watching and Next Up.
//!
//! The UI owns the cards; this module only needs their identity, so the merge
//! runs in unit tests without egui or a server.

use std::collections::HashSet;

/// One entry in a home row, identified by the Jellyfin item id.
///
/// Implement this on the UI card type. `str`, `&str` and [`String`] already
/// implement it for tests and small call sites.
pub trait HomeRowEntry {
    fn item_id(&self) -> &str;
}

impl HomeRowEntry for str {
    fn item_id(&self) -> &str {
        self
    }
}

impl HomeRowEntry for &str {
    fn item_id(&self) -> &str {
        self
    }
}

impl HomeRowEntry for String {
    fn item_id(&self) -> &str {
        self.as_str()
    }
}

/// Merge the Continue Watching (`resume`) and Next Up rows into one shelf.
///
/// Resume items come first and win when the same item id also appears in
/// `next_up`; duplicates inside either row are dropped too. The result keeps
/// source order and is capped at `max_items` (empty for zero).
pub fn merge_continue_and_next_up<T: HomeRowEntry + Clone>(
    resume: &[T],
    next_up: &[T],
    max_items: usize,
) -> Vec<T> {
    let mut seen = HashSet::new();
    let mut merged = Vec::with_capacity(resume.len().saturating_add(next_up.len()).min(max_items));
    for item in resume.iter().chain(next_up) {
        if merged.len() >= max_items {
            break;
        }
        if seen.insert(item.item_id().to_owned()) {
            merged.push(item.clone());
        }
    }
    merged
}

#[cfg(test)]
mod tests {
    use super::{HomeRowEntry, merge_continue_and_next_up};

    #[derive(Clone, Debug, Eq, PartialEq)]
    struct Card(&'static str);

    impl HomeRowEntry for Card {
        fn item_id(&self) -> &str {
            self.0
        }
    }

    fn cards(ids: &[&'static str]) -> Vec<Card> {
        ids.iter().map(|id| Card(id)).collect()
    }

    #[test]
    fn resume_items_come_first_and_win_duplicates() {
        let merged = merge_continue_and_next_up(&cards(&["a", "b"]), &cards(&["b", "c"]), 10);
        assert_eq!(merged, cards(&["a", "b", "c"]));
    }

    #[test]
    fn duplicates_inside_one_row_are_dropped() {
        let merged = merge_continue_and_next_up(&cards(&["a", "a"]), &cards(&["a", "b", "b"]), 10);
        assert_eq!(merged, cards(&["a", "b"]));
    }

    #[test]
    fn max_items_caps_the_output() {
        let resume = cards(&["a", "b"]);
        let next_up = cards(&["c", "d", "e"]);
        assert_eq!(
            merge_continue_and_next_up(&resume, &next_up, 3),
            cards(&["a", "b", "c"])
        );
        assert_eq!(
            merge_continue_and_next_up(&resume, &next_up, 0),
            Vec::<Card>::new()
        );
        assert_eq!(merge_continue_and_next_up(&resume, &next_up, 100).len(), 5);
    }

    #[test]
    fn empty_rows_merge_to_empty() {
        let empty: [Card; 0] = [];
        assert_eq!(
            merge_continue_and_next_up(&empty, &empty, 5),
            Vec::<Card>::new()
        );
    }

    #[test]
    fn string_entries_are_supported() {
        let resume = ["a".to_owned()];
        let next_up = ["b".to_owned(), "a".to_owned()];
        assert_eq!(
            merge_continue_and_next_up(&resume, &next_up, 10),
            vec!["a".to_owned(), "b".to_owned()]
        );
        assert_eq!(
            merge_continue_and_next_up(&["a", "b"], &["b", "c"], 10),
            vec!["a", "b", "c"]
        );
    }
}
