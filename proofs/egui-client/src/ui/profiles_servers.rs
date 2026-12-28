//! Profiles & Servers page (FM-02): this device's settings profiles and the
//! saved Jellyfin servers, with switch, create, rename, delete, and sign-in.
//!
//! FM-03 shows the per-profile watched/favorite sync preferences. The switches
//! stay read-only until multi-server dispatch, retry, and per-server result
//! reporting exist; they still display the persisted `SyncSettings` values
//! that `plan_user_data_sync` reads, so no new worker command or store is
//! introduced.
//!
//! Opened from the top-bar account menu or the Server settings page. Every
//! button calls an existing command: `ProfileStore` for the profiles, and the
//! saved-sign-in state (`saved_servers`, `saved_profiles`, `check_current_server`,
//! `disconnect`) for the servers. No new worker command is introduced.
//!
//! Keys and the remote follow the Settings page: Up/Down move egui focus,
//! Enter (Select) presses the focused button, and Back leaves this sub-page
//! first. A delete arms on the first press and confirms on the second.
//!
//! Integration notes live beside the patch in
//! `.local/jetfin-112/sol/fm02-ui/README.md`.

mod model;

use super::settings::{finish_page, server_address_text};
use crate::app::{ConnectionStatus, KattriApp, Page};
use crate::theme::{self, Palette};
use egui::{RichText, Ui};

const STATE_ID: &str = "kattri_profiles_servers_page_state";
const OPEN_REQUEST_ID: &str = "kattri_profiles_servers_open_request";

/// Shown under the watched/favorites sync switches. Keep it truthful: the
/// switches save preferences, and cross-server writes stay paused until
/// isolated two-server validation.
const SYNC_READ_ONLY_NOTE: &str = "Saved preferences only: cross-server writes are paused until isolated two-server validation, so Jetfin does not write watched or favorite changes to other servers yet; changes stay on the active server.";

/// Ask the Settings page to open this sub-page on its next frame. The request
/// survives until the Settings page is drawn, so the top bar can navigate to
/// Settings and request the page in the same press.
pub(crate) fn request_open(ctx: &egui::Context) {
    ctx.data_mut(|data| data.insert_temp(egui::Id::unique(OPEN_REQUEST_ID), true));
}

/// Take the pending open request, if any. Called once per Settings frame.
pub(crate) fn take_open_request(ctx: &egui::Context) -> bool {
    ctx.data_mut(|data| {
        data.remove_temp::<bool>(egui::Id::unique(OPEN_REQUEST_ID))
            .unwrap_or(false)
    })
}

/// A profile name being renamed, with the text field's draft.
#[derive(Clone, Debug, PartialEq, Eq)]
struct RenameDraft {
    name: String,
    draft: String,
}

/// A saved server being renamed, keyed by its address.
#[derive(Clone, Debug, PartialEq, Eq)]
struct ServerRenameDraft {
    base_url: String,
    draft: String,
}

/// Page-local state kept in egui memory: drafts, the armed deletes, and the
/// last notice. Nothing here is persisted; the stores own the real values.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct PageState {
    create_draft: String,
    rename: Option<RenameDraft>,
    delete: model::ConfirmDelete,
    server_rename: Option<ServerRenameDraft>,
    remove_server: model::ConfirmDelete,
    /// A profile switched to, waiting for the user to restart into it.
    pending_restart: Option<String>,
    notice: Option<model::Notice>,
}

/// What one frame of button presses asks the app to do, after the widgets
/// have been drawn. Kept as data so no app borrow is held while drawing.
#[derive(Clone, Debug, PartialEq, Eq)]
enum PageAction {
    SwitchProfile(String),
    RestartNow(String),
    CreateProfile(String),
    RenameProfile {
        old: String,
        new: String,
    },
    DeleteProfile(String),
    UseServer {
        base_url: String,
    },
    RenameServer {
        base_url: String,
        display_name: String,
    },
    RemoveServer {
        base_url: String,
    },
    SetLinked {
        base_url: String,
        linked: bool,
    },
    AddServer,
    RetryCurrentServer,
}

/// The profile index values the page lists, cloned out of the store.
struct ProfileSnapshot {
    names: Vec<String>,
    active: String,
    default: String,
}

fn load_state(ctx: &egui::Context) -> PageState {
    ctx.data(|data| data.get_temp::<PageState>(egui::Id::unique(STATE_ID)))
        .unwrap_or_default()
}

fn save_state(ctx: &egui::Context, state: &PageState) {
    ctx.data_mut(|data| data.insert_temp(egui::Id::unique(STATE_ID), state.clone()));
}

/// Map the live connection to the row badge. Only the current server has a
/// real value; saved rows stay `Saved` until the user makes them current.
fn connection_state(status: &ConnectionStatus) -> model::ServerState {
    match status {
        ConnectionStatus::Disconnected { error: Some(_) } => model::ServerState::Offline,
        ConnectionStatus::Disconnected { error: None } => model::ServerState::SignInRequired,
        ConnectionStatus::Connecting { .. } => model::ServerState::Connecting,
        ConnectionStatus::LoadingItems | ConnectionStatus::Connected => model::ServerState::Online,
        ConnectionStatus::LibraryError(_) => model::ServerState::Offline,
    }
}

fn heading(ui: &mut Ui, text: &str, colors: Palette) {
    ui.label(RichText::new(text).size(16.0).strong().color(colors.text));
    ui.add_space(6.0);
}

fn muted(ui: &mut Ui, colors: Palette, text: &str, size: f32) {
    ui.label(RichText::new(text).size(size).color(colors.muted));
}

fn card(ui: &mut Ui, colors: Palette, add_contents: impl FnOnce(&mut Ui)) {
    egui::Frame::new()
        .fill(colors.surface())
        .stroke(colors.rim())
        .corner_radius(theme::corner_radius(theme::RADIUS_CARD))
        .inner_margin(egui::Margin::symmetric(20, 16))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            add_contents(ui);
        });
}

fn badge(ui: &mut Ui, text: &str, color: egui::Color32) {
    ui.label(RichText::new(text).size(11.5).strong().color(color));
}

/// Draw the page. Returns nothing: Back is the Settings page's own button and
/// key handling, which leaves this sub-page first (`page_back`).
pub(crate) fn page(ui: &mut Ui, app: &mut KattriApp, colors: Palette) {
    let ctx = ui.ctx().clone();
    let before_settings = app.settings.settings().clone();
    let mut state = load_state(&ctx);
    // Apply finished saved-server writes so a queued rename or removal that
    // failed is reported here, not only on the sign-in page.
    app.saved_servers.poll_ack_writes();

    let running = app.settings.running_name().map(str::to_owned);
    let snapshot = app
        .settings
        .profile_store_mut()
        .map(|store| ProfileSnapshot {
            names: store.names().to_vec(),
            active: store.active_profile().to_owned(),
            default: store.default_profile().to_owned(),
        });
    let profile_rows = snapshot
        .as_ref()
        .map(|snapshot| {
            model::profile_rows(
                &snapshot.names,
                &snapshot.active,
                &snapshot.default,
                running.as_deref(),
            )
        })
        .unwrap_or_default();

    let entries: Vec<(String, String)> = app
        .saved_servers
        .entries()
        .iter()
        .map(|entry| (entry.display_name().to_owned(), entry.base_url().to_owned()))
        .collect();
    let current_url = app.server_url.clone();
    let current_state = connection_state(&app.connection);
    let server_rows = model::server_rows(
        &entries,
        |url| {
            app.saved_profiles
                .for_server(url)
                .into_iter()
                .map(|profile| profile.username.clone())
                .collect()
        },
        &current_url,
        current_state,
    );
    let current_server_name = app.server.as_ref().map(|server| server.name.clone());
    // Effective link state per saved address. A profile without a stored
    // choice links nothing, and a failed record read links nothing either.
    let linked_rows: Vec<(String, bool)> = app
        .saved_servers
        .entries()
        .iter()
        .map(|entry| {
            let linked = app
                .server_key_for_base_url(entry.base_url())
                .is_some_and(|key| app.is_server_linked(&key));
            (entry.base_url().to_owned(), linked)
        })
        .collect();

    let mut action: Option<PageAction> = None;

    ui.set_max_width(ui.available_width().min(760.0));
    if let Some(running) = &running {
        muted(
            ui,
            colors,
            &format!("This run uses the profile `{running}`."),
            13.0,
        );
    }
    ui.add_space(10.0);

    heading(ui, "Profiles on this device", colors);
    if snapshot.is_none() {
        muted(
            ui,
            colors,
            "No profile store is open, so profiles cannot be listed or changed.",
            13.0,
        );
    } else if profile_rows.is_empty() {
        muted(ui, colors, "No profiles are listed.", 13.0);
    } else {
        card(ui, colors, |ui| {
            for (index, row) in profile_rows.iter().enumerate() {
                if index > 0 {
                    ui.separator();
                }
                ui.horizontal_wrapped(|ui| {
                    ui.label(RichText::new(&row.name).strong().color(colors.text));
                    if row.running {
                        badge(ui, "In use", colors.accent);
                    }
                    if row.active {
                        badge(ui, "Active", colors.muted);
                    }
                    if row.is_default {
                        badge(ui, "Default", colors.muted);
                    }
                    ui.add_space(8.0);
                    if ui.button("Switch").clicked() {
                        action = Some(PageAction::SwitchProfile(row.name.clone()));
                    }
                    let renaming = state
                        .rename
                        .as_ref()
                        .is_some_and(|draft| draft.name == row.name);
                    if ui
                        .button(if renaming { "Rename..." } else { "Rename" })
                        .clicked()
                    {
                        state.rename = (!renaming).then(|| RenameDraft {
                            name: row.name.clone(),
                            draft: row.name.clone(),
                        });
                    }
                    let armed = state.delete.armed_for() == Some(row.name.as_str());
                    let delete_label = if armed { "Confirm delete" } else { "Delete" };
                    if ui.button(delete_label).clicked() && state.delete.press(&row.name) {
                        action = Some(PageAction::DeleteProfile(row.name.clone()));
                    }
                    if armed && ui.button("Cancel").clicked() {
                        state.delete.cancel();
                    }
                });
                if state.delete.armed_for() == Some(row.name.as_str()) {
                    let reason = row.delete_blocked().unwrap_or(
                        "The profile folder is kept aside, not erased. This cannot be undone from here.",
                    );
                    muted(ui, colors, reason, 12.0);
                }
                if let Some(rename) = state.rename.as_mut().filter(|draft| draft.name == row.name) {
                    let mut cancel = false;
                    ui.horizontal(|ui| {
                        let edit = ui.add(
                            egui::TextEdit::singleline(&mut rename.draft)
                                .id(egui::Id::unique((
                                    "profiles-rename-input",
                                    row.name.as_str(),
                                )))
                                .hint_text("new-profile-name")
                                .char_limit(model::PROFILE_NAME_MAX_LEN),
                        );
                        let enter = edit.lost_focus()
                            && ui.input(|input| input.key_pressed(egui::Key::Enter));
                        if ui.button("Save name").clicked() || enter {
                            action = Some(PageAction::RenameProfile {
                                old: rename.name.clone(),
                                new: rename.draft.trim().to_owned(),
                            });
                        }
                        if ui.button("Cancel rename").clicked() {
                            cancel = true;
                        }
                    });
                    if let Err(reason) = model::validate_new_profile_name(rename.draft.trim()) {
                        muted(ui, colors, reason, 12.0);
                    }
                    if cancel {
                        state.rename = None;
                    }
                }
            }
        });
    }

    if !cfg!(target_os = "android")
        && let Some(profile) = state.pending_restart.clone()
    {
        ui.add_space(8.0);
        if ui.button("Restart now").clicked() {
            action = Some(PageAction::RestartNow(profile.clone()));
        }
        muted(
            ui,
            colors,
            &format!("Restarting closes this window and reopens Jetfin with `{profile}`."),
            12.0,
        );
    }

    ui.add_space(10.0);
    ui.horizontal(|ui| {
        let edit = ui.add(
            egui::TextEdit::singleline(&mut state.create_draft)
                .id(egui::Id::unique("profiles-create-name"))
                .hint_text("kids")
                .char_limit(model::PROFILE_NAME_MAX_LEN),
        );
        let enter = edit.lost_focus() && ui.input(|input| input.key_pressed(egui::Key::Enter));
        let valid = model::validate_new_profile_name(state.create_draft.trim()).is_ok();
        if ui
            .add_enabled(valid, egui::Button::new("Create profile"))
            .clicked()
            || (enter && valid)
        {
            action = Some(PageAction::CreateProfile(
                state.create_draft.trim().to_owned(),
            ));
        }
    });
    if let Err(reason) = model::validate_new_profile_name(state.create_draft.trim())
        && !state.create_draft.is_empty()
    {
        muted(ui, colors, reason, 12.0);
    }
    muted(
        ui,
        colors,
        "Lowercase letters, digits, and hyphens; 1 to 32 characters.",
        12.0,
    );

    ui.add_space(18.0);
    sync_section(ui, app, colors);

    ui.add_space(18.0);
    heading(ui, "Servers", colors);
    if let Some(name) = &current_server_name {
        muted(ui, colors, &format!("Connected to {name}."), 13.0);
    }
    if server_rows.is_empty() {
        muted(ui, colors, "No servers are saved on this device yet.", 13.0);
    } else {
        card(ui, colors, |ui| {
            for (index, row) in server_rows.iter().enumerate() {
                if index > 0 {
                    ui.separator();
                }
                ui.horizontal_wrapped(|ui| {
                    ui.label(RichText::new(&row.display_name).strong().color(colors.text));
                    if row.current {
                        badge(ui, "Current", colors.accent);
                    }
                    let state_color = match row.state {
                        model::ServerState::Online => colors.accent,
                        model::ServerState::Offline | model::ServerState::SignInRequired => {
                            colors.danger
                        }
                        _ => colors.muted,
                    };
                    badge(ui, row.state.label(), state_color);
                    if let Some(linked_now) = model::linked_state(&linked_rows, &row.base_url) {
                        if linked_now {
                            badge(ui, "Linked", colors.accent);
                        }
                        if ui
                            .button(if linked_now { "Unlink" } else { "Link" })
                            .clicked()
                        {
                            action = Some(PageAction::SetLinked {
                                base_url: row.base_url.clone(),
                                linked: !linked_now,
                            });
                        }
                    }
                    ui.add_space(8.0);
                    if row.current && row.state.retryable() && ui.button("Retry").clicked() {
                        action = Some(PageAction::RetryCurrentServer);
                    }
                    if !row.current && ui.button("Use").clicked() {
                        action = Some(PageAction::UseServer {
                            base_url: row.base_url.clone(),
                        });
                    }
                    let renaming = state
                        .server_rename
                        .as_ref()
                        .is_some_and(|draft| draft.base_url == row.base_url);
                    if ui
                        .button(if renaming { "Rename..." } else { "Rename" })
                        .clicked()
                    {
                        state.server_rename = (!renaming).then(|| ServerRenameDraft {
                            base_url: row.base_url.clone(),
                            draft: row.display_name.clone(),
                        });
                    }
                    let armed = state.remove_server.armed_for() == Some(row.base_url.as_str());
                    let remove_label = if armed { "Confirm remove" } else { "Remove" };
                    if ui.button(remove_label).clicked() && state.remove_server.press(&row.base_url)
                    {
                        action = Some(PageAction::RemoveServer {
                            base_url: row.base_url.clone(),
                        });
                    }
                    if armed && ui.button("Cancel").clicked() {
                        state.remove_server.cancel();
                    }
                });
                muted(ui, colors, &server_address_text(&row.base_url), 12.0);
                if !row.users.is_empty() {
                    muted(
                        ui,
                        colors,
                        &format!("Saved users: {}", row.users.join(", ")),
                        12.0,
                    );
                }
                if state.remove_server.armed_for() == Some(row.base_url.as_str()) {
                    let reason = model::remove_blocked(
                        row.current,
                        !matches!(app.connection, ConnectionStatus::Disconnected { .. }),
                    )
                    .unwrap_or(
                        "Removes this saved server and its version acknowledgments. Saved users and sign-ins stay on this device.",
                    );
                    muted(ui, colors, reason, 12.0);
                }
                if let Some(rename) = state
                    .server_rename
                    .as_mut()
                    .filter(|draft| draft.base_url == row.base_url)
                {
                    let mut cancel = false;
                    ui.horizontal(|ui| {
                        let edit = ui.add(
                            egui::TextEdit::singleline(&mut rename.draft)
                                .id(egui::Id::unique((
                                    "saved-servers-rename-input",
                                    row.base_url.as_str(),
                                )))
                                .hint_text("Living room")
                                .char_limit(model::SERVER_NAME_MAX_LEN),
                        );
                        let enter = edit.lost_focus()
                            && ui.input(|input| input.key_pressed(egui::Key::Enter));
                        let valid = model::validate_server_name(&rename.draft).is_ok();
                        if ui
                            .add_enabled(valid, egui::Button::new("Save name"))
                            .clicked()
                            || (enter && valid)
                        {
                            action = Some(PageAction::RenameServer {
                                base_url: rename.base_url.clone(),
                                display_name: rename.draft.trim().to_owned(),
                            });
                        }
                        if ui.button("Cancel rename").clicked() {
                            cancel = true;
                        }
                    });
                    if let Err(reason) = model::validate_server_name(&rename.draft) {
                        muted(ui, colors, reason, 12.0);
                    }
                    if cancel {
                        state.server_rename = None;
                    }
                }
            }
        });
    }
    ui.add_space(10.0);
    if ui.button("Add server").clicked() {
        action = Some(PageAction::AddServer);
    }
    muted(
        ui,
        colors,
        "Adding a server opens the sign-in page. A server is saved after a successful sign-in.",
        12.0,
    );
    muted(
        ui,
        colors,
        "Linked servers join this profile's cross-server search and library. Opening an item from another server is a manual handoff: Jetfin switches to that server's saved sign-in and selects the item after you sign in; it does not start playback automatically. Unlinking keeps a server saved but out of the merged view.",
        12.0,
    );
    if let Some(notice) = app.linked_store.notice() {
        ui.add_space(8.0);
        ui.label(RichText::new(notice).size(12.0).color(colors.danger));
    }
    if let Some(notice) = app.saved_servers.notice() {
        ui.add_space(8.0);
        ui.label(RichText::new(notice).size(12.0).color(colors.danger));
    }

    if let Some(notice) = &state.notice {
        ui.add_space(12.0);
        let color = match notice.kind {
            model::NoticeKind::Info => colors.text,
            model::NoticeKind::Error => colors.danger,
        };
        ui.label(RichText::new(&notice.text).size(13.0).color(color));
    }

    if let Some(action) = action {
        apply(app, action, &mut state);
    }
    // Commit any settings change and show a failed save where the page is drawn.
    finish_page(ui, app, colors, &before_settings);
    save_state(&ctx, &state);
}

/// Per-profile watched/favorite sync preferences (FM-03).
///
/// The rows resolve the stored choice with the same linked-server rule as
/// `SyncSettings::watched_effective` and `favorites_effective`. The default is
/// shown instead of hidden, because it depends on the link count: unset is off
/// with zero or one linked server and on with two or more.
///
/// The controls save the preference. Production fan-out stays behind the
/// executor gate until isolated two-server validation, and the note says so.
fn sync_section(ui: &mut Ui, app: &mut KattriApp, colors: Palette) {
    let linked_servers = app.linked.as_ref().map_or(0, |linked| linked.links().len());
    let running = app.settings.running_name().map(str::to_owned);
    heading(ui, "Watched and favorites sync", colors);
    card(ui, colors, |ui| {
        if let Some(running) = &running {
            muted(
                ui,
                colors,
                &format!("These preferences belong to the running profile `{running}`."),
                12.0,
            );
        }
        muted(
            ui,
            colors,
            &format!("Explicitly linked servers: {linked_servers}."),
            12.0,
        );
        ui.add_space(8.0);

        let sync = app.settings.settings().sync.clone();
        let mut rows = [
            (
                model::SyncKind::Watched,
                "Watched state",
                model::SyncKind::Watched.resolve(&sync, linked_servers),
            ),
            (
                model::SyncKind::Favorite,
                "Favorites",
                model::SyncKind::Favorite.resolve(&sync, linked_servers),
            ),
        ];
        let mut choice = None;
        // The switches are saved preferences. Cross-server writes stay behind
        // the executor's production gate until two-server validation.
        for (kind, label, switch) in rows.iter_mut() {
            ui.horizontal_wrapped(|ui| {
                let mut enabled = switch.effective();
                if ui.checkbox(&mut enabled, *label).changed() {
                    choice = Some((*kind, Some(enabled)));
                }
                muted(ui, colors, switch.state_label(), 12.0);
                if !switch.is_default() && ui.small_button("Use default").clicked() {
                    choice = Some((*kind, None));
                }
            });
            // What the persisted choice covers for the current linked servers.
            if let Some(scope) = app
                .linked
                .as_ref()
                .map(|linked| linked.sync_scope(&sync, (*kind).user_data_kind()))
            {
                muted(
                    ui,
                    colors,
                    &format!("Current scope: {}", scope.label()),
                    12.0,
                );
            }
        }
        if let Some((kind, value)) = choice {
            model::apply_sync_choice(&mut app.settings.settings_mut().sync, kind, value);
        }

        ui.add_space(6.0);
        muted(ui, colors, SYNC_READ_ONLY_NOTE, 12.0);
    });
}

/// Perform one action through the existing stores and sign-in commands, then
/// record what happened. The stores stay the authority: their error text is
/// shown unchanged.
fn apply(app: &mut KattriApp, action: PageAction, state: &mut PageState) {
    match action {
        PageAction::SwitchProfile(name) => {
            let result = app
                .settings
                .profile_store_mut()
                .ok_or_else(|| "No profile store is open.".to_owned())
                .and_then(|store| store.set_active(&name).map_err(|error| error.to_string()));
            state.notice = Some(match result {
                Ok(()) if app.settings.running_name() == Some(name.as_str()) => {
                    state.pending_restart = None;
                    model::Notice::info(format!("`{name}` is already the running profile."))
                }
                Ok(()) => {
                    state.pending_restart = Some(name.clone());
                    model::Notice::info(model::switch_notice(&name))
                }
                Err(error) => {
                    state.pending_restart = None;
                    model::Notice::error(error)
                }
            });
        }
        PageAction::RestartNow(profile) => {
            state.notice = Some(if app.request_profile_restart(&profile) {
                model::Notice::info("Restarting Jetfin...")
            } else {
                model::Notice::error("This profile cannot be reopened automatically.")
            });
        }
        PageAction::CreateProfile(name) => {
            if let Err(reason) = model::validate_new_profile_name(&name) {
                state.notice = Some(model::Notice::error(reason));
                return;
            }
            let result = app
                .settings
                .profile_store_mut()
                .ok_or_else(|| "No profile store is open.".to_owned())
                .and_then(|store| store.create(&name).map_err(|error| error.to_string()));
            let notice = match result {
                Ok(()) => {
                    state.create_draft.clear();
                    model::Notice::info(format!("Profile `{name}` created."))
                }
                Err(error) => model::Notice::error(error),
            };
            state.notice = Some(notice);
        }
        PageAction::RenameProfile { old, new } => {
            if let Err(reason) = model::validate_new_profile_name(&new) {
                state.notice = Some(model::Notice::error(reason));
                return;
            }
            let result = app
                .settings
                .profile_store_mut()
                .ok_or_else(|| "No profile store is open.".to_owned())
                .and_then(|store| store.rename(&old, &new).map_err(|error| error.to_string()));
            let notice = match result {
                Ok(()) => {
                    state.rename = None;
                    match app.rename_linked_profile(&old, &new) {
                        Ok(()) => {
                            model::Notice::info(format!("Profile `{old}` renamed to `{new}`."))
                        }
                        Err(error) => model::Notice::error(format!(
                            "Profile `{old}` renamed to `{new}`, but its linked servers were not migrated: {error}"
                        )),
                    }
                }
                Err(error) => model::Notice::error(error),
            };
            state.notice = Some(notice);
        }
        PageAction::DeleteProfile(name) => {
            let result = app
                .settings
                .profile_store_mut()
                .ok_or_else(|| "No profile store is open.".to_owned())
                .and_then(|store| store.delete(&name).map_err(|error| error.to_string()));
            state.delete.cancel();
            state.notice = Some(match result {
                Ok(()) => match app.retire_linked_profile(&name) {
                    Ok(()) => model::Notice::info(format!(
                        "Profile `{name}` removed. Its folder was kept aside."
                    )),
                    Err(error) => model::Notice::error(format!(
                        "Profile `{name}` removed, but its linked-server entry was kept: {error}"
                    )),
                },
                Err(error) => model::Notice::error(error),
            });
        }
        PageAction::UseServer { base_url } => {
            let allow_insecure = app
                .saved_servers
                .entries()
                .iter()
                .find(|entry| model::same_server(entry.base_url(), &base_url))
                .is_some_and(|entry| entry.allow_insecure_remote_http());
            if !matches!(app.connection, ConnectionStatus::Disconnected { .. }) && !app.disconnect()
            {
                state.notice = Some(model::Notice::error(
                    "The current session could not be closed.",
                ));
                return;
            }
            app.server_url = base_url;
            app.allow_insecure_remote_http = allow_insecure;
            app.clear_server_selection();
            app.check_current_server();
            app.navigate_to(Page::Home);
        }
        PageAction::RenameServer {
            base_url,
            display_name,
        } => {
            if let Err(reason) = model::validate_server_name(&display_name) {
                state.notice = Some(model::Notice::error(reason));
                return;
            }
            let result = app.saved_servers.rename(&base_url, &display_name);
            state.notice = Some(match result {
                Ok(()) => {
                    state.server_rename = None;
                    model::Notice::info(format!("Server renamed to `{display_name}`."))
                }
                Err(error) => model::Notice::error(error),
            });
        }
        PageAction::RemoveServer { base_url } => {
            let blocked = model::remove_blocked(
                model::same_server(&base_url, &app.server_url),
                !matches!(app.connection, ConnectionStatus::Disconnected { .. }),
            );
            state.remove_server.cancel();
            if let Some(reason) = blocked {
                state.notice = Some(model::Notice::error(reason));
                return;
            }
            let server = app.server_key_for_base_url(&base_url);
            let result = app.saved_servers.remove(&base_url);
            state.notice = Some(match result {
                Ok(()) => {
                    if model::same_server(&base_url, &app.server_url) {
                        app.server_url.clear();
                        app.clear_server_selection();
                    }
                    // Drop the linked runtime entry and its in-flight replies
                    // now, not at the next resync.
                    if let Some(server) = server {
                        app.forget_linked_server(&server);
                    }
                    model::Notice::info("Server removed from this device.")
                }
                Err(error) => model::Notice::error(error),
            });
        }
        PageAction::SetLinked { base_url, linked } => {
            let Some(server) = app.server_key_for_base_url(&base_url) else {
                state.notice = Some(model::Notice::error(
                    "This server has no stable identity on this device, so it cannot be linked.",
                ));
                return;
            };
            state.notice = Some(match app.set_server_linked(server, linked) {
                Ok(()) => model::Notice::info(if linked {
                    "Server linked to this profile."
                } else {
                    "Server unlinked from this profile."
                }),
                Err(error) => model::Notice::error(error),
            });
        }
        PageAction::AddServer => {
            if !matches!(app.connection, ConnectionStatus::Disconnected { .. }) {
                let _ = app.disconnect();
            }
            app.server_url.clear();
            app.allow_insecure_remote_http = false;
            app.clear_server_selection();
            app.navigate_to(Page::Home);
        }
        PageAction::RetryCurrentServer => {
            app.check_current_server();
            state.notice = Some(model::Notice::info("Checking the current server..."));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn connection_states_map_to_row_badges() {
        assert_eq!(
            connection_state(&ConnectionStatus::Connected),
            model::ServerState::Online
        );
        assert_eq!(
            connection_state(&ConnectionStatus::LoadingItems),
            model::ServerState::Online
        );
        assert_eq!(
            connection_state(&ConnectionStatus::Connecting {
                message: "checking".to_owned()
            }),
            model::ServerState::Connecting
        );
        assert_eq!(
            connection_state(&ConnectionStatus::Disconnected { error: None }),
            model::ServerState::SignInRequired
        );
        assert_eq!(
            connection_state(&ConnectionStatus::Disconnected {
                error: Some("failed".to_owned())
            }),
            model::ServerState::Offline
        );
        assert_eq!(
            connection_state(&ConnectionStatus::LibraryError("failed".to_owned())),
            model::ServerState::Offline
        );
    }

    #[test]
    fn open_request_is_taken_once() {
        let ctx = egui::Context::default();
        assert!(!take_open_request(&ctx));
        request_open(&ctx);
        assert!(take_open_request(&ctx));
        assert!(!take_open_request(&ctx));
    }

    #[test]
    fn sync_switch_note_is_honest_about_cross_server_writes() {
        let note = SYNC_READ_ONLY_NOTE.to_ascii_lowercase();
        for honest in [
            "saved preferences",
            "two-server validation",
            "does not write",
            "other servers",
            "yet",
            "active server",
        ] {
            assert!(note.contains(honest), "missing: {honest}");
        }
        for overclaim in ["fan out", "always written first", "syncs to"] {
            assert!(!note.contains(overclaim), "overclaims: {overclaim}");
        }
    }
}
