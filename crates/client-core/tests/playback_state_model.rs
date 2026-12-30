//! Exhaust the reachable playback states for a finite alphabet, including
//! late callbacks from playing the very same item on a previous generation.
use kattri_client_core::{PlaybackEvent as Event, PlaybackFailure, PlaybackMachine, PlaybackPhase};
use std::time::Duration;

#[test]
fn replacing_an_item_is_a_barrier_for_every_reachable_phase_and_callback() {
    let t = Duration::from_secs;
    let events = [
        Event::Resolved {
            position: t(3),
            duration: Some(t(90)),
        },
        Event::Resolved {
            position: t(0),
            duration: None,
        },
        Event::Playing,
        Event::Paused,
        Event::Buffering,
        Event::SeekStarted { target: t(30) },
        Event::SeekCompleted { actual: t(31) },
        Event::StreamSwitchStarted,
        Event::StreamSwitchCompleted,
        Event::Ended,
        Event::Stopped,
        Event::Failed(PlaybackFailure::AuthenticationRequired),
        Event::Failed(PlaybackFailure::Network),
        Event::Failed(PlaybackFailure::UnsupportedMedia),
        Event::Failed(PlaybackFailure::VideoOutput),
        Event::Failed(PlaybackFailure::AudioOutput),
    ];
    let mut initial = PlaybackMachine::default();
    let old = initial.begin_load("same-item").unwrap();
    let current = initial.begin_load("same-item").unwrap();
    let mut reached = vec![initial];
    let mut cursor = 0;
    while cursor < reached.len() {
        let state = reached[cursor].clone();
        cursor += 1;
        let snapshot = state.current().unwrap();
        let terminal = matches!(
            snapshot.phase,
            PlaybackPhase::Ended | PlaybackPhase::Stopped | PlaybackPhase::Failed
        );
        assert_eq!(
            snapshot.failure.is_some(),
            snapshot.phase == PlaybackPhase::Failed
        );
        assert_eq!(snapshot.generation, current);
        assert_eq!(state.position_ticks(old), None);
        for event in &events {
            let mut next = state.clone();
            assert!(!next.apply(old, event.clone()));
            assert_eq!(next, state, "late {event:?}");
            let accepted = next.apply(current, event.clone());
            assert!(!terminal || !accepted, "terminal state accepted {event:?}");
            if !accepted {
                assert_eq!(next, state, "rejected {event:?}");
            } else if !reached.contains(&next) {
                reached.push(next);
            }
        }
        for position in [t(0), t(3), t(30), t(31), Duration::MAX] {
            let mut next = state.clone();
            assert!(!next.update_position(old, position));
            assert_eq!(next, state);
            assert_eq!(next.update_position(current, position), !terminal);
            if terminal {
                assert_eq!(next, state);
            } else if !reached.contains(&next) {
                reached.push(next);
            }
        }
        let mut replacement = state;
        let fresh = replacement.begin_load("same-item").unwrap();
        assert!(fresh.get() > current.get());
        let loading = replacement.current().unwrap();
        assert_eq!(loading.phase, PlaybackPhase::Resolving);
        assert_eq!(loading.position, Duration::ZERO);
        assert!(loading.duration.is_none() && loading.failure.is_none());
    }
    for phase in [
        PlaybackPhase::Resolving,
        PlaybackPhase::Loading,
        PlaybackPhase::Buffering,
        PlaybackPhase::Playing,
        PlaybackPhase::Paused,
        PlaybackPhase::Seeking,
        PlaybackPhase::SwitchingStream,
        PlaybackPhase::Ended,
        PlaybackPhase::Stopped,
        PlaybackPhase::Failed,
    ] {
        assert!(
            reached.iter().any(|s| s.current().unwrap().phase == phase),
            "unreached {phase:?}"
        );
    }
    println!(
        "{} distinct machine states, {} events, 5 position updates per generation",
        reached.len(),
        events.len()
    );
}
