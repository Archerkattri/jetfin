//! FM-01 one-shot linked playback handoff intent.
//!
//! Distinguishes an explicit linked **Play** intent from ordinary launch or
//! detail intents. A linked Play intent is bound to the target server, account,
//! item ID, and connection generation, and can be consumed **exactly once**
//! after matching authentication and item validation succeed. Ordinary intents
//! always open details without autoplay.
//!
//! The slot is a verification gate, not a sign-in mechanism: it never starts a
//! connection. The app shell fills it only when an automatic saved sign-in was
//! actually started for the linked target, and consumes it only after that
//! sign-in reported the authenticated server, user, generation and item.

#![allow(dead_code)]

/// Whether a pending intent requests autoplay or details only.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum HandoffKind {
    /// Explicit linked-server Play action; eligible for one-shot autoplay
    /// after matching sign-in and item validation.
    LinkedPlay,
    /// Ordinary launch or detail navigation; never autoplays.
    OpenDetails,
}

/// Verified outcome of a pending handoff once auth/item checks finish.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum HandoffOutcome {
    /// Start playback of `item_id` once (consumed; cannot fire again).
    Autoplay(String),
    /// Open `item_id` details without autoplay (ordinary intent).
    OpenDetails(String),
    /// Mismatch, generation change, validation failure, or missing intent:
    /// the pending intent has been cleared.
    Cancelled,
}

/// A single pending handoff intent owned by the app shell.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct LinkedHandoffIntent {
    kind: HandoffKind,
    server_url: String,
    user: String,
    item_id: String,
    connection_generation: u64,
}

/// Slot holding at most one pending handoff intent.
#[derive(Clone, Debug, Default)]
pub(crate) struct LinkedHandoffSlot {
    pending: Option<LinkedHandoffIntent>,
}

impl LinkedHandoffSlot {
    pub(crate) fn new() -> Self {
        Self::default()
    }

    /// Store a new intent, replacing (cancelling) any previous pending intent.
    ///
    /// `server_url`, `user` and `item_id` are the identities the authenticated
    /// session must later match; `connection_generation` is the connection
    /// request that the intent is bound to.
    pub(crate) fn set(
        &mut self,
        kind: HandoffKind,
        server_url: String,
        user: String,
        item_id: String,
        connection_generation: u64,
    ) {
        self.pending = Some(LinkedHandoffIntent {
            kind,
            server_url,
            user,
            item_id,
            connection_generation,
        });
    }

    /// Cancel on logout, disconnect, server change, or explicit abort.
    pub(crate) fn cancel(&mut self) {
        self.pending = None;
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.pending.is_none()
    }

    /// The pending intent's kind, for callers that need to distinguish a
    /// linked Play from an ordinary details intent without consuming it.
    pub(crate) fn pending_kind(&self) -> Option<HandoffKind> {
        self.pending.as_ref().map(|intent| intent.kind)
    }

    /// Consume the pending intent after sign-in and item validation.
    ///
    /// Always clears the slot so an intent can fire at most once. Autoplay is
    /// returned only for a [`HandoffKind::LinkedPlay`] whose target server,
    /// account, connection generation and item all match the authenticated
    /// session and the item about to be opened. Every other outcome opens
    /// details or cancels; it never autoplays.
    pub(crate) fn consume(
        &mut self,
        authenticated_server_url: &str,
        authenticated_user: &str,
        validated_item_id: &str,
        item_valid: bool,
        current_generation: u64,
    ) -> HandoffOutcome {
        let Some(intent) = self.pending.take() else {
            return HandoffOutcome::Cancelled;
        };
        if !item_valid
            || intent.connection_generation != current_generation
            || authenticated_server_url.trim().is_empty()
            || authenticated_user.trim().is_empty()
            || validated_item_id.trim().is_empty()
            || intent.server_url.trim().is_empty()
            || intent.user.trim().is_empty()
            || intent.item_id.trim().is_empty()
            || !same_server(&intent.server_url, authenticated_server_url)
            || !same_identity(&intent.user, authenticated_user)
            || !same_identity(&intent.item_id, validated_item_id)
        {
            return HandoffOutcome::Cancelled;
        }
        match intent.kind {
            HandoffKind::LinkedPlay => HandoffOutcome::Autoplay(intent.item_id),
            HandoffKind::OpenDetails => HandoffOutcome::OpenDetails(intent.item_id),
        }
    }
}

/// Compare origins after ignoring one trailing slash. Host and path case stay
/// significant: two different Jellyfin base paths are different targets.
fn same_server(left: &str, right: &str) -> bool {
    left.trim().trim_end_matches('/') == right.trim().trim_end_matches('/')
}

/// Jellyfin account names and GUID item IDs are case-insensitive.
fn same_identity(left: &str, right: &str) -> bool {
    left.trim().eq_ignore_ascii_case(right.trim())
}

#[cfg(test)]
mod tests {
    use super::*;

    const SERVER: &str = "http://127.0.0.1:8096";
    const USER: &str = "user-a";
    const ITEM: &str = "0123456789abcdef0123456789abcdef";

    fn linked_play(slot: &mut LinkedHandoffSlot, generation: u64) {
        slot.set(
            HandoffKind::LinkedPlay,
            SERVER.to_owned(),
            USER.to_owned(),
            ITEM.to_owned(),
            generation,
        );
    }

    #[test]
    fn linked_play_consumes_exactly_once_on_matching_auth_and_item() {
        let mut slot = LinkedHandoffSlot::new();
        linked_play(&mut slot, 7);
        assert_eq!(
            slot.consume(SERVER, USER, ITEM, true, 7),
            HandoffOutcome::Autoplay(ITEM.to_owned())
        );
        // Second attempt must never replay.
        assert_eq!(
            slot.consume(SERVER, USER, ITEM, true, 7),
            HandoffOutcome::Cancelled
        );
        assert!(slot.is_empty());
    }

    #[test]
    fn ordinary_intent_opens_details_without_autoplay() {
        let mut slot = LinkedHandoffSlot::new();
        slot.set(
            HandoffKind::OpenDetails,
            SERVER.to_owned(),
            USER.to_owned(),
            ITEM.to_owned(),
            3,
        );
        assert_eq!(
            slot.consume(SERVER, USER, ITEM, true, 3),
            HandoffOutcome::OpenDetails(ITEM.to_owned())
        );
        assert!(slot.is_empty());
    }

    #[test]
    fn mismatch_invalid_item_and_logout_all_cancel() {
        let cases = [
            ("http://other:8096", USER, ITEM, true, 5),
            (SERVER, "user-b", ITEM, true, 5),
            (SERVER, USER, "0123456789abcdef0123456789abcdee", true, 5),
            (SERVER, USER, ITEM, false, 5),
            (SERVER, USER, ITEM, true, 6),
            ("", USER, ITEM, true, 5),
            (SERVER, "", ITEM, true, 5),
            (SERVER, USER, "", true, 5),
        ];
        for (server, user, item, valid, generation) in cases {
            let mut slot = LinkedHandoffSlot::new();
            linked_play(&mut slot, 5);
            assert_eq!(
                slot.consume(server, user, item, valid, generation),
                HandoffOutcome::Cancelled
            );
            assert!(slot.is_empty());
        }

        let mut slot = LinkedHandoffSlot::new();
        linked_play(&mut slot, 5);
        slot.cancel();
        assert!(slot.is_empty());
        assert_eq!(
            slot.consume(SERVER, USER, ITEM, true, 5),
            HandoffOutcome::Cancelled
        );
    }

    #[test]
    fn a_replacement_intent_retires_the_previous_generation() {
        let mut slot = LinkedHandoffSlot::new();
        linked_play(&mut slot, 1);
        slot.set(
            HandoffKind::LinkedPlay,
            SERVER.to_owned(),
            "user-b".to_owned(),
            ITEM.to_owned(),
            2,
        );
        assert_eq!(
            slot.consume(SERVER, USER, ITEM, true, 1),
            HandoffOutcome::Cancelled,
            "the replaced intent cannot fire"
        );
        assert!(slot.is_empty());

        linked_play(&mut slot, 2);
        assert_eq!(
            slot.consume(SERVER, USER, ITEM, true, 2),
            HandoffOutcome::Autoplay(ITEM.to_owned())
        );
    }

    #[test]
    fn identity_matching_ignores_case_and_one_trailing_slash() {
        let mut slot = LinkedHandoffSlot::new();
        slot.set(
            HandoffKind::LinkedPlay,
            format!("{SERVER}/"),
            "User-A".to_owned(),
            ITEM.to_ascii_uppercase(),
            9,
        );
        assert_eq!(
            slot.consume(SERVER, USER, ITEM, true, 9),
            HandoffOutcome::Autoplay(ITEM.to_ascii_uppercase())
        );

        // A different port or base path is a different server, not a match.
        for other in ["http://127.0.0.1:8097", "http://127.0.0.1:8096/jellyfin"] {
            let mut slot = LinkedHandoffSlot::new();
            linked_play(&mut slot, 9);
            assert_eq!(
                slot.consume(other, USER, ITEM, true, 9),
                HandoffOutcome::Cancelled
            );
        }
    }

    #[test]
    fn pending_kind_reports_without_consuming() {
        let mut slot = LinkedHandoffSlot::new();
        assert_eq!(slot.pending_kind(), None);
        linked_play(&mut slot, 4);
        assert_eq!(slot.pending_kind(), Some(HandoffKind::LinkedPlay));
        assert!(!slot.is_empty(), "peeking must not consume");
        assert_eq!(
            slot.consume(SERVER, USER, ITEM, true, 4),
            HandoffOutcome::Autoplay(ITEM.to_owned())
        );
        assert_eq!(slot.pending_kind(), None);
    }
}
