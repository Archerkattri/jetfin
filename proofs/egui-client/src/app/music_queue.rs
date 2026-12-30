use kattri_client_core::queue::Queue;
use std::ops::{Deref, DerefMut};
use std::sync::OnceLock;

/// Cache the current queue hash independently of whether a save succeeded.
/// Keep the queue private so every mutable borrow invalidates the cache.
#[derive(Default)]
pub(crate) struct MusicQueue {
    queue: Queue,
    fingerprint: OnceLock<u64>,
}

impl From<Queue> for MusicQueue {
    fn from(queue: Queue) -> Self {
        Self {
            queue,
            fingerprint: OnceLock::new(),
        }
    }
}

impl Deref for MusicQueue {
    type Target = Queue;

    fn deref(&self) -> &Queue {
        &self.queue
    }
}

impl DerefMut for MusicQueue {
    fn deref_mut(&mut self) -> &mut Queue {
        self.fingerprint.take();
        &mut self.queue
    }
}

impl MusicQueue {
    pub(super) fn fingerprint(&self) -> u64 {
        *self
            .fingerprint
            .get_or_init(|| self.queue.persistence_fingerprint())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use jellyfin_api::session_reporting::{QueueItem, RepeatMode};

    #[test]
    fn mutable_access_invalidates_even_when_the_queue_is_replaced_in_place() {
        let mut queue = MusicQueue::default();
        let empty = queue.fingerprint();
        queue.add(QueueItem::new("a")).unwrap();
        assert!(queue.fingerprint.get().is_none());
        assert_ne!(queue.fingerprint(), empty);
        queue.select(0).unwrap();
        assert_eq!(queue.fingerprint(), queue.persistence_fingerprint());
        queue.set_repeat(RepeatMode::All);
        assert_eq!(queue.fingerprint(), queue.persistence_fingerprint());
        queue.set_shuffle(true);
        assert_eq!(queue.fingerprint(), queue.persistence_fingerprint());
        let restored = Queue::decode(&queue.encode().unwrap()).unwrap();
        let saved = queue.fingerprint();
        *queue = Queue::new();
        assert_eq!(queue.fingerprint(), empty);
        queue = restored.into();
        assert_eq!(queue.fingerprint(), saved);
    }

    #[test]
    fn failed_attempt_waits_for_checkpoint_unless_queue_changes() {
        use kattri_client_core::music_queue_persistence::{
            CHECKPOINT_INTERVAL, MusicQueuePersistence,
        };
        use std::time::Duration;

        let mut queue = MusicQueue::default();
        queue.add(QueueItem::new("a")).unwrap();
        let mut saves = MusicQueuePersistence::new();
        // The app records attempted writes even when the settings store fails.
        saves.record(queue.encode().unwrap(), queue.fingerprint(), Duration::ZERO);
        assert!(!saves.needs_encode(queue.fingerprint(), Duration::from_secs(1)));
        assert!(saves.needs_encode(queue.fingerprint(), CHECKPOINT_INTERVAL));
        queue.add(QueueItem::new("b")).unwrap();
        assert!(saves.needs_encode(queue.fingerprint(), Duration::from_secs(1)));
    }

    #[test]
    #[ignore = "manual release benchmark"]
    fn benchmark_fingerprint_pair() {
        use std::hint::black_box;
        use std::time::Instant;

        fn median_ns(iterations: usize, mut run: impl FnMut()) -> f64 {
            let mut samples = [0.0; 11];
            for sample in &mut samples {
                let start = Instant::now();
                for _ in 0..iterations {
                    run();
                }
                *sample = start.elapsed().as_nanos() as f64 / iterations as f64;
            }
            samples.sort_by(f64::total_cmp);
            samples[5]
        }

        fn toggle_repeat(queue: &mut Queue) {
            queue.set_repeat(black_box(if queue.repeat() == RepeatMode::All {
                RepeatMode::None
            } else {
                RepeatMode::All
            }));
        }

        for n in [1, 100, 1000] {
            let mut queue = Queue::new();
            for i in 0..n {
                queue.add(QueueItem::new(format!("{i:032x}"))).unwrap();
            }
            queue.select(0).unwrap();
            queue.set_shuffle(true);
            let mut cached = MusicQueue::from(queue.clone());
            assert_eq!(cached.fingerprint(), queue.persistence_fingerprint());
            for mutate in [false, true] {
                let iterations = 500_000 / n;
                let before = median_ns(iterations, || {
                    if mutate {
                        toggle_repeat(&mut queue);
                    }
                    black_box(black_box(&queue).persistence_fingerprint());
                    black_box(black_box(&queue).persistence_fingerprint());
                });
                let after = median_ns(if mutate { iterations } else { 500_000 }, || {
                    if mutate {
                        toggle_repeat(&mut cached);
                    }
                    black_box(black_box(&cached).fingerprint());
                    black_box(black_box(&cached).fingerprint());
                });
                println!("{n} tracks, mutate={mutate}, ns/pair {before:.2} -> {after:.2}");
            }
        }
    }
}
