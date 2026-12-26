//! Native SyncPlay group discovery and membership controls.

use egui::{self, Color32, RichText};
use jellyfin_api::{GroupState, SyncPlayGroup};

use crate::app::KattriApp;
use crate::theme::Palette;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum LoadState {
    #[default]
    NotLoaded,
    Loading,
    Loaded,
    Failed,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum CreateState {
    #[default]
    Idle,
    Creating,
    Failed,
}

/// UI state for the Watch Together screen. Group IDs stay in this internal model and are never
/// rendered, copied to accessibility labels, or included in user-facing errors.
#[derive(Default)]
pub(crate) struct SyncPlayScreenState {
    groups: Vec<SyncPlayGroup>,
    load_state: LoadState,
    load_request: Option<u64>,
    create_state: CreateState,
    create_request: Option<u64>,
    pub(crate) group_name: String,
    action_error: bool,
}

impl SyncPlayScreenState {
    pub(crate) fn groups(&self) -> &[SyncPlayGroup] {
        &self.groups
    }

    pub(crate) fn upsert_group(&mut self, group: SyncPlayGroup) {
        if let Some(existing) = self
            .groups
            .iter_mut()
            .find(|existing| existing.group_id == group.group_id)
        {
            // A list response can be answered before a membership or state update that the
            // socket already delivered, so an older snapshot must not undo the newer change.
            if snapshot_is_older(&existing.last_updated_at, &group.last_updated_at) {
                self.load_state = LoadState::Loaded;
                return;
            }
            *existing = group;
        } else {
            self.groups.push(group);
        }
        self.load_state = LoadState::Loaded;
    }

    pub(crate) fn update_participant(
        &mut self,
        group_id: Option<&str>,
        user_name: &str,
        joined: bool,
    ) {
        let Some(group_id) = group_id else {
            return;
        };
        let Some(group) = self
            .groups
            .iter_mut()
            .find(|group| group.group_id == group_id)
        else {
            return;
        };
        if joined {
            if !group.participants.iter().any(|name| name == user_name) {
                group.participants.push(user_name.to_owned());
            }
        } else {
            group.participants.retain(|name| name != user_name);
        }
    }

    pub(crate) fn update_group_state(&mut self, group_id: Option<&str>, state: GroupState) {
        let Some(group_id) = group_id else {
            return;
        };
        if let Some(group) = self
            .groups
            .iter_mut()
            .find(|group| group.group_id == group_id)
        {
            group.state = state;
        }
    }

    pub(crate) fn is_loading(&self) -> bool {
        self.load_state == LoadState::Loading
    }

    pub(crate) fn list_is_unloaded(&self) -> bool {
        self.load_state == LoadState::NotLoaded
    }

    pub(crate) fn has_list_failed(&self) -> bool {
        self.load_state == LoadState::Failed
    }

    pub(crate) fn has_loaded_groups(&self) -> bool {
        self.load_state == LoadState::Loaded
    }

    pub(crate) fn create_has_failed(&self) -> bool {
        self.create_state == CreateState::Failed
    }

    pub(crate) fn has_action_error(&self) -> bool {
        self.action_error
    }

    pub(crate) fn begin_list(&mut self, request_id: u64) {
        self.load_request = Some(request_id);
        self.load_state = LoadState::Loading;
        self.action_error = false;
    }

    pub(crate) fn list_loaded(&mut self, request_id: u64, groups: Vec<SyncPlayGroup>) -> bool {
        if self.load_request != Some(request_id) {
            return false;
        }
        self.load_request = None;
        self.load_state = LoadState::Loaded;
        let snapshot_newest = groups
            .iter()
            .map(|group| group.last_updated_at.as_str())
            .filter(|timestamp| !timestamp.is_empty())
            .max()
            .unwrap_or("")
            .to_owned();
        let mut merged = Vec::with_capacity(groups.len());
        for incoming in groups {
            if let Some(existing) = self
                .groups
                .iter()
                .find(|existing| existing.group_id == incoming.group_id)
                && snapshot_is_older(&existing.last_updated_at, &incoming.last_updated_at)
            {
                merged.push(existing.clone());
            } else {
                merged.push(incoming);
            }
        }
        for existing in &self.groups {
            if !merged
                .iter()
                .any(|group| group.group_id == existing.group_id)
                && !existing.last_updated_at.is_empty()
                && existing.last_updated_at.as_str() > snapshot_newest.as_str()
            {
                merged.push(existing.clone());
            }
        }
        self.groups = merged;
        true
    }

    pub(crate) fn list_failed(&mut self, request_id: u64) -> bool {
        if self.load_request != Some(request_id) {
            return false;
        }
        self.load_request = None;
        self.load_state = LoadState::Failed;
        true
    }

    pub(crate) fn begin_create(&mut self, request_id: u64) {
        self.create_request = Some(request_id);
        self.create_state = CreateState::Creating;
        self.action_error = false;
    }

    pub(crate) fn group_created(&mut self, request_id: u64, group: SyncPlayGroup) -> bool {
        if self.create_request != Some(request_id) {
            return false;
        }
        self.create_request = None;
        self.create_state = CreateState::Idle;
        self.group_name.clear();
        if let Some(existing) = self
            .groups
            .iter_mut()
            .find(|item| item.group_id == group.group_id)
        {
            *existing = group;
        } else {
            self.groups.push(group);
        }
        self.load_state = LoadState::Loaded;
        self.action_error = false;
        true
    }

    pub(crate) fn create_failed(&mut self, request_id: u64) -> bool {
        if self.create_request != Some(request_id) {
            return false;
        }
        self.create_request = None;
        self.create_state = CreateState::Failed;
        self.action_error = true;
        true
    }

    pub(crate) fn action_failed(&mut self) {
        self.action_error = true;
    }

    pub(crate) fn action_succeeded(&mut self) {
        self.action_error = false;
    }

    pub(crate) fn creating(&self) -> bool {
        self.create_state == CreateState::Creating
    }
}

pub(crate) fn show(ui: &mut egui::Ui, app: &mut KattriApp, colors: Palette) {
    let accent_luma = (u16::from(colors.accent.r()) * 299
        + u16::from(colors.accent.g()) * 587
        + u16::from(colors.accent.b()) * 114)
        / 1000;
    let accent_fg = if accent_luma > 150 {
        Color32::from_rgb(0x11, 0x11, 0x14)
    } else {
        Color32::WHITE
    };

    ui.horizontal(|ui| {
        ui.vertical(|ui| {
            ui.label(
                RichText::new("Watch Together")
                    .size(28.0)
                    .strong()
                    .color(colors.text),
            );
            ui.label(
                RichText::new("Create a group or join a room to watch in sync.")
                    .size(13.0)
                    .color(colors.muted),
            );
        });
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            let refresh = ui.add(
                egui::Button::new(RichText::new("Refresh").size(13.0).strong())
                    .corner_radius(egui::CornerRadius::same(18))
                    .min_size(egui::vec2(96.0, 34.0)),
            );
            accessible_button(&refresh, "Refresh available SyncPlay groups");
            if refresh.clicked() {
                app.request_sync_play_groups();
            }
            if app.sync_play_ui.is_loading() {
                ui.spinner();
            }
        });
    });
    ui.add_space(18.0);

    egui::Frame::new()
        .fill(colors.panel)
        .corner_radius(egui::CornerRadius::same(14))
        .inner_margin(egui::Margin::symmetric(20, 14))
        .show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            ui.horizontal_wrapped(|ui| {
                ui.label(
                    RichText::new("New group")
                        .size(13.5)
                        .strong()
                        .color(colors.muted),
                );
                ui.add_space(10.0);
                let input = ui.add_sized(
                    [(ui.available_width() - 180.0).clamp(140.0, 360.0), 38.0],
                    egui::TextEdit::singleline(&mut app.sync_play_ui.group_name)
                        .id(egui::Id::unique("syncplay-group-name"))
                        .hint_text("Group name"),
                );
                input.widget_info(|| {
                    egui::WidgetInfo::labeled(egui::Role::TextInput, true, "Group name")
                });
                let create_enabled = !app.sync_play_ui.creating()
                    && app.joined_sync_play_group_id().is_none()
                    && !app.sync_play_ui.group_name.trim().is_empty();
                let create = ui.add_enabled(
                    create_enabled,
                    egui::Button::new(
                        RichText::new(if app.sync_play_ui.creating() {
                            "Creating…"
                        } else {
                            "Create group"
                        })
                        .size(13.0)
                        .strong()
                        .color(if create_enabled {
                            accent_fg
                        } else {
                            colors.muted
                        }),
                    )
                    .fill(if create_enabled {
                        colors.accent
                    } else {
                        colors.raised
                    })
                    .corner_radius(egui::CornerRadius::same(18))
                    .min_size(egui::vec2(126.0, 36.0)),
                );
                accessible_button(&create, "Create SyncPlay group");
                if create.clicked() {
                    app.create_sync_play_group_from_ui();
                }
            });
        });

    ui.add_space(22.0);
    ui.label(
        RichText::new("Available groups")
            .size(17.0)
            .strong()
            .color(colors.text),
    );
    ui.add_space(6.0);

    if app.sync_play_ui.has_action_error()
        || app.sync_play_ui.has_list_failed()
        || app.sync_play_ui.create_has_failed()
    {
        ui.colored_label(
            Color32::from_rgb(245, 130, 130),
            "Jellyfin could not complete that group action. Check your SyncPlay permission and connection.",
        );
    }

    if app.joined_sync_play_group_id().is_none() {
        ui.label(RichText::new("You are not in a group.").color(colors.muted));
    } else {
        let group_name = app
            .joined_sync_play_group_id()
            .and_then(|id| {
                app.sync_play_ui
                    .groups()
                    .iter()
                    .find(|group| group.group_id == id)
            })
            .map(|group| group.group_name.as_str())
            .filter(|name| !name.is_empty())
            .unwrap_or("a group");
        ui.label(RichText::new(format!("Joined: {group_name}")).color(colors.accent));
        let waiting_for_group = app
            .joined_sync_play_group_id()
            .and_then(|id| {
                app.sync_play_ui
                    .groups()
                    .iter()
                    .find(|group| group.group_id == id)
            })
            .is_some_and(|group| group.state == GroupState::Waiting);
        if waiting_for_group {
            ui.label(RichText::new("Waiting for group playback…").color(colors.muted));
        }
        let stop = ui.add_enabled(
            !app.sync_play_leave_pending(),
            egui::Button::new("Stop group playback"),
        );
        accessible_button(&stop, "Stop playback for the SyncPlay group");
        if stop.clicked() && app.stop_sync_play_group_playback().is_err() {
            app.sync_play_ui.action_failed();
        }
        let leave = ui.add_enabled(
            !app.sync_play_leave_pending(),
            egui::Button::new(if app.sync_play_leave_pending() {
                "Leaving…"
            } else {
                "Leave group"
            }),
        );
        accessible_button(&leave, "Leave SyncPlay group");
        if leave.clicked() && app.leave_sync_play_group().is_err() {
            app.sync_play_ui.action_failed();
        }
    }

    ui.add_space(8.0);
    match (
        app.sync_play_ui.list_is_unloaded(),
        app.sync_play_ui.has_list_failed(),
        app.sync_play_ui.has_loaded_groups(),
    ) {
        (true, _, _) if app.sync_play_ui.groups().is_empty() => {
            ui.label(RichText::new("Choose Refresh to find active groups.").color(colors.muted));
        }
        (_, true, _) if app.sync_play_ui.groups().is_empty() => {
            let retry = ui.button("Try again");
            accessible_button(&retry, "Retry loading SyncPlay groups");
            if retry.clicked() {
                app.request_sync_play_groups();
            }
        }
        (_, _, true) if app.sync_play_ui.groups().is_empty() => {
            ui.label(
                RichText::new("No active groups yet. Create one to get started.")
                    .color(colors.muted),
            );
        }
        _ => {
            let joined_id = app.joined_sync_play_group_id().map(str::to_owned);
            let groups = app.sync_play_ui.groups().to_vec();
            egui::ScrollArea::vertical()
                .id_salt("syncplay_groups")
                .auto_shrink([false, false])
                .show(ui, |ui| {
                    for group in &groups {
                        let display_name = if group.group_name.trim().is_empty() {
                            "Unnamed group"
                        } else {
                            group.group_name.as_str()
                        };
                        egui::Frame::new()
                            .fill(colors.panel)
                            .corner_radius(egui::CornerRadius::same(14))
                            .inner_margin(egui::Margin::symmetric(20, 16))
                            .show(ui, |ui| {
                                ui.set_min_width(ui.available_width());
                                ui.horizontal(|ui| {
                                    let room_initial: String = display_name
                                        .chars()
                                        .next()
                                        .map(|c| c.to_uppercase().to_string())
                                        .unwrap_or_else(|| "W".to_owned());
                                    let (badge, _) = ui.allocate_exact_size(
                                        egui::vec2(44.0, 44.0),
                                        egui::Sense::hover(),
                                    );
                                    ui.painter().rect_filled(
                                        badge,
                                        egui::CornerRadius::same(10),
                                        colors.raised,
                                    );
                                    ui.painter().text(
                                        badge.center(),
                                        egui::Align2::CENTER_CENTER,
                                        room_initial,
                                        egui::FontId::proportional(17.0),
                                        colors.text,
                                    );
                                    ui.add_space(12.0);
                                    ui.vertical(|ui| {
                                        ui.label(
                                            RichText::new(display_name)
                                                .size(16.0)
                                                .strong()
                                                .color(colors.text),
                                        );
                                        ui.add_space(2.0);
                                        ui.horizontal(|ui| {
                                            ui.label(
                                                RichText::new(participant_count(
                                                    group.participants.len(),
                                                ))
                                                .size(12.5)
                                                .color(colors.muted),
                                            );
                                            let state_label = format!("{:?}", group.state);
                                            let state_color = match group.state {
                                                GroupState::Playing => {
                                                    Color32::from_rgb(0x34, 0xD3, 0x99)
                                                }
                                                GroupState::Paused => {
                                                    Color32::from_rgb(0xFB, 0xBF, 0x24)
                                                }
                                                _ => colors.muted,
                                            };
                                            egui::Frame::new()
                                                .fill(colors.raised)
                                                .corner_radius(egui::CornerRadius::same(10))
                                                .inner_margin(egui::Margin::symmetric(8, 2))
                                                .show(ui, |ui| {
                                                    ui.label(
                                                        RichText::new(state_label)
                                                            .size(11.0)
                                                            .strong()
                                                            .color(state_color),
                                                    );
                                                });
                                        });
                                        if !group.participants.is_empty() {
                                            ui.add_space(3.0);
                                            ui.label(
                                                RichText::new(participant_summary(
                                                    &group.participants,
                                                ))
                                                .size(12.0)
                                                .color(colors.muted),
                                            );
                                        }
                                    });
                                    ui.with_layout(
                                        egui::Layout::right_to_left(egui::Align::Center),
                                        |ui| {
                                            let already_joined = joined_id.as_deref()
                                                == Some(group.group_id.as_str());
                                            let join_enabled = !already_joined
                                                && joined_id.is_none()
                                                && !app.sync_play_join_pending();
                                            let join = ui.add_enabled(
                                                join_enabled,
                                                egui::Button::new(
                                                    RichText::new(if already_joined {
                                                        "Joined"
                                                    } else {
                                                        "Join"
                                                    })
                                                    .size(13.0)
                                                    .strong(),
                                                )
                                                .corner_radius(egui::CornerRadius::same(8))
                                                .min_size(egui::vec2(84.0, 34.0)),
                                            );
                                            let access_name = if already_joined {
                                                format!(
                                                    "Already joined SyncPlay group {display_name}"
                                                )
                                            } else {
                                                format!("Join SyncPlay group {display_name}")
                                            };
                                            accessible_button(&join, &access_name);
                                            if join.clicked()
                                                && app
                                                    .join_sync_play_group(group.group_id.clone())
                                                    .is_err()
                                            {
                                                app.sync_play_ui.action_failed();
                                            }
                                            if app.sync_play_join_pending() && !already_joined {
                                                ui.spinner();
                                                ui.label(
                                                    RichText::new("Joining…").color(colors.muted),
                                                );
                                            }
                                        },
                                    );
                                });
                            });
                        ui.add_space(12.0);
                    }
                });
        }
    }
}

/// Whether `incoming` is an older server snapshot than `current`. Both are the server's UTC
/// timestamp strings in a fixed format, so a lexicographic comparison is chronological. An empty
/// timestamp on either side is treated as unknown and lets the snapshot replace the current state.
fn snapshot_is_older(current: &str, incoming: &str) -> bool {
    !current.is_empty() && !incoming.is_empty() && incoming < current
}
fn participant_count(count: usize) -> String {
    if count == 1 {
        "1 participant".to_owned()
    } else {
        format!("{count} participants")
    }
}

fn participant_summary(participants: &[String]) -> String {
    let names = participants
        .iter()
        .take(3)
        .map(String::as_str)
        .collect::<Vec<_>>()
        .join(", ");
    if participants.len() > 3 {
        format!("{names} +{} more", participants.len() - 3)
    } else {
        names
    }
}

fn accessible_button(response: &egui::Response, name: &str) {
    let enabled = response.enabled();
    let name = name.to_owned();
    response
        .widget_info(move || egui::WidgetInfo::labeled(egui::Role::Button, enabled, name.clone()));
}

#[cfg(test)]
mod tests {
    use super::{CreateState, LoadState, SyncPlayScreenState};
    use jellyfin_api::{GroupState, SyncPlayGroup};

    fn group(id: &str, name: &str) -> SyncPlayGroup {
        SyncPlayGroup {
            group_id: id.to_owned(),
            group_name: name.to_owned(),
            state: GroupState::Idle,
            participants: Vec::new(),
            last_updated_at: String::new(),
        }
    }

    #[test]
    fn a_stale_list_snapshot_does_not_undo_a_newer_participant_update() {
        let mut state = SyncPlayScreenState::default();
        let mut current = group("group-1", "Movie night");
        current.last_updated_at = "2026-11-16T20:00:02.0000000Z".into();
        state.upsert_group(current);
        state.update_participant(Some("group-1"), "Sam", true);

        let mut stale = group("group-1", "Movie night");
        stale.last_updated_at = "2026-11-16T20:00:01.0000000Z".into();
        state.upsert_group(stale);

        assert_eq!(state.groups()[0].participants, vec!["Sam".to_owned()]);
    }

    #[test]
    fn a_newer_snapshot_replaces_the_current_group() {
        let mut state = SyncPlayScreenState::default();
        let mut current = group("group-1", "Movie night");
        current.last_updated_at = "2026-11-16T20:00:01.0000000Z".into();
        state.upsert_group(current);

        let mut fresher = group("group-1", "Renamed group");
        fresher.last_updated_at = "2026-11-16T20:00:02.0000000Z".into();
        fresher.state = GroupState::Playing;
        fresher.participants = vec!["Alex".into(), "Sam".into()];
        state.upsert_group(fresher);

        assert_eq!(state.groups()[0].group_name, "Renamed group");
        assert_eq!(state.groups()[0].state, GroupState::Playing);
        assert_eq!(state.groups()[0].participants.len(), 2);
    }

    #[test]
    fn list_loading_success_empty_and_failure_states_are_request_scoped() {
        let mut state = SyncPlayScreenState::default();
        state.begin_list(4);
        assert_eq!(state.load_state, LoadState::Loading);
        assert!(!state.list_failed(3));
        assert_eq!(state.load_state, LoadState::Loading);
        assert!(state.list_loaded(4, Vec::new()));
        assert_eq!(state.load_state, LoadState::Loaded);
        state.begin_list(5);
        assert!(state.list_failed(5));
        assert_eq!(state.load_state, LoadState::Failed);
    }

    #[test]
    fn creating_updates_the_local_list_without_showing_identifiers() {
        let mut state = SyncPlayScreenState {
            group_name: "Movie night".to_owned(),
            ..SyncPlayScreenState::default()
        };
        state.begin_create(8);
        assert_eq!(state.create_state, CreateState::Creating);
        assert!(!state.group_created(7, group("private-id", "Movie night")));
        assert!(state.group_created(8, group("private-id", "Movie night")));
        assert!(state.group_name.is_empty());
        assert_eq!(state.groups.len(), 1);
        assert_eq!(state.groups[0].group_name, "Movie night");
    }

    #[test]
    fn stale_create_failure_does_not_replace_current_state() {
        let mut state = SyncPlayScreenState::default();
        state.begin_create(10);
        assert!(!state.create_failed(9));
        assert_eq!(state.create_state, CreateState::Creating);
        assert!(state.create_failed(10));
        assert_eq!(state.create_state, CreateState::Failed);
    }

    #[test]
    fn group_updates_keep_the_local_list_and_participant_count_current() {
        let mut state = SyncPlayScreenState::default();
        state.upsert_group(group("group-1", "Movie night"));
        state.update_participant(Some("group-1"), "Alex", true);
        state.update_participant(Some("group-1"), "Alex", true);
        state.update_participant(Some("group-1"), "Sam", true);
        state.update_group_state(Some("group-1"), GroupState::Playing);

        assert_eq!(state.groups()[0].participants, ["Alex", "Sam"]);
        assert_eq!(state.groups()[0].state, GroupState::Playing);

        state.update_participant(Some("group-1"), "Alex", false);
        state.update_participant(Some("unknown-group"), "Sam", false);
        assert_eq!(state.groups()[0].participants, ["Sam"]);
    }
}
