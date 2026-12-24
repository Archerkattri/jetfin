//! Only the most recent accepted launch may transfer its relay to the player.
#[derive(Default)]
pub(crate) enum StreamLaunch<T> {
    #[default]
    Idle,
    Waiting(u64),
    Ready(T),
}

impl<T> StreamLaunch<T> {
    pub(crate) fn resolve(&mut self, generation: u64, playback: Option<T>) -> bool {
        if !matches!(self, Self::Waiting(id) if *id == generation) {
            return false;
        }
        *self = playback.map_or(Self::Idle, Self::Ready);
        true
    }

    pub(crate) fn take(&mut self) -> Option<T> {
        if matches!(self, Self::Ready(_))
            && let Self::Ready(value) = std::mem::take(self)
        {
            return Some(value);
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_short_trace_delivers_only_the_latest_success_once() {
        // Request, complete current, complete old, fail current, poll, disconnect.
        for mut trace in 0..6_u32.pow(7) {
            let mut launch = StreamLaunch::Idle;
            let (mut id, mut waiting, mut ready) = (1, false, None);
            for _ in 0..7 {
                match trace % 6 {
                    0 => {
                        id += 1;
                        waiting = true;
                        ready = None;
                        launch = StreamLaunch::Waiting(id);
                    }
                    1 | 3 => {
                        let payload = (trace % 6 == 1).then_some(id);
                        assert_eq!(launch.resolve(id, payload), waiting);
                        if waiting {
                            ready = payload;
                            waiting = false;
                        }
                    }
                    2 => assert!(!launch.resolve(id - 1, Some(id - 1))),
                    4 => assert_eq!(launch.take(), ready.take()),
                    _ => {
                        launch = StreamLaunch::Idle;
                        waiting = false;
                        ready = None;
                    }
                }
                trace /= 6;
            }
            assert_eq!(launch.take(), ready);
            assert_eq!(launch.take(), None);
        }
    }
}
