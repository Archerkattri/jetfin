//! Bridge the time between leaving the player and Jellyfin returning the new
//! position. Very short plays can stay below the server's resume threshold.

use super::{KattriApp, LocalPlayback, MediaItem};
use jellyfin_api::BaseItemDto;
use std::collections::VecDeque;

const MAX_RECENT_STOPS: usize = 64;

struct Stop {
    item_id: String,
    ticks: i64,
    previous: Option<i64>,
}

struct DownloadStop {
    item_id: String,
    server_id: String,
    user_id: String,
    ticks: i64,
}

impl DownloadStop {
    fn matches(&self, item: &str, server: &str, user: &str) -> bool {
        self.item_id == item && self.server_id == server && self.user_id == user
    }
}

#[derive(Default)]
pub(super) struct RecentStops {
    videos: VecDeque<Stop>,
    downloads: VecDeque<DownloadStop>,
    pub(super) restart_download_request: Option<u64>,
}

impl RecentStops {
    pub(super) fn forget(&mut self, id: &str) {
        self.videos.retain(|stop| stop.item_id != id);
    }

    fn remember(&mut self, mut stop: Stop) {
        if let Some(old) = self.videos.iter().find(|old| old.item_id == stop.item_id) {
            stop.previous = old.previous;
        }
        self.forget(&stop.item_id);
        if self.videos.len() == MAX_RECENT_STOPS {
            self.videos.pop_front();
        }
        self.videos.push_back(stop);
    }

    pub(super) fn ticks(&self, id: &str) -> Option<i64> {
        self.videos
            .iter()
            .rev()
            .find(|s| s.item_id == id)
            .map(|s| s.ticks)
    }

    pub(super) fn apply(&self, item: &mut BaseItemDto) {
        if let Some(ticks) = self.ticks(&item.id) {
            let data = item.user_data.get_or_insert_default();
            data.playback_position_ticks = Some(ticks);
            // Otherwise a stale percentage takes precedence over the new position.
            data.played_percentage = None;
        }
    }

    pub(super) fn apply_card(&self, item: &mut MediaItem) {
        if let Some(ticks) = self.ticks(&item.id) {
            item.playback_position_ticks = Some(ticks);
        }
    }

    /// Accept a fresh detail position (including progress from another device).
    /// A stale pre-play value or zero after a short watch must not undo Back.
    pub(super) fn reconcile(&mut self, item: &mut BaseItemDto) {
        let Some(stop) = self.videos.iter().find(|stop| stop.item_id == item.id) else {
            return;
        };
        let data = item.user_data.as_ref();
        let position = data.and_then(|d| d.playback_position_ticks);
        if data.is_some_and(|d| d.played == Some(true))
            || (position.is_some_and(|p| p > 0) && position != stop.previous)
        {
            self.forget(&item.id);
        } else {
            self.apply(item);
        }
    }

    pub(super) fn end_download(
        &mut self,
        local: &LocalPlayback,
        ticks: Option<i64>,
        finished: bool,
    ) {
        if !finished && ticks.is_none_or(|t| t < 0) {
            return;
        }
        self.downloads
            .retain(|stop| !stop.matches(&local.item_id, &local.server_id, &local.user_id));
        if !finished && let Some(ticks) = ticks.filter(|t| *t > 0) {
            if self.downloads.len() == MAX_RECENT_STOPS {
                self.downloads.pop_front();
            }
            self.downloads.push_back(DownloadStop {
                item_id: local.item_id.clone(),
                server_id: local.server_id.clone(),
                user_id: local.user_id.clone(),
                ticks,
            });
        }
    }
}

impl KattriApp {
    pub(crate) fn download_resume_ticks(
        &self,
        item: &str,
        server: &str,
        user: &str,
    ) -> Option<i64> {
        self.recent_stops
            .downloads
            .iter()
            .rev()
            .find(|stop| stop.matches(item, server, user))
            .map(|stop| stop.ticks)
    }

    /// Use the load's identity, since Stop can close the reporting session before
    /// the player delivers its end event. Never infer watched state locally.
    pub fn record_video_stop(&mut self, generation: u64, ticks: Option<i64>, finished: bool) {
        let Some(active) = self.active_playback.as_ref().filter(|active| {
            active.start_request_id == generation && self.playback_start_request_id == generation
        }) else {
            return;
        };
        let id = &active.item_id;
        let details = self
            .browse
            .details
            .selected_details
            .as_mut()
            .filter(|item| item.id == *id);
        let card = self
            .items
            .iter()
            .chain(self.home.media())
            .find(|item| item.id == *id);
        let kind = details
            .as_ref()
            .and_then(|item| item.item_type.as_deref())
            .or_else(|| card.and_then(|item| item.remote_type.as_deref()));
        if !matches!(
            kind,
            Some("Movie" | "Episode" | "Video" | "MusicVideo" | "Recording")
        ) {
            return;
        }
        let runtime = details
            .as_ref()
            .and_then(|item| item.run_time_ticks)
            .or_else(|| card.and_then(|item| item.run_time_ticks));
        let ticks = match ticks {
            _ if finished => 0,
            Some(t) if t >= 0 => {
                crate::ui::resumable_position_ticks(Some(t), None, runtime).unwrap_or(0)
            }
            _ => return,
        };
        let previous = details
            .as_ref()
            .and_then(|item| item.user_data.as_ref())
            .and_then(|data| data.playback_position_ticks)
            .or_else(|| card.and_then(|item| item.playback_position_ticks));
        self.recent_stops.remember(Stop {
            item_id: id.clone(),
            ticks,
            previous,
        });
        if let Some(item) = details {
            self.recent_stops.apply(item);
        }
        for item in &mut self.live_tv_recordings {
            if item.id == *id {
                self.recent_stops.apply(item);
            }
        }
        for item in self
            .items
            .iter_mut()
            .chain(&mut self.search.media.0)
            .chain(&mut self.similar.media)
        {
            if item.id == *id {
                item.playback_position_ticks = Some(ticks);
            }
        }
        self.home.update_position(id, ticks);
    }
}
