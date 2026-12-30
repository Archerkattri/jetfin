//! A saved queue is waiting until a worker owns its refresh request.
//! Only that request can deliver the snapshot, once. A local queue edit or
//! session reset retires the snapshot together with its request.

use crate::queue_store::StoredQueue;

/// The pending snapshot has exactly the same fields as the saved file.
pub use crate::queue_store::StoredQueue as PendingRestore;

/// Where the restore lifecycle is.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum RestoreState {
    /// No saved queue, or the last restore finished.
    #[default]
    Idle,
    /// A saved queue is loaded and its item records have not been requested yet.
    WaitingForRequest,
    /// The item-record request is in flight under this id.
    Loading { request_id: u64 },
}

#[derive(Clone)]
struct Pending {
    stored: StoredQueue,
    request_id: Option<u64>,
}

/// A request ID can exist only while its queue is present.
#[derive(Clone, Default)]
pub struct MusicQueueRestoreMachine {
    pending: Option<Pending>,
}

impl MusicQueueRestoreMachine {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn loaded(&mut self, stored: Option<StoredQueue>) {
        self.pending = stored.map(|stored| Pending {
            stored,
            request_id: None,
        });
    }

    pub fn state(&self) -> RestoreState {
        match &self.pending {
            None => RestoreState::Idle,
            Some(Pending {
                request_id: Some(request_id),
                ..
            }) => RestoreState::Loading {
                request_id: *request_id,
            },
            Some(_) => RestoreState::WaitingForRequest,
        }
    }

    pub fn has_pending(&self) -> bool {
        self.pending.is_some()
    }

    pub fn is_loading(&self) -> bool {
        matches!(self.state(), RestoreState::Loading { .. })
    }

    pub fn item_ids_to_restore(&self) -> Option<Vec<String>> {
        let pending = self.pending.as_ref().filter(|p| p.request_id.is_none())?;
        Some(
            pending
                .stored
                .queue
                .items()
                .iter()
                .map(|item| item.id.clone())
                .collect(),
        )
    }

    pub fn request_issued(&mut self, request_id: u64) {
        if let Some(pending) = &mut self.pending {
            pending.request_id.get_or_insert(request_id);
        }
    }

    /// A failed submission keeps the queue available for another attempt.
    pub fn request_failed(&mut self) {
        if let Some(pending) = &mut self.pending {
            pending.request_id = None;
        }
    }

    pub fn restored(&mut self, request_id: u64) -> Option<PendingRestore> {
        if self.state() != (RestoreState::Loading { request_id }) {
            return None;
        }
        self.pending.take().map(|pending| pending.stored)
    }

    pub fn restore_failed(&mut self, request_id: u64) -> bool {
        if self.state() != (RestoreState::Loading { request_id }) {
            return false;
        }
        self.request_failed();
        true
    }

    pub fn reset(&mut self) {
        self.pending = None;
    }
}

#[cfg(test)]
mod tests {
    use super::{MusicQueueRestoreMachine, RestoreState};
    use crate::queue::Queue;
    use crate::queue_store::StoredQueue;
    use jellyfin_api::session_reporting::QueueItem;

    fn stored() -> StoredQueue {
        let mut queue = Queue::with_seed(3);
        for id in ["track-1", "track-2"] {
            queue.add(QueueItem::new(id)).expect("append fixture");
        }
        queue.select(1).expect("select fixture");
        StoredQueue {
            queue,
            position_ms: 12_345,
        }
    }

    #[test]
    fn every_restore_transition_matches_the_three_state_model() {
        use RestoreState::{Idle, Loading, WaitingForRequest};

        // Two distinct request IDs represent equal and stale deliveries.
        for start in [
            Idle,
            WaitingForRequest,
            Loading { request_id: 1 },
            Loading { request_id: 2 },
        ] {
            for id in [1, 2] {
                for event in 0..6 {
                    let mut machine = MusicQueueRestoreMachine::new();
                    machine.loaded((start != Idle).then(stored));
                    if let Loading { request_id } = start {
                        machine.request_issued(request_id);
                    }
                    let matches = start == Loading { request_id: id };
                    let expected = match event {
                        0 => {
                            machine.reset();
                            Idle
                        }
                        1 => {
                            machine.loaded(Some(stored()));
                            WaitingForRequest
                        }
                        2 => {
                            machine.request_issued(id);
                            if start == WaitingForRequest {
                                Loading { request_id: id }
                            } else {
                                start
                            }
                        }
                        3 => {
                            machine.request_failed();
                            if start == Idle {
                                Idle
                            } else {
                                WaitingForRequest
                            }
                        }
                        4 => {
                            assert_eq!(machine.restored(id).is_some(), matches);
                            if matches { Idle } else { start }
                        }
                        _ => {
                            assert_eq!(machine.restore_failed(id), matches);
                            if matches { WaitingForRequest } else { start }
                        }
                    };
                    assert_eq!(machine.state(), expected);
                    assert_eq!(machine.has_pending(), expected != Idle);
                    assert_eq!(
                        machine.item_ids_to_restore().is_some(),
                        expected == WaitingForRequest
                    );
                }
            }
        }
    }

    #[test]
    fn loading_a_saved_queue_waits_for_a_request() {
        let mut machine = MusicQueueRestoreMachine::new();
        assert_eq!(machine.state(), RestoreState::Idle);

        machine.loaded(Some(stored()));
        assert_eq!(machine.state(), RestoreState::WaitingForRequest);
        assert!(machine.has_pending());
        assert!(!machine.is_loading());
        assert_eq!(
            machine.item_ids_to_restore(),
            Some(vec!["track-1".to_owned(), "track-2".to_owned()])
        );
    }

    #[test]
    fn the_request_is_issued_once() {
        let mut machine = MusicQueueRestoreMachine::new();
        machine.loaded(Some(stored()));
        machine.request_issued(7);
        assert!(machine.is_loading());
        assert_eq!(
            machine.item_ids_to_restore(),
            None,
            "a second call must not issue the request again"
        );
    }

    #[test]
    fn a_current_result_returns_the_pending_queue_and_finishes() {
        let mut machine = MusicQueueRestoreMachine::new();
        machine.loaded(Some(stored()));
        machine.request_issued(7);

        let pending = machine.restored(7).expect("current result");
        assert_eq!(pending.position_ms, 12_345);
        assert_eq!(pending.queue.items().len(), 2);
        assert_eq!(machine.state(), RestoreState::Idle);
        assert!(
            !machine.has_pending(),
            "the result consumes the pending queue"
        );
        assert!(
            machine.restored(7).is_none(),
            "a second delivery is refused"
        );
    }

    #[test]
    fn a_stale_result_is_refused() {
        let mut machine = MusicQueueRestoreMachine::new();
        machine.loaded(Some(stored()));
        machine.request_issued(7);
        assert!(machine.restored(6).is_none());
        assert!(
            machine.is_loading(),
            "the current request is still in flight"
        );
        assert!(machine.has_pending());
    }

    #[test]
    fn a_result_after_a_reload_is_refused() {
        // Sign-out then sign-in loads a new saved queue: the old request must not apply.
        let mut machine = MusicQueueRestoreMachine::new();
        machine.loaded(Some(stored()));
        machine.request_issued(7);
        machine.loaded(Some(stored()));
        assert!(machine.restored(7).is_none());
        assert_eq!(machine.state(), RestoreState::WaitingForRequest);
    }

    #[test]
    fn a_failed_submission_keeps_the_queue_for_a_retry() {
        let mut machine = MusicQueueRestoreMachine::new();
        machine.loaded(Some(stored()));
        machine.request_issued(7);
        machine.request_failed();
        assert_eq!(machine.state(), RestoreState::WaitingForRequest);
        assert!(machine.has_pending());
        assert!(
            machine.item_ids_to_restore().is_some(),
            "a retry is possible"
        );
    }

    #[test]
    fn a_failure_result_is_only_accepted_for_the_request_in_flight() {
        let mut machine = MusicQueueRestoreMachine::new();
        machine.loaded(Some(stored()));
        machine.request_issued(7);
        assert!(!machine.restore_failed(6));
        assert!(machine.is_loading());
        assert!(machine.restore_failed(7));
        assert_eq!(machine.state(), RestoreState::WaitingForRequest);
        assert!(machine.has_pending());
    }

    #[test]
    fn reset_drops_the_lifecycle_and_refuses_late_results() {
        let mut machine = MusicQueueRestoreMachine::new();
        machine.loaded(Some(stored()));
        machine.request_issued(7);
        machine.reset();
        assert_eq!(machine.state(), RestoreState::Idle);
        assert!(!machine.has_pending());
        assert!(machine.restored(7).is_none());
    }

    #[test]
    fn no_saved_queue_is_idle_and_requests_nothing() {
        let mut machine = MusicQueueRestoreMachine::new();
        machine.loaded(Some(stored()));
        machine.loaded(None);
        assert_eq!(machine.state(), RestoreState::Idle);
        assert_eq!(machine.item_ids_to_restore(), None);
    }
}
