//! Authoritative `DesiredPlayback -> Versioned Reconciler` state machine for playback lifecycle,
//! replacement rollback, and barriered transport reconciliation.

/// Strictly monotonic epoch identifying one playback load or replacement attempt.
#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub struct PlaybackEpoch(pub u64);

impl PlaybackEpoch {
    /// Returns the raw numeric epoch value.
    pub const fn get(self) -> u64 {
        self.0
    }

    /// Saturates at exhaustion. A saturated value cannot start a replacement.
    pub const fn next(self) -> Self {
        Self(self.0.saturating_add(1))
    }
}

/// Authoritative desired play/pause transport state.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum DesiredTransport {
    Playing,
    Paused,
}

impl DesiredTransport {
    /// Returns `true` when playback is desired to be paused.
    pub const fn is_paused(self) -> bool {
        matches!(self, Self::Paused)
    }

    /// Builds a `DesiredTransport` from an optional pause flag, defaulting to `Playing`.
    pub const fn from_paused(paused: Option<bool>) -> Self {
        if matches!(paused, Some(true)) {
            Self::Paused
        } else {
            Self::Playing
        }
    }
}

/// Authoritative desired track selection state.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct DesiredTracks {
    pub audio_track_id: Option<i64>,
    pub subtitle_track_id: Option<i64>,
    pub secondary_subtitle_id: Option<i64>,
}

/// Authoritative desired playback target owned by the domain layer.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DesiredPlayback {
    pub epoch: PlaybackEpoch,
    pub item_id: String,
    pub initial_seek_ticks: Option<i64>,
    pub transport: DesiredTransport,
    pub tracks: DesiredTracks,
}

/// Observed player phase reported by the media host.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PlayerPhase {
    Idle,
    Opening {
        epoch: PlaybackEpoch,
    },
    SeekingToResume {
        epoch: PlaybackEpoch,
    },
    Ready {
        epoch: PlaybackEpoch,
        paused: bool,
        position_ticks: i64,
    },
    Failed {
        epoch: PlaybackEpoch,
        was_opened: bool,
    },
}

/// Versioned snapshot published by the player adapter.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ObservedPlayerSnapshot {
    pub phase: PlayerPhase,
    pub track_generation: u64,
    pub cache_paused: bool,
    pub generation_ack: PlaybackEpoch,
}

/// Reconciliation action emitted by comparing [`DesiredPlayback`] with [`ObservedPlayerSnapshot`].
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ReconcileAction {
    IssueResumeSeek {
        epoch: PlaybackEpoch,
        position_ticks: i64,
    },
    ApplyTransport {
        epoch: PlaybackEpoch,
        paused: bool,
    },
}

/// Outcome of a loadfile failure before `StartFile` fires for the replacement stream.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ReplacementFailureOutcome {
    /// The replacement failed before starting; the previously active stream is still alive.
    RolledBackOldStreamAlive { active_epoch: PlaybackEpoch },
    /// No previous stream was active; playback is stopped.
    Stopped,
}

/// Unified playback session state machine covering initial load, active playback, and
/// replacement with rollback if `loadfile` fails before `StartFile`.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum PlaybackSessionState {
    Idle,
    Opening {
        epoch: PlaybackEpoch,
        item_id: String,
    },
    Playing {
        epoch: PlaybackEpoch,
        item_id: String,
    },
    Replacing {
        active_epoch: PlaybackEpoch,
        active_item_id: String,
        pending_epoch: PlaybackEpoch,
        pending_item_id: String,
    },
}

impl PlaybackSessionState {
    /// Starts a fresh playback load.
    pub fn begin_load(&mut self, epoch: PlaybackEpoch, item_id: impl Into<String>) {
        *self = Self::Opening {
            epoch,
            item_id: item_id.into(),
        };
    }

    /// Starts replacing the currently active playback with a new stream (quality or burn-in).
    /// Requires an active stream and a strictly newer epoch.
    pub fn begin_replacement(
        &mut self,
        pending_epoch: PlaybackEpoch,
        pending_item_id: impl Into<String>,
    ) -> bool {
        match self {
            Self::Playing { epoch, item_id } if pending_epoch > *epoch => {
                *self = Self::Replacing {
                    active_epoch: *epoch,
                    active_item_id: item_id.clone(),
                    pending_epoch,
                    pending_item_id: pending_item_id.into(),
                };
                true
            }
            _ => false,
        }
    }

    /// Advances the session when `FileLoaded` is observed for `loaded_epoch`.
    pub fn on_file_loaded(&mut self, loaded_epoch: PlaybackEpoch) -> bool {
        match self {
            Self::Opening { epoch, item_id } if *epoch == loaded_epoch => {
                *self = Self::Playing {
                    epoch: *epoch,
                    item_id: item_id.clone(),
                };
                true
            }
            Self::Replacing {
                pending_epoch,
                pending_item_id,
                ..
            } if *pending_epoch == loaded_epoch => {
                *self = Self::Playing {
                    epoch: *pending_epoch,
                    item_id: pending_item_id.clone(),
                };
                true
            }
            _ => false,
        }
    }

    /// Handles an asynchronous `loadfile` failure that occurred *before* `StartFile` fired for
    /// `failed_epoch`. When replacing an active stream, the old stream remains alive.
    pub fn on_loadfile_failed_before_start(
        &mut self,
        failed_epoch: PlaybackEpoch,
    ) -> Option<ReplacementFailureOutcome> {
        match self {
            Self::Replacing {
                active_epoch,
                active_item_id,
                pending_epoch,
                ..
            } if *pending_epoch == failed_epoch => {
                let restored_epoch = *active_epoch;
                *self = Self::Playing {
                    epoch: restored_epoch,
                    item_id: active_item_id.clone(),
                };
                Some(ReplacementFailureOutcome::RolledBackOldStreamAlive {
                    active_epoch: restored_epoch,
                })
            }
            Self::Opening { epoch, .. } if *epoch == failed_epoch => {
                *self = Self::Idle;
                Some(ReplacementFailureOutcome::Stopped)
            }
            _ => None,
        }
    }
}

/// Pure barriered reconciler: never emits `ApplyTransport` while the player is still
/// `Opening` or `SeekingToResume`, and ignores snapshots from stale epochs.
pub fn reconcile_transport(
    desired: &DesiredPlayback,
    observed: &ObservedPlayerSnapshot,
) -> Option<ReconcileAction> {
    if observed.generation_ack != desired.epoch {
        return None;
    }
    match observed.phase {
        PlayerPhase::Ready {
            epoch,
            paused,
            position_ticks: _,
        } if epoch == desired.epoch && paused != desired.transport.is_paused() => {
            Some(ReconcileAction::ApplyTransport {
                epoch,
                paused: desired.transport.is_paused(),
            })
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn replacement_requires_a_fresh_epoch_and_ignores_old_completions() {
        let epochs = [0, 1, 99, u64::MAX - 1, u64::MAX].map(PlaybackEpoch);
        for active in epochs {
            for next in epochs {
                let mut session = PlaybackSessionState::Idle;
                session.begin_load(active, "A");
                assert!(session.on_file_loaded(active));
                let original = session.clone();
                assert_eq!(session.begin_replacement(next, "B"), next > active);
                if next > active {
                    let pending = session.clone();
                    assert!(!session.on_file_loaded(active));
                    assert!(session.on_loadfile_failed_before_start(active).is_none());
                    assert_eq!(session, pending);
                    assert!(session.on_loadfile_failed_before_start(next).is_some());
                }
                assert_eq!(session, original);
            }
        }
    }

    #[test]
    fn loadfile_failure_before_start_preserves_old_stream_and_rolls_back() {
        let mut session = PlaybackSessionState::Idle;
        session.begin_load(PlaybackEpoch(1), "movie-1");
        assert!(session.on_file_loaded(PlaybackEpoch(1)));
        assert!(session.begin_replacement(PlaybackEpoch(2), "movie-1"));

        let outcome = session.on_loadfile_failed_before_start(PlaybackEpoch(2));
        assert_eq!(
            outcome,
            Some(ReplacementFailureOutcome::RolledBackOldStreamAlive {
                active_epoch: PlaybackEpoch(1),
            })
        );
        assert_eq!(
            session,
            PlaybackSessionState::Playing {
                epoch: PlaybackEpoch(1),
                item_id: "movie-1".to_owned(),
            }
        );
    }

    #[test]
    fn barrier_prevents_unpause_before_file_loaded_and_resume_seek() {
        let desired = DesiredPlayback {
            epoch: PlaybackEpoch(5),
            item_id: "movie-1".to_owned(),
            initial_seek_ticks: Some(120_000_000),
            transport: DesiredTransport::Playing,
            tracks: DesiredTracks::default(),
        };

        // Stale epoch snapshot is ignored.
        let stale = ObservedPlayerSnapshot {
            phase: PlayerPhase::Ready {
                epoch: PlaybackEpoch(4),
                paused: true,
                position_ticks: 0,
            },
            track_generation: 1,
            cache_paused: false,
            generation_ack: PlaybackEpoch(4),
        };
        assert_eq!(reconcile_transport(&desired, &stale), None);

        // Opening and SeekingToResume must NOT emit ApplyTransport(paused=false).
        for phase in [
            PlayerPhase::Opening {
                epoch: PlaybackEpoch(5),
            },
            PlayerPhase::SeekingToResume {
                epoch: PlaybackEpoch(5),
            },
        ] {
            let snap = ObservedPlayerSnapshot {
                phase,
                track_generation: 1,
                cache_paused: false,
                generation_ack: PlaybackEpoch(5),
            };
            assert_eq!(reconcile_transport(&desired, &snap), None);
        }

        // Only Ready emits ApplyTransport(paused=false).
        let ready = ObservedPlayerSnapshot {
            phase: PlayerPhase::Ready {
                epoch: PlaybackEpoch(5),
                paused: true,
                position_ticks: 120_000_000,
            },
            track_generation: 1,
            cache_paused: false,
            generation_ack: PlaybackEpoch(5),
        };
        assert_eq!(
            reconcile_transport(&desired, &ready),
            Some(ReconcileAction::ApplyTransport {
                epoch: PlaybackEpoch(5),
                paused: false,
            })
        );
    }
}
