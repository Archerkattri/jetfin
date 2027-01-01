pub(crate) mod admin;
pub(crate) mod admin_users;
pub mod ambient;
pub mod anim;
mod artwork;
pub(crate) mod avatars;
mod connect;
pub(crate) mod detail;
pub(crate) mod devices;
pub(crate) mod dialog;
pub(crate) mod direction;
pub mod downloads;
mod engine;
pub mod hero;
pub mod home;
pub(crate) mod item_menu;
pub mod live_tv;
mod local_playlist;
mod localization;
mod lyrics;
pub(crate) mod media_requests;
pub(crate) mod media_source;
pub(crate) mod metadata_editor;
pub mod music;
pub(crate) mod open_url;
mod people;
#[cfg(all(feature = "perf-bench", test))]
mod perf_bench;
pub mod photos;
pub mod playlists;
// Not drawn on any screen yet: the Settings "Switch profile" entry and the launch-time picker
// are wired in a later change. Only the unit tests use it until then.
#[allow(dead_code)]
pub mod profile_picker;
pub(crate) mod profiles_servers;
pub mod row;
pub(crate) mod screensaver;
pub(crate) mod search;
pub(crate) mod selection;
mod series;
mod series_memory;
mod server_discovery;
mod settings;
mod settings_input;
mod settings_media;
pub(crate) mod settings_parental;
pub(crate) mod skip_overrides;
pub(crate) mod status;
pub(crate) mod subtitle_search;
pub(crate) mod surprise_me;
pub(crate) mod syncplay;
mod update;

use crate::app::{
    AppView, BrowseContext, CatalogPlayedFilter, CatalogSort, ConnectionStatus, KattriApp,
    LibraryTab, Page, PlaybackUiPhase, duration_from_egui_time,
};
use crate::catalog::{MediaItem, MediaKind};
use crate::sign_in::{pending_code, status_text};
use crate::theme::{self, Palette};
use crate::ui::home::HomeAction;
use crate::ui::selection::LibrarySelection;
use crate::worker::HomeRowKind;
use egui::{self, Align, Align2, Color32, CornerRadius, FontId, RichText, Stroke};
use jellyfin_api::{ItemFilter, ItemSortOrder};
use kattri_client_core::focus::{FocusGraph, FocusId, NavAction};
use kattri_client_core::server_compat::{CompatibilityVerdict, ServerCompatibility};
use kattri_i18n::ids;
use std::time::Duration;

pub(crate) use localization::{text as ui_text, text_args as ui_text_args};

/// Applies the saved interface language before the first frame is drawn.
pub(crate) fn install_locale(tag: &str) {
    localization::install(tag);
}

/// Gives a control the accessible name the catalog holds for `id`. The visible label does not
/// change; only assistive technology reads the name.
fn with_access_name(response: egui::Response, kind: egui::Role, id: &str) -> egui::Response {
    let enabled = response.enabled();
    let name = ui_text(id).to_owned();
    response.widget_info(|| egui::WidgetInfo::labeled(kind, enabled, name.clone()));
    response
}

/// The catalog name of the library button a state panel shows for `action`, if any.
fn state_access_id(action: StateAction) -> Option<&'static str> {
    match action {
        StateAction::RetryItems => Some(ids::ACCESS_BROWSE_RETRY),
        StateAction::ClearCatalogFilters => Some(ids::ACCESS_BROWSE_CLEAR_FILTERS),
        StateAction::ClearSearch | StateAction::OpenHome => None,
    }
}

/// The accessible name for a control, read from the active catalog. A missing message falls
/// back to the English literal, so a raw id never reaches a screen reader.
fn accessible_name(id: &str, fallback: &'static str) -> String {
    let text = ui_text(id);
    if text == kattri_i18n::MISSING_TEXT {
        fallback.to_owned()
    } else {
        text.to_owned()
    }
}

/// Short label for a server compatibility verdict, used by the admin dashboard.
pub(crate) fn server_compat_label(verdict: CompatibilityVerdict) -> &'static str {
    match verdict {
        CompatibilityVerdict::Tested => ui_text(ids::SERVER_COMPAT_TESTED),
        CompatibilityVerdict::OlderThanTested => ui_text(ids::SERVER_COMPAT_OLDER),
        CompatibilityVerdict::NewerThanTested => ui_text(ids::SERVER_COMPAT_NEWER),
        CompatibilityVerdict::BelowMinimum => ui_text(ids::SERVER_COMPAT_BELOW_MINIMUM),
        CompatibilityVerdict::Unknown => ui_text(ids::SERVER_COMPAT_UNKNOWN),
    }
}

/// One-line compatibility notice for a server version. `None` inside the
/// tested range or once the viewer continued past this exact version; the
/// shipped policy never refuses a connection.
pub(crate) fn server_version_notice(version: Option<&str>, acknowledged: bool) -> Option<String> {
    let policy = ServerCompatibility::shipped();
    let assessment = policy.classify(version);
    // An old acknowledgment never hides a hard refusal.
    if acknowledged && assessment.verdict().can_continue_anyway() {
        return None;
    }
    let reported = assessment.parsed().map_or_else(
        || ui_text(ids::SHELL_SERVER_VERSION_UNKNOWN).to_owned(),
        ToString::to_string,
    );
    match assessment.verdict() {
        CompatibilityVerdict::Tested => None,
        CompatibilityVerdict::OlderThanTested => {
            let oldest = policy.oldest_tested().to_string();
            Some(ui_text_args(
                ids::CONNECT_WARNING_SERVER_VERSION_OLDER,
                &[("version", &reported), ("tested", &oldest)],
            ))
        }
        CompatibilityVerdict::NewerThanTested => {
            let newest = policy.max_tested().to_string();
            Some(ui_text_args(
                ids::CONNECT_WARNING_SERVER_VERSION_NEWER,
                &[("version", &reported), ("tested", &newest)],
            ))
        }
        CompatibilityVerdict::BelowMinimum => {
            let minimum = policy
                .minimum()
                .map(ToString::to_string)
                .unwrap_or_default();
            Some(ui_text_args(
                ids::CONNECT_WARNING_SERVER_VERSION_BELOW_MINIMUM,
                &[("version", &reported), ("minimum", &minimum)],
            ))
        }
        CompatibilityVerdict::Unknown => {
            Some(ui_text(ids::CONNECT_WARNING_SERVER_VERSION_UNKNOWN).to_owned())
        }
    }
}

thread_local! {
    static DETAIL_PANEL_STATE: std::cell::RefCell<Option<(egui::Id, detail::DetailPanel)>> =
        const { std::cell::RefCell::new(None) };
    static SERIES_PRESENTATION_STATE: std::cell::RefCell<Option<(egui::Id, series::SeriesPresentation)>> =
        const { std::cell::RefCell::new(None) };
}

/// Per-frame switches for [`move_media_focus`].
struct MediaFocusOptions<'a> {
    allow_key_repeat: bool,
    enter_content: bool,
    /// The top bar tab for the current view; Up from the first row moves focus to it.
    top_bar_tab: Option<&'a egui::Response>,
}

struct CardFocus {
    row: usize,
    id: FocusId,
    center_x: f32,
    focused: bool,
    response: egui::Response,
    home_poster: Option<(HomePosterGroup, usize)>,
    selection: HomeAction,
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum FocusActivation {
    Home(HomeAction),
    SearchShowAll(search::SearchGroup),
}

#[derive(Clone, Copy)]
pub(super) enum HomePosterGroup {
    Row(HomeRowKind),
}

struct ShelfContent<'a, I> {
    title: &'a str,
    description: &'a str,
    items: I,
    row: usize,
}

/// The fixed All items grouping, before the loaded items are filtered into it.
struct ShelfGroup {
    title: &'static str,
    description: &'static str,
    matches: fn(MediaKind) -> bool,
}

/// One All items shelf collected before it is drawn. Grouping first gives Shift extension and
/// Ctrl+A one displayed order across every shelf.
struct ShelfPlan<'a> {
    title: &'a str,
    description: &'a str,
    items: Vec<&'a MediaItem>,
    focus_row: usize,
}

/// Shared per-frame drawing state and the selection bookkeeping a shelf needs.
struct ShelfContext<'a> {
    entries: &'a mut Vec<CardFocus>,
    selected_item_id: Option<&'a str>,
    visible_artwork: &'a mut Vec<(String, String)>,
    selection: &'a mut LibrarySelection,
    /// Every displayed item id on the page, in shelf order, for Shift extension.
    selection_ids: &'a [&'a str],
    first_index: usize,
    focused_card: &'a mut Option<(usize, String)>,
}

struct CatalogView<'a> {
    colors: Palette,
    entries: &'a mut Vec<CardFocus>,
    selected_item_id: Option<&'a str>,
    focused_item_id: Option<&'a str>,
    visible_artwork: &'a mut Vec<(String, String)>,
    list_layout: bool,
    artwork_scale: f32,
    hide_unwatched_spoilers: bool,
    /// Ctrl/Space and Shift clicks update this model instead of opening a card.
    selection: &'a mut LibrarySelection,
    show_play_actions: bool,
    /// `Some(false)` for Play All, `Some(true)` for Shuffle.
    play_all_request: Option<bool>,
}

pub fn draw(root: &mut egui::Ui, app: &mut KattriApp, window_width: f32) {
    let photos_viewer_was_open = app.navigation.view == AppView::Library
        && app.navigation.page == Page::Photos
        && app.photo.selected_id.is_some();
    let ctx = root.ctx().clone();
    theme::set_current_preset(app.settings.settings().general.theme_preset);
    let colors = theme::palette();
    let mut gamepad_actions = if app.settings.settings().input.sdl_gamepad_enabled {
        crate::input::poll_gamepad(app.gamepad.as_mut()).unwrap_or_default()
    } else {
        Vec::new()
    };
    if std::mem::take(&mut app.browse_play_requested) {
        gamepad_actions.push(NavAction::PlayPause);
    }
    if !gamepad_actions.is_empty() {
        app.cancel_network_retry_for_user_action();
        let woke_screensaver = app.note_gamepad_activity();
        screensaver::consume_gamepad_wake_actions(&mut gamepad_actions, woke_screensaver);
    }
    // While a video fills the window the library page is hidden; the player takes the pad.
    if app.player_owns_input() {
        app.player_nav_actions.append(&mut gamepad_actions);
    }

    if app.saved_servers.has_pending_writes() {
        app.saved_servers.poll_ack_writes();
        if app.saved_servers.has_pending_writes() {
            root.ctx()
                .request_repaint_after(std::time::Duration::from_millis(100));
        }
    }
    app.request_custom_backdrop();
    let connected = matches!(app.connection, ConnectionStatus::Connected);
    let show_ambient = !connected
        || app.navigation.view == AppView::Home
        || app.browse.details.selected_item_id.is_some()
        || (app.navigation.view == AppView::Library
            && matches!(
                app.navigation.page,
                Page::Movies
                    | Page::Series
                    | Page::Music
                    | Page::Collections
                    | Page::Playlists
                    | Page::LiveTv
            ))
        || app.submitted_search.is_some();
    let bg_rect = root.content_rect();
    {
        let bg_painter = root.painter_at(bg_rect);
        bg_painter.rect_filled(bg_rect, 0.0, colors.background);
        if show_ambient {
            let backdrop = app.ambient_texture();
            if backdrop.is_none() {
                crate::ui::ambient::AmbientBackdrop::paint_fallback_glow(root, bg_rect, colors);
            }
            app.ambient_backdrop.paint(root, bg_rect, backdrop, colors);
            if !connected && backdrop.is_some() {
                bg_painter.rect_filled(bg_rect, 0.0, colors.background.gamma_multiply(0.78));
            } else if app.navigation.view == AppView::Library && backdrop.is_some() {
                bg_painter.rect_filled(bg_rect, 0.0, colors.background.gamma_multiply(0.68));
            }
        } else {
            crate::ui::ambient::AmbientBackdrop::paint_fallback_glow(root, bg_rect, colors);
        }
    }

    app.maybe_auto_check_releases();

    let nav_focus = egui::Panel::top("topbar")
        .exact_size(64.0)
        .frame(egui::Frame::new().fill(Color32::TRANSPARENT))
        .show(root, |ui| topbar(ui, app, colors))
        .inner;
    if app.tv_mode
        && app.navigation.view == AppView::Home
        && app.browse.details.selected_item_id.is_none()
        && app.person.selected.is_none()
        && has_server(&app.connection)
        && ctx.memory(|m| m.focused().is_none() && m.top_modal_layer().is_none())
        && !egui::Popup::is_any_open(&ctx)
        && app.open_dialog() == crate::app::OpenDialog::None
        && let Some(home) = nav_focus.responses.first()
    {
        home.request_focus();
    }

    // A version warning learned after connecting (an automatic saved sign-in,
    // or a server upgraded since the preview) is shown until dismissed.
    if let Some(advisory) = app.compat_advisory.clone() {
        egui::Panel::top("server_compat_banner")
            .exact_size(42.0)
            .frame(egui::Frame::new().fill(colors.surface()))
            .show(root, |ui| {
                ui.horizontal_centered(|ui| {
                    ui.add_space(24.0);
                    ui.label(
                        RichText::new(advisory.message.as_str())
                            .size(12.5)
                            .color(colors.warning),
                    );
                    ui.with_layout(egui::Layout::right_to_left(Align::Center), |ui| {
                        ui.add_space(24.0);
                        if ui.button("Dismiss").clicked() {
                            app.compat_advisory = None;
                        }
                    });
                });
            });
    }

    let showing_catalog_error_banner = app.browse.catalog_error.is_some()
        && (matches!(app.connection, ConnectionStatus::Connected)
            || (matches!(app.connection, ConnectionStatus::LibraryError(_))
                && app.server.is_some()))
        && app.navigation.view != AppView::Home
        && !matches!(
            app.navigation.page,
            Page::Settings
                | Page::Downloads
                | Page::LiveTv
                | Page::Dashboard
                | Page::SyncPlay
                | Page::Devices
                | Page::Requests
                | Page::Photos
        );
    if app.network_notice.is_some() && !showing_catalog_error_banner {
        egui::Panel::top("network_status_banner")
            .exact_size(42.0)
            .frame(egui::Frame::new().fill(colors.surface()))
            .show(root, |ui| status::show(ui, app, colors));
    } else if !app.update.banner_dismissed
        && let crate::worker::update::ReleaseCheckStatus::Newer {
            version,
            download_url: Some(download_url),
            sha256_url,
        } = app.update.release_check.clone()
    {
        egui::Panel::top("update_available_banner")
            .exact_size(40.0)
            .frame(egui::Frame::new().fill(colors.surface()))
            .show(root, |ui| {
                ui.horizontal_centered(|ui| {
                    ui.add_space(24.0);
                    let (status_text, progress, active_install) = match &app.update.release_install
                    {
                        crate::worker::update::ReleaseInstallStatus::Installing {
                            version,
                            stage,
                        } => {
                            let (label, fraction) = update::format_install_stage(version, stage);
                            (label, Some(fraction), true)
                        }
                        crate::worker::update::ReleaseInstallStatus::Launched { version } => (
                            format!("Installing Jetfin {version} — restarting automatically…"),
                            Some(Some(1.0)),
                            true,
                        ),
                        crate::worker::update::ReleaseInstallStatus::Opened { version } => (
                            format!("Opened the downloaded file for Jetfin {version}."),
                            None,
                            false,
                        ),
                        crate::worker::update::ReleaseInstallStatus::Failed { reason, .. } => {
                            (reason.clone(), None, false)
                        }
                        crate::worker::update::ReleaseInstallStatus::Idle => {
                            let label = if crate::worker::release_check::is_channel_switch(
                                &version,
                                env!("CARGO_PKG_VERSION"),
                            ) {
                                format!("Stable release {version} is available.")
                            } else if crate::worker::release_check::is_prerelease_version(&version)
                            {
                                format!("Dev / Nightly build {version} is available.")
                            } else {
                                format!("Jetfin {version} is available.")
                            };
                            (label, None, false)
                        }
                    };
                    ui.label(RichText::new(status_text).color(colors.text));
                    if let Some(fraction) = progress {
                        ui.add_space(10.0);
                        update::paint_update_progress_bar(ui, colors, fraction, 180.0, 7.0);
                    }
                    if sha256_url.is_some() && !active_install {
                        if let Some(label) = update::install_action(&version, env!("CARGO_PKG_VERSION"), &download_url) {
                            if ui.button(label).clicked() {
                                app.install_release();
                            }
                        } else {
                            ui.hyperlink_to("Download Stable", &download_url)
                                .on_hover_text("Back up profiles and uninstall the nightly before installing an older MSI.");
                        }
                    }
                    if !active_install && ui.button("Dismiss").clicked() {
                        app.update.banner_dismissed = true;
                    }
                });
            });
    }

    let enter_content = move_navigation_focus(&ctx, &nav_focus, app, &mut gamepad_actions);
    if app.tv_mode && (app.browse.details.selected_item_id.is_none() || enter_content) {
        ctx.data_mut(|data| data.remove::<egui::Id>(detail_entry_key()));
    }
    let topbar = nav_focus
        .responses
        .get(active_topbar_index(app, &nav_focus));
    // Keep each destination's scroll position independent; opening details starts at its title.
    // The sign-in page keeps its own scroll position: a browse page scrolled down would otherwise
    // clip the connect heading under the top bar when the session ends.
    let signed_in = matches!(
        app.connection,
        ConnectionStatus::LoadingItems | ConnectionStatus::Connected
    );
    let connecting = app.is_connect_screen();
    if connecting && root.ctx().content_rect().height() >= 504.0 {
        connect::footer(root, colors, app);
    }
    let content_scroll_id = egui::Id::unique((
        "library_content_scroll",
        (app.navigation.view, app.navigation.page),
        app.browse.details.selected_item_id.as_deref(),
        app.navigation.library_tab,
        signed_in,
    ));

    let (card_focus, visible_artwork, search_show_all_targets) = egui::CentralPanel::default()
        .frame(egui::Frame::new().fill(Color32::TRANSPARENT))
        .show(root, |ui| {
            let mut entries = Vec::new();
            let mut search_show_all_targets = Vec::new();
            let mut visible_artwork = Vec::new();

            // Settings keeps its navigation fixed while its content scrolls independently.
            if app.navigation.view == AppView::Library && app.navigation.page == Page::Settings {
                egui::Frame::new()
                    .inner_margin(egui::Margin::symmetric(24, 18))
                    .show(ui, |ui| {
                        settings::show(ui, app, colors, &mut gamepad_actions)
                    });
                return (entries, visible_artwork, search_show_all_targets);
            }
            egui::ScrollArea::vertical()
                .id_salt(content_scroll_id)
                .auto_shrink([false, false])
                .show(ui, |ui| {
                    ui.add_space(if connecting { 10.0 } else { 22.0 });
                    ui.with_layout(direction::horizontal(Align::Center), |ui| {
                        ui.add_space(24.0);
                        ui.with_layout(direction::vertical(), |ui| {
                            // A gutter on the far side that matches the near one.
                            ui.set_max_width((ui.available_width() - 24.0).max(240.0));
                            // Downloads are local, so the page is reachable and usable without
                            // a server connection. Everything on it reads the profile folder.
                            if app.navigation.view == AppView::Library
                                && app.navigation.page == Page::Downloads
                            {
                                downloads_page(ui, app, colors);
                                return;
                            }
                            match &app.connection {
                                ConnectionStatus::Disconnected { error } => {
                                    let error = error.clone();
                                    sign_in_form(ui, app, colors, error.as_deref());
                                }
                                ConnectionStatus::Connecting { message }
                                    if app.quick_connect.is_some() =>
                                {
                                    let message = message.clone();
                                    sign_in_form(ui, app, colors, None);
                                    ui.label(RichText::new(message).color(colors.muted));
                                }
                                ConnectionStatus::Connecting { message } => {
                                    let message = message.clone();
                                    connection_progress(ui, colors, &message);
                                }
                                ConnectionStatus::LoadingItems
                                    if app.navigation.view == AppView::Home =>
                                {
                                    render_connected(
                                        ui,
                                        app,
                                        colors,
                                        &mut entries,
                                        &mut search_show_all_targets,
                                        &mut visible_artwork,
                                        (&mut gamepad_actions, enter_content, topbar),
                                    );
                                }
                                ConnectionStatus::LoadingItems => {
                                    connection_progress(
                                        ui,
                                        colors,
                                        ui_text(ids::BROWSE_STATE_LOADING_FIRST_PAGE),
                                    );
                                }
                                ConnectionStatus::Connected => {
                                    render_connected(
                                        ui,
                                        app,
                                        colors,
                                        &mut entries,
                                        &mut search_show_all_targets,
                                        &mut visible_artwork,
                                        (&mut gamepad_actions, enter_content, topbar),
                                    );
                                }
                                ConnectionStatus::LibraryError(message) => {
                                    if app.server.is_some() {
                                        render_connected(
                                            ui,
                                            app,
                                            colors,
                                            &mut entries,
                                            &mut search_show_all_targets,
                                            &mut visible_artwork,
                                            (&mut gamepad_actions, enter_content, topbar),
                                        );
                                    } else {
                                        let message = message.clone();
                                        state_panel(
                                            ui,
                                            colors,
                                            ui_text(ids::BROWSE_ERROR_LOAD_FAILED),
                                            &message,
                                            Some((
                                                ui_text(ids::BROWSE_BUTTON_RETRY),
                                                StateAction::RetryItems,
                                            )),
                                            app,
                                        );
                                    }
                                }
                            }
                        });

                        ui.add_space(24.0);
                    });

                    ui.add_space(if connecting { 10.0 } else { 32.0 });
                });

            (entries, visible_artwork, search_show_all_targets)
        })
        .inner;
    app.request_visible_artwork(visible_artwork);
    let hover_now = ctx.input(|i| i.time);
    if app.navigation.view == AppView::Library && app.navigation.page.is_catalog() {
        let mut hovered_backdrop = None;
        let mut hover_source = BackdropHoverSource::Pointer;
        for entry in &card_focus {
            if (entry.focused || entry.response.hovered())
                && let HomeAction::Select(item_id) = &entry.selection
            {
                hovered_backdrop = app
                    .items
                    .iter()
                    .find(|item| &item.id == item_id)
                    .map(|item| item.backdrop_id.clone())
                    .or_else(|| Some(item_id.clone()));
                hover_source = if entry.focused {
                    BackdropHoverSource::Focus
                } else {
                    BackdropHoverSource::Pointer
                };
                break;
            }
        }
        apply_backdrop_hover(&ctx, app, hovered_backdrop, hover_source, hover_now);
    } else if app.navigation.view != AppView::Home {
        reset_backdrop_hover(&ctx, app);
    }
    if app.navigation.view == AppView::Library && app.navigation.page.is_catalog() {
        // Each card occupies 150 px plus the 6 px shelf gap. Treat the number
        // visible across this window as one row when scheduling the next page.
        let items_per_row = ((window_width - 80.0) / 156.0).floor().max(1.0) as usize;
        let grouped_home_catalog =
            app.navigation.page == Page::Home && app.submitted_search.is_none();
        for entry in &card_focus {
            if !entry.focused {
                continue;
            }
            if let HomeAction::Select(item_id) = &entry.selection {
                let index = if grouped_home_catalog {
                    // Home shelves regroup the source catalog by media kind. Card focus entries
                    // are appended by `shelf()` in the same order those cards are displayed.
                    displayed_catalog_item_index(
                        card_focus
                            .iter()
                            .filter_map(|entry| match &entry.selection {
                                HomeAction::Select(id) => Some(id.as_str()),
                                _ => None,
                            }),
                        item_id,
                    )
                } else {
                    // Typed catalog and search views keep the previous source-list indexing.
                    app.items.iter().position(|item| item.id == *item_id)
                };
                if let Some(index) = index {
                    app.maybe_request_next_catalog_page(index, items_per_row);
                    break;
                }
            }
        }
    }
    let allow_key_repeat = app.settings.settings().input.key_repeat;
    let top_bar_index = active_topbar_index(app, &nav_focus);
    let browse_play = take_gamepad_action(&mut gamepad_actions, &[NavAction::PlayPause]).is_some();
    if browse_play
        && connected
        && !app.player_owns_input()
        && !app.playback_busy()
        && !app.catalog_selection.is_active()
        && app.open_dialog() == crate::app::OpenDialog::None
        && !ctx.text_edit_focused()
        && !ctx.any_popup_open()
        && ctx.memory(|m| m.top_modal_layer().is_none())
        && let Some(id) = focused_play_target(&card_focus)
    {
        app.apply_home_action(HomeAction::Play(id));
    } else if let Some(target_id) = move_media_focus(
        &ctx,
        &card_focus,
        &mut app.focus_graph,
        &mut app.home,
        &mut gamepad_actions,
        MediaFocusOptions {
            allow_key_repeat,
            enter_content,
            top_bar_tab: nav_focus.responses.get(top_bar_index),
        },
    ) && let Some(action) =
        resolve_focus_activation(&target_id, &card_focus, &search_show_all_targets)
    {
        match action {
            FocusActivation::Home(action) => dispatch_home_action(&ctx, app, action),
            FocusActivation::SearchShowAll(group) => app.show_all_search_group(group),
        }
    }
    // Esc leaves selection mode instead of navigating back while a bulk selection is up.
    // Backspace still follows the profile's Back binding.
    if app.catalog_selection.is_active()
        && !ctx.egui_wants_keyboard_input()
        && ctx.input_mut(|input| input.consume_key(egui::Modifiers::NONE, egui::Key::Escape))
    {
        app.catalog_selection.clear();
    }
    // The active dialog owns Back, even when its focused field releases focus this frame.
    if ctx.memory(|m| m.top_modal_layer().is_none())
        && app.open_dialog() == crate::app::OpenDialog::None
    {
        handle_shell_action(&ctx, app, &mut gamepad_actions);
    }
    if photos_viewer_was_open
        && (app.navigation.view != AppView::Library
            || app.navigation.page != Page::Photos
            || app.photo.selected_id.is_none())
    {
        photos::stop_slideshow(&ctx);
    }
    if app.screensaver_active() {
        let reduced_motion = root.style().animation_time <= 0.0;
        screensaver::paint(
            &ctx,
            app.ambient_texture(),
            app.screensaver_animation_seconds(),
            reduced_motion,
        );
    }
}

fn displayed_catalog_item_index<'a>(
    displayed_item_ids: impl IntoIterator<Item = &'a str>,
    focused_item_id: &str,
) -> Option<usize> {
    displayed_item_ids
        .into_iter()
        .position(|item_id| item_id == focused_item_id)
}

#[cfg(test)]
mod catalog_prefetch_tests {
    use super::displayed_catalog_item_index;
    use kattri_client_core::paging::PagingState;

    #[test]
    fn interleaved_home_shelves_prefetch_by_displayed_position() {
        let mut catalog = Vec::new();
        for index in 1..=10 {
            catalog.push((format!("movie-{index}"), "movie"));
            catalog.push((format!("folder-{index}"), "folder"));
        }
        catalog.push(("movie-11".to_owned(), "movie"));

        let original_item_ids: Vec<_> = catalog.iter().map(|(id, _)| id.as_str()).collect();
        let mut displayed_item_ids: Vec<_> = catalog
            .iter()
            .filter(|(_, kind)| *kind == "movie")
            .map(|(id, _)| id.as_str())
            .collect();
        displayed_item_ids.extend(
            catalog
                .iter()
                .filter(|(_, kind)| *kind == "folder")
                .map(|(id, _)| id.as_str()),
        );

        let focused_item_id = "folder-7";
        let original_index = original_item_ids
            .iter()
            .position(|id| *id == focused_item_id)
            .expect("the focused item is in the source catalog");
        let displayed_index =
            displayed_catalog_item_index(displayed_item_ids.iter().copied(), focused_item_id)
                .expect("the focused item is in the rendered shelves");

        assert_eq!(original_index, 13);
        assert_eq!(displayed_index, 17);
        assert!(!PagingState::focus_within_prefetch_range(
            original_index,
            catalog.len(),
            3,
        ));
        assert!(PagingState::focus_within_prefetch_range(
            displayed_index,
            catalog.len(),
            3,
        ));
    }
}
/// What a top-bar tab opens: the Home view, a library page, or the More menu that holds the
/// pages without room in the strip.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum TopbarTarget {
    Home,
    Page(Page),
    More,
}

/// The top bar's focusable tabs, in strip order, with what each one opens.
pub(crate) struct TopbarTabs {
    responses: Vec<egui::Response>,
    targets: Vec<TopbarTarget>,
}

const TAB_GAP: f32 = 4.0;

/// egui queues spatial navigation before widgets consume their arrow keys.
/// When our graph chooses a destination, don't move again at end of frame.
fn focus_destination(response: &egui::Response) {
    response.ctx.memory_mut(|memory| {
        memory.move_focus(egui::FocusDirection::None);
        memory.request_focus(response.id);
    });
    response.ctx.request_repaint();
}

fn tv_focus_outline(ui: &egui::Ui, response: &egui::Response, radius: u8) {
    if response.has_focus() {
        ui.painter().rect_stroke(
            response.rect.expand(2.0),
            radius,
            Stroke::new(theme::FOCUS_RING_WIDTH, theme::palette().focus),
            egui::StrokeKind::Outside,
        );
    }
}

/// How many leading tabs fit in `available` points. When they do not all fit, room is kept for
/// a More button of `more_width`, so a tab is never drawn partly hidden.
fn visible_tab_count(widths: &[f32], available: f32, more_width: f32) -> usize {
    let total: f32 = widths.iter().map(|width| width + TAB_GAP).sum();
    if total <= available {
        return widths.len();
    }
    let mut used = more_width + TAB_GAP;
    let mut count = 0;
    for width in widths {
        if used + width + TAB_GAP > available {
            break;
        }
        used += width + TAB_GAP;
        count += 1;
    }
    count
}

/// Draws one text tab and returns its response.
fn topbar_tab(
    ui: &mut egui::Ui,
    label: &str,
    width: f32,
    font: &FontId,
    active: bool,
    colors: Palette,
) -> egui::Response {
    let (rect, response) = ui.allocate_exact_size(egui::vec2(width, 36.0), egui::Sense::click());
    let painter = ui.painter_at(rect);
    let radius = theme::corner_radius(theme::RADIUS_CONTROL);
    if active {
        painter.rect_filled(rect, radius, colors.active);
    } else if response.hovered() {
        painter.rect_filled(rect, radius, colors.hover);
    }
    if response.has_focus() {
        painter.rect_stroke(
            rect.shrink(1.0),
            radius,
            Stroke::new(theme::FOCUS_RING_WIDTH, colors.focus),
            egui::StrokeKind::Inside,
        );
    }
    painter.text(
        rect.center(),
        Align2::CENTER_CENTER,
        label,
        font.clone(),
        if active { colors.text } else { colors.muted },
    );
    let name = label.to_owned();
    response.widget_info(move || {
        egui::WidgetInfo::selected(egui::Role::Button, true, active, name.clone())
    });
    response
}

/// Apple TV style top bar: brand at the left, text tabs, search and profile at the right. The
/// same bar, search included, shows on every page. Tabs that do not fit move into a More menu.
/// Returns the strip's tabs in order (Home first) for keyboard and gamepad focus.
pub(crate) fn profile_menu_shows_settings(view: AppView, page: Page) -> bool {
    !(view == AppView::Library && page == Page::Settings)
}

pub(crate) fn profile_menu_shows_dashboard(
    view: AppView,
    page: Page,
    dashboard_enabled: bool,
) -> bool {
    dashboard_enabled && !(view == AppView::Library && page == Page::Dashboard)
}

fn topbar(ui: &mut egui::Ui, app: &mut KattriApp, colors: Palette) -> TopbarTabs {
    let top_rect = ui.max_rect();
    let top_alpha = if colors.background.r() > 128 {
        176
    } else {
        210
    };
    let top_color = Color32::from_rgba_unmultiplied(
        colors.background.r(),
        colors.background.g(),
        colors.background.b(),
        top_alpha,
    );
    let bottom_color = Color32::from_rgba_unmultiplied(
        colors.background.r(),
        colors.background.g(),
        colors.background.b(),
        0,
    );
    row::gradient_quad(
        ui.painter(),
        top_rect,
        [top_color, top_color, bottom_color, bottom_color],
    );
    let mut tabs_out = TopbarTabs {
        responses: Vec::new(),
        targets: Vec::new(),
    };
    let mut submit_search = false;
    let mut clear_search = false;
    let mut search_changed = false;
    let connected = has_server(&app.connection);
    if !connected {
        ui.painter().line_segment(
            [top_rect.left_bottom(), top_rect.right_bottom()],
            colors.rim(),
        );
    }
    ui.with_layout(direction::horizontal(Align::Center), |ui| {
        ui.add_space(20.0);
        app.ensure_brand_logo(ui.ctx());
        let brand_label = match app.settings.settings().general.brand_display {
            kattri_settings::BrandDisplay::Jetfin => "jetfin",
            kattri_settings::BrandDisplay::Jellyfin => ui_text(ids::SHELL_BRAND_NAME),
        };
        let brand = RichText::new(brand_label)
            .size(20.0)
            .strong()
            .color(colors.text);
        let button = if let Some(texture) = &app.brand_logo {
            egui::Button::image_and_text(
                egui::Image::new(texture).fit_to_exact_size(egui::vec2(26.0, 26.0)),
                brand,
            )
        } else {
            egui::Button::new(brand)
        };
        let response = ui.add(button.frame(false));
        if app.tv_mode {
            tv_focus_outline(ui, &response, 10);
        }
        response.widget_info(|| {
            egui::WidgetInfo::labeled(egui::Role::Button, true, ui_text(ids::SHELL_NAV_HOME))
        });
        if response.clicked() {
            app.set_view(AppView::Home);
        }
        if connected {
            tabs_out.responses.push(response);
            tabs_out.targets.push(TopbarTarget::Home);
        }
        let user_display = app
            .user_name
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| ui_text(ids::SHELL_PROFILE_MAIN))
            .to_owned();
        // The right side holds the search field, its Clear button while a search is open, and
        // the profile menu; the tabs get what is left.
        let search_width = (ui.available_width() * 0.28).clamp(140.0, 300.0);
        let searching =
            !app.search.query.is_empty() || app.submitted_search.is_some() || app.search.active;
        let clear_width = if searching {
            ui.painter()
                .layout_no_wrap(
                    ui_text(ids::BROWSE_BUTTON_CLEAR_SEARCH).to_owned(),
                    FontId::proportional(14.0),
                    colors.text,
                )
                .size()
                .x
                + 24.0
        } else {
            0.0
        };
        let profile_label_galley = ui.painter().layout_no_wrap(
            user_display.clone(),
            FontId::proportional(13.5),
            colors.text,
        );
        let pill_w = (24.0 + 8.0 + profile_label_galley.size().x + 22.0).max(88.0);
        // Keep local destinations reachable before a user chooses a server.
        let tab_pages: Vec<Page> = if connected {
            navigation_pages(app)
        } else {
            vec![Page::Downloads]
        };
        {
            let mut tabs: Vec<(String, TopbarTarget)> = Vec::new();
            for page in tab_pages {
                tabs.push((page.label().to_owned(), TopbarTarget::Page(page)));
            }
            if !connected {
                tabs.push((
                    ui_text(ids::CONNECT_SERVERS_TAB).to_owned(),
                    TopbarTarget::Home,
                ));
                tabs.push((
                    Page::Settings.label().to_owned(),
                    TopbarTarget::Page(Page::Settings),
                ));
            }
            let reserved = if connected {
                20.0 + pill_w + 12.0 + search_width + 12.0 + clear_width + 16.0
            } else {
                // No search field or profile pill is drawn while disconnected.
                36.0
            };
            let nav_width = (ui.available_width() - reserved).max(0.0);
            let measure = |label: &str, font: &FontId| {
                ui.painter()
                    .layout_no_wrap(label.to_owned(), font.clone(), colors.text)
                    .size()
                    .x
            };
            // Pick the roomiest size at which every tab fits; the tightest is the floor.
            let mut font = FontId::proportional(16.0);
            let mut padding = 28.0;
            for (size, pad) in [(16.0, 28.0), (15.0, 20.0), (14.0, 14.0), (13.0, 10.0)] {
                font = FontId::proportional(size);
                padding = pad;
                let total: f32 = tabs
                    .iter()
                    .map(|(label, _)| measure(label, &font) + pad + TAB_GAP)
                    .sum();
                if total <= nav_width {
                    break;
                }
            }
            let widths: Vec<f32> = tabs
                .iter()
                .map(|(label, _)| measure(label, &font) + padding)
                .collect();
            let more_label = format!("{}  ▾", ui_text(ids::SHELL_NAV_MORE));
            let more_width = measure(&more_label, &font) + padding;
            let shown = visible_tab_count(&widths, nav_width, more_width);
            let is_active = |target: TopbarTarget| match target {
                TopbarTarget::Home => connected && app.navigation.view == AppView::Home,
                TopbarTarget::Page(page) => {
                    app.navigation.view == AppView::Library && app.navigation.page == page
                }
                TopbarTarget::More => false,
            };
            let mut clicked = None;
            ui.allocate_ui_with_layout(
                egui::vec2(nav_width, 44.0),
                direction::horizontal(Align::Center),
                |ui| {
                    ui.set_clip_rect(ui.max_rect().intersect(ui.clip_rect()));
                    ui.spacing_mut().item_spacing.x = TAB_GAP;
                    for ((label, target), width) in tabs.iter().zip(&widths).take(shown) {
                        let response =
                            topbar_tab(ui, label, *width, &font, is_active(*target), colors);
                        if response.clicked() {
                            clicked = Some(*target);
                        }
                        tabs_out.responses.push(response);
                        tabs_out.targets.push(*target);
                    }
                    let overflow = &tabs[shown..];
                    if overflow.is_empty() {
                        return;
                    }
                    let overflow_active = overflow.iter().any(|(_, target)| is_active(*target));
                    let more =
                        topbar_tab(ui, &more_label, more_width, &font, overflow_active, colors);
                    egui::Popup::menu(&more).show(|ui| {
                        for (label, target) in overflow {
                            if ui
                                .selectable_label(is_active(*target), label.as_str())
                                .clicked()
                            {
                                clicked = Some(*target);
                                ui.close();
                            }
                        }
                    });
                    tabs_out.responses.push(more);
                    tabs_out.targets.push(TopbarTarget::More);
                },
            );
            match clicked {
                Some(TopbarTarget::Home) => app.set_view(AppView::Home),
                Some(TopbarTarget::Page(page)) => app.navigate_to(page),
                Some(TopbarTarget::More) | None => {}
            }
        }
        ui.with_layout(direction::trailing(Align::Center), |ui| {
            ui.add_space(20.0);
            let mut profile_button = None;
            if connected {
                let server_name = app.server.as_ref().map(|server| server.name.clone());
                let current_avatar = app
                    .saved_profiles
                    .avatar_for(app.server_url.trim(), &user_display);
                let custom_tex = match &current_avatar {
                    crate::saved_profiles::ProfileAvatar::CustomPath(path) => {
                        app.avatar_cache.get_or_load(ui.ctx(), path)
                    }
                    crate::saved_profiles::ProfileAvatar::Preset(_) => None,
                };
                let label_galley = profile_label_galley;
                let (pill_rect, pill_resp) =
                    ui.allocate_exact_size(egui::vec2(pill_w, 36.0), egui::Sense::click());
                if app.tv_mode {
                    tv_focus_outline(ui, &pill_resp, 20);
                    profile_button = Some(pill_resp.clone());
                }
                pill_resp.widget_info(|| {
                    egui::WidgetInfo::labeled(egui::Role::Button, true, ui_text(ids::ACCOUNT_TITLE))
                });
                let pill_fill = if pill_resp.hovered() {
                    colors.hover
                } else {
                    colors.raised
                };
                ui.painter()
                    .rect_filled(pill_rect, CornerRadius::same(18), pill_fill);
                ui.painter().rect_stroke(
                    pill_rect,
                    CornerRadius::same(18),
                    Stroke::new(1.0, colors.divider),
                    egui::StrokeKind::Inside,
                );
                let avatar_rect = egui::Rect::from_min_size(
                    egui::pos2(
                        direction::start_box_left(pill_rect, 6.0, 24.0),
                        pill_rect.center().y - 12.0,
                    ),
                    egui::vec2(24.0, 24.0),
                );
                avatars::paint_avatar(
                    ui.painter(),
                    avatar_rect,
                    &user_display,
                    &current_avatar,
                    custom_tex.as_ref(),
                    12.0,
                );
                let label_pos = if direction::is_rtl() {
                    egui::pos2(
                        avatar_rect.left() - 8.0 - label_galley.size().x,
                        pill_rect.center().y - label_galley.size().y * 0.5,
                    )
                } else {
                    egui::pos2(
                        avatar_rect.right() + 8.0,
                        pill_rect.center().y - label_galley.size().y * 0.5,
                    )
                };
                ui.painter().galley(label_pos, label_galley, colors.text);
                ui.painter().text(
                    egui::pos2(direction::end_x(pill_rect, 12.0), pill_rect.center().y),
                    egui::Align2::CENTER_CENTER,
                    "▾",
                    FontId::proportional(11.0),
                    colors.muted,
                );
                egui::Popup::menu(&pill_resp).show(|ui| {
                    ui.set_width((ui.ctx().content_rect().width() - 32.0).clamp(180.0, 260.0));
                    ui.spacing_mut().item_spacing.y = 4.0;
                    let menu_height = (ui.ctx().content_rect().height() - 100.0).max(120.0);
                    egui::ScrollArea::vertical()
                        .min_scrolled_height(menu_height)
                        .max_height(menu_height)
                        .show(ui, |ui| {
                            if let Some(name) = server_name {
                                ui.add_space(2.0);
                                ui.horizontal(|ui| {
                                    ui.add_space(10.0);
                                    ui.label(RichText::new(name).size(12.0).color(colors.muted));
                                });
                                item_menu::menu_separator(ui);
                            }
                            if app.can_switch_viewer(ui.ctx())
                                && item_menu::menu_row(ui, "Switch viewer").clicked()
                            {
                                app.switch_viewer(ui.ctx());
                                ui.close();
                                return;
                            }
                            if item_menu::menu_row(ui, "Profiles & Servers").clicked() {
                                profiles_servers::request_open(ui.ctx());
                                app.navigate_to(Page::Settings);
                                ui.close();
                            }
                            if item_menu::menu_row(ui, "Profile Avatar & Photo").clicked() {
                                app.avatar_custom_path_input = match &current_avatar {
                                    crate::saved_profiles::ProfileAvatar::CustomPath(path) => {
                                        path.clone()
                                    }
                                    _ => String::new(),
                                };
                                app.avatar_picker_open = true;
                                ui.close();
                            }
                            if item_menu::menu_row(ui, ui_text(ids::QUICK_CONNECT_APPROVAL_TITLE))
                                .clicked()
                            {
                                app.quick_connect_authorizer_open = true;
                                ui.close();
                            }
                            if item_menu::menu_row(ui, ui_text(ids::ACCOUNT_TITLE)).clicked() {
                                app.open_account_preferences(None);
                                ui.close();
                            }
                            // No Settings entry while Settings is already open: it would only navigate to
                            // the page the viewer is looking at.
                            if profile_menu_shows_settings(app.navigation.view, app.navigation.page)
                                && item_menu::menu_row(ui, Page::Settings.label()).clicked()
                            {
                                app.navigate_to(Page::Settings);
                                ui.close();
                            }
                            // The manager's own window replaces this entry while it is open.
                            if app.user_is_admin
                                && !app.metadata_manager_open
                                && item_menu::menu_row(ui, ui_text(ids::METADATA_MANAGER)).clicked()
                            {
                                app.load_metadata_manager("", 0);
                                ui.close();
                            }
                            if profile_menu_shows_dashboard(
                                app.navigation.view,
                                app.navigation.page,
                                app.dashboard_enabled(),
                            ) && item_menu::menu_row(ui, Page::Dashboard.label()).clicked()
                            {
                                app.navigate_to(Page::Dashboard);
                                ui.close();
                            }
                            item_menu::menu_separator(ui);
                            #[cfg(not(target_os = "android"))]
                            {
                                let tv_label = if app.tv_mode {
                                    "Switch to Desktop Mode"
                                } else {
                                    "Switch to TV Mode"
                                };
                                if item_menu::menu_row(ui, tv_label).clicked() {
                                    app.toggle_tv_mode();
                                    ui.close();
                                }
                            }
                            if item_menu::menu_row(ui, ui_text(ids::OPEN_URL_MENU)).clicked() {
                                app.open_stream_address_dialog();
                                ui.close();
                            }
                            if app.navigation.view == AppView::Home
                                && item_menu::menu_row(ui, ui_text(ids::HOME_BUTTON_REFRESH))
                                    .clicked()
                            {
                                app.apply_home_action(home::HomeAction::Refresh);
                                ui.close();
                            }
                            if item_menu::menu_row(ui, ui_text(ids::ACCESS_NAV_DISCONNECT))
                                .clicked()
                            {
                                app.disconnect();
                                ui.close();
                            }
                        });
                });
            }
            if connected {
                let search_width = search_width.min((ui.available_width() - 12.0).max(80.0));
                let (leading, trailing) = (36_i8, if searching { 34_i8 } else { 14 });
                let (margin_left, margin_right) = if direction::is_rtl() {
                    (trailing, leading)
                } else {
                    (leading, trailing)
                };
                let search_id = egui::Id::unique("topbar-search");
                // The on-screen keyboard consumes arrows while open. When closed,
                // the remote should be able to leave Search in either direction.
                if app.tv_mode
                    && ui.memory(|m| m.has_focus(search_id))
                    && !egui::Popup::is_any_open(ui.ctx())
                    && let Some(action) = crate::input::take_action(
                        ui.ctx(),
                        &[NavAction::Left, NavAction::Right],
                        app.settings.settings().input.key_repeat,
                    )
                    && let Some(next) = if direction::logical(action) == NavAction::Left {
                        tabs_out.responses.last()
                    } else {
                        profile_button.as_ref()
                    }
                {
                    focus_destination(next);
                }
                let search = ui.add_sized(
                    [search_width, 36.0],
                    egui::TextEdit::singleline(&mut app.search.query)
                        // The TV keyboard dock changes auto IDs; keep this editor's focus stable.
                        .id(search_id)
                        .hint_text(ui_text(ids::BROWSE_SEARCH_HINT))
                        .align(direction::text_edit_anchor())
                        .margin(egui::Margin {
                            left: margin_left,
                            right: margin_right,
                            top: 9,
                            bottom: 9,
                        }),
                );
                if search.has_focus() {
                    #[cfg(target_os = "android")]
                    ui.ctx().data_mut(|d| {
                        d.insert_temp(
                            egui::Id::unique("tv_active_text_preview"),
                            ("Search".to_owned(), app.search.query.clone(), None::<usize>),
                        );
                    });
                }
                search_icon(ui.painter(), search.rect, colors.muted);
                search_changed = search.changed();
                search.widget_info(|| {
                    egui::WidgetInfo::labeled(
                        egui::Role::TextInput,
                        true,
                        ui_text(ids::ACCESS_BROWSE_SEARCH_FIELD),
                    )
                });
                submit_search |=
                    search.lost_focus() && ui.input(|input| input.key_pressed(egui::Key::Enter));
                if searching {
                    let clear_rect = egui::Rect::from_center_size(
                        egui::pos2(direction::end_x(search.rect, 16.0), search.rect.center().y),
                        egui::vec2(22.0, 22.0),
                    );
                    let clear_resp = with_access_name(
                        ui.interact(
                            clear_rect,
                            ui.scope_id().with("topbar_search_clear"),
                            egui::Sense::click(),
                        ),
                        egui::Role::Button,
                        ids::ACCESS_BROWSE_SEARCH_CLEAR,
                    );
                    ui.painter().text(
                        clear_rect.center(),
                        egui::Align2::CENTER_CENTER,
                        "✕",
                        FontId::proportional(12.0),
                        if clear_resp.hovered() {
                            colors.text
                        } else {
                            colors.muted
                        },
                    );
                    if clear_resp.clicked() {
                        clear_search = true;
                    }
                    if app.tv_mode {
                        tv_focus_outline(ui, &clear_resp, 8);
                    }
                }
            }
        });
    });
    if connected && app.avatar_picker_open {
        avatar_picker_window(ui.ctx(), app, colors);
    }
    if connected && app.user_is_admin && app.metadata_manager_open {
        metadata_manager_window(ui.ctx(), app);
    }
    if connected && app.account_preferences_open {
        account_preferences_window(ui.ctx(), app);
    }
    if connected && app.quick_connect_authorizer_open {
        let open = dialog::show(
            ui.ctx(),
            "quick-connect-authorize",
            ui_text(ids::QUICK_CONNECT_APPROVAL_TITLE),
            404.0,
            |ui| {
                ui.label(ui_text(ids::QUICK_CONNECT_APPROVAL_HELP));
                let confirm = kattri_client_core::quick_connect_poll::PairingConfirmation {
                    server_name: app
                        .server
                        .as_ref()
                        .map(|s| s.name.clone())
                        .unwrap_or_default(),
                    server_host: app.server_url.trim().to_owned(),
                    user_name: app.user_name.clone().unwrap_or_default(),
                };
                ui.label(
                    RichText::new(confirm.prompt_line())
                        .size(12.5)
                        .color(colors.muted),
                );
                let pending = app
                    .quick_connect_approval
                    .is_some_and(|(_, result)| result.is_none());
                let code_resp = ui.add_enabled(
                    !pending,
                    egui::TextEdit::singleline(&mut *app.quick_connect_approval_code)
                        .id(egui::Id::unique("quick-connect-approval-code"))
                        .char_limit(6)
                        .desired_width(f32::INFINITY)
                        .font(egui::TextStyle::Monospace)
                        .margin(egui::Margin::symmetric(12, 10))
                        .hint_text(ui_text(ids::QUICK_CONNECT_APPROVAL_CODE)),
                );
                code_resp.widget_info(|| {
                    egui::WidgetInfo::labeled(
                        egui::Role::TextInput,
                        !pending,
                        ui_text(ids::QUICK_CONNECT_APPROVAL_CODE),
                    )
                });
                let valid = app.quick_connect_approval_code.len() == 6
                    && app
                        .quick_connect_approval_code
                        .bytes()
                        .all(|byte| byte.is_ascii_digit());
                let submit_enter = !pending
                    && valid
                    && code_resp.lost_focus()
                    && ui.input(|input| input.key_pressed(egui::Key::Enter));
                if submit_enter
                    || ui
                        .add_enabled(
                            !pending && valid,
                            dialog::primary(ui_text(ids::QUICK_CONNECT_APPROVAL_SUBMIT)),
                        )
                        .clicked()
                {
                    let code = std::mem::take(&mut app.quick_connect_approval_code);
                    app.approve_quick_connect(code);
                }
                match app.quick_connect_approval {
                    Some((_, None)) => {
                        ui.spinner();
                    }
                    Some((_, Some(Ok(true)))) => {
                        ui.label(ui_text(ids::QUICK_CONNECT_APPROVAL_SUCCESS));
                    }
                    Some((_, Some(Ok(false)))) => {
                        ui.label(ui_text(ids::QUICK_CONNECT_APPROVAL_FAILURE));
                    }
                    Some((_, Some(Err(error)))) => {
                        ui.label(status::message(error));
                    }
                    None => {}
                }
            },
        );
        app.quick_connect_authorizer_open = open;
        if !app.quick_connect_authorizer_open {
            app.quick_connect_approval_code = Default::default();
        }
    }
    let search_now = duration_from_egui_time(ui.ctx().input(|input| input.time));
    if clear_search {
        app.clear_search(search_now);
    } else if submit_search || search_changed {
        if app.navigation.view == AppView::Home {
            app.set_view(AppView::Library);
            app.navigation.page = Page::Home;
        } else if !shows_search_results(app.navigation.page) {
            // Pages that are not item grids have no place for results, so the search opens the
            // full catalog. Keep the typed text, which leaving the page clears.
            let query = std::mem::take(&mut app.search.query);
            app.navigate_to(Page::Home);
            app.search.query = query;
        }
        app.submit_search(search_now);
        ui.ctx()
            .request_repaint_after(std::time::Duration::from_millis(300));
    }
    tabs_out
}

/// One row's label. A bare name is ambiguous for seasons and episodes, so the label carries the
/// series and the episode numbering when the server sends them.
fn metadata_row_label(item: &jellyfin_api::BaseItemDto) -> String {
    let name = item.name.trim();
    let series = item
        .series_name
        .as_deref()
        .map(str::trim)
        .filter(|series| !series.is_empty());
    match (item.item_type.as_deref(), series) {
        (Some("Episode"), Some(series)) => match (item.parent_index_number, item.index_number) {
            (Some(season), Some(episode)) => {
                format!("{series} · S{season:02}E{episode:02} · {name}")
            }
            _ => format!("{series} · {name}"),
        },
        (Some("Season"), Some(series)) => format!("{series} · {name}"),
        _ => name.to_owned(),
    }
}

fn metadata_manager_window(ctx: &egui::Context, app: &mut KattriApp) {
    let colors = crate::theme::active_palette();
    let id = egui::Id::unique("metadata-manager-search");
    let (mut draft, mut submitted, mut requested_offset): (String, String, u32) =
        ctx.data(|data| data.get_temp(id)).unwrap_or_default();
    let mut load = None;
    let mut edit = None;
    let mut open = dialog::show(
        ctx,
        "metadata-manager",
        ui_text(ids::METADATA_MANAGER),
        540.0,
        |ui| {
            ui.horizontal(|ui| {
                let field = ui.add(
                    egui::TextEdit::singleline(&mut draft)
                        .id(egui::Id::unique("metadata-manager-search-input"))
                        .desired_width((ui.available_width() - 120.0).max(80.0))
                        .hint_text(ui_text(ids::METADATA_FIND))
                        .char_limit(128),
                );
                field.widget_info(|| {
                    egui::WidgetInfo::labeled(
                        egui::Role::TextInput,
                        true,
                        ui_text(ids::METADATA_FIND),
                    )
                });
                if ui
                    .add(dialog::primary(ui_text(ids::METADATA_SEARCH)))
                    .clicked()
                    || (field.lost_focus() && ui.input(|input| input.key_pressed(egui::Key::Enter)))
                {
                    submitted.clone_from(&draft);
                    load = Some(0);
                }
            });
            // The kind filter is the difference between a usable list and a wall of "Season 1":
            // it also re-runs the current search so the page and the filter never disagree.
            ui.horizontal(|ui| {
                ui.label(RichText::new("Show").color(colors.muted));
                let mut kind = app.metadata_manager_kind;
                egui::ComboBox::from_id_salt("metadata_kind")
                    .width(150.0)
                    .selected_text(kind.label())
                    .show_ui(ui, |ui| {
                        for option in crate::app::MetadataManagerKind::ALL {
                            ui.selectable_value(&mut kind, option, option.label());
                        }
                    });
                if kind != app.metadata_manager_kind {
                    app.metadata_manager_kind = kind;
                    load = Some(0);
                }
                if let Some(Ok(page)) = &app.metadata_manager_result
                    && let Some(total) = page.total_record_count
                {
                    ui.weak(format!("{total} items"));
                }
            });
            match &app.metadata_manager_result {
                None => {
                    ui.spinner();
                }
                Some(Err(error)) => {
                    ui.label(status::message(*error));
                    if ui.button(ui_text(ids::METADATA_RETRY)).clicked() {
                        load = Some(requested_offset);
                    }
                }
                Some(Ok(page)) => {
                    if page.items.is_empty() {
                        ui.label(ui_text(ids::METADATA_EMPTY));
                    }
                    egui::ScrollArea::vertical()
                        .min_scrolled_height(380.0)
                        .max_height(380.0)
                        .show(ui, |ui| {
                            for item in &page.items {
                                let label = metadata_row_label(item);
                                ui.push_id(&item.id, |ui| {
                                    ui.horizontal(|ui| {
                                        if ui
                                            .add(
                                                egui::Button::new(RichText::new(&label).size(13.5))
                                                    .frame(false),
                                            )
                                            .clicked()
                                        {
                                            edit = Some((item.id.clone(), item.name.clone()));
                                        }
                                        ui.with_layout(
                                            direction::trailing(egui::Align::Center),
                                            |ui| {
                                                if let Some(kind) = &item.item_type {
                                                    ui.weak(kind);
                                                }
                                            },
                                        );
                                    });
                                });
                            }
                        });
                    ui.horizontal(|ui| {
                        if ui
                            .add_enabled(
                                page.start_index > 0,
                                egui::Button::new(ui_text(ids::METADATA_PREVIOUS)),
                            )
                            .clicked()
                        {
                            load = Some(page.start_index.saturating_sub(50));
                        }
                        let next = page.start_index.saturating_add(page.items.len() as u32);
                        let more = !page.items.is_empty()
                            && page
                                .total_record_count
                                .map_or(page.items.len() == 50, |total| next < total);
                        if ui
                            .add_enabled(more, egui::Button::new(ui_text(ids::METADATA_NEXT)))
                            .clicked()
                        {
                            load = Some(next);
                        }
                    });
                }
            }
        },
    );
    if let Some(offset) = load {
        requested_offset = offset;
        app.load_metadata_manager(&submitted, offset);
    }
    if let Some((id, title)) = edit {
        app.edit_managed_metadata(id, title);
        open = false;
    }
    app.metadata_manager_open = open;
    ctx.data_mut(|data| {
        if open {
            data.insert_temp(id, (draft, submitted, requested_offset));
        } else {
            data.remove::<(String, String, u32)>(id);
        }
    });
}

/// Editable server-account preferences. Everything here lives on the Jellyfin user, so the form
/// edits a local draft and Save patches only the changed fields through the API.
fn account_preferences_window(ctx: &egui::Context, app: &mut KattriApp) {
    let colors = crate::theme::active_palette();
    let id = egui::Id::unique("account-preferences-draft");
    let mut save = None;
    let open = dialog::show(
        ctx,
        "account-preferences",
        ui_text(ids::ACCOUNT_TITLE),
        460.0,
        |ui| {
            if let Some(name) = app.user_name.as_deref() {
                ui.label(RichText::new(name).size(16.0).strong().color(colors.text));
            }
            ui.label(ui_text(ids::ACCOUNT_HELP));
            if app.account_preferences_saved {
                ui.label(if matches!(app.account_preferences, Some(Err(_))) {
                    ui_text(ids::ACCOUNT_SAVED_RELOAD_FAILED)
                } else {
                    ui_text(ids::ACCOUNT_SAVED)
                });
            }
            match &app.account_preferences {
                None => {
                    ui.spinner();
                }
                Some(Err(error)) => {
                    ui.label(status::message(*error));
                }
                Some(Ok(None)) => {
                    ui.label(ui_text(ids::ACCOUNT_UNAVAILABLE));
                }
                Some(Ok(Some(prefs))) => {
                    let mut draft = ctx
                        .data(|data| data.get_temp::<AccountDraft>(id))
                        .unwrap_or_else(|| AccountDraft::from(prefs));
                    egui::Grid::new("server-account-preferences")
                        .num_columns(2)
                        .spacing([14.0, 10.0])
                        .show(ui, |ui| {
                            ui.label(ui_text(ids::ACCOUNT_AUDIO));
                            ui.add(
                                egui::TextEdit::singleline(&mut draft.audio_language)
                                    .id(egui::Id::unique("account-audio-language"))
                                    .hint_text("eng")
                                    .desired_width(140.0)
                                    .char_limit(16),
                            );
                            ui.end_row();
                            ui.label(ui_text(ids::ACCOUNT_SUBTITLE));
                            ui.add(
                                egui::TextEdit::singleline(&mut draft.subtitle_language)
                                    .id(egui::Id::unique("account-subtitle-language"))
                                    .hint_text("eng")
                                    .desired_width(140.0)
                                    .char_limit(16),
                            );
                            ui.end_row();
                            ui.label(ui_text(ids::ACCOUNT_MODE));
                            egui::ComboBox::from_id_salt("account-subtitle-mode")
                                .width(160.0)
                                .selected_text(if draft.subtitle_mode.is_empty() {
                                    ui_text(ids::ACCOUNT_UNSET).to_owned()
                                } else {
                                    draft.subtitle_mode.clone()
                                })
                                .show_ui(ui, |ui| {
                                    for mode in SUBTITLE_MODES {
                                        ui.selectable_value(
                                            &mut draft.subtitle_mode,
                                            mode.to_owned(),
                                            mode,
                                        );
                                    }
                                });
                            ui.end_row();
                            ui.label(ui_text(ids::ACCOUNT_DEFAULT_AUDIO));
                            ui.checkbox(&mut draft.play_default_audio_track, "");
                            ui.end_row();
                            ui.label(ui_text(ids::ACCOUNT_HIDE_PLAYED));
                            ui.checkbox(&mut draft.hide_played_in_latest, "");
                            ui.end_row();
                            ui.label(ui_text(ids::ACCOUNT_MISSING));
                            ui.checkbox(&mut draft.display_missing_episodes, "");
                            ui.end_row();
                        });
                    ui.add_space(10.0);
                    ui.horizontal(|ui| {
                        let dirty = draft.differs_from(prefs);
                        if ui
                            .add_enabled(dirty, dialog::primary(ui_text(ids::ACCOUNT_SAVE)))
                            .on_hover_text(ui_text(ids::ACCOUNT_SAVE_HELP))
                            .clicked()
                        {
                            save = Some(draft.to_preferences());
                        }
                        if !dirty {
                            ui.weak("Nothing changed yet");
                        }
                    });
                    ctx.data_mut(|data| data.insert_temp(id, draft));
                }
            }
            if app.account_preferences.is_some()
                && ui.button(ui_text(ids::ACCOUNT_RELOAD)).clicked()
            {
                ctx.data_mut(|data| data.remove::<AccountDraft>(id));
                app.open_account_preferences(None);
            }
        },
    );
    if let Some(preferences) = save {
        ctx.data_mut(|data| data.remove::<AccountDraft>(id));
        app.open_account_preferences(Some(preferences));
    }
    if !open {
        ctx.data_mut(|data| data.remove::<AccountDraft>(id));
    }
    app.account_preferences_open = open;
}

/// Jellyfin's `SubtitlePlaybackMode` values, in the order users expect to see them.
const SUBTITLE_MODES: [&str; 5] = ["Default", "Always", "Smart", "OnlyForced", "None"];

/// Editable copy of the account preferences, so typing never mutates the loaded snapshot.
#[derive(Clone, PartialEq)]
struct AccountDraft {
    audio_language: String,
    subtitle_language: String,
    subtitle_mode: String,
    play_default_audio_track: bool,
    hide_played_in_latest: bool,
    display_missing_episodes: bool,
}

impl AccountDraft {
    fn from(prefs: &jellyfin_api::AccountPreferences) -> Self {
        Self {
            audio_language: prefs.audio_language_preference.clone().unwrap_or_default(),
            subtitle_language: prefs
                .subtitle_language_preference
                .clone()
                .unwrap_or_default(),
            subtitle_mode: prefs.subtitle_mode.clone().unwrap_or_default(),
            play_default_audio_track: prefs.play_default_audio_track.unwrap_or(true),
            hide_played_in_latest: prefs.hide_played_in_latest.unwrap_or(false),
            display_missing_episodes: prefs.display_missing_episodes.unwrap_or(false),
        }
    }

    fn differs_from(&self, prefs: &jellyfin_api::AccountPreferences) -> bool {
        self != &Self::from(prefs)
    }

    /// Only the fields on this form; the API patches them into the account's configuration.
    fn to_preferences(&self) -> jellyfin_api::AccountPreferences {
        let text = |value: &str| {
            let trimmed = value.trim();
            (!trimmed.is_empty()).then(|| trimmed.to_owned())
        };
        jellyfin_api::AccountPreferences {
            audio_language_preference: text(&self.audio_language),
            subtitle_language_preference: text(&self.subtitle_language),
            subtitle_mode: text(&self.subtitle_mode),
            play_default_audio_track: Some(self.play_default_audio_track),
            hide_played_in_latest: Some(self.hide_played_in_latest),
            display_missing_episodes: Some(self.display_missing_episodes),
        }
    }
}

/// Whether `page` draws search results in place of its own content.
fn shows_search_results(page: Page) -> bool {
    page.is_catalog() && !matches!(page, Page::Photos | Page::Playlists)
}

/// Index in the top bar's tabs of the tab for the current view, so focus can return to it: the
/// More button when the current page is in its menu.
fn active_topbar_index(app: &KattriApp, tabs: &TopbarTabs) -> usize {
    let current = if app.navigation.view == AppView::Home {
        TopbarTarget::Home
    } else {
        TopbarTarget::Page(app.navigation.page)
    };
    tabs.targets
        .iter()
        .position(|target| *target == current)
        .or_else(|| {
            tabs.targets
                .iter()
                .position(|target| *target == TopbarTarget::More)
        })
        .unwrap_or(0)
}

/// A magnifier drawn inside the start padding of the search field.
fn search_icon(painter: &egui::Painter, field: egui::Rect, color: Color32) {
    let center = egui::pos2(direction::start_x(field, 18.0), field.center().y - 1.0);
    let stroke = Stroke::new(1.6, color);
    painter.circle_stroke(center, 5.5, stroke);
    let dx = if direction::is_rtl() { -1.0 } else { 1.0 };
    painter.line_segment(
        [
            center + egui::vec2(4.0 * dx, 4.0),
            center + egui::vec2(8.0 * dx, 8.0),
        ],
        stroke,
    );
}

#[cfg_attr(not(test), allow(dead_code))]
// Vector icons stay sharp at every UI scale without relying on symbol-font coverage.
fn navigation_icon(painter: &egui::Painter, center: egui::Pos2, page: Page, color: Color32) {
    let stroke = Stroke::new(1.6, color);
    let point = |x, y| center + egui::vec2(x, y);
    let line = |a: [f32; 2], b: [f32; 2]| {
        painter.line_segment([point(a[0], a[1]), point(b[0], b[1])], stroke);
    };
    let outline = |min: [f32; 2], max: [f32; 2]| {
        painter.rect_stroke(
            egui::Rect::from_min_max(point(min[0], min[1]), point(max[0], max[1])),
            CornerRadius::same(2),
            stroke,
            egui::StrokeKind::Inside,
        );
    };
    match page {
        Page::Home => {
            for x in [-8.0, 1.0] {
                for y in [-8.0, 1.0] {
                    outline([x, y], [x + 7.0, y + 7.0]);
                }
            }
        }
        Page::Movies => {
            outline([-9.0, -7.0], [9.0, 7.0]);
            for x in [-5.0, 5.0] {
                line([x, -7.0], [x, 7.0]);
            }
            for y in [-2.0, 3.0] {
                line([-9.0, y], [-5.0, y]);
                line([5.0, y], [9.0, y]);
            }
        }
        Page::Series => {
            outline([-9.0, -8.0], [6.0, 4.0]);
            outline([-5.0, -4.0], [9.0, 8.0]);
        }
        Page::Music => {
            line([-3.0, 5.0], [-3.0, -6.0]);
            line([-3.0, -6.0], [7.0, -8.0]);
            line([7.0, -8.0], [7.0, 3.0]);
            painter.circle_filled(point(-5.0, 6.0), 3.0, color);
            painter.circle_filled(point(5.0, 4.0), 3.0, color);
        }
        Page::Collections => {
            outline([-9.0, -4.0], [5.0, 8.0]);
            line([-6.0, -7.0], [8.0, -7.0]);
            line([8.0, -7.0], [8.0, 5.0]);
        }
        Page::MusicVideos => {
            outline([-9.0, -7.0], [9.0, 7.0]);
            line([1.0, 3.0], [1.0, -4.0]);
            line([1.0, -4.0], [5.0, -3.0]);
            painter.circle_filled(point(-1.0, 3.0), 2.0, color);
        }
        Page::HomeVideos => {
            outline([-9.0, -5.0], [3.0, 6.0]);
            line([3.0, -1.0], [9.0, -5.0]);
            line([9.0, -5.0], [9.0, 6.0]);
            line([9.0, 6.0], [3.0, 2.0]);
        }
        Page::Books => {
            outline([-8.0, -8.0], [7.0, 8.0]);
            line([-5.0, -8.0], [-5.0, 8.0]);
            line([-2.0, -4.0], [4.0, -4.0]);
        }
        Page::Photos => {
            outline([-9.0, -6.0], [9.0, 7.0]);
            painter.circle_stroke(point(4.0, -2.0), 2.0, stroke);
            line([-7.0, 5.0], [-2.0, 0.0]);
            line([-2.0, 0.0], [2.0, 4.0]);
            line([2.0, 4.0], [5.0, 1.0]);
            line([5.0, 1.0], [8.0, 4.0]);
        }
        Page::Playlists => {
            for y in [-6.0, 0.0, 6.0] {
                line([-8.0, y], [1.0, y]);
            }
            line([5.0, -3.0], [9.0, 0.0]);
            line([9.0, 0.0], [5.0, 3.0]);
            line([5.0, 3.0], [5.0, -3.0]);
        }
        Page::Downloads => {
            line([0.0, -8.0], [0.0, 3.0]);
            line([-4.0, -1.0], [0.0, 3.0]);
            line([0.0, 3.0], [4.0, -1.0]);
            line([-8.0, 4.0], [-8.0, 8.0]);
            line([-8.0, 8.0], [8.0, 8.0]);
            line([8.0, 8.0], [8.0, 4.0]);
        }
        Page::LiveTv => {
            outline([-9.0, -4.0], [9.0, 8.0]);
            line([-5.0, -9.0], [0.0, -4.0]);
            line([0.0, -4.0], [5.0, -9.0]);
        }
        Page::Dashboard => {
            line([-9.0, 8.0], [9.0, 8.0]);
            for (x, top) in [(-6.0, -2.0), (-1.0, -7.0), (4.0, -4.0)] {
                outline([x, top], [x + 3.0, 8.0]);
            }
        }
        Page::SyncPlay => {
            painter.circle_stroke(point(-4.0, -3.0), 4.0, stroke);
            painter.circle_stroke(point(5.0, -3.0), 4.0, stroke);
            line([-10.0, 8.0], [-8.0, 3.0]);
            line([-8.0, 3.0], [-3.0, 1.0]);
            line([-3.0, 1.0], [0.0, 3.0]);
            line([0.0, 3.0], [3.0, 1.0]);
            line([3.0, 1.0], [8.0, 3.0]);
            line([8.0, 3.0], [10.0, 8.0]);
        }
        Page::Devices => {
            // A TV beside a phone: the two endpoints a remote command joins.
            outline([-9.0, -8.0], [1.0, 2.0]);
            line([-9.0, 5.0], [1.0, 5.0]);
            line([-4.0, 2.0], [-4.0, 5.0]);
            outline([3.0, -2.0], [9.0, 8.0]);
            line([5.0, 5.0], [7.0, 5.0]);
        }
        Page::Requests => {
            // An inbox with a check: requests waiting to be managed.
            outline([-9.0, -6.0], [9.0, 7.0]);
            line([-9.0, -6.0], [-4.0, 1.0]);
            line([-4.0, 1.0], [4.0, 1.0]);
            line([4.0, 1.0], [9.0, -6.0]);
            line([-3.0, 3.0], [-0.5, 5.0]);
            line([-0.5, 5.0], [4.0, 0.0]);
        }
        Page::Settings => {
            painter.circle_stroke(center, 5.5, stroke);
            painter.circle_stroke(center, 2.0, stroke);
            for index in 0..8 {
                let direction = egui::Vec2::angled(index as f32 * std::f32::consts::TAU / 8.0);
                painter.line_segment([center + direction * 6.0, center + direction * 9.0], stroke);
            }
        }
    }
}

#[cfg(test)]
mod navigation_icon_tests {
    use super::{Page, navigation_icon};

    #[test]
    fn every_library_icon_is_drawn_inside_its_compact_hit_target() {
        for page in Page::ALL {
            let ctx = egui::Context::default();
            let center = egui::pos2(40.0, 40.0);
            let target = egui::Rect::from_center_size(center, egui::vec2(40.0, 40.0));
            let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
                navigation_icon(ui.painter(), center, page, egui::Color32::WHITE);
            });
            // Headless geometry inspection has no renderer to upload the font atlas.
            output.textures_delta.clear();
            assert!(!output.shapes.is_empty(), "missing icon for {page:?}");
            for shape in output.shapes {
                let bounds = shape.shape.visual_bounding_rect();
                if bounds.is_positive() {
                    assert!(target.contains_rect(bounds), "icon overflow for {page:?}");
                }
            }
        }
    }
}

fn sign_in_form(ui: &mut egui::Ui, app: &mut KattriApp, colors: Palette, error: Option<&str>) {
    // The Android TV keyboard floats in a right-hand strip; keep the form in
    // the remaining area so the focused field and the keyboard stay visible.
    let keyboard_reserved = ui.ctx().data(|data| {
        data.get_temp::<f32>(egui::Id::unique("tv-keyboard-reserved-width"))
            .unwrap_or(0.0)
    });
    let width = (ui.available_width() - keyboard_reserved).clamp(240.0, 520.0);
    let height_id = egui::Id::unique(("connect-height", app.visible_server_preview().is_some()));
    let previous = ui
        .ctx()
        .data(|data| data.get_temp::<f32>(height_id))
        .unwrap_or(400.0);
    ui.add_space(((ui.clip_rect().height() - previous) * 0.5 - 12.0).max(0.0));
    ui.horizontal_top(|ui| {
        ui.add_space(
            ((ui.available_width() - keyboard_reserved - width) * 0.5
                - ui.spacing().item_spacing.x)
                .max(0.0),
        );
        let card = ui.vertical(|ui| {
            ui.set_width(width);
            draw_sign_in_card(ui, app, colors, error);
        });
        if app.tv_mode
            && let Some(id) = ui.memory(|memory| memory.focused())
            && let Some(active) = ui.ctx().read_response(id)
            && card.response.rect.contains(active.rect.center())
            && active.layer_id == ui.layer_id()
            && connect::focus_ring_owner(ui.ctx()) != Some(id)
        {
            let ring = active.rect.expand(3.0);
            ui.painter().rect_stroke(
                ring,
                8,
                Stroke::new(3.0, colors.focus),
                egui::StrokeKind::Outside,
            );
            if active.gained_focus() {
                ui.scroll_to_rect(ring.expand(5.0), None);
            }
        }
        let measured = card.response.rect.height();
        if (measured - previous).abs() > 0.5 {
            ui.ctx()
                .data_mut(|data| data.insert_temp(height_id, measured));
            ui.ctx().request_repaint();
        }
    });
}

fn avatar_picker_window(ctx: &egui::Context, app: &mut KattriApp, colors: Palette) {
    let username = app
        .user_name
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("Account")
        .to_owned();
    let server_url = app.server_url.trim().to_owned();
    let open = dialog::show(
        ctx,
        "profile-avatar",
        "Profile Avatar & Photo",
        380.0,
        |ui| {
            ui.spacing_mut().item_spacing = egui::vec2(10.0, 12.0);
            ui.label(
                RichText::new("Choose an avatar icon")
                    .strong()
                    .color(colors.text),
            );
            let current = app.saved_profiles.avatar_for(&server_url, &username);
            let columns = ((ui.available_width() + 12.0) / 76.0)
                .floor()
                .clamp(1.0, 4.0) as usize;
            egui::Grid::new("avatar_preset_grid")
                .spacing(egui::vec2(12.0, 12.0))
                .show(ui, |ui| {
                    for (idx, preset) in avatars::AVATAR_PRESETS.iter().enumerate() {
                        let avatar = crate::saved_profiles::ProfileAvatar::Preset(idx as u8);
                        let (rect, resp) =
                            ui.allocate_exact_size(egui::vec2(64.0, 64.0), egui::Sense::click());
                        avatars::paint_avatar(ui.painter(), rect, &username, &avatar, None, 12.0);
                        resp.widget_info(|| {
                            egui::WidgetInfo::labeled(egui::Role::Button, true, preset.name)
                        });
                        if current == avatar || resp.has_focus() {
                            ui.painter().rect_stroke(
                                rect.expand(2.0),
                                theme::corner_radius(theme::RADIUS_CARD),
                                Stroke::new(theme::FOCUS_RING_WIDTH, colors.accent),
                                egui::StrokeKind::Outside,
                            );
                        } else if resp.hovered() {
                            ui.painter().rect_stroke(
                                rect.expand(2.0),
                                theme::corner_radius(theme::RADIUS_CARD),
                                Stroke::new(1.5, colors.muted),
                                egui::StrokeKind::Outside,
                            );
                        }
                        if resp.on_hover_text(preset.name).clicked() {
                            app.saved_profiles
                                .set_avatar(&server_url, &username, avatar);
                        }
                        if (idx + 1).is_multiple_of(columns) {
                            ui.end_row();
                        }
                    }
                });
            ui.separator();
            ui.label(
                RichText::new("Character packs (jellyfin-avatars)")
                    .strong()
                    .color(colors.text),
            );
            ui.horizontal_wrapped(|ui| {
                for (pack_id, pack_label) in avatars::CHARACTER_AVATAR_PACKS {
                    let selected = app.avatar_pack_selected == *pack_id;
                    if ui.selectable_label(selected, *pack_label).clicked() {
                        app.avatar_pack_selected = (*pack_id).to_owned();
                        app.avatar_pack_error = None;
                        let cached = app
                            .avatar_pack_paths
                            .entry((*pack_id).to_owned())
                            .or_insert_with(|| avatars::list_cached_pack_avatars(pack_id));
                        if cached.is_empty() {
                            app.request_character_avatar_pack(pack_id);
                        }
                    }
                }
            });
            let pack_id = app.avatar_pack_selected.clone();
            let paths = app
                .avatar_pack_paths
                .entry(pack_id.clone())
                .or_insert_with(|| avatars::list_cached_pack_avatars(&pack_id));
            let mut sync = false;
            if app
                .avatar_pack_loading
                .as_ref()
                .is_some_and(|(_, pack)| pack == &pack_id)
            {
                ui.horizontal(|ui| {
                    ui.spinner();
                    ui.label(RichText::new("Downloading character icons…").color(colors.muted));
                });
            } else {
                if let Some(err) = &app.avatar_pack_error {
                    ui.label(RichText::new(err).size(12.0).color(colors.danger));
                }
                if paths.is_empty() {
                    sync = ui.button("Download full pack").clicked();
                } else {
                    ui.horizontal(|ui| {
                        ui.label(
                            RichText::new(format!("{} avatars ready", paths.len()))
                                .size(11.5)
                                .color(colors.muted),
                        );
                        sync = ui.small_button("Sync full pack").clicked();
                    });
                }
            }
            if !paths.is_empty() {
                let columns = ((ui.available_width() + 10.0) / 74.0)
                    .floor()
                    .clamp(1.0, 5.0) as usize;
                let mut decode_budget = 4usize;
                egui::ScrollArea::vertical()
                    .id_salt(("avatar-pack", &pack_id))
                    .min_scrolled_height(260.0)
                    .max_height(260.0)
                    .show_rows(ui, 64.0, paths.len().div_ceil(columns), |ui, rows| {
                        for row in rows {
                            let first = row * columns;
                            let end = (first + columns).min(paths.len());
                            ui.horizontal(|ui| {
                                for path in &paths[first..end] {
                                    let path_str = path.to_string_lossy();
                                    let (rect, resp) = ui.allocate_exact_size(
                                        egui::vec2(64.0, 64.0),
                                        egui::Sense::click(),
                                    );
                                    if !ui.is_rect_visible(rect) {
                                        continue;
                                    }
                                    let tex = app.avatar_cache.get_or_load_budgeted(
                                        ui.ctx(),
                                        &path_str,
                                        &mut decode_budget,
                                    );
                                    let avatar = crate::saved_profiles::ProfileAvatar::CustomPath(
                                        path_str.into_owned(),
                                    );
                                    avatars::paint_avatar(
                                        ui.painter(),
                                        rect,
                                        &username,
                                        &avatar,
                                        tex.as_ref(),
                                        12.0,
                                    );
                                    if current == avatar || resp.hovered() {
                                        let stroke = if current == avatar {
                                            Stroke::new(theme::FOCUS_RING_WIDTH, colors.accent)
                                        } else {
                                            Stroke::new(1.5, colors.muted)
                                        };
                                        ui.painter().rect_stroke(
                                            rect.expand(2.0),
                                            theme::corner_radius(theme::RADIUS_CARD),
                                            stroke,
                                            egui::StrokeKind::Outside,
                                        );
                                    }
                                    if resp
                                        .on_hover_ui(|ui| {
                                            ui.label(avatars::format_avatar_label(&pack_id, path));
                                        })
                                        .clicked()
                                    {
                                        app.saved_profiles.set_avatar(
                                            &server_url,
                                            &username,
                                            avatar,
                                        );
                                    }
                                }
                            });
                        }
                    });
            }
            if sync {
                app.request_character_avatar_pack(&pack_id);
            }
            ui.separator();
            ui.label(
                RichText::new("Or use a custom profile photo (local PNG/JPG path)")
                    .size(12.5)
                    .color(colors.muted),
            );
            ui.add_sized(
                [ui.available_width(), 34.0],
                egui::TextEdit::singleline(&mut app.avatar_custom_path_input)
                    .id(egui::Id::unique("avatar-custom-path"))
                    .hint_text("C:\\path\\to\\avatar.png"),
            );
            ui.horizontal(|ui| {
                if ui
                    .add_enabled(
                        !app.avatar_custom_path_input.trim().is_empty(),
                        dialog::primary("Apply photo"),
                    )
                    .clicked()
                {
                    let path = app.avatar_custom_path_input.trim().to_owned();
                    if !path.is_empty() {
                        app.avatar_cache.invalidate(&path);
                        app.saved_profiles.set_avatar(
                            &server_url,
                            &username,
                            crate::saved_profiles::ProfileAvatar::CustomPath(path),
                        );
                    }
                }
                if ui.button("Reset to icon").clicked() {
                    app.avatar_custom_path_input.clear();
                    app.saved_profiles.set_avatar(
                        &server_url,
                        &username,
                        crate::saved_profiles::ProfileAvatar::Preset(0),
                    );
                }
            });
        },
    );
    app.avatar_picker_open = open;
}

fn draw_sign_in_card(ui: &mut egui::Ui, app: &mut KattriApp, colors: Palette, error: Option<&str>) {
    app.poll_saved_server_acks();
    let compact = ui.ctx().content_rect().height() <= 660.0;
    let server_preview = app.visible_server_preview().cloned();
    let heading = if server_preview.is_some() {
        let profiles = app.saved_profiles.for_server(app.server_url.trim());
        if !profiles.is_empty() && !app.sign_in_show_form {
            "Who's watching?"
        } else {
            ui_text(ids::CONNECT_SIGN_IN_HEADING)
        }
    } else {
        ui_text(ids::CONNECT_HEADING)
    };
    let field_height = if compact { 34.0 } else { 38.0 };
    let gap = if compact { 7.0 } else { 12.0 };
    colors
        .dialog_frame()
        .fill(colors.surface())
        .inner_margin(egui::Margin::same(if compact { 18 } else { 24 }))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.spacing_mut().item_spacing = egui::vec2(12.0, 6.0);
            ui.spacing_mut().button_padding = egui::vec2(13.0, 8.0);
            ui.label(
                RichText::new(heading)
                    .size(if compact { 24.0 } else { 27.0 })
                    .strong()
                    .color(colors.text),
            );
            ui.add_space(gap);
            let mut quick_connect_probe_requested = false;
            let quick_connect_active = app.quick_connect.is_some();

            if let Some(server) = server_preview {
                let version = server
                    .version
                    .as_deref()
                    .unwrap_or(ui_text(ids::SHELL_SERVER_VERSION_UNKNOWN));
                ui.horizontal(|ui| {
                    ui.label(
                        RichText::new(format!("{} · v{}", server.name, version))
                            .size(13.5)
                            .strong()
                            .color(colors.muted),
                    );
                    ui.with_layout(direction::trailing(Align::Center), |ui| {
                        if ui.button("Switch server").clicked() {
                            app.clear_server_selection();
                        }
                    });
                });
                let compatibility = ServerCompatibility::shipped()
                    .classify(server.version.as_deref())
                    .verdict();
                let profile = app.settings.running_name().unwrap_or("default").to_owned();
                let acknowledged = app.saved_servers.acknowledged(
                    &app.server_url,
                    &profile,
                    server.version.as_deref(),
                );
                if let Some(notice) = server_version_notice(server.version.as_deref(), acknowledged)
                {
                    ui.add_space(6.0);
                    ui.label(RichText::new(notice).size(12.5).color(colors.warning));
                    if !acknowledged && compatibility.can_continue_anyway() {
                        ui.add_space(4.0);
                        if ui
                            .button(ui_text(ids::CONNECT_BUTTON_CONTINUE_ANYWAY))
                            .clicked()
                        {
                            app.acknowledge_server_version(server.version.as_deref());
                        }
                    }
                    if let Some(message) = app.saved_servers.ack_notice() {
                        ui.add_space(4.0);
                        ui.label(RichText::new(message).size(12.0).color(colors.warning));
                    }
                }
                ui.add_space(16.0);

                let saved_profiles: Vec<_> = app
                    .saved_profiles
                    .for_server(app.server_url.trim())
                    .into_iter()
                    .cloned()
                    .collect();
                if !saved_profiles.is_empty() && !app.sign_in_show_form {
                    let mut chosen_user: Option<String> = None;
                    let mut add_account = false;
                    let mut preferred_tile = None;
                    let previous = app.saved_profiles.auto_resume_for(app.server_url.trim());
                    ui.horizontal_wrapped(|ui| {
                        ui.spacing_mut().item_spacing = egui::vec2(20.0, 16.0);
                        for profile in &saved_profiles {
                            let custom_tex = match &profile.avatar {
                                crate::saved_profiles::ProfileAvatar::CustomPath(path) => {
                                    app.avatar_cache.get_or_load(ui.ctx(), path)
                                }
                                crate::saved_profiles::ProfileAvatar::Preset(_) => None,
                            };
                            let resp = avatars::avatar_card(
                                ui,
                                &profile.username,
                                &profile.username,
                                &profile.avatar,
                                custom_tex.as_ref(),
                                92.0,
                            );
                            if preferred_tile.is_none()
                                || profile.last_used
                                || previous == Some(profile.username.as_str())
                            {
                                preferred_tile = Some(resp.clone());
                            }
                            if resp.clicked() {
                                chosen_user = Some(profile.username.clone());
                            }
                        }
                        let (add_rect, add_resp) =
                            ui.allocate_exact_size(egui::vec2(92.0, 120.0), egui::Sense::click());
                        let tile_rect =
                            egui::Rect::from_min_size(add_rect.left_top(), egui::vec2(92.0, 92.0));
                        ui.painter().rect_filled(
                            tile_rect,
                            theme::corner_radius(theme::RADIUS_CARD),
                            colors.raised,
                        );
                        ui.painter().rect_stroke(
                            tile_rect,
                            theme::corner_radius(theme::RADIUS_CARD),
                            Stroke::new(
                                if add_resp.has_focus() || add_resp.hovered() {
                                    2.0
                                } else {
                                    1.0
                                },
                                if add_resp.has_focus() {
                                    colors.focus
                                } else if add_resp.hovered() {
                                    colors.accent
                                } else {
                                    colors.divider
                                },
                            ),
                            egui::StrokeKind::Inside,
                        );
                        ui.painter().text(
                            tile_rect.center(),
                            egui::Align2::CENTER_CENTER,
                            "+",
                            FontId::proportional(34.0),
                            colors.text,
                        );
                        ui.painter().text(
                            egui::pos2(add_rect.center().x, tile_rect.bottom() + 14.0),
                            egui::Align2::CENTER_CENTER,
                            "Add account",
                            FontId::proportional(14.0),
                            colors.muted,
                        );
                        if add_resp.clicked() {
                            add_account = true;
                        }
                    });
                    if let Some(tile) = preferred_tile.as_ref() {
                        connect::focus_form_entry(tile, app.tv_mode);
                    }
                    if let Some(user) = chosen_user {
                        app.sign_in_with_saved_profile(&user);
                    } else if add_account {
                        app.username.clear();
                        app.sign_in_show_form = true;
                    }
                } else {
                    if !saved_profiles.is_empty() {
                        if ui
                            .button(format!(
                                "{}  {}",
                                direction::back_glyph(),
                                ui_text(ids::SHELL_BUTTON_BACK_TO_PROFILES)
                            ))
                            .clicked()
                        {
                            app.sign_in_show_form = false;
                        }
                        ui.add_space(10.0);
                    }
                    ui.label(
                        RichText::new(ui_text(ids::CONNECT_FIELD_USERNAME))
                            .strong()
                            .color(colors.text),
                    );
                    let username_response = ui.add_sized(
                        [ui.available_width(), field_height],
                        egui::TextEdit::singleline(&mut app.username)
                            // The TV keyboard adds a dock and changes automatic widget IDs.
                            .id(egui::Id::unique("sign-in-username"))
                            .hint_text(ui_text(ids::CONNECT_HINT_USERNAME))
                            .desired_width(f32::INFINITY),
                    );
                    connect::focus_form_entry(&username_response, app.tv_mode);
                    if username_response.has_focus() {
                        username_response.scroll_to_me(None);
                        #[cfg(target_os = "android")]
                        ui.ctx().data_mut(|d| {
                            d.insert_temp(
                                egui::Id::unique("tv_active_text_preview"),
                                ("Username".to_owned(), app.username.clone(), None::<usize>),
                            );
                        });
                    }
                    username_response.widget_info(|| {
                        egui::WidgetInfo::labeled(
                            egui::Role::TextInput,
                            true,
                            accessible_name(
                                ids::ACCESS_CONNECT_USERNAME,
                                ui_text(ids::ACCESS_CONNECT_USERNAME),
                            ),
                        )
                    });
                    ui.add_space(gap);
                    ui.label(
                        RichText::new(ui_text(ids::CONNECT_FIELD_PASSWORD))
                            .strong()
                            .color(colors.text),
                    );
                    let password_response = ui.add_sized(
                        [ui.available_width(), field_height],
                        egui::TextEdit::singleline(&mut *app.password_input)
                            .id(egui::Id::unique("sign-in-password"))
                            .password(true)
                            .hint_text(ui_text(ids::CONNECT_HINT_PASSWORD))
                            .desired_width(f32::INFINITY),
                    );
                    if password_response.has_focus() {
                        password_response.scroll_to_me(None);
                        #[cfg(target_os = "android")]
                        ui.ctx().data_mut(|d| {
                            // Never copy secret bytes into egui temp memory; share only the count.
                            d.insert_temp(
                                egui::Id::unique("tv_active_text_preview"),
                                (
                                    "Password".to_owned(),
                                    String::new(),
                                    Some((*app.password_input).chars().count()),
                                ),
                            );
                        });
                    }
                    // Labels only: the password value must not reach the accessibility tree.
                    password_response.widget_info(|| {
                        egui::WidgetInfo::labeled(
                            egui::Role::TextInput,
                            true,
                            accessible_name(
                                ids::ACCESS_CONNECT_PASSWORD,
                                ui_text(ids::ACCESS_CONNECT_PASSWORD),
                            ),
                        )
                    });
                    if app.saved_sign_in_available != Some(false) {
                        ui.add_space(if compact { 4.0 } else { 8.0 });
                        ui.checkbox(
                            &mut app.remember_sign_in,
                            ui_text(ids::CONNECT_OPTION_REMEMBER_SIGN_IN),
                        )
                        .on_hover_text(ui_text(ids::CONNECT_NOTE_REMEMBER_SIGN_IN));
                    }
                    ui.add_space(gap);
                    let submit_resp = with_access_name(
                        connect::primary(ui, colors, ui_text(ids::CONNECT_BUTTON_SUBMIT)),
                        egui::Role::Button,
                        ids::ACCESS_CONNECT_SUBMIT,
                    );
                    if submit_resp.has_focus() {
                        submit_resp.scroll_to_me(None);
                    }
                    // On a failed sign-in, put the remote back on the field to
                    // fix instead of leaving focus on the submit button or nowhere.
                    if app.tv_mode {
                        if let Some(message) = error {
                            let target = if app.username.trim().is_empty() {
                                &username_response
                            } else {
                                &password_response
                            };
                            connect::focus_once(
                                ui.ctx(),
                                "tv-sign-in-error-focus",
                                message,
                                target,
                            );
                        } else {
                            ui.ctx().data_mut(|data| {
                                data.remove::<String>(egui::Id::unique("tv-sign-in-error-focus"));
                            });
                        }
                    }
                    let enter_pressed = ui.input(|input| input.key_pressed(egui::Key::Enter));
                    // egui already handles Tab and Shift+Tab, including TV Down and Up.
                    // Capture the submit target before Enter moves focus to Password.
                    let password_enter = (password_response.lost_focus()
                        || password_response.has_focus())
                        && enter_pressed;
                    if username_response.lost_focus() && enter_pressed {
                        password_response.request_focus();
                    }
                    if submit_resp.clicked() || password_enter {
                        ui.ctx().data_mut(|data| {
                            data.remove::<String>(egui::Id::unique("tv-sign-in-error-focus"));
                        });
                        app.start_connection();
                    }
                    ui.add_space(if compact { 6.0 } else { 8.0 });
                    ui.horizontal_wrapped(|ui| {
                        if quick_connect_active {
                            if ui
                                .button(ui_text(ids::CONNECT_BUTTON_CANCEL_QUICK_CONNECT))
                                .clicked()
                            {
                                app.cancel_quick_connect();
                            }
                        } else if app.quick_connect_available()
                            && ui
                                .button(ui_text(ids::CONNECT_BUTTON_USE_QUICK_CONNECT))
                                .clicked()
                        {
                            app.start_quick_connect();
                        }
                        if !quick_connect_active
                            && ui.button(ui_text(ids::FORGOT_PASSWORD_BUTTON)).clicked()
                        {
                            app.start_forgot_password();
                        }
                        if !quick_connect_active
                            && !app.quick_connect_available()
                            && app.quick_connect_check_pending()
                        {
                            ui.label(
                                RichText::new(ui_text(ids::CONNECT_STATUS_CHECKING_QUICK_CONNECT))
                                    .color(colors.muted),
                            );
                        }
                        if let Some(flow) = app.quick_connect.as_ref() {
                            let now = duration_from_egui_time(ui.input(|input| input.time));
                            if let Some(code) = pending_code(flow.state()) {
                                ui.label(
                                    RichText::new(code).size(22.0).strong().color(colors.accent),
                                );
                            }
                            if let Some(countdown) = flow.state().countdown_label(now) {
                                let tone = if flow.state().is_expiring_soon(now) {
                                    colors.warning
                                } else {
                                    colors.muted
                                };
                                ui.label(RichText::new(countdown).size(12.5).color(tone));
                                ui.ctx().request_repaint_after(Duration::from_secs(1));
                            }
                            if let Some(status) = status_text(flow.state()) {
                                ui.label(RichText::new(status).color(colors.muted));
                            }
                        }
                    });
                }
            } else {
                if let Some(notice) = app.saved_servers.notice() {
                    ui.label(RichText::new(notice).color(colors.warning));
                    ui.add_space(8.0);
                }
                if let Some(notice) = app.saved_profiles.notice() {
                    ui.label(RichText::new(notice).color(colors.warning));
                    ui.add_space(8.0);
                }
                ui.label(
                    RichText::new(ui_text(ids::CONNECT_FIELD_SERVER_ADDRESS))
                        .strong()
                        .color(colors.text),
                );
                let server_address_response = ui
                    .add_enabled_ui(!quick_connect_active, |ui| {
                        connect::address(ui, colors, &mut app.server_url, field_height)
                    })
                    .inner;
                connect::focus_form_entry(
                    &server_address_response,
                    app.tv_mode && !quick_connect_active,
                );
                if server_address_response.has_focus() {
                    server_address_response.scroll_to_me(None);
                    #[cfg(target_os = "android")]
                    ui.ctx().data_mut(|d| {
                        d.insert_temp(
                            egui::Id::unique("tv_active_text_preview"),
                            ("Server".to_owned(), app.server_url.clone(), None::<usize>),
                        );
                    });
                }
                server_address_response.widget_info(|| {
                    egui::WidgetInfo::labeled(
                        egui::Role::TextInput,
                        !quick_connect_active,
                        accessible_name(
                            ids::ACCESS_CONNECT_SERVER_ADDRESS,
                            ui_text(ids::ACCESS_CONNECT_SERVER_ADDRESS),
                        ),
                    )
                });
                if server_address_response.changed() {
                    app.server_address_changed(duration_from_egui_time(
                        ui.input(|input| input.time),
                    ));
                    quick_connect_probe_requested = true;
                }
                if !quick_connect_active
                    && !app.server_check_pending()
                    && server_address_response.lost_focus()
                    && ui.input(|input| input.key_pressed(egui::Key::Enter))
                {
                    app.check_current_server();
                    quick_connect_probe_requested = true;
                }

                ui.add_space(14.0);
                let check_server_response = ui
                    .push_id("connect-check-server", |ui| {
                        if app.server_check_pending() {
                            ui.label(
                                RichText::new(ui_text(ids::CONNECT_CHECKING_SERVER))
                                    .color(colors.muted),
                            );
                            None
                        } else {
                            let response = connect::primary(
                                ui,
                                colors,
                                ui_text(ids::CONNECT_BUTTON_CHECK_SERVER),
                            );
                            if response.clicked() {
                                app.check_current_server();
                            }
                            Some(response)
                        }
                    })
                    .inner;
                ui.add_space(14.0);
                let saved_servers: Vec<server_discovery::SavedServerRow> = app
                    .saved_servers
                    .entries()
                    .iter()
                    .map(|entry| server_discovery::SavedServerRow {
                        name: entry.display_name().to_owned(),
                        url: entry.base_url().to_owned(),
                    })
                    .collect();
                if let Some(choice) = ui
                    .add_enabled_ui(app.quick_connect.is_none(), |ui| {
                        server_discovery::show(ui, &saved_servers)
                    })
                    .inner
                {
                    match choice {
                        server_discovery::ServerChoice::ConnectSaved { url } => {
                            app.select_saved_server(&url);
                            if app.server_url == url {
                                app.check_current_server();
                            }
                            quick_connect_probe_requested = true;
                        }
                        server_discovery::ServerChoice::RemoveSaved { url } => {
                            let _ = app.saved_servers.remove(&url);
                            if app.server_url.trim().eq_ignore_ascii_case(url.trim()) {
                                app.server_url.clear();
                                app.server_address_changed(duration_from_egui_time(
                                    ui.input(|input| input.time),
                                ));
                            }
                            if app.tv_mode {
                                ui.ctx().data_mut(|data| {
                                    data.insert_temp(
                                        egui::Id::unique("tv-focus-check-server"),
                                        true,
                                    );
                                });
                            }
                        }
                        server_discovery::ServerChoice::ConnectDiscovered { address } => {
                            app.select_saved_server(&address);
                            if app.server_url == address {
                                app.check_current_server();
                            }
                            quick_connect_probe_requested = true;
                        }
                    }
                }
                if app.tv_mode
                    && ui.ctx().data_mut(|data| {
                        let id = egui::Id::unique("tv-focus-check-server");
                        let pending = data.get_temp::<bool>(id).unwrap_or(false);
                        if pending {
                            data.remove::<bool>(id);
                        }
                        pending
                    })
                    && let Some(response) = check_server_response.as_ref()
                {
                    response.request_focus();
                }
                if app.server_check_error.is_none() {
                    ui.ctx().data_mut(|data| {
                        data.remove::<String>(egui::Id::unique("tv-server-error-focus"));
                    });
                }
                if app.tv_mode
                    && let (Some(response), Some(message)) = (
                        check_server_response.as_ref(),
                        app.server_check_error.as_deref(),
                    )
                {
                    connect::focus_once(ui.ctx(), "tv-server-error-focus", message, response);
                }
                if let Some(message) = app.server_check_error.as_deref() {
                    ui.add_space(8.0);
                    ui.label(RichText::new(message).color(colors.danger));
                }
            }

            if let Some(error) = error
                && app.server_check_error.as_deref() != Some(error)
            {
                ui.add_space(14.0);
                ui.label(RichText::new(error).color(colors.danger));
            }
            if let Some(notice) = app.forgot_password_notice.as_deref() {
                ui.add_space(10.0);
                ui.label(RichText::new(notice).color(colors.muted));
            }
            if quick_connect_probe_requested {
                ui.ctx().request_repaint_after(Duration::from_millis(600));
            }
        });
    if ui.ctx().content_rect().height() < 504.0
        && ui.button(ui_text(ids::CONNECT_BUTTON_QUIT)).clicked()
    {
        ui.ctx().send_viewport_cmd(egui::ViewportCommand::Close);
    }
}

fn live_tv_page(
    ui: &mut egui::Ui,
    app: &mut KattriApp,
    colors: Palette,
    pad: &mut Vec<NavAction>,
    enter: bool,
    topbar: Option<&egui::Response>,
) {
    if !app.live_tv_loading && !app.live_tv_loaded {
        app.request_live_tv_channels(0);
    }
    if app.live_tv_loading && !app.live_tv_loaded {
        ui.horizontal(|ui| {
            ui.spinner();
            ui.label(
                RichText::new(ui_text(ids::LIVE_TV_STATUS_LOADING_CHANNELS)).color(colors.muted),
            );
        });
        return;
    }
    if let Some(error) = app.live_tv_error {
        ui.label(ui_text(ids::LIVE_TV_STATUS_CHANNELS_ERROR_RETRY));
        ui.label(RichText::new(crate::ui::status::message(error)).color(colors.danger));
        if ui
            .button(ui_text(ids::LIVE_TV_BUTTON_RETRY_CHANNELS))
            .clicked()
        {
            app.retry_live_tv_channels();
        }
        if app.live_tv_channels.is_empty() {
            return;
        }
    }

    let favorites = app
        .live_tv_channels
        .iter()
        .filter(|channel| {
            channel
                .item
                .user_data
                .as_ref()
                .is_some_and(|data| data.is_favorite == Some(true))
        })
        .map(|channel| channel.item.id.clone())
        .collect::<std::collections::HashSet<_>>();
    let now = crate::app::unix_now_seconds();
    let window = app
        .live_tv_guide_window
        .unwrap_or_else(|| kattri_client_core::epg::guide_window_at(now));
    let refresh_due = app.live_tv_guide_refreshed_at_unix.is_none_or(|refreshed| {
        now.saturating_sub(refreshed) >= kattri_client_core::epg::EPG_REFRESH_INTERVAL_SECONDS
    });
    let window_near_end = kattri_client_core::epg::should_roll_window(window.end_unix, now);
    if !app.live_tv_guide_loading && app.live_tv_guide_available && (refresh_due || window_near_end)
    {
        app.request_live_tv_programs(
            app.live_tv_channels
                .iter()
                .map(|channel| channel.item.id.clone())
                .collect(),
            now,
        );
    }
    let pending_focus = app.live_tv_focus_target.take();
    let navigation_available = !ui.ctx().text_edit_focused() && !egui::Popup::is_any_open(ui.ctx());
    let target = if !navigation_available {
        None
    } else if enter {
        live_tv::live_tv_focus_targets(&app.live_tv_channels, &favorites)
            .into_iter()
            .next()
    } else {
        pending_focus
    };
    let mut response = live_tv::show(
        ui,
        live_tv::LiveTvInput {
            channels: &app.live_tv_channels,
            channel_logos: &app.live_tv_channel_logos,
            favorite_channel_ids: &favorites,
            endpoint_available: !app.live_tv_not_set_up,
            guide_available: app.live_tv_guide_available,
            programs: &app.live_tv_programs,
            window,
            now_unix: now,
            selected_channel_id: app.live_tv_selected_channel_id.as_deref(),
            scroll_to_row: None,
            focus_target: target.as_ref(),
        },
    );
    if navigation_available
        && let Some(current) = response.focus_targets.iter().find(|target| {
            response
                .focus_responses
                .iter()
                .any(|(row, control, widget)| {
                    *row == target.row && *control == target.control && widget.has_focus()
                })
        })
    {
        use live_tv::LiveTvFocusDirection as Direction;
        let arrows = [
            NavAction::Up,
            NavAction::Down,
            NavAction::Left,
            NavAction::Right,
        ];
        let action =
            crate::input::take_action(ui.ctx(), &arrows, app.settings.settings().input.key_repeat)
                .or_else(|| {
                    take_gamepad_action(
                        pad,
                        &[
                            NavAction::Up,
                            NavAction::Down,
                            NavAction::Left,
                            NavAction::Right,
                            NavAction::Select,
                        ],
                    )
                });
        let direction = match action.map(direction::logical) {
            Some(NavAction::Up) if current.row == 0 => {
                if let Some(tab) = topbar {
                    focus_destination(tab);
                }
                None
            }
            Some(NavAction::Down)
                if !response
                    .focus_targets
                    .iter()
                    .any(|target| target.row > current.row) =>
            {
                // Let the guide controls below the last channel receive focus.
                ui.memory_mut(|m| m.move_focus(egui::FocusDirection::Down));
                None
            }
            Some(NavAction::Up) => Some(Direction::Up),
            Some(NavAction::Down) => Some(Direction::Down),
            Some(NavAction::Left) => Some(Direction::Left),
            Some(NavAction::Right) => Some(Direction::Right),
            Some(NavAction::Select) => {
                if response.actions.is_empty() {
                    response.actions.push(current.action.clone());
                }
                None
            }
            _ => None,
        };
        if let Some(next) = direction.and_then(|direction| {
            live_tv::navigate_live_tv_focus(&response.focus_targets, Some(current), direction)
        }) {
            ui.memory_mut(|m| m.move_focus(egui::FocusDirection::None));
            app.live_tv_focus_target = Some(next);
            ui.ctx().request_repaint();
        }
    }
    if let Some(error) = app.live_tv_guide_error {
        ui.horizontal(|ui| {
            ui.label(
                RichText::new(ui_text_args(
                    ids::LIVE_TV_ERROR_GUIDE_FAILED,
                    &[("detail", crate::ui::status::message(error))],
                ))
                .color(colors.danger),
            );
            if ui
                .button(ui_text(ids::LIVE_TV_BUTTON_RETRY_GUIDE))
                .clicked()
            {
                app.retry_live_tv_guide();
            }
        });
    }
    for action in response.actions {
        match action {
            live_tv::LiveTvAction::SelectChannel(channel_id) => {
                app.live_tv_selected_channel_id = Some(channel_id);
            }
            live_tv::LiveTvAction::TuneChannel(channel_id) => {
                app.tune_live_tv_channel(channel_id);
            }
            live_tv::LiveTvAction::RecordProgram(program_id) => {
                app.change_live_tv_timer(crate::worker::TimerChange::Record { program_id });
            }
        }
    }
    // Existing recordings can remain available after a tuner or channel endpoint is removed.
    live_tv_recordings(ui, app, colors);
    if let Some(notice) = app.live_tv_notice.as_deref() {
        ui.label(RichText::new(notice).color(colors.muted));
    }
    if app.live_tv_retry_available
        && app.playback_ui_phase() != PlaybackUiPhase::Starting
        && ui
            .button(ui_text(ids::LIVE_TV_BUTTON_RETRY_CHANNEL))
            .clicked()
    {
        app.retry_live_tv_channel();
    }
    if app.live_tv_loading {
        ui.horizontal(|ui| {
            ui.spinner();
            ui.label(RichText::new(ui_text(ids::LIVE_TV_STATUS_LOADING_MORE)).color(colors.muted));
        });
    } else if app.live_tv_total_count.is_some_and(|total| {
        usize::try_from(total).is_ok_and(|total| total > app.live_tv_channels.len())
    }) && ui.button(ui_text(ids::LIVE_TV_BUTTON_LOAD_MORE)).clicked()
    {
        let start_index = u32::try_from(app.live_tv_channels.len()).unwrap_or(u32::MAX);
        app.request_live_tv_channels(start_index);
    }
}

/// The Live TV page's Recordings and Scheduled lists.
fn live_tv_recordings(ui: &mut egui::Ui, app: &mut KattriApp, colors: Palette) {
    use crate::app::RecordingsState;
    app.ensure_live_tv_recordings();
    ui.add_space(16.0);
    ui.label(
        RichText::new(ui_text(ids::LIVE_TV_HEADING_RECORDINGS))
            .strong()
            .size(18.0),
    );
    match app.live_tv_recordings_state {
        RecordingsState::NotLoaded | RecordingsState::Loading => {
            ui.horizontal(|ui| {
                ui.spinner();
                ui.label(
                    RichText::new(ui_text(ids::LIVE_TV_STATUS_LOADING_RECORDINGS))
                        .color(colors.muted),
                );
            });
            return;
        }
        RecordingsState::Unavailable => {
            ui.label(
                RichText::new(ui_text(ids::LIVE_TV_EMPTY_RECORDINGS_UNAVAILABLE))
                    .color(colors.muted),
            );
            return;
        }
        RecordingsState::Loaded => {}
    }
    let mut play = None;
    let mut cancel = None;
    if app.live_tv_recordings.is_empty() {
        ui.label(RichText::new(ui_text(ids::LIVE_TV_EMPTY_RECORDINGS)).color(colors.muted));
    }
    for recording in &app.live_tv_recordings {
        ui.horizontal_wrapped(|ui| {
            if let Some(start_over) = compact_play_buttons(ui, item_resume_ticks(recording)) {
                play = Some((recording.id.clone(), start_over));
            }
            ui.label(RichText::new(&recording.name).color(colors.text));
            if let Some(date) = recording.premiere_date.as_deref() {
                ui.label(RichText::new(date.get(..10).unwrap_or(date)).color(colors.muted));
            }
        });
    }
    ui.add_space(10.0);
    ui.label(
        RichText::new(ui_text(ids::LIVE_TV_HEADING_SCHEDULED))
            .strong()
            .size(16.0),
    );
    if app.live_tv_timers.is_empty() {
        ui.label(RichText::new(ui_text(ids::LIVE_TV_EMPTY_SCHEDULED)).color(colors.muted));
    }
    for timer in &app.live_tv_timers {
        ui.horizontal(|ui| {
            if ui
                .button(ui_text(ids::LIVE_TV_BUTTON_CANCEL_RECORDING))
                .clicked()
            {
                cancel = Some(timer.id.clone());
            }
            let name = timer.name.as_deref().unwrap_or_default();
            ui.label(RichText::new(name).color(colors.text));
            let when = timer
                .start_date
                .as_deref()
                .map(|date| date.get(..16).unwrap_or(date).replace('T', " "))
                .unwrap_or_default();
            let channel = timer.channel_name.as_deref().unwrap_or_default();
            ui.label(RichText::new(format!("{channel} {when} UTC")).color(colors.muted));
        });
    }
    if let Some((item_id, start_over)) = play {
        app.play_item(item_id, start_over);
    }
    if let Some(timer_id) = cancel {
        app.change_live_tv_timer(crate::worker::TimerChange::Cancel { timer_id });
    }
}

/// How often the Downloads page re-reads the job list while it is open. The worker does not
/// push progress, so the page asks for it.
const DOWNLOADS_PAGE_REFRESH: Duration = Duration::from_millis(750);

fn downloads_page(ui: &mut egui::Ui, app: &mut KattriApp, colors: Palette) {
    let due = app
        .downloads
        .last_refresh
        .is_none_or(|last| last.elapsed() >= DOWNLOADS_PAGE_REFRESH);
    if due {
        app.refresh_downloads();
    }
    if app.downloads.has_running() || app.batch_downloads.is_active() {
        ui.ctx().request_repaint_after(DOWNLOADS_PAGE_REFRESH);
    }
    let session = match (
        app.server.as_ref().and_then(|server| server.id.as_deref()),
        app.current_user_id.as_deref(),
    ) {
        (Some(server_id), Some(user_id)) => Some(downloads::SessionOwner { server_id, user_id }),
        _ => None,
    };
    let intents = {
        let rows =
            app.downloads
                .rows
                .iter()
                .map(|row| downloads::DownloadRow {
                    id: &row.item_id,
                    resume_ticks: row.user_id.as_deref().and_then(|user| {
                        app.download_resume_ticks(&row.item_id, &row.server_id, user)
                    }),
                    title: app.downloads.title(&row.item_id),
                    server_id: row.server_id.as_str(),
                    user_id: row.user_id.as_deref(),
                    job: &row.job,
                    running: row.running,
                    notice: row.notice,
                    readiness: row.readiness,
                    verify_status: app.downloads.verify_outcome(&row.item_id).map(|outcome| {
                        match outcome {
                            crate::worker::downloads::VerifyOutcome::Checking => {
                                downloads::VerifyStatus::Checking
                            }
                            crate::worker::downloads::VerifyOutcome::Verified => {
                                downloads::VerifyStatus::Verified
                            }
                            crate::worker::downloads::VerifyOutcome::Failed(message) => {
                                downloads::VerifyStatus::Failed(message.as_str())
                            }
                        }
                    }),
                    failure: row
                        .failure
                        .as_ref()
                        .map(crate::worker::downloads::failure_text),
                })
                .collect::<Vec<_>>();
        downloads::show(ui, &rows, colors, session)
    };
    if let Some(message) = app.downloads.error.as_deref() {
        ui.label(RichText::new(message).color(colors.danger));
    }
    for intent in intents {
        app.download_intent(&intent);
    }
}

/// Requests & Manage: draw the pure view, then hand its intents to the worker.
fn requests_page(ui: &mut egui::Ui, app: &mut KattriApp, colors: Palette) {
    let (actions, chrome) = media_requests::show(
        ui,
        &mut app.requests,
        colors,
        app.requests_notice.as_deref(),
    );
    if chrome.dismiss_notice {
        app.requests_notice = None;
    }
    if chrome.open_service_connections {
        settings::request_open_service_connections(ui.ctx());
        app.navigation.page = Page::Settings;
        return;
    }
    // Forward any clicked direct HTTP/HTTPS external stream to the isolated relay.
    if let Some(launch) = app.requests.take_external_stream_launch() {
        app.start_external_stream(launch);
    }
    if let Some(launch) = app.requests.take_torrent_stream_launch() {
        app.start_torrent_stream(launch);
    }
    // Drain any bounded TMDB/MediaCover artwork fetches queued by the view.
    for (key, url) in app.requests.take_artwork_requests() {
        if let Some(worker) = &app.worker {
            if worker
                .load_external_artwork(app.requests_config_generation, key.clone(), url)
                .is_err()
            {
                app.requests.record_artwork_failure(&key);
            }
        } else {
            app.requests.record_artwork_failure(&key);
        }
    }
    // A tab or search change becomes one load; repeated frames are ignored.
    app.load_requests_tab();
    app.submit_media_requests(actions);
}

fn photos_page(ui: &mut egui::Ui, app: &mut KattriApp) {
    let mut visible_thumbnails = Vec::new();
    let folder_title = app
        .browse_context
        .as_ref()
        .map_or(ui_text(ids::PHOTOS_TITLE_DEFAULT), |context| {
            context.title.as_str()
        });
    let action = photos::draw(
        ui,
        &mut photos::PhotosView {
            folder_title,
            items: &app.photo.items,
            thumbnails: &app.photo.thumbnails,
            full_size_images: &app.photo.full_size_images,
            loading: app.browse.catalog_loading,
            error: app.browse.catalog_error.as_deref(),
            page_start: app.photo.page_start,
            page_size: 100,
            total_count: app.total_record_count.map(|value| value as usize),
            selected_photo_id: app.photo.selected_id.as_deref(),
            full_size_error: app
                .photo
                .selected_id
                .as_ref()
                .is_some_and(|id| app.photo.full_size_failed.contains(id)),
            visible_thumbnails: &mut visible_thumbnails,
        },
    );
    app.update_photo_thumbnail_window(&visible_thumbnails);
    for (item_id, image_tag) in visible_thumbnails {
        app.request_photo_thumbnail(&item_id, Some(&image_tag));
    }
    match action {
        Some(photos::PhotosAction::RequestPage { start_index, .. }) => {
            app.request_photo_page(start_index);
        }
        Some(photos::PhotosAction::OpenFolder(folder_id)) => {
            if let Some(folder) = app.photo.items.iter().find(|item| item.id == folder_id) {
                app.navigate_to_parent(Page::Photos, folder_id, folder.name.clone(), false);
            }
        }
        Some(photos::PhotosAction::OpenPhoto(item_id))
        | Some(photos::PhotosAction::PreviousPhoto(item_id))
        | Some(photos::PhotosAction::NextPhoto(item_id)) => {
            app.photo.selected_id = Some(item_id.clone());
            app.request_photo_full_size(&item_id);
        }
        Some(photos::PhotosAction::ClosePhoto) => {
            app.close_photo_viewer();
        }
        None => {}
    }
}

/// Short trailing delay for pointer sweeps, so intermediate cards never strobe the
/// backdrop while the first hovered card still responds on its leading edge.
const POINTER_BACKDROP_DELAY: f64 = 0.08;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum BackdropHoverSource {
    Focus,
    Pointer,
}

#[derive(Clone, Debug, Default)]
struct BackdropHoverState {
    pending: Option<(Option<String>, f64)>,
    displayed_pointer: bool,
}

#[derive(Debug, PartialEq, Eq)]
struct BackdropHoverStep {
    changed: bool,
    repaint_after: Option<Duration>,
}

impl BackdropHoverState {
    fn update(
        &mut self,
        displayed: &mut Option<String>,
        raw: Option<String>,
        source: BackdropHoverSource,
        now: f64,
    ) -> BackdropHoverStep {
        let pointer =
            source == BackdropHoverSource::Pointer || (raw.is_none() && self.displayed_pointer);
        if *displayed == raw {
            self.pending = None;
            self.displayed_pointer = pointer && raw.is_some();
            return BackdropHoverStep {
                changed: false,
                repaint_after: None,
            };
        }
        if pointer && displayed.is_some() {
            if self
                .pending
                .as_ref()
                .is_none_or(|(target, _)| target != &raw)
            {
                self.pending = Some((raw.clone(), now + POINTER_BACKDROP_DELAY));
            }
            if let Some((_, deadline)) = &self.pending
                && *deadline > now
            {
                return BackdropHoverStep {
                    changed: false,
                    repaint_after: Some(Duration::from_secs_f64(*deadline - now)),
                };
            }
        }
        self.pending = None;
        self.displayed_pointer = pointer && raw.is_some();
        *displayed = raw;
        BackdropHoverStep {
            changed: true,
            repaint_after: None,
        }
    }
}

fn apply_backdrop_hover(
    ctx: &egui::Context,
    app: &mut KattriApp,
    raw: Option<String>,
    source: BackdropHoverSource,
    now: f64,
) {
    let state_id = egui::Id::unique("backdrop-hover-switch");
    let mut state = ctx
        .data(|data| data.get_temp::<BackdropHoverState>(state_id))
        .unwrap_or_default();
    let step = state.update(&mut app.hovered_backdrop_id, raw, source, now);
    ctx.data_mut(|data| data.insert_temp(state_id, state));
    if step.changed {
        ctx.request_repaint();
    }
    if let Some(delay) = step.repaint_after {
        ctx.request_repaint_after(delay);
    }
}

fn reset_backdrop_hover(ctx: &egui::Context, app: &mut KattriApp) {
    app.hovered_backdrop_id = None;
    ctx.data_mut(|data| {
        data.insert_temp(
            egui::Id::unique("backdrop-hover-switch"),
            BackdropHoverState::default(),
        );
    });
}

/// Home view: an open item or person page replaces the hero and rows, so selecting from a row
/// shows a full details page with a Back action instead of stacking details above the shelves
/// (which let the home rows reappear when the viewer scrolled down).
fn home_view(
    ui: &mut egui::Ui,
    app: &mut KattriApp,
    colors: Palette,
    entries: &mut Vec<CardFocus>,
    visible_artwork: &mut Vec<(String, String)>,
) {
    if app.browse.details.selected_item_id.is_some() || app.person.selected.is_some() {
        reset_backdrop_hover(ui.ctx(), app);
        details_panel(ui, app, colors, visible_artwork);
        return;
    }
    let reduce_motion = app.reduce_motion;
    let auto_rotate = app.settings.settings().general.home_hero_auto_rotate;
    let interval_seconds = app.settings.settings().general.home_hero_rotation_seconds as f64;
    let now_seconds = ui.input(|i| i.time);
    let chrome = home::HomeChrome {
        kids_mode_active: app.kids_mode_is_active(ui.ctx()),
        kids_mode_configured: app.settings.settings().parental.max_rating.is_some(),
    };
    let resolve_hero_artwork = |backdrop_id: &str, item_id: &str| {
        let tex = app
            .home_hero_backdrops
            .get(backdrop_id)
            .map(|texture| egui::load::SizedTexture::new(texture.id(), texture.size_vec2()));
        let color = app.home_hero_colors.get(backdrop_id).copied();
        let logo = app
            .item_logos
            .get(item_id)
            .or_else(|| app.item_logos.get(backdrop_id))
            .map(|texture| egui::load::SizedTexture::new(texture.id(), texture.size_vec2()));
        (tex, color, logo)
    };
    if let Some(action) = home::show(
        ui,
        &mut app.home,
        colors,
        entries,
        visible_artwork,
        resolve_hero_artwork,
        home::HomeViewOptions {
            card_scale: app
                .settings
                .settings()
                .general
                .home_card_scale
                .unwrap_or(kattri_settings::InterfaceScale::DEFAULT),
            rotation: home::HeroRotation {
                now_seconds,
                auto_rotate,
                interval_seconds,
                reduce_motion,
                height_percent: app.settings.settings().general.home_hero_height_percent(),
            },
            chrome,
        },
    ) {
        dispatch_home_action(ui.ctx(), app, action);
    }
    app.show_surprise_me(ui.ctx(), colors);
    let raw_hover = app.home.hovered_backdrop_id.clone();
    let now = ui.input(|i| i.time);
    let source = if app.home.backdrop_from_focus || raw_hover.is_none() {
        BackdropHoverSource::Focus
    } else {
        BackdropHoverSource::Pointer
    };
    apply_backdrop_hover(ui.ctx(), app, raw_hover, source, now);
}

fn dispatch_home_action(ctx: &egui::Context, app: &mut KattriApp, action: HomeAction) {
    if matches!(action, HomeAction::ToggleKidsMode) {
        if app.toggle_kids_mode(ctx).opens_parental_settings() {
            settings::request_open_parental(ctx);
        }
    } else {
        app.apply_home_action(action);
    }
}

#[cfg(test)]
mod backdrop_hover_tests {
    use super::*;

    fn hover(id: Option<&str>) -> Option<String> {
        id.map(str::to_owned)
    }

    #[test]
    fn focus_changes_apply_immediately_and_cancel_pointer_wait() {
        let mut state = BackdropHoverState::default();
        let mut displayed = None;
        let first = state.update(
            &mut displayed,
            hover(Some("a")),
            BackdropHoverSource::Focus,
            1.0,
        );
        assert!(first.changed);
        assert_eq!(displayed.as_deref(), Some("a"));
        assert!(first.repaint_after.is_none());

        let waiting = state.update(
            &mut displayed,
            hover(Some("b")),
            BackdropHoverSource::Pointer,
            1.1,
        );
        assert!(!waiting.changed);
        assert_eq!(displayed.as_deref(), Some("a"));
        assert!(
            waiting
                .repaint_after
                .is_some_and(|delay| delay <= Duration::from_secs_f64(POINTER_BACKDROP_DELAY))
        );

        let immediate = state.update(
            &mut displayed,
            hover(Some("c")),
            BackdropHoverSource::Focus,
            1.12,
        );
        assert!(immediate.changed);
        assert_eq!(displayed.as_deref(), Some("c"));
        assert!(immediate.repaint_after.is_none());
    }

    #[test]
    fn pointer_sweep_uses_leading_edge_then_one_short_trailing_switch() {
        let mut state = BackdropHoverState::default();
        let mut displayed = None;
        let first = state.update(
            &mut displayed,
            hover(Some("a")),
            BackdropHoverSource::Pointer,
            2.0,
        );
        assert!(first.changed);
        assert_eq!(displayed.as_deref(), Some("a"));

        for (id, now) in [("b", 2.016), ("c", 2.032), ("d", 2.06)] {
            let step = state.update(
                &mut displayed,
                hover(Some(id)),
                BackdropHoverSource::Pointer,
                now,
            );
            assert!(!step.changed, "{id}");
            assert_eq!(displayed.as_deref(), Some("a"));
            assert!(step.repaint_after.is_some());
        }
        let settled = state.update(
            &mut displayed,
            hover(Some("d")),
            BackdropHoverSource::Pointer,
            2.06 + POINTER_BACKDROP_DELAY,
        );
        assert!(settled.changed);
        assert_eq!(displayed.as_deref(), Some("d"));
        assert!(settled.repaint_after.is_none());
    }

    #[test]
    fn pointer_leave_waits_briefly_then_restores_the_hero() {
        let mut state = BackdropHoverState::default();
        let mut displayed = None;
        let entered = state.update(
            &mut displayed,
            hover(Some("a")),
            BackdropHoverSource::Pointer,
            3.0,
        );
        assert!(entered.changed);
        assert_eq!(displayed.as_deref(), Some("a"));

        let leaving = state.update(&mut displayed, None, BackdropHoverSource::Focus, 3.016);
        assert!(!leaving.changed);
        assert_eq!(displayed.as_deref(), Some("a"));
        assert!(leaving.repaint_after.is_some());

        let cleared = state.update(
            &mut displayed,
            None,
            BackdropHoverSource::Focus,
            3.016 + POINTER_BACKDROP_DELAY,
        );
        assert!(cleared.changed);
        assert!(displayed.is_none());
        assert!(cleared.repaint_after.is_none());
    }
}

fn connection_progress(ui: &mut egui::Ui, colors: Palette, message: &str) {
    ui.set_max_width(700.0);
    ui.add_space(104.0);
    ui.label(
        RichText::new(ui_text(ids::CONNECT_EYEBROW))
            .size(11.0)
            .strong()
            .color(colors.accent),
    );
    ui.add_space(12.0);
    ui.label(
        RichText::new(message)
            .size(24.0)
            .strong()
            .color(colors.text),
    );
    ui.add_space(8.0);
    ui.label(
        RichText::new(ui_text(ids::CONNECT_NOTE_BACKGROUND))
            .size(14.0)
            .color(colors.muted),
    );
}

fn render_connected(
    ui: &mut egui::Ui,
    app: &mut KattriApp,
    colors: Palette,
    entries: &mut Vec<CardFocus>,
    search_show_all_targets: &mut Vec<(FocusId, search::SearchGroup)>,
    visible_artwork: &mut Vec<(String, String)>,
    navigation: (&mut Vec<NavAction>, bool, Option<&egui::Response>),
) {
    let (gamepad_actions, enter_content, topbar) = navigation;
    if app.navigation.view == AppView::Home {
        home_view(ui, app, colors, entries, visible_artwork);
        // Ensure TV-mode / keyboard focus changes scroll the OUTER page vertically even when
        // the focused card sits inside a nested horizontal ScrollArea.
        let tv_scroll_id = egui::Id::unique("tv-outer-scroll-target");
        if let Some(target_rect) = ui
            .ctx()
            .data_mut(|d| d.remove_temp::<Option<egui::Rect>>(tv_scroll_id))
            .flatten()
        {
            ui.scroll_to_rect(target_rect, Some(Align::Center));
        }
        return;
    }
    if app.navigation.page == Page::Settings {
        settings::show(ui, app, colors, gamepad_actions);
        return;
    }
    if app.navigation.page == Page::Downloads {
        downloads_page(ui, app, colors);
        return;
    }
    if app.navigation.page == Page::LiveTv {
        live_tv_page(ui, app, colors, gamepad_actions, enter_content, topbar);
        return;
    }
    if app.navigation.page == Page::Dashboard {
        if app.admin_users_open
            && (!app.user_is_admin || !app.dashboard_enabled() || app.server.is_none())
        {
            app.close_admin_users();
        }
        if app.admin_users_open {
            let mut go_back = false;
            ui.horizontal(|ui| {
                if ui
                    .button(format!(
                        "{}  {}",
                        direction::back_glyph(),
                        ui_text(ids::SHELL_BUTTON_BACK_TO_ADMIN)
                    ))
                    .clicked()
                {
                    go_back = true;
                }
            });
            if go_back {
                app.close_admin_users();
            }
        }
        if app.admin_users_open {
            let actions = {
                let data = &mut app.admin_users;
                let snapshot = admin_users::AdminUsersSnapshot {
                    users: &data.users,
                    loading: data.is_loading(),
                    error: data.error.as_deref(),
                    current_user_id: app.current_user_id.as_deref(),
                };
                admin_users::show(ui, snapshot, &mut data.component)
            };
            app.submit_admin_users_actions(actions);
        } else {
            let view = admin::dashboard_view(app.dashboard_enabled(), &app.admin_load);
            let action = admin::show(ui, &view, colors, app.can_manage_admin_users());
            if action.manage_users {
                app.open_admin_users();
            }
            if action.refresh_dashboard {
                app.request_dashboard();
            }
            if action.scan_libraries {
                app.refresh_all_libraries();
            }
            if let Some(task_id) = action.run_task_id {
                app.start_scheduled_task(task_id);
            }
            if action.restart_server {
                app.restart_server();
            }
            if action.shutdown_server {
                app.shutdown_server();
            }
            if let Some((session_id, text)) = action.send_session_message {
                app.send_session_message(session_id, text);
            }
            if let Some(device_id) = action.revoke_device_id {
                app.revoke_device(device_id);
            }
        }
        return;
    }
    if app.navigation.page == Page::SyncPlay {
        syncplay::show(ui, app, colors);
        return;
    }
    if app.navigation.page == Page::Devices {
        devices::show(ui, app, colors, gamepad_actions);
        return;
    }
    if app.navigation.page == Page::Requests {
        requests_page(ui, app, colors);
        return;
    }
    if app.navigation.page == Page::Photos {
        photos_page(ui, app);
        return;
    }
    if matches!(app.navigation.page, Page::Movies | Page::Series)
        && app.navigation.view == AppView::Library
        && app.search.browse_group.is_none()
        && !app.search.active
        && app.submitted_search.is_none()
    {
        library_tab_strip(ui, app, gamepad_actions);
        ui.add_space(10.0);
    }
    if let Some(message) = app.browse.catalog_error.clone() {
        error_banner(ui, app, colors, &message);
    }
    if let Some(message) = app.browse.catalog_filter_notice.take() {
        ui.label(RichText::new(message).color(colors.muted));
    }
    if app.browse.catalog_loading {
        ui.horizontal(|ui| {
            ui.spinner();
            let message = if app.search.active || app.submitted_search.is_some() {
                ui_text(ids::BROWSE_STATUS_SEARCHING)
            } else {
                ui_text(ids::BROWSE_STATUS_LOADING_PAGE)
            };
            ui.label(RichText::new(message).color(colors.muted));
        });
        ui.add_space(10.0);
    }

    if app.navigation.page == Page::Playlists {
        playlists_page(ui, app);
        return;
    }

    if let Some(group) = app.search.browse_group {
        if ui
            .button(ui_text(ids::SEARCH_BUTTON_BACK_TO_RESULTS))
            .clicked()
        {
            app.return_to_search_results();
            return;
        }
        details_panel(ui, app, colors, visible_artwork);
        let term = app.submitted_search.as_deref().unwrap_or_default();
        ui.heading(ui_text_args(
            ids::SEARCH_HEADING_MATCHING,
            &[("group", group.label()), ("term", term)],
        ));
        ui.add_space(8.0);
        if app.browse.catalog_loading || app.live_tv_search_loading {
            ui.horizontal(|ui| {
                ui.spinner();
                ui.label(ui_text(ids::SEARCH_STATUS_LOADING_ALL));
            });
        }
        if let Some(error) = app.browse.catalog_error.as_deref() {
            ui.label(RichText::new(error).color(colors.muted));
        }
        if group == search::SearchGroup::Channels {
            let mut selected = None;
            for (row, item) in app.live_tv_search_results.iter().enumerate() {
                let response = ui.button(&item.name);
                push_search_focus(entries, row, &item.id, response.clone());
                if response.clicked() {
                    selected = Some(item.id.clone());
                }
            }
            if let Some(item_id) = selected {
                app.select_item(item_id);
            }
            let loaded = app.live_tv_search_results.len() as u32;
            let total = app.live_tv_search_total;
            let can_next = !app.live_tv_search_loading
                && (app.live_tv_search_error
                    || total.is_none_or(|total| app.live_tv_search_start_index < total));
            ui.horizontal(|ui| {
                ui.label(catalog_count_label(loaded as usize, total));
                let button = if app.live_tv_search_error {
                    ui.label(
                        RichText::new(ui_text(ids::LIVE_TV_SEARCH_STATUS_ERROR))
                            .color(colors.danger),
                    );
                    ids::LIVE_TV_SEARCH_BUTTON_RETRY
                } else {
                    ids::LIVE_TV_SEARCH_BUTTON_NEXT_PAGE
                };
                if with_access_name(
                    ui.add_enabled(can_next, egui::Button::new(ui_text(button))),
                    egui::Role::Button,
                    button,
                )
                .clicked()
                {
                    app.next_live_tv_search_page();
                }
            });
        } else {
            let mut selected = None;
            for (row, item) in app.items.iter().enumerate() {
                let response = ui.button(&item.title);
                push_search_focus(entries, row, &item.id, response.clone());
                if response.clicked() {
                    selected = Some(item.id.clone());
                }
            }
            if let Some(item_id) = selected {
                app.select_item(item_id);
            }
            catalog_pagination(ui, app, colors);
        }
        if app.items.is_empty()
            && app.live_tv_search_results.is_empty()
            && !app.browse.catalog_loading
            && !app.live_tv_search_loading
            && app.browse.catalog_error.is_none()
        {
            ui.label(ui_text(ids::SEARCH_EMPTY_NO_MATCHES));
        }
        return;
    }

    if app.search.active || app.submitted_search.is_some() {
        details_panel(ui, app, colors, visible_artwork);
        if app.search.stale {
            ui.label(RichText::new(ui_text(ids::SEARCH_NOTICE_STALE)).color(colors.muted));
        }
        let query = app.submitted_search.clone();
        // Borrowed in the usual case; copied only when channel results must be appended.
        let grouped_results: std::borrow::Cow<'_, [jellyfin_api::BaseItemDto]> =
            if app.live_tv_search_results.is_empty() {
                std::borrow::Cow::Borrowed(&app.search.results)
            } else {
                let mut merged = app.search.results.clone();
                merged.extend(app.live_tv_search_results.iter().cloned());
                std::borrow::Cow::Owned(merged)
            };
        if grouped_results.is_empty() {
            if let Some(query) = query {
                if !app.browse.catalog_loading
                    && !app.live_tv_search_loading
                    && !app.live_tv_search_error
                    && app.browse.catalog_error.is_none()
                {
                    state_panel(
                        ui,
                        colors,
                        ui_text(ids::SEARCH_EMPTY_TITLE),
                        &ui_text_args(ids::SEARCH_EMPTY_HINT, &[("query", query.as_str())]),
                        Some((ui_text(ids::SEARCH_BUTTON_CLEAR), StateAction::ClearSearch)),
                        app,
                    );
                }
            } else if app.search.query.trim().chars().count() < 2 {
                state_panel(
                    ui,
                    colors,
                    ui_text(ids::BROWSE_SEARCH_TOO_SHORT_TITLE),
                    ui_text(ids::BROWSE_SEARCH_TOO_SHORT_HINT),
                    None,
                    app,
                );
            } else if !app.browse.catalog_loading {
                ui.label(RichText::new(ui_text(ids::SEARCH_STATUS_WAITING)).color(colors.muted));
            }
        } else {
            let mut show_all_responses = Vec::new();
            let action = search::draw_cards_with_focus_targets(
                ui,
                &grouped_results,
                search::SearchCards {
                    media: &app.search.media.0,
                    colors,
                },
                app.live_tv_search_total,
                visible_artwork,
                |row, item, response| {
                    push_search_focus(entries, row, &item.id, response);
                },
                |row, group, response| {
                    show_all_responses.push((row, group, response));
                },
            );
            for (row, group, response) in show_all_responses {
                push_search_show_all_focus(entries, search_show_all_targets, row, group, response);
            }
            if let Some(action) = action {
                match action {
                    search::SearchAction::SelectItem(item_id) => app.select_item(item_id),
                    search::SearchAction::ShowAll(group) => app.show_all_search_group(group),
                }
            }
        }
        linked_results_section(ui, app, colors, entries);
        if app.live_tv_search_loading {
            ui.label(RichText::new(ui_text(ids::LIVE_TV_STATUS_SEARCHING)).color(colors.muted));
        } else if app.live_tv_search_error {
            ui.label(RichText::new(ui_text(ids::LIVE_TV_SEARCH_STATUS_ERROR)).color(colors.danger));
            if ui
                .button(ui_text(ids::LIVE_TV_SEARCH_BUTTON_RETRY))
                .clicked()
            {
                app.retry_live_tv_search();
            }
        }
        return;
    }

    if app.navigation.page == Page::Music {
        music_queue_panel(ui, app, gamepad_actions);
    }
    // Sorting and paging belong to the list; an open item or person page replaces them.
    if app.browse.details.selected_item_id.is_none() && app.person.selected.is_none() {
        // Sort and filter controls only describe the library's own catalog. Suggestions and
        // Upcoming are one fixed page, and Episodes has its own newest-first ordering.
        if app.navigation.library_tab == LibraryTab::Library {
            egui::Frame::new()
                .inner_margin(egui::Margin::symmetric(0, 4))
                .show(ui, |ui| catalog_controls(ui, app, colors));
        }
        catalog_pagination(ui, app, colors);
    }
    details_panel(ui, app, colors, visible_artwork);
    // An open item or person page replaces the browse grid: without this return the grid drew
    // below the details and reappeared when the viewer scrolled down past the details.
    if app.browse.details.selected_item_id.is_some() || app.person.selected.is_some() {
        return;
    }
    // Home already lists the active server's libraries; the linked section is
    // drawn on search and library pages.
    if app.navigation.page != Page::Home {
        linked_results_section(ui, app, colors, entries);
    }

    if let Some(context) = app.browse_context.as_ref() {
        ui.horizontal(|ui| {
            ui.label(
                RichText::new(if context.is_collection {
                    ui_text(ids::BROWSE_KICKER_COLLECTION)
                } else {
                    ui_text(ids::BROWSE_KICKER_LIBRARY)
                })
                .size(11.0)
                .strong()
                .color(colors.accent),
            );
            ui.label(
                RichText::new(&context.title)
                    .size(20.0)
                    .strong()
                    .color(colors.text),
            );
        });
        if context.is_collection {
            ui.label(
                RichText::new(collection_summary_text(
                    app.total_record_count,
                    app.items.len(),
                    app.collection_runtime,
                ))
                .size(13.0)
                .color(colors.muted),
            );
        }
        ui.add_space(8.0);
    }

    if app.items.is_empty() && app.browse.catalog_loading {
        return;
    }

    if app.navigation.page == Page::Home {
        home_header(ui, app, colors);
        // All items groups the same loaded catalog into shelves, so the selection is bound to
        // this page before any shelf draws and is pruned to the kinds the page can show.
        app.catalog_selection
            .bind_scope(&catalog_selection_scope(app));
        app.catalog_selection.retain_loaded(
            app.items
                .iter()
                .filter(|item| home_shelf_kind(item.kind))
                .map(|item| item.id.as_str()),
        );
        catalog_selection_toolbar(ui, app, colors);
        if app.items.is_empty() {
            if app.browse.catalog_error.is_some() {
                return;
            }
            if let Some((title, message)) = empty_collection_detail(app.browse_context.as_ref()) {
                state_panel(ui, colors, title, message, None, app);
                return;
            }
            if app.has_catalog_filters() {
                state_panel(
                    ui,
                    colors,
                    ui_text(ids::BROWSE_EMPTY_FILTERED_TITLE),
                    ui_text(ids::BROWSE_EMPTY_FILTERED_HINT),
                    Some((
                        ui_text(ids::BROWSE_BUTTON_CLEAR_FILTERS),
                        StateAction::ClearCatalogFilters,
                    )),
                    app,
                );
                return;
            }
            let message = if app.total_record_count == Some(0) {
                ui_text(ids::BROWSE_EMPTY_SERVER_NONE)
            } else {
                ui_text(ids::BROWSE_EMPTY_LOADED_HINT)
            };
            state_panel(
                ui,
                colors,
                ui_text(ids::BROWSE_EMPTY_LOADED_TITLE),
                message,
                Some((
                    ui_text(ids::BROWSE_BUTTON_RETRY_REQUEST),
                    StateAction::RetryItems,
                )),
                app,
            );
            return;
        }
        let groups = [
            ShelfGroup {
                title: ui_text(ids::CATEGORY_MOVIES_TITLE),
                description: ui_text(ids::CATEGORY_MOVIES_DESCRIPTION),
                matches: |kind: MediaKind| kind == MediaKind::Movie,
            },
            ShelfGroup {
                title: ui_text(ids::CATEGORY_SERIES_TITLE),
                description: ui_text(ids::CATEGORY_SERIES_DESCRIPTION),
                matches: |kind: MediaKind| matches!(kind, MediaKind::Series | MediaKind::Episode),
            },
            ShelfGroup {
                title: ui_text(ids::CATEGORY_MUSIC_TITLE),
                description: ui_text(ids::CATEGORY_MUSIC_DESCRIPTION),
                matches: |kind: MediaKind| kind == MediaKind::Audio,
            },
            ShelfGroup {
                title: ui_text(ids::CATEGORY_PLAYLISTS_TITLE),
                description: ui_text(ids::CATEGORY_PLAYLISTS_DESCRIPTION),
                matches: |kind: MediaKind| kind == MediaKind::Playlist,
            },
        ];
        let mut clicked_item_id = None;
        let mut focused_card = None;
        {
            let mut grouped: Vec<ShelfPlan<'_>> = Vec::new();
            let mut displayed_ids: Vec<&str> = Vec::new();
            let mut row = 0;
            for group in groups {
                let items: Vec<&MediaItem> = app
                    .items
                    .iter()
                    .filter(|item| (group.matches)(item.kind))
                    .collect();
                if items.is_empty() {
                    continue;
                }
                displayed_ids.extend(items.iter().map(|item| item.id.as_str()));
                grouped.push(ShelfPlan {
                    title: group.title,
                    description: group.description,
                    items,
                    focus_row: row,
                });
                row += 1;
            }
            let other_items: Vec<&MediaItem> = app
                .items
                .iter()
                .filter(|item| matches!(item.kind, MediaKind::Folder | MediaKind::Other))
                .collect();
            if !other_items.is_empty() {
                displayed_ids.extend(other_items.iter().map(|item| item.id.as_str()));
                grouped.push(ShelfPlan {
                    title: ui_text(ids::CATEGORY_OTHER_TITLE),
                    description: ui_text(ids::CATEGORY_OTHER_DESCRIPTION),
                    items: other_items,
                    focus_row: row,
                });
            }
            if !displayed_ids.is_empty()
                && !ui.ctx().egui_wants_keyboard_input()
                && !egui::Popup::is_any_open(ui.ctx())
                && ui
                    .ctx()
                    .input_mut(|input| input.consume_key(egui::Modifiers::COMMAND, egui::Key::A))
            {
                app.catalog_selection
                    .select_all(displayed_ids.iter().copied());
            }
            let mut first_index = 0;
            for plan in grouped {
                ui.add_space(26.0);
                let item_count = plan.items.len();
                let selected_item_id = app.browse.details.selected_item_id.clone();
                let mut context = ShelfContext {
                    entries,
                    selected_item_id: selected_item_id.as_deref(),
                    visible_artwork,
                    selection: &mut app.catalog_selection,
                    selection_ids: &displayed_ids,
                    first_index,
                    focused_card: &mut focused_card,
                };
                if let Some(item_id) = shelf(
                    ui,
                    ShelfContent {
                        title: plan.title,
                        description: plan.description,
                        items: plan.items.into_iter(),
                        row: plan.focus_row,
                    },
                    colors,
                    &mut context,
                ) {
                    clicked_item_id = Some(item_id);
                }
                first_index += item_count;
            }
        }
        if let Some((index, item_id)) = focused_card
            && !ui.ctx().egui_wants_keyboard_input()
            && !egui::Popup::is_any_open(ui.ctx())
            && ui
                .ctx()
                .input_mut(|input| input.consume_key(egui::Modifiers::NONE, egui::Key::Space))
        {
            app.catalog_selection.toggle(&item_id, index);
        }
        if let Some(item_id) = clicked_item_id {
            app.activate_catalog_item(item_id);
        }
        return;
    }

    let open_collection = app
        .browse_context
        .as_ref()
        .is_some_and(|context| context.is_collection);
    let matches_item: fn(MediaKind) -> bool = if matches!(
        app.navigation.library_tab,
        LibraryTab::Upcoming | LibraryTab::Episodes
    ) {
        |kind| kind == MediaKind::Episode
    } else {
        match app.navigation.page {
            Page::Movies => |kind| kind == MediaKind::Movie,
            Page::Series => |kind| kind == MediaKind::Series,
            Page::Music => |kind| kind == MediaKind::Audio,
            Page::Photos => |kind| kind == MediaKind::Photo,
            Page::Playlists => |kind| kind == MediaKind::Playlist,
            // A collection holds any kind of item.
            Page::Collections if open_collection => |_| true,
            Page::Collections => |kind| kind == MediaKind::Folder,
            Page::MusicVideos | Page::HomeVideos => |kind| kind == MediaKind::Video,
            Page::Books => |kind| matches!(kind, MediaKind::Book | MediaKind::Audio),
            // These pages do not render the catalog grid. A future caller must not crash the
            // app; showing nothing is the safe default.
            Page::Home
            | Page::Downloads
            | Page::LiveTv
            | Page::Dashboard
            | Page::SyncPlay
            | Page::Devices
            | Page::Requests
            | Page::Settings => |_| false,
        }
    };
    // Selection is bounded to the grid on screen: a page/library change clears it and a
    // reloaded list drops ids that are no longer loaded.
    app.catalog_selection
        .bind_scope(&catalog_selection_scope(app));
    // No ids to prune while selection is empty. Building the filtered id list costs a clone
    // per loaded card on every frame, which dominates a 1,000-item grid.
    if app.catalog_selection.is_active() {
        let filtered_ids: Vec<String> = app
            .items
            .iter()
            .filter(|item| matches_item(item.kind) && app.catalog_item_matches_local_filters(item))
            .map(|item| item.id.clone())
            .collect();
        app.catalog_selection
            .retain_loaded(filtered_ids.iter().map(String::as_str));
    }
    catalog_selection_toolbar(ui, app, colors);
    if app.navigation.library_tab == LibraryTab::Suggestions
        && app.settings.settings().general.personal_discovery_insights
    {
        draw_personal_insights_panel(ui, app, colors);
    }
    let mut items = app
        .items
        .iter()
        .filter(|item| matches_item(item.kind) && app.catalog_item_matches_local_filters(item))
        .peekable();
    // A failed load already renders the error banner with its single contextual retry; a true
    // empty (successful load, zero items) renders this distinct empty state instead.
    if items.peek().is_none() {
        if app.browse.catalog_error.is_some() {
            return;
        }
        if matches!(
            app.navigation.library_tab,
            LibraryTab::Suggestions | LibraryTab::Upcoming | LibraryTab::Episodes
        ) {
            let kind = match app.navigation.library_tab {
                LibraryTab::Upcoming => "upcoming episodes".to_owned(),
                tab => tab.label(app.navigation.page).to_lowercase(),
            };
            let title = ui_text_args(
                ids::BROWSE_EMPTY_TYPE_LOADED_TITLE,
                &[("kind", kind.as_str())],
            );
            let message = match app.navigation.library_tab {
                LibraryTab::Suggestions => ui_text(ids::LIBRARY_TAB_EMPTY_SUGGESTIONS),
                LibraryTab::Upcoming => ui_text(ids::LIBRARY_TAB_EMPTY_UPCOMING),
                _ => ui_text(ids::BROWSE_EMPTY_TYPE_SERVER_HINT),
            };
            state_panel(
                ui,
                colors,
                &title,
                message,
                Some((
                    ui_text(ids::BROWSE_BUTTON_RETRY_REQUEST),
                    StateAction::RetryItems,
                )),
                app,
            );
            return;
        }
        if app.has_catalog_filters() {
            state_panel(
                ui,
                colors,
                ui_text(ids::BROWSE_EMPTY_FILTERED_TITLE),
                ui_text(ids::BROWSE_EMPTY_FILTERED_HINT),
                Some((
                    ui_text(ids::BROWSE_BUTTON_CLEAR_FILTERS),
                    StateAction::ClearCatalogFilters,
                )),
                app,
            );
            return;
        }
        state_panel(
            ui,
            colors,
            &ui_text_args(
                ids::BROWSE_EMPTY_TYPE_LOADED_TITLE,
                &[("kind", &app.navigation.page.label().to_lowercase())],
            ),
            ui_text(ids::BROWSE_EMPTY_TYPE_SERVER_HINT),
            Some((ui_text(ids::BROWSE_BUTTON_SHOW_ALL), StateAction::OpenHome)),
            app,
        );
        return;
    }
    let items: Vec<&MediaItem> = items.collect();
    let selected_item_id = app.browse.details.selected_item_id.clone();
    let general = &app.settings.settings().general;
    let list_layout = matches!(general.library_layout, kattri_settings::LibraryLayout::List);
    let artwork_scale = match general.library_artwork_size {
        kattri_settings::LibraryArtworkSize::Small => 0.78,
        kattri_settings::LibraryArtworkSize::Medium => 1.0,
        kattri_settings::LibraryArtworkSize::Large => 1.28,
    };
    // An open collection's grid holds its items, not more collections.
    let grid_title = match app.browse_context.as_ref() {
        Some(context) if open_collection => context.title.clone(),
        _ if matches!(app.navigation.page, Page::Movies | Page::Series) => app
            .navigation
            .library_tab
            .label(app.navigation.page)
            .to_owned(),
        _ => app.navigation.page.label().to_owned(),
    };
    // Play All / Shuffle belong only on Music views, never on Movies, Series, or Collections.
    let show_play_actions = matches!(app.navigation.page, Page::Music);
    let hide_unwatched_spoilers = general.hide_unwatched_episode_spoilers;
    let mut catalog_view = CatalogView {
        colors,
        entries,
        selected_item_id: selected_item_id.as_deref(),
        focused_item_id: app
            .focus_graph
            .current()
            .and_then(|id| id.as_str().strip_prefix("catalog:")),
        visible_artwork,
        list_layout,
        artwork_scale,
        hide_unwatched_spoilers,
        selection: &mut app.catalog_selection,
        show_play_actions,
        play_all_request: None,
    };
    let clicked_item_id = poster_grid(ui, &grid_title, &items, &mut catalog_view);
    let play_all_request = catalog_view.play_all_request;
    if let Some(item_id) = clicked_item_id {
        if app.navigation.page == Page::Collections {
            // A collection opens as its own page of items.
            app.activate_catalog_item(item_id);
        } else {
            app.select_item(item_id);
        }
    }
    if let Some(shuffled) = play_all_request {
        app.play_catalog_all(shuffled);
    }
}

fn draw_personal_insights_panel(ui: &mut egui::Ui, app: &mut KattriApp, colors: Palette) {
    app.sync_discovery_insights_scope();
    let insight_items = app.discovery_insight_items();
    let stats = app.discovery_insights.watch_stats(&insight_items);
    let recommendations = app.discovery_insights.recommend(&insight_items, 6);
    if stats.total_watched_items == 0 && recommendations.is_empty() {
        return;
    }
    let mut open_item_id: Option<String> = None;
    let mut dismiss_item_id: Option<String> = None;
    egui::Frame::new()
        .fill(colors.surface())
        .stroke(colors.rim())
        .corner_radius(theme::corner_radius(theme::RADIUS_OVERLAY))
        .inner_margin(egui::Margin::symmetric(18, 14))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal_wrapped(|ui| {
                ui.label(
                    RichText::new(ui_text(ids::DISCOVERY_INSIGHTS_HEADING))
                        .size(16.0)
                        .strong()
                        .color(colors.text),
                );
                if stats.total_watched_items > 0 {
                    let hours = stats.total_watch_minutes / 60;
                    let minutes = stats.total_watch_minutes % 60;
                    let watched = stats.total_watched_items.to_string();
                    let hours_s = hours.to_string();
                    let minutes_s = minutes.to_string();
                    ui.label(
                        RichText::new(ui_text_args(
                            ids::DISCOVERY_INSIGHTS_STATS,
                            &[
                                ("watched", watched.as_str()),
                                ("hours", hours_s.as_str()),
                                ("minutes", minutes_s.as_str()),
                            ],
                        ))
                        .size(12.5)
                        .color(colors.muted),
                    );
                }
            });
            if !recommendations.is_empty() {
                ui.add_space(8.0);
                for rec in &recommendations {
                    ui.horizontal_wrapped(|ui| {
                        if ui
                            .button(RichText::new(&rec.title).strong().color(colors.text))
                            .clicked()
                        {
                            open_item_id = Some(rec.item_id.clone());
                        }
                        ui.label(
                            RichText::new(rec.reason.label())
                                .size(12.5)
                                .color(colors.muted),
                        );
                        if ui
                            .small_button(ui_text(ids::DISCOVERY_INSIGHTS_DISMISS))
                            .clicked()
                        {
                            dismiss_item_id = Some(rec.item_id.clone());
                        }
                    });
                }
            }
        });
    ui.add_space(12.0);
    if let Some(id) = dismiss_item_id {
        app.discovery_insights.dismiss(&id);
    }
    if let Some(id) = open_item_id {
        app.select_item(id);
    }
}

fn music_queue_panel(ui: &mut egui::Ui, app: &mut KattriApp, navigation: &[NavAction]) {
    if app.music_queue_restore.is_loading() {
        ui.horizontal(|ui| {
            ui.spinner();
            ui.label(ui_text(ids::MUSIC_QUEUE_REFRESHING));
        });
    }
    if app.music_queue_resume.is_available() && !app.music_queue.is_empty() {
        let resume = ui.button(ui_text(ids::MUSIC_QUEUE_RESUME));
        resume.widget_info(|| {
            egui::WidgetInfo::labeled(
                egui::Role::Button,
                true,
                ui_text(ids::MUSIC_QUEUE_RESUME_TITLE).to_owned(),
            )
        });
        if resume.clicked() {
            app.resume_saved_music_queue();
        }
    }
    let response = music::show(
        ui,
        music::MusicQueueInput {
            queue: &app.music_queue,
            ordered_tracks: app.music_queue.items(),
            track_names: &app.music_track_names,
            navigation,
        },
    );
    for action in response.actions {
        app.apply_music_action(action);
    }
    if let Some(notice) = app.music_queue_notice.as_deref() {
        ui.label(notice);
    }
    ui.add_space(12.0);
}

fn playlists_page(ui: &mut egui::Ui, app: &mut KattriApp) {
    use playlists::{
        AddableMedia, OpenPlaylist, PlaylistCard, PlaylistEntry as UiPlaylistEntry, PlaylistInput,
    };

    let cards = app
        .items
        .iter()
        .filter(|item| item.kind == MediaKind::Playlist)
        .map(|item| PlaylistCard {
            playlist_id: item.id.clone(),
            name: item.title.clone(),
            entry_count: (app.playlist.opened_id.as_deref() == Some(item.id.as_str()))
                .then_some(app.playlist.entries.len()),
        })
        .collect::<Vec<_>>();
    let entries = app
        .playlist
        .entries
        .iter()
        .map(|entry| UiPlaylistEntry {
            playlist_entry_id: entry.playlist_item_id.clone().unwrap_or_default(),
            media_id: entry.item.id.clone(),
            title: entry.item.name.clone(),
        })
        .collect::<Vec<_>>();
    let addable_media = app
        .playlist
        .candidates
        .iter()
        .filter(|item| {
            matches!(
                item.item_type.as_deref(),
                Some("Movie" | "Episode" | "Audio")
            )
        })
        .map(|item| AddableMedia {
            media_id: item.id.clone(),
            title: item.name.clone(),
        })
        .collect::<Vec<_>>();
    let opened_name = app.playlist.opened_id.as_deref().and_then(|playlist_id| {
        app.items
            .iter()
            .find(|item| item.id == playlist_id)
            .map(|item| item.title.clone())
            .or_else(|| {
                app.browse
                    .details
                    .selected_details
                    .as_ref()
                    .filter(|item| item.id == playlist_id)
                    .map(|item| item.name.clone())
            })
    });
    let opened = app
        .playlist
        .opened_id
        .as_deref()
        .zip(opened_name.as_deref())
        .map(|(playlist_id, name)| OpenPlaylist {
            playlist_id,
            name,
            entries: &entries,
        });
    let error = app
        .playlist
        .mutation_error
        .or(app.playlist.items_error)
        .or(app.playlist.candidates_error)
        .map(|error| match error {
            jellyfin_api::ErrorClass::NotFound => ui_text(ids::PLAYLISTS_ERROR_NOT_FOUND),
            jellyfin_api::ErrorClass::Forbidden => ui_text(ids::PLAYLISTS_ERROR_FORBIDDEN),
            other => status::message(other),
        });
    if app.playlist.items_loading || app.playlist.candidates_loading {
        ui.horizontal(|ui| {
            ui.spinner();
            ui.label(ui_text(ids::PLAYLISTS_STATUS_LOADING));
        });
    }
    if app.playlist.mutation_loading {
        ui.horizontal(|ui| {
            ui.spinner();
            ui.label(ui_text(ids::PLAYLISTS_STATUS_SAVING));
        });
    }
    if let Some(notice) = app.playlist.mutation_notice.as_deref() {
        ui.label(notice);
    }
    let response = playlists::show(
        ui,
        PlaylistInput {
            playlists: &cards,
            opened_playlist: opened,
            addable_media: &addable_media,
            error,
        },
        &mut app.playlist.ui_state,
    );
    for intent in response.intents {
        app.apply_playlist_intent(intent);
    }

    // Quietly render the profile-local playlist below server playlists inside a soft surface card.
    ui.add_space(24.0);
    let colors = theme::active_palette();
    let local_intents = egui::Frame::new()
        .fill(colors.surface())
        .stroke(colors.rim())
        .corner_radius(egui::CornerRadius::same(14))
        .inner_margin(egui::Margin::symmetric(20, 16))
        .show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            local_playlist::show(ui, app)
        })
        .inner;
    for intent in local_intents {
        match intent {
            local_playlist::LocalPlaylistIntent::Play(entry_id) => {
                app.play_local_playlist_entry(&entry_id);
            }
            local_playlist::LocalPlaylistIntent::Remove(entry_id) => {
                app.remove_local_playlist_entry(&entry_id);
            }
            local_playlist::LocalPlaylistIntent::MoveUp(entry_id) => {
                app.move_local_playlist_entry(&entry_id, true);
            }
            local_playlist::LocalPlaylistIntent::MoveDown(entry_id) => {
                app.move_local_playlist_entry(&entry_id, false);
            }
        }
    }
}

fn empty_collection_detail(
    context: Option<&BrowseContext>,
) -> Option<(&'static str, &'static str)> {
    context.filter(|context| context.is_collection).map(|_| {
        (
            ui_text(ids::BROWSE_COLLECTION_EMPTY_TITLE),
            ui_text(ids::BROWSE_COLLECTION_EMPTY_HINT),
        )
    })
}

fn collection_summary_text(
    total_item_count: Option<u32>,
    loaded_count: usize,
    runtime: jellyfin_api::CollectionRuntime,
) -> String {
    let item_count =
        total_item_count.unwrap_or_else(|| u32::try_from(loaded_count).unwrap_or(u32::MAX));
    let item_label = if item_count == 1 {
        ui_text(ids::SHELL_COUNT_ITEM)
    } else {
        ui_text(ids::SHELL_COUNT_ITEMS)
    };
    let mut summary = if total_item_count.is_some() {
        format!("{item_count} {item_label}")
    } else {
        ui_text_args(
            ids::BROWSE_COUNT_LOADED_ITEMS,
            &[("count", &item_count.to_string()), ("label", item_label)],
        )
    };
    let fully_loaded = total_item_count
        .is_some_and(|count| usize::try_from(count).is_ok_and(|count| loaded_count >= count));
    if runtime.items_with_runtime > 0 {
        let total_seconds = runtime.total_seconds().max(0);
        let hours = total_seconds / 3600;
        let minutes = (total_seconds % 3600) / 60;
        let runtime_label = if fully_loaded {
            ui_text(ids::BROWSE_SUMMARY_RUNTIME)
        } else {
            ui_text(ids::BROWSE_SUMMARY_RUNTIME_HINT)
        };
        summary.push_str(" · ");
        summary.push_str(&ui_text_args(
            ids::BROWSE_SUMMARY_RUNTIME_VALUE,
            &[
                ("runtime_label", runtime_label),
                ("hours", &hours.to_string()),
                ("minutes", &minutes.to_string()),
            ],
        ));
    } else if item_count > 0 && fully_loaded {
        summary.push_str(" · ");
        summary.push_str(ui_text(ids::BROWSE_SUMMARY_RUNTIME_UNAVAILABLE));
    }
    if runtime.has_unknown_runtime() {
        summary.push_str(" · ");
        summary.push_str(ui_text(ids::BROWSE_SUMMARY_SOME_RUNTIMES_UNAVAILABLE));
    }
    if total_item_count.is_some() && !fully_loaded {
        summary.push_str(" · ");
        summary.push_str(&ui_text_args(
            ids::BROWSE_COUNT_LOADED,
            &[("count", &loaded_count.to_string())],
        ));
    }
    summary
}

fn catalog_pagination(ui: &mut egui::Ui, app: &mut KattriApp, colors: Palette) {
    // Everything is loaded (the page title already shows the count) or still loading.
    if app.browse.catalog_loading || app.browse.catalog_end_reached {
        return;
    }
    let range_label = catalog_count_label(app.items.len(), app.total_record_count);
    ui.horizontal(|ui| {
        ui.with_layout(direction::trailing(Align::Center), |ui| {
            // Once the server has sent every item there is no next page to offer.
            if !app.browse.catalog_end_reached
                && with_access_name(
                    ui.add_enabled(
                        !app.browse.catalog_loading,
                        egui::Button::new(ui_text(ids::BROWSE_BUTTON_NEXT_PAGE)),
                    ),
                    egui::Role::Button,
                    ids::ACCESS_BROWSE_NEXT_PAGE,
                )
                .clicked()
            {
                app.next_page();
            }
            ui.label(RichText::new(range_label).size(12.0).color(colors.muted));
        });
    });
    ui.add_space(16.0);
}

fn catalog_count_label(loaded: usize, total: Option<u32>) -> String {
    total.map_or_else(
        || ui_text_args(ids::BROWSE_COUNT_LOADED, &[("count", &loaded.to_string())]),
        |total| {
            ui_text_args(
                ids::BROWSE_COUNT_OF_TOTAL,
                &[
                    ("loaded", &loaded.to_string()),
                    ("total", &total.to_string()),
                ],
            )
        },
    )
}

#[cfg(test)]
mod catalog_label_tests {
    use super::catalog_count_label;

    #[test]
    fn count_label_reports_total_only_when_available() {
        assert_eq!(catalog_count_label(37, Some(120)), "37 of 120");
        assert_eq!(catalog_count_label(37, None), "37 loaded");
        assert_eq!(catalog_count_label(0, Some(0)), "0 of 0");
    }
}

/// Identifies the grid a selection belongs to. Search, library page, library folder and music
/// sub-view all change this string, so the model can drop ids from the previous grid even if a
/// navigation path forgets to clear them explicitly.
fn catalog_selection_scope(app: &KattriApp) -> String {
    let parent_id = app
        .browse_context
        .as_ref()
        .map_or("", |context| context.parent_id.as_str());
    let search = app.submitted_search.as_deref().unwrap_or("");
    format!(
        "{:?}:{:?}:{parent_id}:{search}:{:?}",
        app.navigation.view, app.navigation.page, app.music_view
    )
}

/// Whether the All items page has a shelf for this kind. The selection must not keep ids the
/// page cannot show.
fn home_shelf_kind(kind: MediaKind) -> bool {
    matches!(
        kind,
        MediaKind::Movie
            | MediaKind::Series
            | MediaKind::Episode
            | MediaKind::Audio
            | MediaKind::Playlist
            | MediaKind::Folder
            | MediaKind::Other
    )
}

/// What the bulk toolbar asked for, applied after the borrow of the item list ends.
#[derive(Clone, Copy)]
enum SelectionToolbarAction {
    Clear,
    Watched(bool),
    Favorite(bool),
    Queue,
    Download,
}

/// The bulk-action bar shown while the grid has a selection. Actions are offered only when at
/// least one selected item supports the same worker command the single-item menu uses.
fn catalog_selection_toolbar(ui: &mut egui::Ui, app: &mut KattriApp, colors: Palette) {
    if !app.catalog_selection.is_active() {
        return;
    }
    let (can_update_user_data, can_queue, can_download) = {
        let mut can_update_user_data = false;
        let mut can_queue = false;
        let mut can_download = false;
        for item in app
            .items
            .iter()
            .filter(|item| app.catalog_selection.contains(&item.id))
        {
            if !matches!(
                item.kind,
                MediaKind::Folder | MediaKind::Playlist | MediaKind::Other
            ) {
                can_update_user_data = true;
            }
            can_queue |= item_menu::is_track(item);
            can_download |= is_downloadable_item_type(item.remote_type.as_deref());
        }
        (can_update_user_data, can_queue, can_download)
    };
    let count = app.catalog_selection.len();
    let count_label = ui_text_args(
        ids::BROWSE_SELECTION_COUNT,
        &[("count", &count.to_string())],
    );
    let mut action = None;
    egui::Frame::new()
        .fill(colors.raised)
        .stroke(Stroke::new(1.0, colors.accent))
        .corner_radius(theme::corner_radius(theme::RADIUS_OVERLAY))
        .inner_margin(egui::Margin::same(10))
        .show(ui, |ui| {
            ui.horizontal_wrapped(|ui| {
                ui.label(
                    RichText::new(count_label)
                        .size(15.0)
                        .strong()
                        .color(colors.text),
                );
                if ui
                    .add_enabled(
                        can_update_user_data,
                        egui::Button::new(ui_text(ids::BROWSE_SELECTION_MARK_WATCHED)),
                    )
                    .clicked()
                {
                    action = Some(SelectionToolbarAction::Watched(true));
                }
                if ui
                    .add_enabled(
                        can_update_user_data,
                        egui::Button::new(ui_text(ids::BROWSE_SELECTION_MARK_UNWATCHED)),
                    )
                    .clicked()
                {
                    action = Some(SelectionToolbarAction::Watched(false));
                }
                if ui
                    .add_enabled(
                        can_update_user_data,
                        egui::Button::new(ui_text(ids::BROWSE_SELECTION_ADD_FAVORITE)),
                    )
                    .clicked()
                {
                    action = Some(SelectionToolbarAction::Favorite(true));
                }
                if ui
                    .add_enabled(
                        can_update_user_data,
                        egui::Button::new(ui_text(ids::BROWSE_SELECTION_REMOVE_FAVORITE)),
                    )
                    .clicked()
                {
                    action = Some(SelectionToolbarAction::Favorite(false));
                }
                if ui
                    .add_enabled(
                        can_queue,
                        egui::Button::new(ui_text(ids::BROWSE_SELECTION_ADD_TO_QUEUE)),
                    )
                    .clicked()
                {
                    action = Some(SelectionToolbarAction::Queue);
                }
                if ui
                    .add_enabled(
                        can_download,
                        egui::Button::new(ui_text(ids::BROWSE_SELECTION_DOWNLOAD)),
                    )
                    .clicked()
                {
                    action = Some(SelectionToolbarAction::Download);
                }
                if ui.button(ui_text(ids::BROWSE_SELECTION_CLEAR)).clicked() {
                    action = Some(SelectionToolbarAction::Clear);
                }
                ui.label(
                    RichText::new(ui_text(ids::BROWSE_SELECTION_HINT))
                        .size(11.0)
                        .color(colors.muted),
                );
            });
        });
    ui.add_space(10.0);
    match action {
        Some(SelectionToolbarAction::Clear) => app.catalog_selection.clear(),
        Some(SelectionToolbarAction::Watched(played)) => app.bulk_set_played(played),
        Some(SelectionToolbarAction::Favorite(favorite)) => app.bulk_set_favorite(favorite),
        Some(SelectionToolbarAction::Queue) => app.bulk_add_to_queue(),
        Some(SelectionToolbarAction::Download) => app.bulk_download(),
        None => {}
    }
}

fn catalog_controls(ui: &mut egui::Ui, app: &mut KattriApp, colors: Palette) {
    let mut sort = app.catalog_sort;
    let mut order = app.catalog_sort_order;
    let mut played_filter = app.catalog_played_filter;
    let mut favorites_only = app.catalog_favorites_only;
    let mut genre = app.catalog_genre.clone();
    let mut studio = app.catalog_studio.clone();
    let mut year = app.catalog_year;
    let mut official_rating = app.catalog_official_rating.clone();
    let has_any_years = app
        .items
        .iter()
        .any(|item| item.production_year.is_some_and(|y| y > 0));
    let has_any_ratings = app.items.iter().any(|item| {
        item.official_rating
            .as_deref()
            .is_some_and(|r| !r.trim().is_empty())
    });
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing = egui::vec2(6.0, 4.0);
        ui.spacing_mut().interact_size.y = 22.0;
        egui::ComboBox::from_id_salt("catalog_sort")
            .width(124.0)
            .selected_text(format!(
                "{}: {}",
                ui_text(ids::BROWSE_SORT_LABEL),
                sort.label()
            ))
            .show_ui(ui, |ui| {
                for option in CatalogSort::ALL {
                    ui.selectable_value(&mut sort, option, option.label());
                }
            })
            .response
            .widget_info(|| {
                egui::WidgetInfo::labeled(
                    egui::Role::ComboBox,
                    true,
                    accessible_name(
                        ids::ACCESS_BROWSE_SORT_BY,
                        ui_text(ids::ACCESS_BROWSE_SORT_BY),
                    ),
                )
            });
        egui::ComboBox::from_id_salt("catalog_sort_order")
            .width(110.0)
            .selected_text(match order {
                ItemSortOrder::Ascending => ui_text(ids::BROWSE_SORT_ASCENDING),
                ItemSortOrder::Descending => ui_text(ids::BROWSE_SORT_DESCENDING),
            })
            .show_ui(ui, |ui| {
                ui.selectable_value(
                    &mut order,
                    ItemSortOrder::Ascending,
                    ui_text(ids::BROWSE_SORT_ASCENDING),
                );
                ui.selectable_value(
                    &mut order,
                    ItemSortOrder::Descending,
                    ui_text(ids::BROWSE_SORT_DESCENDING),
                );
            })
            .response
            .widget_info(|| {
                egui::WidgetInfo::labeled(
                    egui::Role::ComboBox,
                    true,
                    accessible_name(ids::ACCESS_BROWSE_SORT, ui_text(ids::ACCESS_BROWSE_SORT)),
                )
            });
        egui::ComboBox::from_id_salt("catalog_played_filter")
            .width(116.0)
            .selected_text(played_filter.label())
            .show_ui(ui, |ui| {
                for option in CatalogPlayedFilter::ALL
                    .into_iter()
                    .filter(|option| match option {
                        CatalogPlayedFilter::Played => {
                            app.catalog_filter_supported(ItemFilter::IsPlayed)
                        }
                        CatalogPlayedFilter::Unplayed => {
                            app.catalog_filter_supported(ItemFilter::IsUnplayed)
                        }
                        CatalogPlayedFilter::InProgress => {
                            app.catalog_filter_supported(ItemFilter::IsResumable)
                        }
                        CatalogPlayedFilter::Any => true,
                    })
                {
                    ui.selectable_value(&mut played_filter, option, option.label());
                }
            })
            .response
            .widget_info(|| {
                egui::WidgetInfo::labeled(
                    egui::Role::ComboBox,
                    true,
                    accessible_name(
                        ids::ACCESS_BROWSE_PLAYED_FILTER,
                        ui_text(ids::ACCESS_BROWSE_PLAYED_FILTER),
                    ),
                )
            });
        if !app.catalog_genres.is_empty() {
            egui::ComboBox::from_id_salt("catalog_genre")
                .width(120.0)
                .selected_text(
                    genre
                        .clone()
                        .unwrap_or_else(|| ui_text(ids::BROWSE_GENRE_ALL).to_owned()),
                )
                .height(360.0)
                .show_ui(ui, |ui| {
                    ui.selectable_value(&mut genre, None, ui_text(ids::BROWSE_GENRE_ALL));
                    for name in &app.catalog_genres {
                        ui.selectable_value(&mut genre, Some(name.clone()), name);
                    }
                })
                .response
                .widget_info(|| {
                    egui::WidgetInfo::labeled(
                        egui::Role::ComboBox,
                        true,
                        ui_text(ids::BROWSE_GENRE_LABEL),
                    )
                });
        }
        if !app.catalog_studios.is_empty() {
            let selected = studio
                .as_ref()
                .and_then(|id| {
                    app.catalog_studios
                        .iter()
                        .find(|(studio_id, _)| studio_id == id)
                })
                .map_or_else(
                    || ui_text(ids::BROWSE_STUDIO_ALL).to_owned(),
                    |(_, name)| name.clone(),
                );
            egui::ComboBox::from_id_salt("catalog_studio")
                .width(120.0)
                .selected_text(selected)
                .height(360.0)
                .show_ui(ui, |ui| {
                    ui.selectable_value(&mut studio, None, ui_text(ids::BROWSE_STUDIO_ALL));
                    for (id, name) in &app.catalog_studios {
                        ui.selectable_value(&mut studio, Some(id.clone()), name);
                    }
                })
                .response
                .widget_info(|| {
                    egui::WidgetInfo::labeled(
                        egui::Role::ComboBox,
                        true,
                        ui_text(ids::BROWSE_STUDIO_LABEL),
                    )
                });
        }
        if has_any_years || year.is_some() {
            let selected = year.map_or_else(|| "All Years".to_owned(), |y| y.to_string());
            egui::ComboBox::from_id_salt("catalog_year")
                .width(96.0)
                .selected_text(selected)
                .height(360.0)
                .show_ui(ui, |ui| {
                    ui.selectable_value(&mut year, None, "All Years");
                    let years: Vec<i32> = app
                        .items
                        .iter()
                        .filter_map(|item| item.production_year.filter(|y| *y > 0))
                        .collect::<std::collections::BTreeSet<_>>()
                        .into_iter()
                        .rev()
                        .collect();
                    for y in years {
                        ui.selectable_value(&mut year, Some(y), y.to_string());
                    }
                })
                .response
                .widget_info(|| egui::WidgetInfo::labeled(egui::Role::ComboBox, true, "Year"));
        }
        if has_any_ratings || official_rating.is_some() {
            let selected = official_rating
                .clone()
                .unwrap_or_else(|| "All Ratings".to_owned());
            egui::ComboBox::from_id_salt("catalog_official_rating")
                .width(104.0)
                .selected_text(selected)
                .height(360.0)
                .show_ui(ui, |ui| {
                    ui.selectable_value(&mut official_rating, None, "All Ratings");
                    let ratings: Vec<String> = app
                        .items
                        .iter()
                        .filter_map(|item| {
                            item.official_rating
                                .as_deref()
                                .map(str::trim)
                                .filter(|r| !r.is_empty())
                                .map(str::to_owned)
                        })
                        .collect::<std::collections::BTreeSet<_>>()
                        .into_iter()
                        .collect();
                    for rating in ratings {
                        ui.selectable_value(&mut official_rating, Some(rating.clone()), rating);
                    }
                })
                .response
                .widget_info(|| {
                    egui::WidgetInfo::labeled(egui::Role::ComboBox, true, "Parental Rating")
                });
        }
        if app.catalog_filter_supported(ItemFilter::IsFavorite) {
            ui.checkbox(
                &mut favorites_only,
                RichText::new(ui_text(ids::BROWSE_FILTER_FAVORITES_ONLY)).size(12.5),
            );
        }
    });
    if app.navigation.page == Page::Music && app.browse_context.is_none() {
        let mut view = app.music_view;
        ui.horizontal(|ui| {
            for option in crate::app::MusicView::ALL {
                let label = match option {
                    crate::app::MusicView::All => ui_text(ids::MUSIC_VIEW_ALL),
                    crate::app::MusicView::Albums => ui_text(ids::MUSIC_VIEW_ALBUMS),
                    crate::app::MusicView::Songs => ui_text(ids::MUSIC_VIEW_SONGS),
                };
                ui.selectable_value(&mut view, option, label);
            }
        });
        app.set_music_view(view);
    }
    let mut name_prefix = app.catalog_name_prefix;
    alphabet_picker(ui, &mut name_prefix, colors);
    app.set_catalog_genre(genre);
    app.set_catalog_studio(studio);
    app.set_catalog_year(year);
    app.set_catalog_official_rating(official_rating);
    app.set_catalog_sort(sort);
    app.set_catalog_sort_order(order);
    app.set_catalog_played_filter(played_filter);
    app.set_catalog_favorites_only(favorites_only);
    app.set_catalog_name_prefix(name_prefix);
}

/// Jellyfin Web's library tabs above the Movies and Shows grids. The selected tab is exposed
/// to assistive technology by `Button::selectable`, and a focused tab moves with the same
/// keyboard/gamepad actions as the rest of the shell.
fn library_tab_strip(ui: &mut egui::Ui, app: &mut KattriApp, gamepad_actions: &mut Vec<NavAction>) {
    let page = app.navigation.page;
    let tabs = LibraryTab::for_page(page);
    if tabs.is_empty() {
        return;
    }
    let mut picked = None;
    let mut responses = Vec::with_capacity(tabs.len());
    // Wrapped, like the filter rows: a narrow page must not push a tab past its right edge.
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing.x = 6.0;
        for tab in tabs {
            let enabled = app.library_tab_available(*tab);
            let selected = app.navigation.library_tab == *tab;
            let response = ui.add_enabled(
                enabled,
                egui::Button::selectable(selected, RichText::new(tab.label(page)).size(16.0)),
            );
            responses.push((*tab, response.clone()));
            if response.clicked() {
                picked = Some(*tab);
            }
        }
    });
    if let Some(index) = responses
        .iter()
        .position(|(_, response)| response.has_focus())
    {
        let accepted = [NavAction::Left, NavAction::Right, NavAction::Select];
        let action = (!ui.ctx().egui_wants_keyboard_input())
            .then(|| {
                crate::input::take_action(
                    ui.ctx(),
                    &accepted,
                    app.settings.settings().input.key_repeat,
                )
            })
            .flatten()
            .or_else(|| take_gamepad_action(gamepad_actions, &accepted));
        match action.map(direction::logical) {
            Some(NavAction::Left) if index > 0 => responses[index - 1].1.request_focus(),
            Some(NavAction::Right) if index + 1 < responses.len() => {
                responses[index + 1].1.request_focus();
            }
            Some(NavAction::Select) => picked = Some(responses[index].0),
            _ => {}
        }
    }
    if let Some(tab) = picked {
        app.select_library_tab(tab);
    }
}

/// The letters the alphabet picker offers after "All": `#` for digits and symbols, then A-Z.
const ALPHABET_PICKER_LETTERS: [char; 27] = [
    '#', 'A', 'B', 'C', 'D', 'E', 'F', 'G', 'H', 'I', 'J', 'K', 'L', 'M', 'N', 'O', 'P', 'Q', 'R',
    'S', 'T', 'U', 'V', 'W', 'X', 'Y', 'Z',
];

/// A row of letters that narrows the library to names starting with one of them.
fn alphabet_picker(ui: &mut egui::Ui, prefix: &mut Option<char>, colors: Palette) {
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing = egui::vec2(2.0, 2.0);
        ui.spacing_mut().interact_size.y = 20.0;
        let all = ui.add(
            egui::Button::selectable(
                prefix.is_none(),
                RichText::new(ui_text(ids::BROWSE_ALPHABET_ALL))
                    .size(12.0)
                    .color(colors.text),
            )
            .min_size(egui::vec2(18.0, 20.0)),
        );
        if all.clicked() {
            *prefix = None;
        }
        for letter in ALPHABET_PICKER_LETTERS {
            let selected = *prefix == Some(letter);
            let response = ui
                .add(
                    egui::Button::selectable(
                        selected,
                        RichText::new(letter.to_string()).monospace().size(12.0),
                    )
                    .min_size(egui::vec2(18.0, 20.0)),
                )
                .on_hover_ui(|ui| {
                    if letter == '#' {
                        ui.label(ui_text(ids::BROWSE_ALPHABET_SYMBOLS));
                    } else {
                        let mut buf = [0u8; 4];
                        let letter_str = letter.encode_utf8(&mut buf);
                        ui.label(ui_text_args(
                            ids::BROWSE_ALPHABET_LETTER,
                            &[("letter", letter_str)],
                        ));
                    }
                });
            if response.clicked() {
                *prefix = if selected { None } else { Some(letter) };
            }
        }
    });
}

/// Only a movie or an episode is one file the server can return from `/Items/{id}/Download`.
/// Series, seasons, folders, and collections have no single file, so they get no button.
pub(crate) fn is_downloadable_item_type(item_type: Option<&str>) -> bool {
    matches!(
        item_type,
        Some("Movie" | "Episode" | "Video" | "MusicVideo" | "Book" | "AudioBook")
    )
}

#[cfg(test)]
mod download_button_tests {
    use super::is_downloadable_item_type;

    #[test]
    fn only_single_files_get_a_download_button() {
        for item_type in [
            "Movie",
            "Episode",
            "Video",
            "MusicVideo",
            "Book",
            "AudioBook",
        ] {
            assert!(is_downloadable_item_type(Some(item_type)), "{item_type}");
        }
        assert!(!super::is_playable_item_type(Some("Book")));
        assert!(super::is_playable_item_type(Some("MusicVideo")));
        for item_type in ["Series", "Season", "Folder", "BoxSet", "Audio", "Playlist"] {
            assert!(!is_downloadable_item_type(Some(item_type)), "{item_type}");
        }
        assert!(!is_downloadable_item_type(None));
    }
}

fn details_panel(
    ui: &mut egui::Ui,
    app: &mut KattriApp,
    colors: Palette,
    visible_artwork: &mut Vec<(String, String)>,
) {
    if app.person.selected.is_some() {
        person_page_panel(ui, app, colors);
        return;
    }
    if app.browse.details.selected_item_id.is_none() {
        return;
    }

    // Some(start_over) when the viewer pressed Play, Resume or Start over; theme when the
    // viewer asked for the item's theme media.
    let mut play_requests = PlayButtonRequest::default();
    let mut detail_back = false;
    let mut queue_audio_clicked = false;
    let mut play_next_clicked = false;
    let mut queue_album_clicked = false;
    let mut download_album_clicked = false;
    let mut detail_error_action = None;
    let mut season_to_load = None;
    let mut episode_to_open = None;
    let mut episode_page_to_open = None;
    let mut shuffle_series = None;
    let mut sibling_to_open = None;
    let mut version_picked = None;
    let mut extra_to_play = None;
    let mut person_to_open = None;
    let mut similar_item_to_open = None;
    let mut download_target: Option<(String, String)> = None;
    let mut save_subtitle_style_target = None;
    let mut requested_chapter_ticks: Option<u64> = None;
    let panel = egui::Frame::new()
        .fill(colors.surface())
        .stroke(colors.rim())
        .corner_radius(theme::corner_radius(theme::RADIUS_PANEL))
        .inner_margin(egui::Margin::same(theme::SPACE_LG as i8))
        .show(ui, |ui| {
            if app.browse.details.details_loading {
                if app.browse.details.selected_details.is_none()
                    && let Some(id) = app.browse.details.selected_item_id.as_deref()
                    && let Some(card) = app.home.media().find(|item| item.id == id)
                {
                    ui.heading(&card.title);
                    if let Some(specs) = app.home.cached_specs(id) {
                        ui.label(RichText::new(specs).strong().size(15.0));
                    }
                }
                ui.horizontal(|ui| {
                    ui.spinner();
                    ui.label(
                        RichText::new(ui_text(ids::DETAIL_STATUS_LOADING)).color(colors.muted),
                    );
                });
            }

            if let Some(item) = app.browse.details.selected_details.as_ref() {
                let detail_panel_id =
                    egui::Id::unique(("item_detail_panel", app.connection_generation(), &item.id));
                DETAIL_PANEL_STATE.with_borrow_mut(|state| {
                    if state.as_ref().is_none_or(|(id, _)| *id != detail_panel_id) {
                        *state = Some((detail_panel_id, detail::DetailPanel::default()));
                    }
                    if let Some((_, panel)) = state.as_mut() {
                        panel.set_media_source(app.playback_info.as_ref().and_then(|info| {
                            let index = app
                                .chosen_playback_selection(info)
                                .map_or(0, |selection| selection.source_index);
                            info.media_sources.get(index)
                        }));
                        if app
                            .playback_info
                            .as_ref()
                            .is_none_or(|info| info.media_sources.len() <= 1)
                        {
                            panel.use_cached_specs(item, app.home.cached_specs(&item.id));
                        }
                        panel.set_logo(app.item_logos.get(&item.id).map(|texture| {
                            egui::load::SizedTexture::new(texture.id(), texture.size_vec2())
                        }));
                        panel.set_backdrop_height_percent(
                            app.settings
                                .settings()
                                .general
                                .details_backdrop_height_percent(),
                        );
                        panel.set_hide_unwatched_spoilers(
                            app.settings
                                .settings()
                                .general
                                .hide_unwatched_episode_spoilers,
                        );
                        let header = panel.show(
                            ui,
                            item,
                            app.selected_artwork_texture.as_ref(),
                            |index| {
                                app.episode_thumbnails
                                    .get(&format!("{}:chapter:{index}", item.id))
                                    .map(egui::TextureHandle::id)
                            },
                            |ui| {
                                detail_play_buttons(
                                    ui,
                                    app,
                                    item,
                                    colors,
                                    &mut play_requests,
                                    &mut download_target,
                                );
                            },
                        );
                        detail_back |= header.back;
                        if let Some(person_id) = header.person_id {
                            person_to_open.get_or_insert(person_id);
                        }
                        requested_chapter_ticks = panel.take_requested_chapter_ticks();
                        if matches!(
                            item.item_type.as_deref(),
                            Some("Movie" | "Episode" | "Video")
                        ) {
                            let series = item.series_id.as_deref().filter(|id| !id.is_empty());
                            let key = series.unwrap_or(&item.id);
                            let label = if series.is_some() {
                                "Subtitle style for this series"
                            } else {
                                "Subtitle style for this title"
                            };
                            egui::CollapsingHeader::new(label)
                                .id_salt((detail_panel_id, "subtitle_style"))
                                .show(ui, |ui| {
                                    let draft = panel
                                        .subtitle_draft
                                        .get_or_insert_with(|| app.title_subtitle_draft(key));
                                    ui.checkbox(
                                        &mut draft.bold,
                                        ui_text(ids::SETTINGS_MEDIA_SUBTITLE_BOLD),
                                    );
                                    ui.add(
                                        egui::Slider::new(&mut draft.size, -1..=100)
                                            .text(ui_text(ids::SETTINGS_MEDIA_SUBTITLE_SIZE)),
                                    );
                                    ui.add(
                                        egui::Slider::new(&mut draft.border_size, -1..=10).text(
                                            ui_text(ids::SETTINGS_MEDIA_SUBTITLE_OUTLINE_SIZE),
                                        ),
                                    );
                                    if ui
                                        .button(ui_text(ids::DETAIL_BUTTON_SAVE_SUBTITLE_STYLE))
                                        .clicked()
                                    {
                                        save_subtitle_style_target =
                                            Some((key.to_owned(), draft.clone()));
                                    }
                                    if ui.button("Reset edits").clicked() {
                                        *draft = app.title_subtitle_draft(key);
                                    }
                                });
                        }
                    }
                });
                if let Some(user_data) = item.user_data.as_ref() {
                    let mut state = Vec::new();
                    if user_data.is_favorite == Some(true) {
                        state.push(ui_text(ids::DETAIL_STATE_FAVORITE).to_owned());
                    }
                    if user_data.played == Some(true) {
                        state.push(ui_text(ids::DETAIL_STATE_PLAYED).to_owned());
                    }
                    if let Some(count) = user_data.play_count.filter(|count| *count > 0) {
                        state.push(ui_text_args(
                            ids::DETAIL_STATE_PLAYED_COUNT,
                            &[("count", &count.to_string())],
                        ));
                    }
                    if !state.is_empty() {
                        ui.add_space(6.0);
                        ui.label(
                            RichText::new(state.join("  ·  "))
                                .size(11.0)
                                .color(colors.muted),
                        );
                    }
                }
                if let Some(message) = app.playback_error.as_deref() {
                    ui.label(
                        RichText::new(ui_text_args(
                            ids::PLAYBACK_ERROR_NEGOTIATION,
                            &[("message", message)],
                        ))
                        .size(12.0)
                        .color(colors.danger),
                    );
                }
                if let Some(info) = app.playback_info.as_ref() {
                    if let Some(error_code) = info.error_code {
                        let message = match error_code {
                            jellyfin_api::PlaybackErrorCode::NotAllowed => {
                                ui_text(ids::PLAYBACK_ERROR_NOT_ALLOWED)
                            }
                            jellyfin_api::PlaybackErrorCode::NoCompatibleStream => {
                                ui_text(ids::PLAYBACK_ERROR_NO_STREAM)
                            }
                            jellyfin_api::PlaybackErrorCode::RateLimitExceeded => {
                                ui_text(ids::PLAYBACK_ERROR_RATE_LIMITED)
                            }
                            jellyfin_api::PlaybackErrorCode::Unknown => {
                                ui_text(ids::PLAYBACK_ERROR_UNKNOWN)
                            }
                        };
                        ui.label(RichText::new(message).size(12.0).color(colors.danger));
                    } else if info.media_sources.is_empty()
                        || app.chosen_playback_selection(info).is_none()
                    {
                        ui.label(
                            RichText::new(ui_text(ids::PLAYBACK_ERROR_NO_SOURCE))
                                .size(12.0)
                                .color(colors.muted),
                        );
                    }
                }
                if let Some(status) = app.playback_start_status.as_deref() {
                    ui.label(RichText::new(status).size(11.0).color(colors.muted));
                }
                if let Some(message) = app.playback_start_error.as_deref() {
                    ui.label(
                        RichText::new(ui_text_args(
                            ids::PLAYBACK_ERROR_SERVER_START,
                            &[("message", message)],
                        ))
                        .size(12.0)
                        .color(colors.danger),
                    );
                }
                if let Some(info) = app.playback_info.as_ref()
                    && info.error_code.is_none()
                {
                    let index = app
                        .chosen_playback_selection(info)
                        .map_or(0, |selection| selection.source_index);
                    if info.media_sources.len() > 1 {
                        let mut picked = index;
                        ui.horizontal(|ui| {
                            ui.label(
                                RichText::new(ui_text(ids::DETAIL_VERSION_LABEL))
                                    .color(colors.muted),
                            );
                            let combo = egui::ComboBox::from_id_salt("detail_version")
                                .selected_text(media_source::picker_label(
                                    &info.media_sources[index],
                                    index,
                                    item.run_time_ticks,
                                ))
                                .show_ui(ui, |ui| {
                                    let memory = app.series_language_memory();
                                    let selected_runtime =
                                        info.media_sources[index].run_time_ticks.filter(|t| *t > 0);
                                    for (option, source) in info.media_sources.iter().enumerate() {
                                        let assessment =
                                            kattri_client_core::playback_plan::assess_source(
                                                source,
                                                app.device_profile(),
                                                app.playback_request_overrides(),
                                            );
                                        let mut label = media_source::picker_label(
                                            source,
                                            option,
                                            item.run_time_ticks,
                                        );
                                        if let (Some(current), Some(other)) =
                                            (selected_runtime, source.run_time_ticks)
                                            && other > 0
                                            && current != other
                                        {
                                            label.push_str(" · ");
                                            label.push_str(ui_text(ids::DETAIL_ROUTE_DIFFERENT));
                                        }
                                        label.push('\n');
                                        label.push_str(&media_source::delivery_preview(assessment));
                                        let tracks = media_source::track_preview(
                                            source,
                                            &memory,
                                            item.series_id.as_deref(),
                                        );
                                        if !tracks.is_empty() {
                                            label.push('\n');
                                            label.push_str(&tracks);
                                        }
                                        if ui
                                            .add_enabled(
                                                assessment
                                                    .capabilities
                                                    .preferred_method()
                                                    .is_some(),
                                                egui::Button::selectable(option == picked, label),
                                            )
                                            .clicked()
                                        {
                                            picked = option;
                                        }
                                    }
                                });
                            with_access_name(
                                combo.response,
                                egui::Role::ComboBox,
                                ids::DETAIL_VERSION_LABEL,
                            );
                        });
                        if picked != index {
                            version_picked = Some(picked);
                        }
                    }
                    if let Some(source) = info.media_sources.get(index) {
                        egui::CollapsingHeader::new(ui_text(ids::DETAIL_MEDIA_INFO))
                            .id_salt("detail_media_info")
                            .show(ui, |ui| {
                                let assessment = kattri_client_core::playback_plan::assess_source(
                                    source,
                                    app.device_profile(),
                                    app.playback_request_overrides(),
                                );
                                ui.label(format!(
                                    "{}  {}",
                                    ui_text(ids::DETAIL_ROUTE_PREVIEW),
                                    media_source::delivery_preview(assessment)
                                ));
                                let tracks = media_source::track_preview(
                                    source,
                                    &app.series_language_memory(),
                                    item.series_id.as_deref(),
                                );
                                if !tracks.is_empty() {
                                    ui.label(tracks);
                                }
                                for line in media_source::summary_lines(source) {
                                    ui.label(RichText::new(line).size(12.0).color(colors.muted));
                                }
                            });
                    }
                }
                if item.item_type.as_deref() == Some("Audio") {
                    ui.horizontal(|ui| {
                        if ui.button(ui_text(ids::MUSIC_QUEUE_ADD)).clicked() {
                            queue_audio_clicked = true;
                        }
                        if ui.button(ui_text(ids::MUSIC_QUEUE_PLAY_NEXT)).clicked() {
                            play_next_clicked = true;
                        }
                    });
                } else if item.item_type.as_deref() == Some("MusicAlbum") {
                    ui.horizontal(|ui| {
                        if ui
                            .add_enabled(
                                !app.album_tracks.loading,
                                egui::Button::new(ui_text(ids::MUSIC_ALBUM_PLAY_FIRST)),
                            )
                            .clicked()
                        {
                            queue_album_clicked = true;
                        }
                        // Only after the bounded track load succeeded: an album with no tracks
                        // and a server that forbids downloads both get no button.
                        if app.album_download_all_visible()
                            && ui.button(ui_text(ids::MUSIC_ALBUM_DOWNLOAD_ALL)).clicked()
                        {
                            download_album_clicked = true;
                        }
                        if app.album_tracks.loading {
                            ui.spinner();
                            ui.label(
                                RichText::new(ui_text(ids::MUSIC_ALBUM_LOADING_TRACKS))
                                    .color(colors.muted),
                            );
                        }
                    });
                    if let Some(error) = app.album_tracks.error {
                        ui.label(
                            RichText::new(ui_text_args(
                                ids::MUSIC_ALBUM_LOAD_FAILED,
                                &[("error", crate::ui::status::message(error))],
                            ))
                            .color(colors.danger),
                        );
                    }
                }
                if !app.track_lyrics.is_empty() {
                    ui.add_space(14.0);
                    let active_position = app.active_player_position_for(&item.id);
                    lyrics::show_track_lyrics(ui, &app.track_lyrics, active_position, colors);
                }
                if !app.item_extras.is_empty() {
                    ui.add_space(14.0);
                    ui.label(
                        RichText::new(ui_text(ids::DETAIL_EXTRAS))
                            .size(20.0)
                            .strong()
                            .color(colors.text),
                    );
                    egui::ScrollArea::horizontal()
                        .id_salt("detail_extras")
                        .auto_shrink([false, true])
                        .show(ui, |ui| {
                            ui.horizontal(|ui| {
                                for extra in &app.item_extras {
                                    if ui
                                        .add(
                                            egui::Button::new(format!("▶  {}", extra.name))
                                                .min_size(egui::vec2(0.0, 36.0)),
                                        )
                                        .clicked()
                                    {
                                        extra_to_play = Some(extra.id.clone());
                                    }
                                }
                            });
                        });
                }
                if item.item_type.as_deref() == Some("Episode") && !app.season_siblings.is_empty() {
                    ui.add_space(16.0);
                    ui.label(
                        RichText::new(ui_text(ids::DETAIL_MORE_FROM_SEASON))
                            .size(20.0)
                            .strong()
                            .color(colors.text),
                    );
                    ui.add_space(8.0);
                    egui::ScrollArea::horizontal()
                        .id_salt("detail_season_siblings")
                        .auto_shrink([false, true])
                        .show(ui, |ui| {
                            ui.horizontal(|ui| {
                                ui.spacing_mut().item_spacing.x = 14.0;
                                for sibling in &app.season_siblings {
                                    let card_w = 220.0;
                                    let thumb_h = 124.0;
                                    let (card_rect, resp) = ui.allocate_exact_size(
                                        egui::vec2(card_w, thumb_h + 44.0),
                                        egui::Sense::click(),
                                    );
                                    let resp = resp.on_hover_cursor(egui::CursorIcon::PointingHand);
                                    let thumb_rect = egui::Rect::from_min_size(
                                        card_rect.left_top(),
                                        egui::vec2(card_w, thumb_h),
                                    );
                                    let rounding = theme::corner_radius(theme::RADIUS_CONTROL);
                                    ui.painter()
                                        .rect_filled(thumb_rect, rounding, colors.raised);
                                    if let Some(texture) = app.episode_thumbnails.get(&sibling.id) {
                                        ui.painter().add(
                                            egui::epaint::RectShape::filled(
                                                thumb_rect,
                                                rounding,
                                                Color32::WHITE,
                                            )
                                            .with_texture(
                                                texture.id(),
                                                egui::Rect::from_min_max(
                                                    egui::pos2(0.0, 0.0),
                                                    egui::pos2(1.0, 1.0),
                                                ),
                                            ),
                                        );
                                    }
                                    let (border_color, border_width) = if resp.has_focus() {
                                        (colors.focus, theme::FOCUS_RING_WIDTH)
                                    } else if resp.hovered() {
                                        (colors.accent, 1.5)
                                    } else {
                                        (colors.divider, 1.0)
                                    };
                                    ui.painter().rect_stroke(
                                        thumb_rect,
                                        rounding,
                                        Stroke::new(border_width, border_color),
                                        egui::StrokeKind::Inside,
                                    );
                                    if let Some(code) =
                                        match (sibling.parent_index_number, sibling.index_number) {
                                            (Some(s), Some(e)) => Some(format!("S{s} · E{e}")),
                                            (None, Some(e)) => Some(format!("E{e}")),
                                            _ => None,
                                        }
                                    {
                                        let badge_galley = ui.painter().layout_no_wrap(
                                            code,
                                            FontId::proportional(11.5),
                                            Color32::WHITE,
                                        );
                                        let pad = egui::vec2(6.0, 2.0);
                                        let badge_rect = egui::Rect::from_min_size(
                                            egui::pos2(
                                                thumb_rect.left() + 6.0,
                                                thumb_rect.bottom()
                                                    - badge_galley.size().y
                                                    - pad.y * 2.0
                                                    - 8.0,
                                            ),
                                            badge_galley.size() + pad * 2.0,
                                        );
                                        ui.painter().rect_filled(
                                            badge_rect,
                                            CornerRadius::same(5),
                                            Color32::from_black_alpha(190),
                                        );
                                        ui.painter().galley(
                                            badge_rect.left_top() + pad,
                                            badge_galley,
                                            Color32::WHITE,
                                        );
                                    }
                                    if let Some(user_data) = sibling.user_data.as_ref()
                                        && let (Some(pos), Some(total)) = (
                                            user_data.playback_position_ticks,
                                            sibling.run_time_ticks,
                                        )
                                        && pos > 0
                                        && total > 0
                                    {
                                        let frac = (pos as f32 / total as f32).clamp(0.0, 1.0);
                                        let bar = egui::Rect::from_min_max(
                                            egui::pos2(
                                                thumb_rect.left(),
                                                thumb_rect.bottom() - 3.0,
                                            ),
                                            egui::pos2(
                                                thumb_rect.left() + thumb_rect.width() * frac,
                                                thumb_rect.bottom(),
                                            ),
                                        );
                                        ui.painter().rect_filled(bar, 0.0, colors.accent);
                                    }
                                    let title_color = if resp.hovered() || resp.has_focus() {
                                        colors.accent
                                    } else {
                                        colors.text
                                    };
                                    let mut title_job = egui::text::LayoutJob::simple_singleline(
                                        sibling.name.clone(),
                                        FontId::proportional(13.5),
                                        title_color,
                                    );
                                    title_job.wrap =
                                        egui::text::TextWrapping::truncate_at_width(card_w);
                                    let title_galley = ui.painter().layout_job(title_job);
                                    ui.painter().galley(
                                        egui::pos2(
                                            thumb_rect.left() + 2.0,
                                            thumb_rect.bottom() + 6.0,
                                        ),
                                        title_galley,
                                        title_color,
                                    );
                                    if let Some(rt) = detail::format_runtime(sibling.run_time_ticks)
                                    {
                                        ui.painter().text(
                                            egui::pos2(
                                                thumb_rect.left() + 2.0,
                                                thumb_rect.bottom() + 25.0,
                                            ),
                                            egui::Align2::LEFT_TOP,
                                            rt,
                                            FontId::proportional(11.5),
                                            colors.muted,
                                        );
                                    }
                                    if resp.clicked() {
                                        sibling_to_open = Some(sibling.id.clone());
                                    }
                                }
                            });
                        });
                }
                if item.item_type.as_deref() == Some("Series") {
                    ui.add_space(10.0);
                    ui.horizontal_wrapped(|ui| {
                        if let Some(episode) = app.series_next_up_episode(&item.id) {
                            let resumable = item_resume_ticks(episode).is_some();
                            if series_next_up_button(ui, episode, colors, resumable).clicked() {
                                episode_to_open = Some((episode.id.clone(), false));
                            }
                            if resumable
                                && ui
                                    .add(hero_secondary_button(
                                        ui_text(ids::PLAYBACK_BUTTON_START_OVER),
                                        130.0,
                                    ))
                                    .clicked()
                            {
                                episode_to_open = Some((episode.id.clone(), true));
                            }
                        }
                        let shuffle = egui::Button::new(
                            RichText::new(ui_text(ids::SERIES_BUTTON_SHUFFLE)).size(16.0),
                        )
                        .fill(colors.raised)
                        .corner_radius(CornerRadius::same(24))
                        .min_size(egui::vec2(120.0, 48.0));
                        if ui.add(shuffle).clicked() {
                            shuffle_series = Some(item.id.clone());
                        }
                    });
                    ui.add_space(14.0);
                    ui.label(
                        RichText::new(ui_text(ids::SERIES_HEADING_SEASONS))
                            .size(20.0)
                            .strong()
                            .color(colors.text),
                    );
                    if app.series.seasons_loading {
                        ui.horizontal(|ui| {
                            ui.spinner();
                            ui.label(
                                RichText::new(ui_text(ids::SERIES_STATUS_LOADING_SEASONS))
                                    .color(colors.muted),
                            );
                        });
                    } else if let Some(error) = app.series.seasons_error.as_deref() {
                        ui.label(
                            RichText::new(ui_text_args(
                                ids::SERIES_ERROR_LOAD_SEASONS,
                                &[("error", error)],
                            ))
                            .color(colors.danger),
                        );
                    } else if app.series.seasons.is_empty() {
                        ui.label(
                            RichText::new(ui_text(ids::SERIES_EMPTY_SEASONS)).color(colors.muted),
                        );
                    } else {
                        let series_id = item.id.clone();
                        let series_view_id = egui::Id::unique(("series_presentation", series_id));
                        SERIES_PRESENTATION_STATE.with_borrow_mut(|state| {
                            if state.as_ref().is_none_or(|(id, _)| *id != series_view_id) {
                                *state =
                                    Some((series_view_id, series::SeriesPresentation::default()));
                            }
                            if let Some((_, presentation)) = state.as_mut() {
                                presentation.set_hide_unwatched_spoilers(
                                    app.settings
                                        .settings()
                                        .general
                                        .hide_unwatched_episode_spoilers,
                                );
                                let response = presentation.show(
                                    ui,
                                    &app.series.seasons,
                                    &app.series.episodes,
                                    &app.episode_thumbnails,
                                );
                                if response.selected_season_id.as_deref()
                                    != app.series.selected_season_id.as_deref()
                                {
                                    season_to_load = response.selected_season_id.clone();
                                }
                                if let Some(id) = response.activated_episode_id {
                                    episode_to_open = Some((id, response.start_over));
                                }
                                episode_page_to_open = response.opened_episode_id.clone();
                            }
                        });
                        if app.series.episodes_loading {
                            ui.horizontal(|ui| {
                                ui.spinner();
                                ui.label(
                                    RichText::new(ui_text(ids::SERIES_STATUS_LOADING_EPISODES))
                                        .color(colors.muted),
                                );
                            });
                        } else if let Some(error) = app.series.episodes_error.as_deref() {
                            ui.label(
                                RichText::new(ui_text_args(
                                    ids::SERIES_ERROR_LOAD_SEASON,
                                    &[("error", error)],
                                ))
                                .color(colors.danger),
                            );
                        } else if !app.series.episodes.is_empty() {
                            let selected_season =
                                app.series.selected_season_id.as_deref().and_then(|id| {
                                    app.series.seasons.iter().find(|season| season.id == id)
                                });
                            let is_specials = selected_season
                                .and_then(|season| season.index_number)
                                .is_some_and(|num| num == 0);
                            if !is_specials {
                                let episode_numbers: Vec<u32> = app
                                    .series
                                    .episodes
                                    .iter()
                                    .filter_map(|ep| ep.index_number)
                                    .filter_map(|num| u32::try_from(num).ok())
                                    .collect();
                                if let Some(gaps) =
                                    kattri_client_core::episode_gaps::detect_season_episode_gaps(
                                        &episode_numbers,
                                        None,
                                    )
                                {
                                    let season_name =
                                        selected_season.map(|season| season.name.as_str());
                                    ui.add_space(6.0);
                                    ui.label(
                                        RichText::new(gaps.label(season_name))
                                            .size(12.5)
                                            .color(colors.muted),
                                    );
                                }
                            }
                        }
                    }
                }
                let studios = item
                    .studios
                    .as_deref()
                    .unwrap_or_default()
                    .iter()
                    .filter_map(|studio| studio.name.as_deref().map(str::trim))
                    .filter(|name| !name.is_empty())
                    .take(5)
                    .collect::<Vec<_>>();
                if !studios.is_empty() {
                    ui.add_space(10.0);
                    ui.horizontal_wrapped(|ui| {
                        ui.spacing_mut().item_spacing.x = 16.0;
                        ui.label(
                            RichText::new(format!("Studios: {}", studios.join(", ")))
                                .size(13.0)
                                .color(colors.muted),
                        );
                    });
                }
                let cast = item
                    .people
                    .as_deref()
                    .unwrap_or_default()
                    .iter()
                    .take(20)
                    .filter_map(|person| {
                        let name = person
                            .name
                            .as_deref()
                            .map(str::trim)
                            .filter(|name| !name.is_empty())?;
                        Some(people::CastPerson {
                            id: person.id.clone(),
                            name: name.to_owned(),
                            role: person
                                .role
                                .as_deref()
                                .map(str::trim)
                                .filter(|role| !role.is_empty())
                                .map(str::to_owned),
                            primary_image_tag: person.primary_image_tag.clone(),
                        })
                    })
                    .collect::<Vec<_>>();
                let people_action = people::draw(
                    ui,
                    &cast,
                    &app.similar.items,
                    &app.similar.media,
                    &item.id,
                    &app.person.artwork_textures,
                    visible_artwork,
                );
                if let Some(person_id) = people_action.person_id {
                    person_to_open = Some(person_id);
                }
                similar_item_to_open = people_action.item_id;
            } else if let Some(message) = app.browse.details.details_error.clone() {
                detail_error_action = detail_error_panel(ui, &message, colors);
            } else if !app.browse.details.details_loading {
                ui.add_space(6.0);
                ui.label(RichText::new(ui_text(ids::DETAIL_EMPTY_DETAILS)).color(colors.muted));
            }
        });
    if app.tv_mode
        && let Some(id) = ui.memory(|m| m.focused())
        && let Some(active) = ui.ctx().read_response(id)
        && active.layer_id == ui.layer_id()
        && panel.response.rect.contains(active.rect.center())
    {
        tv_focus_outline(ui, &active, 20);
        // Directional focus can move at the end of the previous frame, after
        // this scroll area was drawn. Reveal each new destination once.
        let key = ui.scope_id().with("detail-scroll-focus");
        let moved = ui.data_mut(|data| {
            let previous = data.get_temp::<egui::Id>(key);
            data.insert_temp(key, id);
            previous != Some(id)
        });
        let target = active.rect.expand(8.0);
        if (moved || active.gained_focus()) && !ui.clip_rect().contains_rect(target) {
            ui.scroll_to_rect(target, Some(Align::Center));
        }
    }
    if detail_back {
        app.navigate_back();
    }
    match detail_error_action {
        Some(DetailErrorAction::Back) => app.navigate_back(),
        Some(DetailErrorAction::Retry) => app.retry_item_details(),
        None => {}
    }
    let watched_clicked = play_requests.watched_clicked;
    let favorite_clicked = play_requests.favorite_clicked;
    if watched_clicked {
        app.request_watched_toggle();
    }
    if favorite_clicked {
        app.request_favorite_toggle();
    }
    if queue_audio_clicked || play_next_clicked {
        app.queue_selected_audio(play_next_clicked);
    }
    if queue_album_clicked {
        app.request_selected_album_tracks();
    }
    if download_album_clicked {
        app.download_selected_album();
    }
    if let Some(season_id) = season_to_load {
        app.select_series_season(season_id);
        ui.ctx().request_repaint();
    }
    if let Some((episode_id, start_over)) = episode_to_open {
        app.play_item(episode_id, start_over);
        ui.ctx().request_repaint();
    }
    if let Some(ticks) = requested_chapter_ticks
        && let Some(item_id) = app.browse.details.selected_item_id.clone()
    {
        let ticks = i64::try_from(ticks).unwrap_or(i64::MAX);
        app.play_item_at(item_id, true, Some(ticks));
        ui.ctx().request_repaint();
    }
    if let Some(extra_id) = extra_to_play {
        app.play_child_item(extra_id);
        ui.ctx().request_repaint();
    }
    if let Some(index) = version_picked {
        app.set_preferred_source(index);
    }
    if let Some(episode_id) = sibling_to_open {
        app.open_sibling_item(episode_id);
        ui.ctx().request_repaint();
    }
    if let Some(series_id) = shuffle_series {
        app.shuffle_series(series_id);
        ui.ctx().request_repaint();
    }
    if let Some(episode_id) = episode_page_to_open {
        app.open_child_item(episode_id);
        ui.ctx().request_repaint();
    }
    if let Some(person_id) = person_to_open {
        app.open_person_page_by_id(&person_id);
        ui.ctx().request_repaint();
    }
    if let Some(item_id) = similar_item_to_open {
        app.select_item(item_id);
        ui.ctx().request_repaint();
    }
    if let Some((item_id, title)) = download_target {
        app.start_download(&item_id, &title);
    }
    if let Some((key, draft)) = save_subtitle_style_target {
        app.save_title_subtitle_style(&key, draft);
    }
    if let Some(trailer_id) = play_requests.trailer_id {
        app.play_child_item(trailer_id);
        ui.ctx().request_repaint();
    }
    if play_requests.theme {
        app.play_theme_media();
        ui.ctx().request_repaint();
    }
    if let Some(start_over) = play_requests.start_over
        && detail_error_action.is_none()
        && let Some(item_id) = app.browse.details.selected_item_id.clone()
    {
        app.play_item(item_id, start_over);
        ui.ctx().request_repaint();
    }
    ui.add_space(20.0);
}

/// Item types that are containers or people. Play does not apply to them; their pages list
/// children (seasons, tracks, items) instead.
fn is_playable_item_type(item_type: Option<&str>) -> bool {
    !matches!(
        item_type,
        Some(
            "Series"
                | "Season"
                | "BoxSet"
                | "MusicAlbum"
                | "MusicArtist"
                | "Person"
                | "Folder"
                | "CollectionFolder"
                | "Playlist"
                | "Genre"
                | "Studio"
                | "Book"
        )
    )
}

/// "Play S1:E3 · Title", or "Resume …" when the episode was left part way.
fn series_next_up_button(
    ui: &mut egui::Ui,
    episode: &jellyfin_api::BaseItemDto,
    colors: Palette,
    resumable: bool,
) -> egui::Response {
    let label = episode_display_label(episode);
    let text = ui_text_args(
        if resumable {
            ids::SERIES_BUTTON_RESUME_NEXT_UP
        } else {
            ids::SERIES_BUTTON_PLAY_NEXT_UP
        },
        &[("episode", label.as_str())],
    );
    ui.add(
        egui::Button::new(
            RichText::new(text)
                .size(17.0)
                .strong()
                .color(colors.background),
        )
        .fill(colors.accent)
        .corner_radius(CornerRadius::same(24))
        .min_size(egui::vec2(150.0, 48.0)),
    )
}

/// "S1:E3 · Title" for an episode with season and episode numbers, else its name.
pub(crate) fn episode_display_label(episode: &jellyfin_api::BaseItemDto) -> String {
    match (episode.parent_index_number, episode.index_number) {
        (Some(season), Some(number)) => format!("S{season}:E{number} · {}", episode.name),
        (None, Some(number)) => format!("E{number} · {}", episode.name),
        _ => episode.name.clone(),
    }
}

#[cfg(test)]
mod catalog_layout_tests {
    use super::{GRID_GAP, grid_columns};

    #[test]
    fn virtual_rows_preserve_extent_widget_ids_and_keyboard_neighbours() {
        use super::{CatalogView, LibrarySelection, MediaItem, poster_grid};
        let media: Vec<_> = (0..151)
            .map(|n| {
                MediaItem::poster_from_api(
                    serde_json::from_value(serde_json::json!({
                        "Id": format!("id-{n}"), "Name": "Test", "Type": "Movie",
                    }))
                    .unwrap(),
                )
            })
            .collect();
        let items: Vec<_> = media.iter().collect();
        for list_layout in [false, true] {
            for artwork_scale in [0.78, 1.0, 1.28] {
                let ctx = egui::Context::default();
                let draw = |clip: f32, focused: &str, events: Vec<egui::Event>| {
                    let mut entries = vec![];
                    let mut bottom = 0.0;
                    let mut output = ctx.run_ui(
                        egui::RawInput {
                            screen_rect: Some(egui::Rect::from_min_size(
                                egui::Pos2::ZERO,
                                egui::vec2(820.0, 80000.0),
                            )),
                            events,
                            ..Default::default()
                        },
                        |ui| {
                            entries.clear();
                            ui.set_clip_rect(egui::Rect::from_min_size(
                                egui::Pos2::ZERO,
                                egui::vec2(820.0, clip),
                            ));
                            let mut view = CatalogView {
                                colors: crate::theme::palette(),
                                entries: &mut entries,
                                selected_item_id: None,
                                focused_item_id: Some(focused),
                                visible_artwork: &mut vec![],
                                list_layout,
                                artwork_scale,
                                hide_unwatched_spoilers: false,
                                selection: &mut LibrarySelection::default(),
                                show_play_actions: false,
                                play_all_request: None,
                            };
                            poster_grid(ui, "Library", &items, &mut view);
                            bottom = ui.cursor().top();
                        },
                    );
                    output.textures_delta.clear();
                    (entries, bottom)
                };
                let (full, extent) = draw(80000.0, "id-0", vec![]);
                assert_eq!(full.len(), media.len());
                for index in [0, 74, 150] {
                    let (rendered, height) = draw(600.0, &media[index].id, vec![]);
                    assert!(rendered.len() < media.len() / 2);
                    assert!(
                        (height - extent).abs() <= 1.0,
                        "extent {height} vs {extent}"
                    );
                    for expected in full.iter().filter(|e| e.row.abs_diff(full[index].row) <= 1) {
                        let entry = rendered.iter().find(|e| e.id == expected.id).unwrap();
                        assert_eq!(entry.response.id, expected.response.id);
                        assert!(
                            (entry.response.rect.top() - expected.response.rect.top()).abs() <= 1.0
                        );
                    }
                }
                full[0].response.request_focus();
                draw(600.0, "id-0", vec![]);
                let page = |key| {
                    vec![egui::Event::Key {
                        key,
                        physical_key: None,
                        pressed: true,
                        repeat: false,
                        modifiers: egui::Modifiers::NONE,
                    }]
                };
                let (next, _) = draw(600.0, "id-0", page(egui::Key::PageDown));
                let target = next
                    .iter()
                    .find(|e| e.response.has_focus())
                    .expect("page has focus");
                assert!(target.row > 0);
                let id = target.id.as_str().strip_prefix("catalog:").unwrap();
                let (previous, _) = draw(600.0, id, page(egui::Key::PageUp));
                assert!(
                    previous
                        .iter()
                        .any(|e| e.row == 0 && e.response.has_focus())
                );
            }
        }
    }

    #[test]
    fn catalog_paging_preserves_columns_and_clamps_partial_rows() {
        use super::catalog_page_target as page;
        assert_eq!(page(2, 22, 5, 3, true), 17);
        assert_eq!(page(17, 22, 5, 3, true), 21);
        assert_eq!(page(17, 22, 5, 8, false), 2);
        assert_eq!(page(1, 22, 5, 3, false), 1);
        assert_eq!(page(10, 22, 1, 7, true), 17);
        assert_eq!(page(0, 1, 1, 3, true), 0);
    }

    #[test]
    fn grid_columns_fits_whole_posters_and_never_returns_zero() {
        let card = 160.0;
        assert_eq!(grid_columns(card, card), 1);
        assert_eq!(grid_columns(card * 2.0 + GRID_GAP, card), 2);
        assert_eq!(grid_columns(card * 3.0 + GRID_GAP * 2.0, card), 3);
        // A window narrower than one poster still gets one column.
        assert_eq!(grid_columns(10.0, card), 1);
    }

    #[test]
    fn smaller_artwork_fits_more_columns_in_the_same_window() {
        let card = 160.0;
        let small = card * 0.78;
        let large = card * 1.28;
        assert!(grid_columns(1400.0, small) > grid_columns(1400.0, card));
        assert!(grid_columns(1400.0, card) > grid_columns(1400.0, large));
    }
}

#[cfg(test)]
mod next_up_label_tests {
    use super::episode_display_label;

    #[test]
    fn episode_labels_carry_season_and_number_when_known() {
        let episode = |json: serde_json::Value| -> jellyfin_api::BaseItemDto {
            serde_json::from_value(json).expect("episode fixture")
        };
        assert_eq!(
            episode_display_label(&episode(serde_json::json!({
                "Id": "e", "Name": "Pilot", "ParentIndexNumber": 1, "IndexNumber": 3
            }))),
            "S1:E3 · Pilot"
        );
        assert_eq!(
            episode_display_label(&episode(serde_json::json!({
                "Id": "e", "Name": "Pilot", "IndexNumber": 3
            }))),
            "E3 · Pilot"
        );
        assert_eq!(
            episode_display_label(&episode(serde_json::json!({"Id": "e", "Name": "Pilot"}))),
            "Pilot"
        );
    }
}

/// Buttons on the details header that ask the app to start something.
#[derive(Default)]
struct PlayButtonRequest {
    start_over: Option<bool>,
    trailer_id: Option<String>,
    theme: bool,
    favorite_clicked: bool,
    watched_clicked: bool,
}

fn hero_secondary_button(label: &str, min_width: f32) -> egui::Button<'_> {
    let colors = theme::palette();
    egui::Button::new(RichText::new(label).size(14.5).color(colors.text))
        .fill(colors.surface())
        .stroke(colors.rim())
        .corner_radius(CornerRadius::same(22))
        .min_size(egui::vec2(min_width.min(110.0), 42.0))
}

fn primary_play_label(ticks: Option<i64>) -> String {
    match ticks {
        Some(ticks) => ui_text_args(
            ids::PLAYBACK_BUTTON_RESUME_AT,
            &[("position", &format_resume_position(ticks))],
        ),
        None => ui_text(ids::PLAYBACK_BUTTON_PLAY).to_owned(),
    }
}

/// Returns whether the viewer explicitly chose to start from the beginning.
fn compact_play_buttons(ui: &mut egui::Ui, ticks: Option<i64>) -> Option<bool> {
    let play = ui.button(primary_play_label(ticks));
    if ticks.is_some()
        && ui
            .button(ui_text(ids::PLAYBACK_BUTTON_START_OVER))
            .clicked()
    {
        Some(true)
    } else {
        play.clicked().then_some(false)
    }
}

fn detail_entry_key() -> egui::Id {
    egui::Id::unique("tv-detail-entry")
}

fn detail_play_buttons(
    ui: &mut egui::Ui,
    app: &KattriApp,
    item: &jellyfin_api::BaseItemDto,
    colors: Palette,
    play_requests: &mut PlayButtonRequest,
    download_target: &mut Option<(String, String)>,
) {
    let has_artwork = app.selected_artwork_texture.is_some();
    let playable = is_playable_item_type(item.item_type.as_deref());
    let downloadable = is_downloadable_item_type(item.item_type.as_deref());
    let themed = app.theme_media_item().is_some();
    let resume_ticks = item_resume_ticks(item);
    let busy = app.playback_busy();
    let watched = app.watched_view();
    let favorite = app.favorite_view();
    ui.vertical(|ui| {
        if item.item_type.as_deref() == Some("Book") {
            ui.label(RichText::new(ui_text(ids::DETAIL_BOOK_NOT_PLAYABLE)).color(colors.muted));
            ui.add_space(6.0);
        }
        ui.horizontal_wrapped(|ui| {
            if playable {
                let primary = egui::Button::new(
                    RichText::new(primary_play_label(resume_ticks))
                        .size(16.0)
                        .strong()
                        .color(colors.background),
                )
                .fill(colors.accent)
                .corner_radius(CornerRadius::same(22))
                .min_size(egui::vec2(156.0, 42.0));
                let primary = ui.add_enabled(!busy, primary);
                // The top bar may still own focus while item metadata loads.
                // Move once per entry, then leave the viewer's choice alone.
                let item_id = egui::Id::unique(("detail-play", &item.id));
                if (app.tv_mode || cfg!(test))
                    && !busy
                    && ui.memory(|m| m.top_modal_layer().is_none())
                    && !ui.ctx().any_popup_open()
                    && (ui.memory(|m| m.focused().is_none())
                        || (app.tv_mode
                            && ui.data(|d| d.get_temp::<egui::Id>(detail_entry_key()))
                                != Some(item_id)))
                {
                    ui.data_mut(|d| d.insert_temp(detail_entry_key(), item_id));
                    focus_destination(&primary);
                }
                if primary.clicked() {
                    play_requests.start_over = Some(false);
                }
                if resume_ticks.is_some()
                    && ui
                        .add_enabled(
                            !busy,
                            hero_secondary_button(ui_text(ids::PLAYBACK_BUTTON_START_OVER), 130.0),
                        )
                        .clicked()
                {
                    play_requests.start_over = Some(true);
                }
            }
            if let Some(trailer) = app.item_extras.iter().find(|extra| {
                extra
                    .item_type
                    .as_deref()
                    .is_some_and(|kind| kind.eq_ignore_ascii_case("Trailer"))
                    || extra.name.to_ascii_lowercase().contains("trailer")
            }) && ui.add(hero_secondary_button("Trailer", 100.0)).clicked()
            {
                play_requests.trailer_id = Some(trailer.id.clone());
            }
            if themed
                && ui
                    .add(hero_secondary_button(
                        ui_text(ids::DETAIL_BUTTON_THEME),
                        110.0,
                    ))
                    .clicked()
            {
                play_requests.theme = true;
            }
            if downloadable
                && ui
                    .add(hero_secondary_button(
                        ui_text(ids::DETAIL_BUTTON_DOWNLOAD),
                        120.0,
                    ))
                    .clicked()
            {
                *download_target = Some((item.id.clone(), item.name.clone()));
            }
            let favorite_label = if favorite.favorite {
                ui_text(ids::DETAIL_BUTTON_REMOVE_FAVORITE)
            } else {
                ui_text(ids::DETAIL_BUTTON_ADD_FAVORITE)
            };
            if ui
                .add(hero_secondary_button(favorite_label, 130.0))
                .clicked()
            {
                play_requests.favorite_clicked = true;
            }
            if favorite.pending {
                ui.spinner();
            }
            let watched_label = if watched.played {
                ui_text(ids::DETAIL_BUTTON_MARK_UNPLAYED)
            } else {
                ui_text(ids::DETAIL_BUTTON_MARK_PLAYED)
            };
            if ui
                .add_enabled(
                    !watched.pending,
                    hero_secondary_button(watched_label, 130.0),
                )
                .clicked()
            {
                play_requests.watched_clicked = true;
            }
            if watched.pending {
                ui.spinner();
            }
            if busy {
                ui.spinner();
                let status = if app.playback_ui_phase() == PlaybackUiPhase::Starting {
                    ui_text(ids::PLAYBACK_STATUS_PREPARING)
                } else {
                    ui_text(ids::PLAYBACK_STATUS_REQUESTING)
                };
                let status_color = if has_artwork {
                    Color32::WHITE.gamma_multiply(0.82)
                } else {
                    colors.muted
                };
                ui.label(RichText::new(status).color(status_color));
            }
        });
        if let Some(message) = watched.error.as_deref() {
            ui.label(RichText::new(message).size(12.0).color(colors.danger));
        }
        if let Some(message) = favorite.error.as_deref() {
            ui.label(RichText::new(message).size(12.0).color(colors.danger));
        }
    });
}

fn person_page_panel(ui: &mut egui::Ui, app: &mut KattriApp, colors: Palette) {
    let Some(person) = app.person.selected.as_ref() else {
        return;
    };
    let mut go_back = false;
    let mut selected_item_id = None;
    egui::Frame::new()
        .fill(colors.surface())
        .stroke(colors.rim())
        .corner_radius(theme::corner_radius(theme::RADIUS_PANEL))
        .inner_margin(egui::Margin::same(theme::SPACE_LG as i8))
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                if ui
                    .button(ui_text(ids::PERSON_BUTTON_BACK_TO_ITEM))
                    .clicked()
                {
                    go_back = true;
                }
                ui.heading(
                    person
                        .name
                        .as_deref()
                        .unwrap_or(ui_text(ids::PERSON_TITLE_DEFAULT)),
                );
            });
            if app.person.items_loading {
                ui.horizontal(|ui| {
                    ui.spinner();
                    ui.label(
                        RichText::new(ui_text(ids::PERSON_STATUS_LOADING)).color(colors.muted),
                    );
                });
            } else if let Some(error) = app.person.items_error.as_deref() {
                ui.label(
                    RichText::new(ui_text_args(ids::PERSON_ERROR_LOAD, &[("error", error)]))
                        .color(colors.danger),
                );
            } else if app.person.items.is_empty() {
                ui.label(RichText::new(ui_text(ids::PERSON_EMPTY)).color(colors.muted));
            } else {
                ui.add_space(8.0);
                ui.horizontal_wrapped(|ui| {
                    for item in &app.person.items {
                        if ui
                            .add(egui::Button::new(&item.name).min_size(egui::vec2(180.0, 56.0)))
                            .clicked()
                        {
                            selected_item_id = Some(item.id.clone());
                        }
                    }
                });
            }
        });
    if go_back {
        app.navigate_back();
    } else if let Some(item_id) = selected_item_id {
        app.select_item(item_id);
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum DetailErrorAction {
    Back,
    Retry,
}

fn detail_error_panel(
    ui: &mut egui::Ui,
    message: &str,
    colors: Palette,
) -> Option<DetailErrorAction> {
    let unavailable = message == ui_text(ids::DETAIL_ERROR_UNAVAILABLE);
    let label = if unavailable {
        message.to_owned()
    } else {
        ui_text_args(ids::DETAIL_ERROR_LOAD, &[("message", message)])
    };
    ui.add_space(6.0);
    ui.label(RichText::new(label).size(12.0).color(colors.danger));
    let button = if unavailable {
        ui_text(ids::DETAIL_BUTTON_BACK)
    } else {
        ui_text(ids::DETAIL_BUTTON_RETRY)
    };
    if ui.button(button).clicked() {
        Some(if unavailable {
            DetailErrorAction::Back
        } else {
            DetailErrorAction::Retry
        })
    } else {
        None
    }
}

#[cfg(test)]
mod detail_error_panel_tests {
    use super::{DetailErrorAction, detail_error_panel};
    use egui::{Event, Modifiers, PointerButton, Pos2, Rect, Shape, Vec2};

    const NOT_AVAILABLE: &str = "This item is no longer available";

    #[test]
    fn item_404_displays_unavailable_message_and_back_action() {
        let context = egui::Context::default();
        let (initial, action) = show_panel(&context, Vec::new());

        assert_eq!(action, None);
        assert!(text_shape(&initial, NOT_AVAILABLE).is_some());
        let back = text_shape(&initial, "Back").expect("Back action is rendered");
        let click_position = back.pos + back.galley.rect.size() / 2.0;
        let pointer_events = |pressed| {
            vec![
                Event::PointerMoved(click_position),
                Event::PointerButton {
                    pos: click_position,
                    button: PointerButton::Primary,
                    pressed,
                    modifiers: Modifiers::NONE,
                },
            ]
        };

        let (_, press_action) = show_panel(&context, pointer_events(true));
        let (_, release_action) = show_panel(&context, pointer_events(false));

        assert_eq!(press_action, None);
        assert_eq!(release_action, Some(DetailErrorAction::Back));
    }

    fn show_panel(
        context: &egui::Context,
        events: Vec<Event>,
    ) -> (egui::FullOutput, Option<DetailErrorAction>) {
        let mut action = None;
        let mut output = context.run_ui(
            egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(640.0, 360.0))),
                events,
                ..Default::default()
            },
            |ui| {
                action = detail_error_panel(ui, NOT_AVAILABLE, crate::theme::palette());
            },
        );
        output.textures_delta.clear();
        (output, action)
    }

    fn text_shape<'a>(
        output: &'a egui::FullOutput,
        text: &str,
    ) -> Option<&'a egui::epaint::TextShape> {
        fn find<'a>(shape: &'a Shape, text: &str) -> Option<&'a egui::epaint::TextShape> {
            match shape {
                Shape::Text(shape) if shape.galley.job.text == text => Some(shape),
                Shape::Vec(shapes) => shapes.iter().find_map(|shape| find(shape, text)),
                _ => None,
            }
        }

        output
            .shapes
            .iter()
            .find_map(|clipped| find(&clipped.shape, text))
    }

    #[test]
    fn returning_from_a_short_play_offers_resume_and_start_over_on_the_same_row() {
        let ctx = egui::Context::default();
        let mut app = super::KattriApp::new_for_test(ctx.clone());
        app.browse.details.selected_item_id = Some("movie".into());
        app.browse.details.selected_details = Some(
            serde_json::from_value(serde_json::json!({
                "Id":"movie", "Name":"Fixture", "Type":"Movie", "RunTimeTicks":36_000_000_000_i64,
                "UserData":{"Played":false,"PlaybackPositionTicks":0}
            }))
            .unwrap(),
        );
        let draw = |app: &super::KattriApp, events| {
            let mut request = super::PlayButtonRequest::default();
            let mut output = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(800.0, 400.0))),
                    events,
                    ..Default::default()
                },
                |ui| {
                    super::detail_play_buttons(
                        ui,
                        app,
                        app.browse.details.selected_details.as_ref().unwrap(),
                        crate::theme::palette(),
                        &mut request,
                        &mut None,
                    );
                },
            );
            output.textures_delta.clear();
            (output, request.start_over)
        };
        let (initial, _) = draw(&app, vec![]);
        assert!(text_shape(&initial, "Play").is_some());
        assert!(text_shape(&initial, "Save subtitle style").is_none());
        assert!(text_shape(&initial, "Start over").is_none());
        app.start_server_playback(0, jellyfin_api::PlayMethod::DirectPlay, None);
        let generation = app.playback_start_generation();
        app.playback_start_opening();
        app.playback_loaded(generation);
        app.on_playback_end(Some(generation), true, false, false);
        app.record_video_stop(generation, Some(72_500_000), false);
        let (returned, _) = draw(&app, vec![]);
        let center = |text| {
            let shape = text_shape(&returned, text).unwrap_or_else(|| panic!("missing {text}"));
            shape.pos + shape.galley.rect.size() / 2.0
        };
        let resume = center("Resume at 00:00:07");
        let restart = center("Start over");
        assert!(restart.x > resume.x && (restart.y - resume.y).abs() < 4.0);
        assert!(text_shape(&returned, "Play").is_none());
        for (pos, start_over) in [(resume, false), (restart, true)] {
            let click = |pressed| {
                vec![
                    Event::PointerMoved(pos),
                    Event::PointerButton {
                        pos,
                        button: PointerButton::Primary,
                        pressed,
                        modifiers: Modifiers::NONE,
                    },
                ]
            };
            draw(&app, click(true));
            assert_eq!(draw(&app, click(false)).1, Some(start_over));
        }
    }

    #[test]
    fn detail_remote_focus_reveals_controls_below_the_fold() {
        let ctx = egui::Context::default();
        let mut app = super::KattriApp::new_for_test(ctx.clone());
        app.tv_mode = true;
        app.browse.details.selected_item_id = Some("remote-scroll".into());
        app.browse.details.selected_details = Some(
            serde_json::from_value(serde_json::json!({
                "Id": "remote-scroll", "Name": "Test Film", "Type": "Movie",
                "Overview": "Test description. ".repeat(12),
                "UserData": {"PlaybackPositionTicks": 200_000_000}
            }))
            .unwrap(),
        );
        let mut max_offset = 0.0_f32;
        for frame in 0..24 {
            let events = if matches!(frame, 2 | 7 | 12 | 17) {
                vec![Event::Key {
                    key: egui::Key::ArrowDown,
                    physical_key: None,
                    pressed: true,
                    repeat: false,
                    modifiers: Modifiers::NONE,
                }]
            } else {
                vec![]
            };
            let mut output = ctx.run_ui(
                egui::RawInput {
                    events,
                    time: Some(f64::from(frame) * 0.2),
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(920.0, 540.0))),
                    ..Default::default()
                },
                |ui| {
                    let scroll = egui::ScrollArea::vertical().show(ui, |ui| {
                        super::details_panel(ui, &mut app, crate::theme::palette(), &mut vec![]);
                    });
                    max_offset = max_offset.max(scroll.state.clamped_offset().y);
                },
            );
            output.textures_delta.clear();
        }
        assert!(
            max_offset > 0.0,
            "remote focus never scrolled the details page"
        );
    }

    #[test]
    fn detail_remote_select_starts_the_focused_movie() {
        let ctx = egui::Context::default();
        let mut app = super::KattriApp::new_for_test(ctx.clone());
        app.tv_mode = true;
        let item = serde_json::from_value(serde_json::json!({
            "Id": "movie-1", "Name": "Fixture", "Type": "Movie"
        }))
        .unwrap();
        let mut request = super::PlayButtonRequest::default();
        for events in [
            vec![],
            vec![Event::Key {
                key: egui::Key::Enter,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: Modifiers::NONE,
            }],
        ] {
            let mut output = ctx.run_ui(
                egui::RawInput {
                    events,
                    ..Default::default()
                },
                |ui| {
                    let tab = ui.button("Home");
                    if ui.memory(|memory| memory.focused().is_none()) {
                        tab.request_focus();
                    }
                    super::detail_play_buttons(
                        ui,
                        &app,
                        &item,
                        crate::theme::palette(),
                        &mut request,
                        &mut None,
                    );
                },
            );
            output.textures_delta.clear();
        }
        assert_eq!(request.start_over, Some(false));
    }

    #[test]
    fn details_panel_places_actions_in_hero_and_media_info_above_similar_without_redundant_status()
    {
        use super::{KattriApp, details_panel, ids, ui_text};

        let context = egui::Context::default();
        let mut app = KattriApp::new_for_test(context.clone());
        app.browse.details.selected_item_id = Some("movie-1".into());
        app.browse.details.selected_details = Some(
            serde_json::from_value(serde_json::json!({
                "Id": "movie-1",
                "Name": "Detail Layout Film",
                "Type": "Movie",
                "UserData": {
                    "Played": true,
                    "IsFavorite": true,
                    "PlayCount": 2
                }
            }))
            .expect("item fixture"),
        );
        app.playback_info = Some(
            serde_json::from_value(serde_json::json!({
                "MediaSources": [{
                    "Container": "mkv",
                    "SupportsDirectPlay": true,
                    "MediaStreams": [
                        {"Type": "Video", "Codec": "h264", "BitDepth": 8, "VideoRangeType": "SDR"},
                        {"Type": "Audio", "Codec": "aac", "IsDefault": true, "Index": 1}
                    ]
                }]
            }))
            .expect("playback info fixture"),
        );
        let similar_dto: jellyfin_api::BaseItemDto = serde_json::from_value(serde_json::json!({
            "Id": "movie-2",
            "Name": "Similar Film",
            "Type": "Movie"
        }))
        .expect("similar fixture");
        app.similar.items = vec![similar_dto.clone()];
        app.similar.media = vec![crate::catalog::MediaItem::from_api(similar_dto)];
        let mut visible_artwork = Vec::new();
        let mut output = context.run_ui(
            egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1280.0, 1200.0))),
                ..Default::default()
            },
            |ui| {
                details_panel(ui, &mut app, crate::theme::palette(), &mut visible_artwork);
            },
        );
        output.textures_delta.clear();

        assert!(text_shape(&output, "Subtitle style for this title").is_some());
        assert!(text_shape(&output, ui_text(ids::DETAIL_BUTTON_SAVE_SUBTITLE_STYLE)).is_none());
        let fav_btn = text_shape(&output, ui_text(ids::DETAIL_BUTTON_REMOVE_FAVORITE))
            .expect("favorite button in hero");
        let watched_btn = text_shape(&output, ui_text(ids::DETAIL_BUTTON_MARK_UNPLAYED))
            .expect("watched button in hero");
        let media_info =
            text_shape(&output, ui_text(ids::DETAIL_MEDIA_INFO)).expect("media info header");
        let more_like_this =
            text_shape(&output, ui_text(ids::DETAIL_HEADING_SIMILAR)).expect("similar heading");

        assert!(
            fav_btn.pos.y < media_info.pos.y && watched_btn.pos.y < media_info.pos.y,
            "hero actions should sit above metadata/media info"
        );
        assert!(
            media_info.pos.y < more_like_this.pos.y,
            "media info ({}) should sit above More like this ({})",
            media_info.pos.y,
            more_like_this.pos.y
        );
        assert!(
            text_shape(&output, "Ready to play via Direct Play.").is_none(),
            "redundant ready_via status should be removed"
        );
        assert!(
            text_shape(&output, ui_text(ids::PLAYBACK_STATUS_PREPARING)).is_none(),
            "inline preparing spinner status should be removed"
        );
    }
}

pub(crate) fn item_resume_ticks(item: &jellyfin_api::BaseItemDto) -> Option<i64> {
    let data = item.user_data.as_ref()?;
    resumable_position_ticks(
        data.playback_position_ticks,
        data.played,
        item.run_time_ticks,
    )
}

pub(crate) fn resumable_position_ticks(
    position_ticks: Option<i64>,
    played: Option<bool>,
    runtime_ticks: Option<i64>,
) -> Option<i64> {
    if played == Some(true) {
        return None;
    }
    let position_ticks = position_ticks.filter(|ticks| *ticks > 0)?;
    if runtime_ticks.is_some_and(|runtime| runtime <= position_ticks) {
        return None;
    }
    Some(position_ticks)
}

/// Rewind a saved resume point by the configured number of seconds. Ticks are 100 ns, so one
/// second is 10,000,000 ticks. The result never goes below zero.
pub(crate) fn resume_rewind_ticks(position_ticks: i64, seconds: u32) -> i64 {
    position_ticks
        .saturating_sub(i64::from(seconds).saturating_mul(10_000_000))
        .max(0)
}

fn format_resume_position(ticks: i64) -> String {
    let total_seconds = (ticks.max(0) as u64) / 10_000_000;
    let hours = total_seconds / 3_600;
    let minutes = (total_seconds / 60) % 60;
    let seconds = total_seconds % 60;
    format!("{hours:02}:{minutes:02}:{seconds:02}")
}

#[cfg(test)]
mod resume_playback_tests {
    use super::{format_resume_position, resumable_position_ticks, resume_rewind_ticks};

    #[test]
    fn offers_only_a_valid_unfinished_resume_position() {
        assert_eq!(
            resumable_position_ticks(Some(42), Some(false), Some(100)),
            Some(42)
        );
        assert_eq!(resumable_position_ticks(Some(42), None, None), Some(42));
    }

    #[test]
    fn rejects_empty_watched_negative_and_past_end_positions() {
        assert_eq!(resumable_position_ticks(None, Some(false), Some(100)), None);
        assert_eq!(
            resumable_position_ticks(Some(0), Some(false), Some(100)),
            None
        );
        assert_eq!(
            resumable_position_ticks(Some(-1), Some(false), Some(100)),
            None
        );
        assert_eq!(
            resumable_position_ticks(Some(42), Some(true), Some(100)),
            None
        );
        assert_eq!(
            resumable_position_ticks(Some(100), Some(false), Some(100)),
            None
        );
        assert_eq!(
            resumable_position_ticks(Some(101), Some(false), Some(100)),
            None
        );
    }

    #[test]
    fn displays_resume_time_as_a_clock_timestamp() {
        assert_eq!(format_resume_position(37_230_000_000), "01:02:03");
    }

    #[test]
    fn resume_rewind_subtracts_seconds_and_never_goes_negative() {
        // Ten seconds into a 100-second resume point, with a 5-second rewind.
        assert_eq!(resume_rewind_ticks(1_000_000_000, 0), 1_000_000_000);
        assert_eq!(resume_rewind_ticks(1_000_000_000, 5), 950_000_000);
        assert_eq!(resume_rewind_ticks(30_000_000, 5), 0);
    }
}

#[cfg(test)]
mod collection_detail_tests {
    use super::{collection_summary_text, empty_collection_detail};
    use crate::app::BrowseContext;
    use jellyfin_api::CollectionRuntime;

    #[test]
    fn empty_box_set_children_show_the_collection_empty_detail() {
        let context = BrowseContext {
            parent_id: "box-set".into(),
            title: "Collection".into(),
            is_collection: true,
        };
        assert_eq!(
            empty_collection_detail(Some(&context)),
            Some((
                "This collection is empty",
                "Jellyfin returned no child items for this collection."
            ))
        );
        assert_eq!(empty_collection_detail(None), None);
    }

    #[test]
    fn collection_summary_shows_count_runtime_and_unknown_marker() {
        assert_eq!(
            collection_summary_text(
                Some(5),
                5,
                CollectionRuntime {
                    total_ticks: 5_400 * 10_000_000,
                    items_with_runtime: 4,
                    items_without_runtime: 1,
                },
            ),
            "5 items · Runtime: 1h 30m · some item runtimes unavailable"
        );
    }

    #[test]
    fn collection_summary_marks_partial_page_runtime_as_loaded_only() {
        assert_eq!(
            collection_summary_text(
                Some(60),
                50,
                CollectionRuntime {
                    total_ticks: 3_600 * 10_000_000,
                    items_with_runtime: 10,
                    items_without_runtime: 0,
                },
            ),
            "60 items · Runtime for loaded items: 1h 0m · 50 loaded"
        );
    }

    #[test]
    fn collection_summary_does_not_assume_an_unknown_total_is_fully_loaded() {
        assert_eq!(
            collection_summary_text(
                None,
                50,
                CollectionRuntime {
                    total_ticks: 1_800 * 10_000_000,
                    items_with_runtime: 50,
                    items_without_runtime: 0,
                },
            ),
            "50 loaded items · Runtime for loaded items: 0h 30m"
        );
    }

    #[test]
    fn collection_summary_marks_runtime_unavailable_when_none_is_known() {
        assert_eq!(
            collection_summary_text(
                Some(2),
                2,
                CollectionRuntime {
                    total_ticks: 0,
                    items_with_runtime: 0,
                    items_without_runtime: 2,
                },
            ),
            "2 items · Runtime unavailable · some item runtimes unavailable"
        );
    }
}

fn home_header(ui: &mut egui::Ui, app: &KattriApp, colors: Palette) {
    // A page title and the loaded range; the server and account are in the profile menu.
    let item_count = app.total_record_count.unwrap_or(app.items.len() as u32);
    let first = if app.items.is_empty() {
        0
    } else {
        app.start_index + 1
    };
    let last = app
        .start_index
        .saturating_add(app.items.len() as u32)
        .min(item_count);
    let range = ui_text_args(
        ids::BROWSE_RANGE_SHOWING,
        &[
            (
                "range",
                &app.total_record_count.map_or_else(
                    || {
                        ui_text_args(
                            ids::BROWSE_COUNT_LOADED,
                            &[("count", &item_count.to_string())],
                        )
                    },
                    |total| {
                        ui_text_args(
                            ids::BROWSE_COUNT_TOTAL_REPORTED,
                            &[("total", &total.to_string())],
                        )
                    },
                ),
            ),
            ("first", &first.to_string()),
            ("last", &last.to_string()),
        ],
    );
    ui.horizontal_wrapped(|ui| {
        // An opened library or collection already shows its own title.
        if app.browse_context.is_none() {
            ui.label(
                RichText::new(Page::Home.label())
                    .size(24.0)
                    .strong()
                    .color(colors.text),
            );
            ui.add_space(8.0);
        }
        ui.label(RichText::new(range).size(13.0).color(colors.muted));
    });
}

fn shelf<'a, I>(
    ui: &mut egui::Ui,
    content: ShelfContent<'a, I>,
    colors: Palette,
    context: &mut ShelfContext<'_>,
) -> Option<String>
where
    I: Iterator<Item = &'a MediaItem>,
{
    let ShelfContent {
        title,
        description,
        items,
        row,
    } = content;
    ui.horizontal(|ui| {
        ui.vertical(|ui| {
            ui.label(RichText::new(title).size(20.0).strong().color(colors.text));
            ui.label(RichText::new(description).size(12.0).color(colors.muted));
        });
        ui.with_layout(direction::trailing(Align::Center), |ui| {
            ui.label(
                RichText::new(ui_text(ids::BROWSE_HINT_KEYBOARD))
                    .size(11.0)
                    .color(colors.muted),
            );
        });
    });
    ui.add_space(12.0);

    let mut clicked_item_id = None;
    egui::ScrollArea::horizontal()
        .id_salt(("media_shelf", row, title))
        .auto_shrink([false, true])
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                for (offset, item) in items.enumerate() {
                    let index = context.first_index + offset;
                    let selected = context.selected_item_id == Some(item.id.as_str())
                        || context.selection.contains(&item.id);
                    if catalog_card(
                        ui,
                        item,
                        row,
                        colors,
                        context.entries,
                        selected,
                        context.visible_artwork,
                    ) {
                        apply_catalog_card_click(
                            ui,
                            context.selection,
                            context.selection_ids.iter().copied(),
                            index,
                            item,
                            &mut clicked_item_id,
                        );
                    }
                    if context.entries.last().is_some_and(|entry| entry.focused) {
                        *context.focused_card = Some((index, item.id.clone()));
                    }
                    ui.add_space(6.0);
                }
            });
        });
    clicked_item_id
}

/// One poster in a shelf or grid. Registers it for keyboard and gamepad focus on `row`, and
/// queues its artwork when it is on screen. True when it was clicked.
fn catalog_card(
    ui: &mut egui::Ui,
    item: &MediaItem,
    row: usize,
    colors: Palette,
    entries: &mut Vec<CardFocus>,
    selected: bool,
    visible_artwork: &mut Vec<(String, String)>,
) -> bool {
    let response = artwork::media_card(ui, item, colors, selected);
    catalog_card_response(ui, item, row, entries, visible_artwork, response)
}

fn catalog_card_scaled(
    ui: &mut egui::Ui,
    item: &MediaItem,
    row: usize,
    selected: bool,
    view: &mut CatalogView<'_>,
) -> bool {
    let response = artwork::media_card_scaled(ui, item, view.colors, selected, view.artwork_scale);
    catalog_card_response(ui, item, row, view.entries, view.visible_artwork, response)
}

fn catalog_card_response(
    ui: &mut egui::Ui,
    item: &MediaItem,
    row: usize,
    entries: &mut Vec<CardFocus>,
    visible_artwork: &mut Vec<(String, String)>,
    response: egui::Response,
) -> bool {
    let handled = item_menu::card_actions(ui, &response, item);
    if ui.clip_rect().intersects(response.rect)
        && let Some(tag) = item.primary_image_tag.as_deref()
    {
        visible_artwork.push((item.artwork_id.clone(), tag.to_owned()));
    }
    let clicked = response.clicked() && !handled;
    entries.push(CardFocus {
        row,
        id: FocusId::new(format!("catalog:{}", item.id)),
        center_x: response.rect.center().x,
        focused: response.has_focus(),
        response,
        home_poster: None,
        selection: HomeAction::Select(item.id.clone()),
    });
    clicked
}

/// Add a search result to the directional and gamepad focus graph. Search cards use the same
/// selection action as catalog cards, while their row grouping comes from the result category.
fn push_search_focus(
    entries: &mut Vec<CardFocus>,
    row: usize,
    item_id: &str,
    response: egui::Response,
) {
    entries.push(CardFocus {
        row,
        id: FocusId::new(format!("catalog:{item_id}")),
        center_x: response.rect.center().x,
        focused: response.has_focus(),
        response,
        home_poster: None,
        selection: HomeAction::Select(item_id.to_owned()),
    });
}

fn push_linked_focus(
    entries: &mut Vec<CardFocus>,
    row: usize,
    index: usize,
    response: egui::Response,
) {
    entries.push(CardFocus {
        row,
        id: FocusId::new(format!("linked:{index}")),
        center_x: response.rect.center().x,
        focused: response.has_focus(),
        response,
        home_poster: None,
        // The shared activation dispatcher resolves this prefix to the linked
        // view before any raw item id is opened.
        selection: HomeAction::Select(format!("linked:{index}")),
    });
}

/// Linked-server results for the active search (FM-01).
///
/// The active server keeps its normal result cards; this section shows the
/// merged rows from the other linked servers, each with its server badges.
/// Rows join the shared focus graph so a remote can reach them.
fn linked_results_section(
    ui: &mut egui::Ui,
    app: &mut KattriApp,
    colors: Palette,
    entries: &mut Vec<CardFocus>,
) {
    let Some(linked) = app.linked.as_ref() else {
        return;
    };
    let notice = app.linked_notice.clone();
    let library = app.linked_library.clone();
    // Hide empty "From other servers / no profile is signed in" noise on browse/search pages.
    if linked.groups().is_empty() && library.is_none() {
        return;
    }
    let rows: Vec<(usize, String, String)> = linked
        .groups()
        .iter()
        .enumerate()
        .filter_map(|(index, group)| {
            let primary = group.primary()?;
            let badges = linked
                .group_badges(group)
                .iter()
                .map(|badge| badge.text())
                .collect::<Vec<_>>()
                .join(" · ");
            Some((index, primary.title().to_owned(), badges))
        })
        .collect();
    ui.add_space(12.0);
    ui.horizontal(|ui| {
        ui.label(
            RichText::new("From other servers")
                .strong()
                .color(colors.text),
        );
        if let Some((_, _, title)) = library.as_ref() {
            ui.label(RichText::new(title).color(colors.muted));
        }
    });
    if library.is_some() && ui.button("← All linked servers").clicked() {
        app.close_linked_library();
    }
    if let Some(notice) = notice.as_deref() {
        ui.label(RichText::new(notice).color(colors.muted));
    }
    let mut selected = None;
    for (index, title, badges) in rows {
        let label = if badges.is_empty() {
            title
        } else {
            format!("{title}  [{badges}]")
        };
        let response = ui.button(label);
        let row = entries.len();
        push_linked_focus(entries, row, index, response.clone());
        if response.clicked() {
            selected = Some(index);
        }
    }
    if let Some(index) = selected {
        app.activate_linked_group(index);
    }
}

fn push_search_show_all_focus(
    entries: &mut Vec<CardFocus>,
    targets: &mut Vec<(FocusId, search::SearchGroup)>,
    row: usize,
    group: search::SearchGroup,
    response: egui::Response,
) {
    let id = FocusId::new(format!("search-show-all:{group:?}"));
    targets.push((id.clone(), group));
    // The shared graph entry carries a HomeAction; activation resolves this target first.
    entries.push(CardFocus {
        row,
        id,
        center_x: response.rect.center().x,
        focused: response.has_focus(),
        response,
        home_poster: None,
        selection: HomeAction::Select(String::new()),
    });
}

fn resolve_focus_activation(
    target_id: &FocusId,
    entries: &[CardFocus],
    search_show_all_targets: &[(FocusId, search::SearchGroup)],
) -> Option<FocusActivation> {
    if let Some((_, group)) = search_show_all_targets
        .iter()
        .find(|(id, _)| id == target_id)
    {
        return Some(FocusActivation::SearchShowAll(*group));
    }
    entries
        .iter()
        .find(|entry| &entry.id == target_id)
        .map(|entry| FocusActivation::Home(entry.selection.clone()))
}

/// Horizontal space one poster takes in a grid line, including the gap after it.
const GRID_GAP: f32 = 20.0;

/// Vertical space between two catalog list row cards.
const LIST_ROW_GAP: f32 = 8.0;

/// How many posters fit on one grid line at `width`.
fn grid_columns(width: f32, card_width: f32) -> usize {
    ((width + GRID_GAP) / (card_width + GRID_GAP))
        .floor()
        .max(1.0) as usize
}

/// A library page: the title with its item count, then the posters in wrapping lines. Each line
/// is its own focus row, so Up and Down move between lines and Left and Right along one.
/// Reserve the same height and widget ID as a real row. Keep the focus target
/// and its neighbours alive even when a wheel scroll moves them out of view.
fn skip_catalog_row(ui: &mut egui::Ui, row: usize, focused: usize, height: f32) -> bool {
    let top = ui.cursor().top();
    let clip = ui.clip_rect();
    let margin = height + ui.spacing().item_spacing.y + 14.0;
    if row.abs_diff(focused) <= 1
        || (top + height >= clip.top() - margin && top <= clip.bottom() + margin)
    {
        return false;
    }
    ui.allocate_space(egui::vec2(0.0, height));
    true
}

fn catalog_list_height(scale: f32) -> f32 {
    (80.0 * scale + 20.0).max(84.0)
}

fn catalog_page_target(
    index: usize,
    count: usize,
    columns: usize,
    rows: usize,
    down: bool,
) -> usize {
    let last = count.saturating_sub(1);
    let row = index / columns;
    let target_row = if down {
        row.saturating_add(rows).min(last / columns)
    } else {
        row.saturating_sub(rows)
    };
    (target_row * columns + index % columns).min(last)
}

fn poster_grid(
    ui: &mut egui::Ui,
    title: &str,
    items: &[&MediaItem],
    view: &mut CatalogView<'_>,
) -> Option<String> {
    ui.horizontal(|ui| {
        ui.label(
            RichText::new(title)
                .size(26.0)
                .strong()
                .color(view.colors.text),
        );
        ui.label(
            RichText::new(items.len().to_string())
                .size(16.0)
                .color(view.colors.muted),
        );
        if view.show_play_actions && !items.is_empty() {
            ui.with_layout(direction::trailing(egui::Align::Center), |ui| {
                if ui.button("Shuffle").clicked() {
                    view.play_all_request = Some(true);
                }
                if ui.button("Play All").clicked() {
                    view.play_all_request = Some(false);
                }
            });
        }
    });
    ui.add_space(18.0);
    // Ctrl+A selects the items loaded for this grid. The shortcut is consumed here so it only
    // acts where the selection is actually bounded to the visible catalog.
    if !items.is_empty()
        && !ui.ctx().egui_wants_keyboard_input()
        && !egui::Popup::is_any_open(ui.ctx())
        && ui
            .ctx()
            .input_mut(|input| input.consume_key(egui::Modifiers::COMMAND, egui::Key::A))
    {
        view.selection
            .select_all(items.iter().map(|item| item.id.as_str()));
    }
    let mut clicked_item_id = None;
    let mut focused_card: Option<(usize, String)> = None;
    let selection_ids = || items.iter().map(|item| item.id.as_str());
    let focus_index = view
        .focused_item_id
        .and_then(|id| items.iter().position(|item| item.id == id))
        .unwrap_or(0);
    let scale = view.artwork_scale.clamp(0.65, 1.55);
    let (columns, row_height) = if view.list_layout {
        (1, catalog_list_height(scale) + LIST_ROW_GAP)
    } else {
        (
            grid_columns(ui.available_width(), artwork::CARD_WIDTH * scale),
            artwork::CARD_HEIGHT * scale + ui.spacing().item_spacing.y + 14.0,
        )
    };
    // Check actual focus before consuming page keys. The graph retains its last
    // item when a filter or a modal takes keyboard focus.
    let focus_key = ui.scope_id().with("catalog-page-focus");
    let prior = ui.data_mut(|d| d.get_temp::<(egui::Id, String)>(focus_key));
    let page_target = prior.and_then(|(id, item_id)| {
        if !ui.memory(|m| m.has_focus(id))
            || ui.ctx().text_edit_focused()
            || egui::Popup::is_any_open(ui.ctx())
            || items.get(focus_index)?.id != item_id
        {
            return None;
        }
        let down = ui.input_mut(|i| {
            if i.consume_key(egui::Modifiers::NONE, egui::Key::PageDown) {
                Some(true)
            } else {
                i.consume_key(egui::Modifiers::NONE, egui::Key::PageUp)
                    .then_some(false)
            }
        })?;
        let rows = (ui.clip_rect().height() / row_height).floor().max(1.0) as usize;
        Some(catalog_page_target(
            focus_index,
            items.len(),
            columns,
            rows,
            down,
        ))
    });
    let focus_index = page_target.unwrap_or(focus_index);
    let first_entry = view.entries.len();
    if view.list_layout {
        let previous_spacing = ui.spacing().item_spacing.y;
        ui.spacing_mut().item_spacing.y = LIST_ROW_GAP;
        for (row, item) in items.iter().enumerate() {
            if skip_catalog_row(ui, row, focus_index, catalog_list_height(scale)) {
                continue;
            }
            if catalog_list_row(ui, item, row, view) {
                apply_catalog_card_click(
                    ui,
                    &mut *view.selection,
                    selection_ids(),
                    row,
                    item,
                    &mut clicked_item_id,
                );
            }
            if view.entries.last().is_some_and(|entry| entry.focused) {
                focused_card = Some((row, item.id.clone()));
            }
        }
        ui.spacing_mut().item_spacing.y = previous_spacing;
    } else {
        for (line, chunk) in items.chunks(columns).enumerate() {
            if skip_catalog_row(
                ui,
                line,
                focus_index / columns,
                artwork::CARD_HEIGHT * scale,
            ) {
                ui.add_space(14.0);
                continue;
            }
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = GRID_GAP;
                for (offset, item) in chunk.iter().enumerate() {
                    let index = line * columns + offset;
                    let selected = view.selected_item_id == Some(item.id.as_str())
                        || view.selection.contains(&item.id);
                    if catalog_card_scaled(ui, item, line, selected, view) {
                        apply_catalog_card_click(
                            ui,
                            &mut *view.selection,
                            selection_ids(),
                            index,
                            item,
                            &mut clicked_item_id,
                        );
                    }
                    if view.entries.last().is_some_and(|entry| entry.focused) {
                        focused_card = Some((index, item.id.clone()));
                    }
                }
            });
            ui.add_space(14.0);
        }
    }
    let entries = &mut view.entries[first_entry..];
    if let Some(index) = page_target {
        for entry in entries.iter_mut() {
            entry.focused =
                entry.id.as_str().strip_prefix("catalog:") == Some(items[index].id.as_str());
            if entry.focused {
                focus_destination(&entry.response);
                entry.response.scroll_to_me(Some(Align::Center));
                ui.data_mut(|d| {
                    d.insert_temp(
                        egui::Id::unique("tv-outer-scroll-target"),
                        Some(entry.response.rect),
                    )
                });
            }
        }
        focused_card = Some((index, items[index].id.clone()));
    }
    if let Some(entry) = entries.iter().find(|e| e.focused)
        && let Some(id) = entry.id.as_str().strip_prefix("catalog:")
    {
        ui.data_mut(|d| d.insert_temp(focus_key, (entry.response.id, id.to_owned())));
    } else {
        ui.data_mut(|d| d.remove::<(egui::Id, String)>(focus_key));
    }
    // Space mirrors Ctrl+click on the focused card. Consuming it here keeps Enter as the
    // activation key and stops the navigation adapter from turning Space into Select.
    if let Some((index, item_id)) = focused_card
        && !ui.ctx().egui_wants_keyboard_input()
        && !egui::Popup::is_any_open(ui.ctx())
        && ui
            .ctx()
            .input_mut(|input| input.consume_key(egui::Modifiers::NONE, egui::Key::Space))
    {
        view.selection.toggle(&item_id, index);
    }
    clicked_item_id
}

/// Applies the modifiers of a click on one grid card. Ctrl/Cmd and plain clicks while the
/// toolbar is up toggle selection; Shift extends from the last toggled card; a plain click with
/// no selection keeps opening the item.
fn apply_catalog_card_click<'a>(
    ui: &egui::Ui,
    selection: &mut LibrarySelection,
    selection_ids: impl IntoIterator<Item = &'a str>,
    index: usize,
    item: &MediaItem,
    clicked_item_id: &mut Option<String>,
) {
    let modifiers = ui.input(|input| input.modifiers);
    if modifiers.shift {
        selection.extend(selection_ids, index);
    } else if modifiers.command || modifiers.ctrl || modifiers.mac_cmd || selection.is_active() {
        selection.toggle(&item.id, index);
    } else {
        *clicked_item_id = Some(item.id.clone());
    }
}

fn catalog_list_row(
    ui: &mut egui::Ui,
    item: &MediaItem,
    row: usize,
    view: &mut CatalogView<'_>,
) -> bool {
    let width = ui.available_width().max(1.0);
    let scale = view.artwork_scale.clamp(0.65, 1.55);
    let thumb_width = 58.0 * scale;
    let thumb_height = 80.0 * scale;
    let padding = 10.0;
    let height = catalog_list_height(scale);
    let (rect, response) = ui.allocate_exact_size(egui::vec2(width, height), egui::Sense::click());
    if ui.is_rect_visible(rect) {
        let painter = ui.painter_at(rect);
        let selected =
            view.selected_item_id == Some(item.id.as_str()) || view.selection.contains(&item.id);
        let highlighted = selected || response.hovered();
        // List rows sit on a card: the library page has a full-bleed backdrop behind it, and
        // plain text over artwork is unreadable.
        painter.rect_filled(
            rect,
            theme::corner_radius(theme::RADIUS_CARD),
            if response.hovered() {
                view.colors.hover
            } else if highlighted {
                view.colors.raised
            } else {
                view.colors.panel
            },
        );
        let thumb = egui::Rect::from_min_size(
            egui::pos2(rect.left() + padding, rect.center().y - thumb_height * 0.5),
            egui::vec2(thumb_width, thumb_height),
        );
        if let Some(texture) = item.artwork_texture.as_ref() {
            painter.add(
                egui::epaint::RectShape::filled(
                    thumb,
                    theme::corner_radius(theme::RADIUS_CONTROL),
                    egui::Color32::WHITE,
                )
                .with_texture(
                    texture.id(),
                    artwork::cover_uv(texture.size_vec2(), thumb.size()),
                ),
            );
        } else {
            artwork::paint_artwork(&painter, thumb, item.artwork);
        }
        let text_x = thumb.right() + 16.0;
        // The right-hand type label gets its own strip so long titles elide before it.
        let text_width = (rect.right() - text_x - 14.0 - 110.0).max(24.0);
        let meta = item.meta_line();
        let secondary = if meta.is_empty() {
            item.subtitle().to_owned()
        } else {
            meta
        };
        let mut lines = vec![
            row::layout_text(
                &painter,
                &item.title,
                FontId::proportional(16.0),
                view.colors.text,
                text_width,
                1,
            ),
            row::layout_text(
                &painter,
                &secondary,
                FontId::proportional(12.5),
                view.colors.muted,
                text_width,
                1,
            ),
        ];
        let is_episode = item.kind == MediaKind::Episode;
        if let Some(overview) = kattri_client_core::discovery_insights::spoiler_safe_overview(
            item.overview.as_deref(),
            is_episode,
            item.played,
            view.hide_unwatched_spoilers,
        ) {
            let display = if view.hide_unwatched_spoilers && is_episode && !item.played {
                ui_text(ids::DISCOVERY_SPOILER_HIDDEN)
            } else {
                overview.as_str()
            };
            lines.push(row::layout_text(
                &painter,
                display,
                FontId::proportional(12.5),
                view.colors.muted,
                text_width,
                1,
            ));
        }
        // The three lines are centred as one block against the poster.
        let gap = 4.0;
        let total = lines.iter().map(|galley| galley.size().y).sum::<f32>()
            + gap * (lines.len().saturating_sub(1)) as f32;
        let mut y = rect.center().y - total * 0.5;
        for galley in lines {
            let height = galley.size().y;
            painter.galley(egui::pos2(text_x, y), galley, view.colors.text);
            y += height + gap;
        }
        // The type sits at the right edge, so a wide row does not read as one long empty band.
        painter.text(
            egui::pos2(rect.right() - 16.0, rect.center().y),
            egui::Align2::RIGHT_CENTER,
            item.subtitle(),
            FontId::proportional(12.5),
            view.colors.muted,
        );
        if item.played {
            let badge = egui::Rect::from_center_size(
                egui::pos2(thumb.right() - 2.0, thumb.bottom() - 2.0),
                egui::vec2(18.0, 18.0),
            );
            painter.circle_filled(badge.center(), 9.0, view.colors.accent);
            let check = Stroke::new(2.0, view.colors.background);
            painter.line_segment(
                [
                    egui::pos2(badge.center().x - 4.0, badge.center().y),
                    egui::pos2(badge.center().x - 1.0, badge.center().y + 3.5),
                ],
                check,
            );
            painter.line_segment(
                [
                    egui::pos2(badge.center().x - 1.0, badge.center().y + 3.5),
                    egui::pos2(badge.center().x + 4.5, badge.center().y - 3.5),
                ],
                check,
            );
        }
        if response.has_focus() {
            painter.rect_stroke(
                rect,
                theme::corner_radius(theme::RADIUS_CARD),
                Stroke::new(theme::FOCUS_RING_WIDTH, view.colors.focus),
                egui::StrokeKind::Inside,
            );
        } else if selected {
            painter.rect_stroke(
                rect,
                theme::corner_radius(theme::RADIUS_CARD),
                Stroke::new(1.5, view.colors.accent),
                egui::StrokeKind::Inside,
            );
        }
    }
    let is_selected =
        view.selected_item_id == Some(item.id.as_str()) || view.selection.contains(&item.id);
    response.widget_info(|| {
        egui::WidgetInfo::selected(
            egui::Role::Button,
            true,
            is_selected,
            format!("{}, {}", item.title, item.subtitle()),
        )
    });
    let handled = item_menu::card_actions(ui, &response, item);
    if ui.clip_rect().intersects(rect)
        && let Some(tag) = item.primary_image_tag.as_deref()
    {
        view.visible_artwork
            .push((item.artwork_id.clone(), tag.to_owned()));
    }
    let clicked = response.clicked() && !handled;
    view.entries.push(CardFocus {
        row,
        id: FocusId::new(format!("catalog:{}", item.id)),
        center_x: rect.center().x,
        focused: response.has_focus(),
        response,
        home_poster: None,
        selection: HomeAction::Select(item.id.clone()),
    });
    clicked
}

fn error_banner(ui: &mut egui::Ui, app: &mut KattriApp, colors: Palette, message: &str) {
    egui::Frame::new()
        .fill(colors.surface())
        .stroke(Stroke::new(1.0, colors.danger))
        .corner_radius(theme::corner_radius(theme::RADIUS_OVERLAY))
        .inner_margin(egui::Margin::same(theme::SPACE_MD as i8))
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.vertical(|ui| {
                    ui.label(
                        RichText::new(ui_text(ids::BROWSE_ERROR_REQUEST_FAILED))
                            .strong()
                            .color(colors.text),
                    );
                    ui.label(RichText::new(message).size(12.0).color(colors.muted));
                });
                if with_access_name(
                    ui.button(ui_text(ids::BROWSE_BUTTON_RETRY)),
                    egui::Role::Button,
                    ids::ACCESS_BROWSE_RETRY,
                )
                .clicked()
                {
                    app.retry_items();
                }
            });
        });
    ui.add_space(18.0);
}

/// Paints the shared empty-state illustration: a rounded inbox tray drawn with vectors so it
/// stays crisp at every interface scale and does not depend on symbol-font coverage.
fn paint_empty_state_icon(painter: &egui::Painter, rect: egui::Rect, colors: Palette) {
    let center = rect.center();
    let tray = egui::Rect::from_center_size(center, egui::vec2(40.0, 32.0));
    let radius = theme::corner_radius(theme::RADIUS_CONTROL);
    painter.rect_stroke(
        tray,
        radius,
        Stroke::new(2.0, colors.accent),
        egui::StrokeKind::Inside,
    );
    let slot_y = tray.center().y + 4.0;
    painter.line_segment(
        [
            egui::pos2(tray.left() + 9.0, slot_y),
            egui::pos2(tray.right() - 9.0, slot_y),
        ],
        Stroke::new(2.0, colors.muted),
    );
    painter.line_segment(
        [
            egui::pos2(tray.left() + 9.0, tray.top() + 9.0),
            egui::pos2(tray.right() - 9.0, tray.top() + 9.0),
        ],
        Stroke::new(2.0, colors.accent),
    );
}

fn centered_empty_state(ui: &mut egui::Ui, colors: Palette, title: &str, message: &str) {
    ui.add_space(theme::SPACE_XL);
    ui.vertical_centered(|ui| empty_state_panel(ui, colors, title, message));
}

/// Icon + title + supporting copy shared by empty-state panels across pages.
pub(super) fn empty_state_panel(ui: &mut egui::Ui, colors: Palette, title: &str, message: &str) {
    let (icon_rect, _) = ui.allocate_exact_size(egui::vec2(56.0, 48.0), egui::Sense::hover());
    paint_empty_state_icon(&ui.painter_at(icon_rect), icon_rect, colors);
    ui.add_space(10.0);
    ui.label(RichText::new(title).size(23.0).strong().color(colors.text));
    if !message.is_empty() {
        ui.add_space(6.0);
        ui.label(RichText::new(message).size(14.0).color(colors.muted));
    }
}

fn state_panel(
    ui: &mut egui::Ui,
    colors: Palette,
    title: &str,
    message: &str,
    action: Option<(&str, StateAction)>,
    app: &mut KattriApp,
) {
    ui.add_space(70.0);
    ui.vertical_centered(|ui| {
        empty_state_panel(ui, colors, title, message);
        if let Some((label, action)) = action {
            ui.add_space(16.0);
            let button = ui.button(label);
            let button = match state_access_id(action) {
                Some(id) => with_access_name(button, egui::Role::Button, id),
                None => button,
            };
            if button.clicked() {
                match action {
                    StateAction::RetryItems => app.retry_items(),
                    StateAction::ClearSearch => app
                        .clear_search(duration_from_egui_time(ui.ctx().input(|input| input.time))),
                    StateAction::ClearCatalogFilters => app.clear_catalog_filters(),
                    StateAction::OpenHome => app.navigate_to(Page::Home),
                }
            }
        }
    });
}

#[derive(Clone, Copy)]
enum StateAction {
    RetryItems,
    ClearSearch,
    ClearCatalogFilters,
    OpenHome,
}

pub(crate) fn has_server(status: &ConnectionStatus) -> bool {
    matches!(
        status,
        ConnectionStatus::Connected
            | ConnectionStatus::LoadingItems
            | ConnectionStatus::LibraryError(_)
    )
}

fn move_navigation_focus(
    ctx: &egui::Context,
    tabs: &TopbarTabs,
    app: &mut KattriApp,
    gamepad_actions: &mut Vec<NavAction>,
) -> bool {
    let responses = &tabs.responses;
    let Some(index) = responses.iter().position(egui::Response::has_focus) else {
        return false;
    };
    let accepted = [
        NavAction::Left,
        NavAction::Right,
        NavAction::Down,
        NavAction::Select,
    ];
    let keyboard_actions = [NavAction::Left, NavAction::Right, NavAction::Down];
    let action = (!ctx.text_edit_focused() && !egui::Popup::is_any_open(ctx))
        .then(|| {
            crate::input::take_action(
                ctx,
                &keyboard_actions,
                app.settings.settings().input.key_repeat,
            )
        })
        .flatten()
        .or_else(|| take_gamepad_action(gamepad_actions, &accepted));
    match action.map(direction::logical) {
        Some(NavAction::Left) if index > 0 => focus_destination(&responses[index - 1]),
        Some(NavAction::Right) if index + 1 < responses.len() => {
            focus_destination(&responses[index + 1]);
        }
        Some(NavAction::Select) => match tabs.targets.get(index) {
            Some(TopbarTarget::Home) => app.set_view(AppView::Home),
            Some(TopbarTarget::Page(page)) => app.navigate_to(*page),
            Some(TopbarTarget::More) => {
                egui::Popup::open_id(ctx, egui::Popup::default_response_id(&responses[index]));
            }
            None => {}
        },
        Some(NavAction::Down) => return true,
        _ => {}
    }
    false
}

fn focused_play_target(entries: &[CardFocus]) -> Option<String> {
    let entry = entries
        .iter()
        .find(|e| e.focused && e.response.has_focus() && e.response.enabled())?;
    match &entry.selection {
        HomeAction::Select(id) | HomeAction::Play(id)
            if !id.is_empty() && !id.starts_with("linked:") =>
        {
            Some(id.clone())
        }
        _ => None,
    }
}

fn move_media_focus(
    ctx: &egui::Context,
    entries: &[CardFocus],
    graph: &mut FocusGraph,
    home: &mut home::HomeState,
    gamepad_actions: &mut Vec<NavAction>,
    options: MediaFocusOptions<'_>,
) -> Option<FocusId> {
    let MediaFocusOptions {
        allow_key_repeat,
        enter_content,
        top_bar_tab,
    } = options;
    let focused_item_was_removed = graph
        .refresh_layout(entries, |entry| (entry.row, &entry.id, entry.center_x))
        .ok()?;
    if entries.is_empty() {
        return None;
    }
    let current = graph.current().cloned();
    if !focused_item_was_removed && let Some(active) = entries.iter().find(|entry| entry.focused) {
        graph.focus(&active.id);
    }

    let focused_elsewhere = ctx
        .memory(|memory| memory.focused())
        .is_some_and(|id| !entries.iter().any(|entry| entry.response.id == id));
    if focused_elsewhere
        && !enter_content
        && (!focused_item_was_removed || ctx.egui_wants_keyboard_input())
    {
        return None;
    }

    let accepted = [
        NavAction::Left,
        NavAction::Right,
        NavAction::Up,
        NavAction::Down,
        NavAction::Select,
    ];
    let action = if enter_content {
        None
    } else {
        (!ctx.text_edit_focused())
            .then(|| crate::input::take_action(ctx, &accepted, allow_key_repeat))
            .flatten()
            .or_else(|| take_gamepad_action(gamepad_actions, &accepted))
    };

    if let Some(action) = action.map(direction::logical) {
        let before = graph.current().cloned();
        let Some(target_id) = graph.navigate(action) else {
            if action == NavAction::Up
                && let Some(tab) = top_bar_tab
            {
                focus_destination(tab);
            }
            return None;
        };
        if action == NavAction::Up && before.as_ref() == Some(&target_id) {
            // Leave the first shelf for the hero, filters or top bar above it.
            ctx.memory_mut(|m| m.move_focus(egui::FocusDirection::Up));
            return None;
        }
        let target = entries.iter().find(|entry| entry.id == target_id)?;
        focus_destination(&target.response);
        target.response.scroll_to_me(Some(Align::Center));
        ctx.data_mut(|d| {
            d.insert_temp(
                egui::Id::unique("tv-outer-scroll-target"),
                Some(target.response.rect),
            );
        });
        if let Some((group, index)) = target.home_poster {
            home.queue_poster_focus(group, index);
        }
        if action == NavAction::Select {
            return Some(target.id.clone());
        }
    } else if (enter_content
        || focused_item_was_removed
        || (ctx.memory(|memory| memory.focused().is_none()) && current.is_some()))
        && !ctx.egui_wants_keyboard_input()
        && let Some(target_id) = current
        && let Some(target) = entries.iter().find(|entry| entry.id == target_id)
    {
        if enter_content {
            focus_destination(&target.response);
        } else {
            target.response.request_focus();
        }
        target.response.scroll_to_me(Some(Align::Center));
        if let Some((group, index)) = target.home_poster {
            home.queue_poster_focus(group, index);
        }
    }
    None
}

#[cfg(test)]
mod search_focus_tests {
    use super::{
        CardFocus, FocusActivation, MediaFocusOptions, move_media_focus,
        push_search_show_all_focus, resolve_focus_activation, search,
    };
    use egui::{Event, Key, Modifiers, Pos2, RawInput, Rect, Vec2};
    use kattri_client_core::focus::{FocusGraph, NavAction};

    #[test]
    fn one_arrow_stops_at_more_instead_of_skipping_to_search() {
        let ctx = egui::Context::default();
        let mut app = super::KattriApp::new_for_test(ctx.clone());
        app.tv_mode = true;
        let mut more = None;
        for press in [false, true] {
            let mut input = RawInput::default();
            if press {
                input.events.push(Event::Key {
                    key: Key::ArrowRight,
                    physical_key: None,
                    pressed: true,
                    repeat: false,
                    modifiers: Modifiers::NONE,
                });
            }
            let mut output = ctx.run_ui(input, |ui| {
                ui.horizontal(|ui| {
                    let first = ui.button("Live TV");
                    let next = ui.button("More");
                    more = Some(next.id);
                    let _ = ui.button("Search");
                    if !press {
                        first.request_focus();
                    }
                    let tabs = super::TopbarTabs {
                        responses: vec![first, next],
                        targets: vec![
                            super::TopbarTarget::Page(super::Page::LiveTv),
                            super::TopbarTarget::More,
                        ],
                    };
                    super::move_navigation_focus(&ctx, &tabs, &mut app, &mut Vec::new());
                });
            });
            output.textures_delta.clear();
        }
        assert_eq!(ctx.memory(|m| m.focused()), more);
    }

    #[test]
    fn browse_play_uses_actual_focus_and_ignores_synthetic_targets() {
        let ctx = egui::Context::default();
        let mut output = ctx.run_ui(RawInput::default(), |ui| {
            let mut entries = Vec::new();
            for id in ["movie", "", "linked:0"] {
                let response = ui.button("Item");
                response.request_focus();
                entries.clear();
                super::push_search_focus(&mut entries, 0, id, response);
                assert_eq!(
                    super::focused_play_target(&entries).as_deref(),
                    (id == "movie").then_some(id)
                );
                ui.button("Other").request_focus();
                assert_eq!(super::focused_play_target(&entries), None);
            }
        });
        output.textures_delta.clear();
    }

    #[test]
    fn keyboard_and_gamepad_select_activate_registered_show_all_target() {
        fn activate(
            events: Vec<Event>,
            mut gamepad_actions: Vec<NavAction>,
        ) -> Option<FocusActivation> {
            let context = egui::Context::default();
            let mut entries: Vec<CardFocus> = Vec::new();
            let mut show_all_targets = Vec::new();
            let mut graph = FocusGraph::default();
            let mut home = super::home::HomeState::default();
            let frame = RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(800.0, 600.0))),
                events,
                ..Default::default()
            };

            let mut activated = None;
            let mut output = context.run_ui(frame, |ui| {
                let response = ui.button("Show all Photos");
                response.request_focus();
                assert!(ui.ctx().egui_wants_keyboard_input());
                push_search_show_all_focus(
                    &mut entries,
                    &mut show_all_targets,
                    0,
                    search::SearchGroup::Photos,
                    response,
                );
                let focused_id = move_media_focus(
                    ui.ctx(),
                    &entries,
                    &mut graph,
                    &mut home,
                    &mut gamepad_actions,
                    MediaFocusOptions {
                        allow_key_repeat: false,
                        enter_content: false,
                        top_bar_tab: None,
                    },
                );
                activated = focused_id
                    .and_then(|id| resolve_focus_activation(&id, &entries, &show_all_targets));
            });
            output.textures_delta.clear();
            activated
        }

        let gamepad = activate(Vec::new(), vec![NavAction::Select]);
        let keyboard = activate(
            vec![Event::Key {
                key: Key::Enter,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: Modifiers::default(),
            }],
            Vec::new(),
        );
        let expected = Some(FocusActivation::SearchShowAll(search::SearchGroup::Photos));
        assert_eq!(gamepad, expected);
        assert_eq!(keyboard, expected);
    }
}

fn take_gamepad_action(actions: &mut Vec<NavAction>, accepted: &[NavAction]) -> Option<NavAction> {
    let index = actions
        .iter()
        .position(|action| accepted.contains(action))?;
    Some(actions.remove(index))
}

#[cfg(any(target_os = "android", test))]
fn handle_tv_back(ctx: &egui::Context, app: &mut KattriApp) {
    if app.quick_connect.is_some() {
        app.cancel_quick_connect();
    } else if app.quick_connect_authorizer_open {
        app.quick_connect_authorizer_open = false;
        app.quick_connect_approval_code = Default::default();
    } else if app.at_tv_root() {
        ctx.send_viewport_cmd(egui::ViewportCommand::Close);
    } else {
        app.navigate_back();
    }
}

fn handle_shell_action(
    ctx: &egui::Context,
    app: &mut KattriApp,
    gamepad_actions: &mut Vec<NavAction>,
) {
    #[cfg(target_os = "android")]
    if !egui::Popup::is_any_open(ctx)
        && ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Escape))
    {
        handle_tv_back(ctx, app);
        return;
    }
    if !ctx.egui_wants_keyboard_input()
        && !egui::Popup::is_any_open(ctx)
        && ctx.input(|i| i.pointer.button_clicked(egui::PointerButton::Extra1))
    {
        app.navigate_back();
        return;
    }
    let accepted = [NavAction::Back, NavAction::Menu, NavAction::PlayPause];
    let action = (!ctx.egui_wants_keyboard_input())
        .then(|| {
            crate::input::take_action(ctx, &accepted, app.settings.settings().input.key_repeat)
        })
        .flatten()
        .or_else(|| take_gamepad_action(gamepad_actions, &accepted));
    match action {
        Some(NavAction::Back) => {
            #[cfg(target_os = "android")]
            if !egui::Popup::is_any_open(ctx) {
                handle_tv_back(ctx, app);
            }
            #[cfg(not(target_os = "android"))]
            app.navigate_back();
        }
        Some(NavAction::Menu) => app.navigate_to(Page::Settings),
        Some(NavAction::PlayPause) | None => {}
        Some(
            NavAction::Up
            | NavAction::Down
            | NavAction::Left
            | NavAction::Right
            | NavAction::Select,
        ) => {}
    }
}

#[test]
fn tv_back_cancels_quick_connect_before_closing_root() {
    let ctx = egui::Context::default();
    let mut app = KattriApp::new_for_test(ctx.clone());
    app.navigation.view = AppView::Home;
    app.quick_connect = Some(crate::sign_in::QuickConnectFlow::new(42));
    let mut back = || {
        let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
            handle_tv_back(ui.ctx(), &mut app)
        });
        output.textures_delta.clear();
        output.viewport_output[&egui::ViewportId::ROOT]
            .commands
            .iter()
            .any(|command| matches!(command, egui::ViewportCommand::Close))
    };
    assert!(!back());
    assert!(back());
    assert!(app.quick_connect.is_none());
}

#[cfg(test)]
mod dashboard_gate_tests {
    use super::{Page, navigation_pages_for};

    #[test]
    fn primary_tabs_are_content_destinations_only() {
        // Settings and the admin dashboard are menu destinations, never primary tabs, so the
        // bar cannot duplicate the profile menu.
        let tabs = navigation_pages_for(None);
        assert!(!tabs.contains(&Page::Settings));
        assert!(!tabs.contains(&Page::Dashboard));
        assert!(tabs.contains(&Page::SyncPlay));
        assert!(tabs.contains(&Page::Devices));
        for page in [Page::Movies, Page::Series, Page::Music, Page::Photos] {
            assert!(tabs.contains(&page), "{page:?}");
        }
    }

    #[test]
    fn library_tabs_follow_the_users_views() {
        // Before the views arrive the long-standing tabs stay, and new library types wait.
        let unknown = navigation_pages_for(None);
        for page in [
            Page::Movies,
            Page::Series,
            Page::Music,
            Page::Photos,
            Page::LiveTv,
        ] {
            assert!(unknown.contains(&page), "{page:?}");
        }
        for page in [
            Page::Collections,
            Page::Books,
            Page::HomeVideos,
            Page::MusicVideos,
        ] {
            assert!(!unknown.contains(&page), "{page:?}");
        }

        let movies_only = navigation_pages_for(Some(&[Some("movies")]));
        assert!(movies_only.contains(&Page::Movies));
        for page in [Page::Series, Page::Music, Page::Photos, Page::LiveTv] {
            assert!(!movies_only.contains(&page), "{page:?}");
        }
        assert!(
            !movies_only.contains(&Page::Home),
            "Home is reached through the brand button"
        );
        for page in [Page::Playlists, Page::Downloads, Page::SyncPlay] {
            assert!(movies_only.contains(&page), "{page:?}");
        }

        let everything = navigation_pages_for(Some(&[
            Some("boxsets"),
            Some("books"),
            Some("homevideos"),
            Some("musicvideos"),
            Some("livetv"),
        ]));
        for page in [
            Page::Collections,
            Page::Books,
            Page::HomeVideos,
            Page::MusicVideos,
            Page::LiveTv,
            // Jellyfin's home videos library also holds photos.
            Page::Photos,
        ] {
            assert!(everything.contains(&page), "{page:?}");
        }
        assert!(!everything.contains(&Page::Movies));

        // A mixed library can hold movies and shows.
        let mixed = navigation_pages_for(Some(&[None]));
        assert!(mixed.contains(&Page::Movies) && mixed.contains(&Page::Series));
    }
}

/// Pages in navigation order for this session: library tabs follow the user's views, and the
/// dashboard entry appears only when its gate is on, so a disabled dashboard is not reachable by
/// keyboard or by the menu.
fn navigation_pages(app: &KattriApp) -> Vec<Page> {
    let collection_types: Option<Vec<Option<&str>>> = app.home.library_views().map(|views| {
        views
            .iter()
            .map(|view| view.collection_type.as_deref())
            .collect()
    });
    navigation_pages_for(collection_types.as_deref())
}

/// `collection_types` holds each user view's `CollectionType`, or `None` while the views are
/// unknown; then the long-standing tabs show and the newer library types wait for the views.
///
/// The primary bar holds content destinations only. Account, administration and Settings live
/// in the profile menu, so they are never repeated as tabs.
fn navigation_pages_for(collection_types: Option<&[Option<&str>]>) -> Vec<Page> {
    Page::ALL
        .into_iter()
        .filter(|page| *page != Page::Home)
        .filter(|page| !matches!(page, Page::Settings | Page::Dashboard))
        .filter(|page| library_page_shown(*page, collection_types))
        .collect()
}

fn library_page_shown(page: Page, collection_types: Option<&[Option<&str>]>) -> bool {
    let Some(types) = collection_types else {
        return !matches!(
            page,
            Page::Collections | Page::Books | Page::HomeVideos | Page::MusicVideos
        );
    };
    let has = |wanted: &str| types.contains(&Some(wanted));
    // Views without a collection type, or "mixed" ones, can hold movies and shows.
    let mixed = types
        .iter()
        .any(|kind| kind.is_none_or(|kind| kind == "mixed"));
    match page {
        Page::Movies => has("movies") || mixed,
        Page::Series => has("tvshows") || mixed,
        Page::Music => has("music"),
        Page::Collections => has("boxsets"),
        Page::MusicVideos => has("musicvideos"),
        Page::HomeVideos => has("homevideos"),
        Page::Photos => has("photos") || has("homevideos"),
        Page::Books => has("books"),
        Page::LiveTv => has("livetv"),
        Page::Home
        | Page::Playlists
        | Page::Downloads
        | Page::Dashboard
        | Page::SyncPlay
        | Page::Devices
        | Page::Requests
        | Page::Settings => true,
    }
}

#[cfg(test)]
mod narrow_layout_tests {
    use super::*;
    use egui::accesskit::Role;

    /// Every node carrying `label`, with its bounds in page coordinates. A label can appear
    /// more than once (the nav rail names a page the same way its library tab does).
    fn nodes_for(update: &egui::accesskit::TreeUpdate, label: &str) -> Vec<(Role, egui::Rect)> {
        update
            .nodes
            .iter()
            .filter_map(|(_, node)| {
                if node.label() != Some(label) {
                    return None;
                }
                let bounds = node.bounds()?;
                Some((
                    node.role(),
                    egui::Rect::from_min_max(
                        egui::pos2(bounds.x0 as f32, bounds.y0 as f32),
                        egui::pos2(bounds.x1 as f32, bounds.y1 as f32),
                    ),
                ))
            })
            .collect()
    }

    fn series_page(width: f32) -> egui::accesskit::TreeUpdate {
        let context = egui::Context::default();
        context.enable_accesskit();
        let mut app = KattriApp::new_for_test(context.clone());
        app.apply_connection_status(ConnectionStatus::Connected);
        app.navigation.view = AppView::Library;
        app.navigation.page = Page::Series;
        let mut output = context.run_ui(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(width, 720.0),
                )),
                ..Default::default()
            },
            |ui| {
                draw(ui, &mut app, width);
            },
        );
        output.textures_delta.clear();
        output.platform_output.accesskit_update.expect("page tree")
    }

    #[test]
    fn series_tabs_stay_inside_a_narrow_page() {
        // The native host sets no minimum inner size, so every width it can be resized to is
        // reachable. 640 is the width this suite already treats as narrow.
        for width in [360.0_f32, 480.0, 640.0] {
            let update = series_page(width);
            for tab in LibraryTab::SERIES_TABS {
                let label = tab.label(Page::Series);
                let nodes = nodes_for(&update, label);
                assert!(!nodes.is_empty(), "{label} is missing at {width}");
                for (role, rect) in nodes {
                    assert!(
                        rect.left() >= 0.0,
                        "{label} ({role:?}) starts off the left edge at {width}: {rect:?}"
                    );
                    assert!(
                        rect.width() > 0.0 && rect.height() > 0.0,
                        "{label} ({role:?}) has no clickable area at {width}"
                    );
                    assert!(
                        rect.right() <= width + 0.5,
                        "{label} ({role:?}) is clipped: right edge {} exceeds {width}",
                        rect.right()
                    );
                }
            }
        }
    }

    #[test]
    fn catalog_controls_and_music_views_stay_inside_a_narrow_panel() {
        for width in [360.0_f32, 640.0] {
            let context = egui::Context::default();
            context.enable_accesskit();
            let mut app = KattriApp::new_for_test(context.clone());
            app.apply_connection_status(ConnectionStatus::Connected);
            app.navigation.view = AppView::Library;
            app.navigation.page = Page::Music;
            app.catalog_genres = vec!["Drama".into()];
            app.catalog_studios = vec![("studio-1".into(), "Studio One".into())];
            let mut output = context.run_ui(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(width, 720.0),
                    )),
                    ..Default::default()
                },
                |ui| catalog_controls(ui, &mut app, theme::palette()),
            );
            output.textures_delta.clear();
            let update = output
                .platform_output
                .accesskit_update
                .expect("controls tree");

            let mut interactive = 0;
            for (_, node) in &update.nodes {
                if !matches!(node.role(), Role::ComboBox | Role::CheckBox | Role::Button) {
                    continue;
                }
                let Some(bounds) = node.bounds() else {
                    continue;
                };
                interactive += 1;
                assert!(
                    bounds.x1 as f32 <= width + 0.5,
                    "{:?} {:?} is clipped at {width}: right edge {}",
                    node.role(),
                    node.label().unwrap_or_default(),
                    bounds.x1
                );
            }
            assert!(interactive >= 3, "only {interactive} controls at {width}");

            for label in [
                ui_text(ids::MUSIC_VIEW_ALL),
                ui_text(ids::MUSIC_VIEW_ALBUMS),
                ui_text(ids::MUSIC_VIEW_SONGS),
            ] {
                let nodes = nodes_for(&update, label);
                assert!(
                    !nodes.is_empty(),
                    "music view {label:?} is missing at {width}"
                );
                for (role, rect) in nodes {
                    assert!(
                        rect.width() > 0.0 && rect.height() > 0.0,
                        "music view {label:?} ({role:?}) has no clickable area at {width}"
                    );
                    assert!(
                        rect.right() <= width + 0.5,
                        "music view {label:?} is clipped at {width}: right edge {}",
                        rect.right()
                    );
                }
            }
        }
    }
}

#[cfg(test)]
mod accessible_name_tests {
    use super::*;
    use egui::accesskit::Role;

    #[test]
    fn home_search_remains_named_and_inside_narrow_navigation() {
        for width in [640.0, 800.0, 1280.0] {
            let context = egui::Context::default();
            context.enable_accesskit();
            let mut app = KattriApp::new_for_test(context.clone());
            app.apply_connection_status(ConnectionStatus::Connected);
            app.navigation.view = AppView::Home;
            let mut output = context.run_ui(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(width, 720.0),
                    )),
                    ..Default::default()
                },
                |ui| {
                    topbar(ui, &mut app, theme::palette());
                },
            );
            output.textures_delta.clear();
            let update = output
                .platform_output
                .accesskit_update
                .expect("navigation tree");
            let search = update
                .nodes
                .iter()
                .find(|(_, node)| {
                    node.role() == Role::TextInput
                        && node.label() == Some(ui_text(ids::ACCESS_BROWSE_SEARCH_FIELD))
                })
                .expect("Home exposes search");
            let bounds = search.1.bounds().expect("search bounds");
            assert!(
                bounds.x0 >= 0.0 && bounds.x1 <= f64::from(width),
                "search outside {width}: {bounds:?}"
            );
        }
    }

    #[test]
    fn offline_local_pages_keep_native_tv_arrows() {
        let mut app = KattriApp::new_for_test(egui::Context::default());
        app.apply_connection_status(ConnectionStatus::Disconnected { error: None });
        app.navigation.view = AppView::Library;
        app.navigation.page = Page::Home;
        assert!(app.uses_tv_vertical_form());
        for page in [Page::Downloads, Page::Settings] {
            app.navigation.page = page;
            assert!(!app.uses_tv_vertical_form());
        }
    }

    #[test]
    fn offline_navigation_offers_local_destinations_only() {
        let context = egui::Context::default();
        context.enable_accesskit();
        let mut app = KattriApp::new_for_test(context.clone());
        app.apply_connection_status(ConnectionStatus::Disconnected { error: None });
        let mut output = context.run_ui(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(1180.0, 720.0),
                )),
                ..Default::default()
            },
            |ui| {
                topbar(ui, &mut app, theme::palette());
            },
        );
        output.textures_delta.clear();
        let update = output
            .platform_output
            .accesskit_update
            .expect("navigation tree");
        let labels: Vec<&str> = update
            .nodes
            .iter()
            .filter_map(|(_, node)| node.label())
            .collect();
        assert!(
            labels.contains(&ui_text(ids::SHELL_NAV_DOWNLOADS)),
            "Downloads must stay reachable without a server"
        );
        assert!(labels.contains(&ui_text(ids::CONNECT_SERVERS_TAB)));
        assert!(labels.contains(&ui_text(ids::SHELL_NAV_SETTINGS)));
        assert!(!labels.contains(&ui_text(ids::SHELL_NAV_MOVIES)));
        assert!(!labels.contains(&ui_text(ids::SHELL_NAV_LIVE_TV)));
    }

    #[test]
    fn tabs_that_do_not_fit_leave_room_for_the_more_button() {
        assert_eq!(visible_tab_count(&[50.0, 50.0], 200.0, 60.0), 2);
        // 60 + 4 for More, then 54 per tab: two tabs fit in 180.
        assert_eq!(visible_tab_count(&[50.0, 50.0, 50.0, 50.0], 180.0, 60.0), 2);
        assert_eq!(visible_tab_count(&[50.0], 10.0, 60.0), 0);
    }

    fn topbar_nodes(width: f32, page: Option<Page>) -> Vec<(Role, String, egui::Rect)> {
        let context = egui::Context::default();
        context.enable_accesskit();
        let mut app = KattriApp::new_for_test(context.clone());
        app.apply_connection_status(ConnectionStatus::Connected);
        match page {
            Some(page) => {
                app.navigation.view = AppView::Library;
                app.navigation.page = page;
            }
            None => app.navigation.view = AppView::Home,
        }
        let mut output = context.run_ui(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(width, 720.0),
                )),
                ..Default::default()
            },
            |ui| {
                topbar(ui, &mut app, theme::palette());
            },
        );
        output.textures_delta.clear();
        let update = output
            .platform_output
            .accesskit_update
            .expect("navigation tree");
        update
            .nodes
            .iter()
            .filter_map(|(_, node)| {
                let bounds = node.bounds()?;
                Some((
                    node.role(),
                    node.label().unwrap_or_default().to_owned(),
                    egui::Rect::from_min_max(
                        egui::pos2(bounds.x0 as f32, bounds.y0 as f32),
                        egui::pos2(bounds.x1 as f32, bounds.y1 as f32),
                    ),
                ))
            })
            .collect()
    }

    #[test]
    fn narrow_top_bar_moves_tabs_into_more_instead_of_clipping_them() {
        for width in [640.0, 960.0, 1600.0] {
            let nodes = topbar_nodes(width, None);
            let search = nodes
                .iter()
                .find(|(role, label, _)| {
                    *role == Role::TextInput && label == ui_text(ids::ACCESS_BROWSE_SEARCH_FIELD)
                })
                .expect("search field")
                .2;
            let tabs: Vec<_> = nodes
                .iter()
                .filter(|(role, label, _)| {
                    *role == Role::Button && label != ui_text(ids::ACCOUNT_TITLE)
                })
                .collect();
            assert!(!tabs.is_empty(), "no tabs at {width}");
            for (_, label, rect) in &tabs {
                assert!(
                    rect.right() <= search.left(),
                    "{label} overlaps search at {width}: {rect:?} vs {search:?}"
                );
            }
            let account = nodes
                .iter()
                .find(|(role, label, _)| {
                    *role == Role::Button && label == ui_text(ids::ACCOUNT_TITLE)
                })
                .expect("server account menu button")
                .2;
            assert!(account.left() >= search.right() && account.right() <= width);
            let more = nodes
                .iter()
                .any(|(_, label, _)| label.starts_with(ui_text(ids::SHELL_NAV_MORE)));
            assert_eq!(more, width < 1000.0, "More button at {width}");
        }
    }

    #[test]
    fn every_page_keeps_the_search_field() {
        for page in Page::ALL {
            let nodes = topbar_nodes(1280.0, Some(page));
            assert!(
                nodes.iter().any(|(role, label, _)| *role == Role::TextInput
                    && label == ui_text(ids::ACCESS_BROWSE_SEARCH_FIELD)),
                "no search on {page:?}"
            );
        }
    }

    #[test]
    fn pilot_control_names_resolve_from_the_en_us_catalog() {
        // An empty fallback makes a missing catalog message fail the test instead of passing.
        for (id, expected) in [
            (ids::ACCESS_CONNECT_SERVER_ADDRESS, "Server address"),
            (ids::ACCESS_CONNECT_USERNAME, "Username"),
            (ids::ACCESS_CONNECT_PASSWORD, "Password"),
            (ids::ACCESS_BROWSE_SORT_BY, "Sort by"),
            (ids::ACCESS_BROWSE_SORT, "Sort order"),
            (ids::ACCESS_BROWSE_PLAYED_FILTER, "Play state"),
        ] {
            assert_eq!(accessible_name(id, ""), expected, "{id}");
        }
    }

    #[test]
    fn connect_screen_text_fields_buttons_and_checkboxes_have_names() {
        let context = egui::Context::default();
        context.enable_accesskit();
        let mut app = KattriApp::new_for_test(context.clone());
        let mut output = context.run_ui(egui::RawInput::default(), |ui| {
            draw(ui, &mut app, 1280.0);
        });
        // Font and image uploads are not needed here; clear them so the test drops cleanly.
        output.textures_delta.clear();
        let update = output
            .platform_output
            .accesskit_update
            .expect("headless frame should produce an AccessKit tree update");

        let mut checked = 0;
        let mut unnamed = Vec::new();
        for (_, node) in &update.nodes {
            let interactive = matches!(
                node.role(),
                Role::TextInput | Role::Button | Role::CheckBox | Role::ComboBox | Role::Slider
            );
            if !interactive {
                continue;
            }
            checked += 1;
            let named = node.label().is_some_and(|label| !label.trim().is_empty())
                || !node.labelled_by().is_empty();
            if !named {
                unnamed.push(format!("{:?}", node.role()));
            }
        }
        assert!(
            checked > 0,
            "the connect screen should expose interactive nodes"
        );
        assert!(unnamed.is_empty(), "unnamed controls: {unnamed:?}");
    }

    #[test]
    fn mouse_extra1_back_navigates_when_idle_and_respects_text_and_popup_guards() {
        let context = egui::Context::default();
        let mut app = KattriApp::new_for_test(context.clone());
        app.set_view(AppView::Library);
        app.navigate_to(Page::Movies);
        app.browse.details.selected_item_id = Some("movie-1".to_owned());

        let extra1_click = vec![
            egui::Event::PointerMoved(egui::pos2(10.0, 10.0)),
            egui::Event::PointerButton {
                pos: egui::pos2(10.0, 10.0),
                button: egui::PointerButton::Extra1,
                pressed: true,
                modifiers: egui::Modifiers::NONE,
            },
            egui::Event::PointerButton {
                pos: egui::pos2(10.0, 10.0),
                button: egui::PointerButton::Extra1,
                pressed: false,
                modifiers: egui::Modifiers::NONE,
            },
        ];

        // Normal browse state: Extra1 closes the open item details.
        let mut actions = Vec::new();
        let mut out = context.run_ui(
            egui::RawInput {
                events: extra1_click.clone(),
                ..Default::default()
            },
            |ui| {
                handle_shell_action(ui.ctx(), &mut app, &mut actions);
            },
        );
        out.textures_delta.clear();
        assert_eq!(app.browse.details.selected_item_id, None);

        // Open popup: Extra1 must not navigate back.
        app.browse.details.selected_item_id = Some("movie-2".to_owned());
        let popup_id = egui::Id::unique("extra1-guard-popup");
        let mut out = context.run_ui(
            egui::RawInput {
                events: extra1_click.clone(),
                ..Default::default()
            },
            |ui| {
                egui::Popup::open_id(ui.ctx(), popup_id);
                handle_shell_action(ui.ctx(), &mut app, &mut actions);
            },
        );
        out.textures_delta.clear();
        assert_eq!(
            app.browse.details.selected_item_id.as_deref(),
            Some("movie-2")
        );

        // Focused text input: Extra1 must not navigate back.
        let mut text = String::new();
        let mut out = context.run_ui(egui::RawInput::default(), |ui| {
            let resp = ui.text_edit_singleline(&mut text);
            resp.request_focus();
        });
        out.textures_delta.clear();
        let mut out = context.run_ui(
            egui::RawInput {
                events: extra1_click,
                ..Default::default()
            },
            |ui| {
                let _ = ui.text_edit_singleline(&mut text);
                handle_shell_action(ui.ctx(), &mut app, &mut actions);
            },
        );
        out.textures_delta.clear();
        assert_eq!(
            app.browse.details.selected_item_id.as_deref(),
            Some("movie-2")
        );
    }
}
