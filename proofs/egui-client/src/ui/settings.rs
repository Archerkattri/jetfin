//! Settings screen: the category list, the pages for playback, audio, subtitles, video
//! and input, and updates in About.
//!
//! Each page reads the active profile's settings when it opens and saves a change as soon
//! as the control changes. The open category and focused entry live in egui temporary
//! memory. Pure helpers (category order, About rows, server address text, the focus
//! model) are kept free of egui so they can be unit-tested.
//!
//! Keys: on the list, Up and Down move focus and Enter (Select) opens the focused
//! category. On a category page, Escape or Backspace (Back) returns to the list.
//! Back on the list is left to the app shell, which leaves the Settings page.

use std::path::PathBuf;

use super::direction::focus_direction;
use super::{direction, ui_text, ui_text_args};
use egui::{Align, RichText, Ui};
use kattri_client_core::display_match::DisplayServerKind;
use kattri_client_core::focus::NavAction;
use kattri_i18n::ids;
use kattri_settings::{
    BrandDisplay, ContrastLevel, ContrastPreset, GeneralSettings, ImageFormat, InterfaceScale,
    InterfaceSize, LAYOUT_HEIGHT_PCT_DEFAULT, LAYOUT_HEIGHT_PCT_MAX, LAYOUT_HEIGHT_PCT_MIN,
    LayoutHeightPercent, LogDetail, Settings, ThemePreset,
};

use crate::app::{KattriApp, Page};
use crate::theme::Palette;
use crate::ui::engine::{EngineProvenanceView, engine_rows};
use crate::ui::profiles_servers;
use crate::ui::series_memory;
use crate::ui::settings_input;
use crate::ui::settings_media;

const STATE_ID: &str = "kattri_settings_page_state";
const SHOW_ADVANCED_ID: &str = "kattri_settings_show_advanced";
const REVEAL_PARENTAL: &str = "settings_reveal_parental";

pub(crate) fn show_advanced(ctx: &egui::Context) -> bool {
    ctx.data(|d| d.get_temp::<bool>(egui::Id::unique(SHOW_ADVANCED_ID)))
        .unwrap_or(false)
}

fn set_show_advanced(ctx: &egui::Context, advanced: bool) {
    ctx.data_mut(|d| d.insert_temp(egui::Id::unique(SHOW_ADVANCED_ID), advanced));
}
const LIST_KEYS: [NavAction; 3] = [NavAction::Up, NavAction::Down, NavAction::Select];
const ARROW_KEYS: [NavAction; 4] = [
    NavAction::Up,
    NavAction::Down,
    NavAction::Left,
    NavAction::Right,
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum SettingsSection {
    General,
    Server,
    Playback,
    Audio,
    Subtitles,
    Video,
    Input,
    About,
}

#[cfg(test)]
#[path = "film.rs"]
mod film;

impl SettingsSection {
    /// Display and focus order. Keep this in the order M1-19 names the categories.
    pub(crate) const ALL: [Self; 8] = [
        Self::General,
        Self::Server,
        Self::Playback,
        Self::Audio,
        Self::Subtitles,
        Self::Video,
        Self::Input,
        Self::About,
    ];

    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::General => ui_text(ids::SETTINGS_TAB_GENERAL),
            Self::Server => ui_text(ids::SETTINGS_TAB_SERVER),
            Self::Playback => ui_text(ids::SETTINGS_TAB_PLAYBACK),
            Self::Audio => ui_text(ids::SETTINGS_TAB_AUDIO),
            Self::Subtitles => ui_text(ids::SETTINGS_TAB_SUBTITLES),
            Self::Video => ui_text(ids::SETTINGS_TAB_VIDEO),
            Self::Input => ui_text(ids::SETTINGS_TAB_INPUT),
            Self::About => ui_text(ids::SETTINGS_TAB_ABOUT),
        }
    }

    /// One line under the label on the settings list: what the page holds.
    pub(crate) fn description(self) -> &'static str {
        match self {
            Self::General => ui_text(ids::SETTINGS_SECTION_GENERAL_DESCRIPTION),
            Self::Server => ui_text(ids::SETTINGS_SECTION_SERVER_DESCRIPTION),
            Self::Playback => ui_text(ids::SETTINGS_SECTION_PLAYBACK_DESCRIPTION),
            Self::Audio => ui_text(ids::SETTINGS_SECTION_AUDIO_DESCRIPTION),
            Self::Subtitles => ui_text(ids::SETTINGS_SECTION_SUBTITLES_DESCRIPTION),
            Self::Video => ui_text(ids::SETTINGS_SECTION_VIDEO_DESCRIPTION),
            Self::Input => ui_text(ids::SETTINGS_SECTION_INPUT_DESCRIPTION),
            Self::About => ui_text(ids::SETTINGS_SECTION_ABOUT_DESCRIPTION),
        }
    }
}

/// Read-only facts shown on the About page. Nothing here is a credential.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct AboutInfo {
    pub(crate) version: String,
    pub(crate) target: String,
    pub(crate) libmpv_version: Option<String>,
    pub(crate) ffmpeg_version: Option<String>,
    pub(crate) gpu_name: Option<String>,
    pub(crate) device_id_path: Option<String>,
    /// Folder of `kattri.log`, for testers who are asked to share it.
    pub(crate) log_folder: Option<String>,
    /// Managed media engine version, source and signature status.
    pub(crate) engine: EngineProvenanceView,
}

impl AboutInfo {
    fn current(runtime: &crate::app::RuntimeAbout, engine: EngineProvenanceView) -> Self {
        Self {
            version: env!("CARGO_PKG_VERSION").to_owned(),
            target: format!("{}-{}", std::env::consts::ARCH, std::env::consts::OS),
            // The host reports what it actually loaded; without a host these stay unavailable.
            libmpv_version: runtime.mpv_version.clone(),
            ffmpeg_version: runtime.ffmpeg_version.clone(),
            gpu_name: runtime.gpu.clone(),
            device_id_path: device_id_path(),
            log_folder: kattri_logging::log_directory().map(|dir| dir.display().to_string()),
            engine,
        }
    }
}

/// Mirrors the location used by `device_id::load_or_create` so the path can be shown.
/// The file holds a random identifier only; this shows its path, never its contents.
fn device_id_path() -> Option<String> {
    kattri_platform::app_dirs::AppDirs::get().map(|dirs| {
        dirs.config_local_dir()
            .join("device-id")
            .display()
            .to_string()
    })
}

/// Label and value pairs for the About page, in display order.
pub(crate) fn about_rows(info: &AboutInfo) -> Vec<(&'static str, String)> {
    let mut rows = vec![
        (
            ui_text(ids::SETTINGS_ABOUT_APP_VERSION),
            info.version.clone(),
        ),
        (
            ui_text(ids::SETTINGS_ABOUT_BUILD_TARGET),
            info.target.clone(),
        ),
        (
            ui_text(ids::SETTINGS_ABOUT_LIBMPV),
            info.libmpv_version
                .clone()
                .unwrap_or_else(|| ui_text(ids::SETTINGS_ABOUT_LIBMPV_NOT_LOADED).to_owned()),
        ),
    ];
    rows.extend(engine_rows(&info.engine));
    rows.extend([
        (
            ui_text(ids::SETTINGS_ABOUT_FFMPEG),
            info.ffmpeg_version
                .clone()
                .unwrap_or_else(|| ui_text(ids::SETTINGS_VALUE_NOT_AVAILABLE).to_owned()),
        ),
        (
            ui_text(ids::SETTINGS_ABOUT_GPU),
            info.gpu_name
                .clone()
                .unwrap_or_else(|| ui_text(ids::SETTINGS_VALUE_NOT_AVAILABLE).to_owned()),
        ),
        (
            ui_text(ids::SETTINGS_ABOUT_DEVICE_ID_FILE),
            info.device_id_path
                .clone()
                .unwrap_or_else(|| ui_text(ids::SETTINGS_VALUE_NOT_AVAILABLE).to_owned()),
        ),
        (
            ui_text(ids::SETTINGS_ABOUT_LOG_FOLDER),
            info.log_folder
                .clone()
                .unwrap_or_else(|| ui_text(ids::SETTINGS_VALUE_NOT_AVAILABLE).to_owned()),
        ),
    ]);
    rows
}

/// The host (and port, if any) of a server address. The scheme, userinfo, path,
/// query, and fragment are dropped so a pasted token or password never reaches the screen.
pub(crate) fn server_address_text(url: &str) -> String {
    let trimmed = url.trim();
    let rest = trimmed
        .split_once("://")
        .map_or(trimmed, |(_, after_scheme)| after_scheme);
    let authority = rest.split(['/', '?', '#']).next().unwrap_or_default();
    let host = authority
        .rsplit_once('@')
        .map_or(authority, |(_, host)| host)
        .trim();
    if host.is_empty() {
        ui_text(ids::SETTINGS_VALUE_ADDRESS_UNAVAILABLE).to_owned()
    } else {
        host.to_owned()
    }
}

/// Where keyboard focus sits on the settings page, kept between frames in egui memory.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct SettingsPageState {
    /// Category whose page is showing, or `None` for the category list.
    open: Option<SettingsSection>,
    /// Index into `SettingsSection::ALL` of the focused list entry.
    focus: usize,
    /// Ask egui to move focus onto the focused control on the next frame.
    /// Set after a key move, a click, or a page change; taken once the control is drawn.
    reveal_focus: bool,
    /// The remembered series languages sub-page under Playback (M2-10) is showing.
    series_memory: bool,
    /// The Profiles & Servers sub-page under Server (FM-02) is showing.
    profiles_servers: bool,
    /// The Service Connections sub-page under Server (1.0.13) is showing.
    service_connections: bool,
}

/// One Up or Down step over `len` entries. Movement clamps at both ends and does not wrap,
/// matching the rail and card focus in `ui/mod.rs`. Any other action keeps the focus.
pub(crate) fn next_focus_index(current: usize, len: usize, action: NavAction) -> usize {
    let Some(last) = len.checked_sub(1) else {
        return 0;
    };
    let current = current.min(last);
    match action {
        NavAction::Up => current.saturating_sub(1),
        NavAction::Down => (current + 1).min(last),
        _ => current,
    }
}

/// Applies one action on the category list. Back is left alone here so the app shell
/// can leave the Settings page.
pub(crate) fn list_action(state: SettingsPageState, action: NavAction) -> SettingsPageState {
    match action {
        NavAction::Up | NavAction::Down => SettingsPageState {
            focus: next_focus_index(state.focus, SettingsSection::ALL.len(), action),
            reveal_focus: true,
            ..state
        },
        NavAction::Select => match SettingsSection::ALL.get(state.focus) {
            Some(section) => SettingsPageState {
                open: Some(*section),
                reveal_focus: true,
                ..state
            },
            None => state,
        },
        _ => state,
    }
}

pub(crate) fn request_open_service_connections(ctx: &egui::Context) {
    ctx.data_mut(|data| {
        data.insert_temp(egui::Id::unique("settings_open_service_connections"), true);
    });
}

fn take_service_connections_request(ctx: &egui::Context) -> bool {
    ctx.data_mut(|data| {
        data.remove_temp::<bool>(egui::Id::unique("settings_open_service_connections"))
            .unwrap_or(false)
    })
}

/// Back leaves the innermost view first: a sub-page returns to its category, and a category
/// returns to the list. The same entry stays focused.
pub(crate) fn page_back(state: SettingsPageState) -> SettingsPageState {
    if state.service_connections {
        return SettingsPageState {
            service_connections: false,
            reveal_focus: true,
            ..state
        };
    }
    if state.profiles_servers {
        return SettingsPageState {
            profiles_servers: false,
            reveal_focus: true,
            ..state
        };
    }
    if state.series_memory {
        return SettingsPageState {
            series_memory: false,
            reveal_focus: true,
            ..state
        };
    }
    SettingsPageState {
        open: None,
        reveal_focus: true,
        ..state
    }
}

fn take_key(
    ctx: &egui::Context,
    accepted: &[NavAction],
    allow_key_repeat: bool,
) -> Option<NavAction> {
    (!ctx.egui_wants_keyboard_input())
        .then(|| crate::input::take_action(ctx, accepted, allow_key_repeat))
        .flatten()
}

fn take_action(
    ctx: &egui::Context,
    accepted: &[NavAction],
    gamepad_actions: &mut Vec<NavAction>,
    allow_key_repeat: bool,
) -> Option<NavAction> {
    take_key(ctx, accepted, allow_key_repeat)
        .or_else(|| super::take_gamepad_action(gamepad_actions, accepted))
}

fn move_gamepad_focus(ctx: &egui::Context, actions: &mut Vec<NavAction>) {
    let action = super::take_gamepad_action(actions, &ARROW_KEYS);
    if let Some(direction) = action.and_then(focus_direction) {
        ctx.memory_mut(|memory| memory.move_focus(direction));
    }
}

/// Arrow keys move focus on an open page, as they do on the category list. A combo box
/// popup keeps its own arrow keys.
fn move_keyboard_focus(ctx: &egui::Context, allow_key_repeat: bool) {
    if ctx.any_popup_open() {
        return;
    }
    if let Some(direction) = take_key(ctx, &ARROW_KEYS, allow_key_repeat).and_then(focus_direction)
    {
        ctx.memory_mut(|memory| memory.move_focus(direction));
    }
}

fn activate_gamepad_focus(ctx: &egui::Context, actions: &mut Vec<NavAction>) {
    if super::take_gamepad_action(actions, &[NavAction::Select]).is_some() {
        ctx.input_mut(|input| {
            input.events.push(egui::Event::Key {
                key: egui::Key::Enter,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: egui::Modifiers::default(),
            });
        });
    }
}

pub(super) fn request_open_parental(ctx: &egui::Context) {
    save_state(
        ctx,
        SettingsPageState {
            open: Some(SettingsSection::General),
            ..SettingsPageState::default()
        },
    );
    ctx.data_mut(|data| data.insert_temp(egui::Id::unique(REVEAL_PARENTAL), true));
}

fn load_state(ctx: &egui::Context) -> SettingsPageState {
    ctx.data(|data| data.get_temp::<SettingsPageState>(egui::Id::unique(STATE_ID)))
        .unwrap_or_default()
}

fn save_state(ctx: &egui::Context, state: SettingsPageState) {
    ctx.data_mut(|data| data.insert_temp(egui::Id::unique(STATE_ID), state));
}

pub(crate) fn show(
    ui: &mut Ui,
    app: &mut KattriApp,
    colors: Palette,
    gamepad_actions: &mut Vec<NavAction>,
) {
    let ctx = ui.ctx().clone();
    let mut state = load_state(&ctx);
    let was_open = state.open;
    let was_service_connections = state.service_connections;
    // The top bar asks for the Profiles & Servers sub-page; the request waits in
    // egui memory until Settings is drawn, so one press can navigate and open it.
    if profiles_servers::take_open_request(&ctx) {
        state.open = Some(SettingsSection::Server);
        state.profiles_servers = true;
        state.service_connections = false;
        state.reveal_focus = true;
    }
    if take_service_connections_request(&ctx) {
        state.open = Some(SettingsSection::Server);
        state.profiles_servers = false;
        state.service_connections = true;
        state.reveal_focus = true;
    }
    let allow_key_repeat = app.settings.settings().input.key_repeat;
    // Runs before navigation so that Escape cancels a key capture instead of leaving the page.
    let capturing = settings_input::capture_frame(&ctx, gamepad_actions);
    if state.open.is_some() {
        if !capturing {
            move_keyboard_focus(&ctx, allow_key_repeat);
            move_gamepad_focus(&ctx, gamepad_actions);
            activate_gamepad_focus(&ctx, gamepad_actions);
            if take_action(&ctx, &[NavAction::Back], gamepad_actions, allow_key_repeat).is_some() {
                state = page_back(state);
            }
        }
    } else if let Some(action) = take_action(&ctx, &LIST_KEYS, gamepad_actions, allow_key_repeat) {
        state = list_action(state, action);
    }
    if state.open.is_some() && state.open != was_open {
        // Read the saved values each time a category opens, so an edit made elsewhere shows.
        app.settings.reload();
        settings_input::reset(&ctx);
    }

    let wide = ui.available_width() >= 860.0;
    let entering_list = state.open.is_none();
    if wide && state.open.is_none() {
        // A wide window shows the categories and a page side by side, so there is always a page.
        state.open = Some(SettingsSection::General);
    }
    if wide {
        ui.with_layout(direction::horizontal(Align::Min), |ui| {
            let mut sidebar = state;
            sidebar.reveal_focus = app.tv_mode
                && !sidebar.profiles_servers
                && !sidebar.service_connections
                && !sidebar.series_memory
                && (entering_list || ctx.memory(|m| m.focused().is_none()))
                && !ctx.any_popup_open();
            ui.with_layout(direction::vertical(), |ui| {
                ui.set_width(300.0);
                section_list(ui, &mut sidebar, colors);
            });
            if sidebar.open != state.open
                || sidebar.service_connections != state.service_connections
                || sidebar.profiles_servers != state.profiles_servers
                || sidebar.series_memory != state.series_memory
            {
                state = sidebar;
                app.settings.reload();
                settings_input::reset(&ctx);
            }
            ui.add_space(24.0);
            ui.with_layout(direction::vertical(), |ui| {
                if let Some(section) = state.open {
                    ui.push_id(section.label(), |ui| {
                        section_page(ui, app, &mut state, colors, section, true)
                    });
                }
            });
        });
    } else {
        match state.open {
            None => section_list(ui, &mut state, colors),
            Some(section) => section_page(ui, app, &mut state, colors, section, false),
        }
    }
    if was_service_connections && !state.service_connections {
        clear_service_connection_key_drafts(&ctx);
    }
    save_state(&ctx, state);
}

fn section_list(ui: &mut Ui, state: &mut SettingsPageState, colors: Palette) {
    ui.set_max_width(ui.available_width().min(760.0));
    heading(ui, ui_text(ids::SETTINGS_HEADING_TITLE), colors);
    mode_switch(ui, colors);
    ui.add_space(8.0);
    egui::ScrollArea::vertical()
        .id_salt("settings_categories")
        .auto_shrink([false, true])
        .show(ui, |ui| section_rows(ui, state, colors));
}

fn mode_switch(ui: &mut Ui, colors: Palette) {
    ui.horizontal(|ui| {
        let mut advanced = show_advanced(ui.ctx());
        let normal_btn =
            egui::Button::new(RichText::new("Normal").size(12.5).color(if !advanced {
                colors.background
            } else {
                colors.text
            }))
            .fill(if !advanced {
                colors.accent
            } else {
                colors.surface()
            })
            .stroke(colors.rim())
            .corner_radius(egui::CornerRadius::same(14));
        if ui.add(normal_btn).clicked() {
            advanced = false;
            set_show_advanced(ui.ctx(), false);
        }
        let adv_btn = egui::Button::new(RichText::new("Advanced").size(12.5).color(if advanced {
            colors.background
        } else {
            colors.text
        }))
        .fill(if advanced {
            colors.accent
        } else {
            colors.surface()
        })
        .stroke(colors.rim())
        .corner_radius(egui::CornerRadius::same(14));
        if ui.add(adv_btn).clicked() {
            set_show_advanced(ui.ctx(), true);
        }
    });
}

fn section_rows(ui: &mut Ui, state: &mut SettingsPageState, colors: Palette) {
    ui.label(
        RichText::new(ui_text(ids::SETTINGS_HELP_CHOOSE_CATEGORY))
            .size(14.0)
            .color(colors.muted),
    );
    ui.add_space(18.0);
    let reveal = std::mem::take(&mut state.reveal_focus);
    let focus = state.focus;
    let width = (ui.available_width() - 2.0).clamp(1.0, 560.0);
    let compact = ui.available_height() < 62.0 * SettingsSection::ALL.len() as f32 + 2.0;
    // One grouped list: rows share a rounded card and are split by hairlines.
    egui::Frame::new()
        .fill(colors.surface())
        .stroke(colors.rim())
        .corner_radius(crate::theme::corner_radius(crate::theme::RADIUS_CARD))
        .show(ui, |ui| {
            ui.set_width(width);
            ui.spacing_mut().item_spacing.y = 0.0;
            let count = SettingsSection::ALL.len();
            for (index, section) in SettingsSection::ALL.into_iter().enumerate() {
                let response = section_row(
                    ui,
                    section,
                    width,
                    colors,
                    state.open == Some(section),
                    compact,
                );
                if reveal && index == focus {
                    response.request_focus();
                }
                if response.clicked() {
                    *state = SettingsPageState {
                        open: Some(section),
                        focus: index,
                        reveal_focus: true,
                        series_memory: false,
                        profiles_servers: false,
                        service_connections: false,
                    };
                }
                if index + 1 < count {
                    let y = response.rect.bottom();
                    ui.painter().hline(
                        (response.rect.left() + 18.0)..=response.rect.right(),
                        y,
                        egui::Stroke::new(1.0, colors.divider),
                    );
                }
            }
        });
}

/// A settings list row: the section name, a line describing it, and a chevron. The whole row is
/// one button for the mouse, keyboard, screen readers and the gamepad.
fn section_row(
    ui: &mut Ui,
    section: SettingsSection,
    width: f32,
    colors: Palette,
    selected: bool,
    compact: bool,
) -> egui::Response {
    let height = if compact { 44.0 } else { 62.0 };
    let (rect, response) = ui.allocate_exact_size(egui::vec2(width, height), egui::Sense::click());
    let painter = ui.painter_at(rect);
    let first = section == SettingsSection::ALL[0];
    let last = section == SettingsSection::ALL[SettingsSection::ALL.len() - 1];
    let card_radius = crate::theme::RADIUS_CARD as u8;
    let corners = egui::CornerRadius {
        nw: if first { card_radius } else { 0 },
        ne: if first { card_radius } else { 0 },
        sw: if last { card_radius } else { 0 },
        se: if last { card_radius } else { 0 },
    };
    if response.is_pointer_button_down_on() {
        painter.rect_filled(rect, corners, colors.active);
    } else if response.hovered() {
        painter.rect_filled(rect, corners, colors.hover);
    } else if selected {
        painter.rect_filled(rect, corners, colors.accent.gamma_multiply(0.12));
    }
    if selected {
        painter.vline(
            rect.left() + 6.0,
            rect.center().y - 9.0..=rect.center().y + 9.0,
            egui::Stroke::new(3.0, colors.accent),
        );
    }
    if response.has_focus() {
        painter.rect_stroke(
            rect.shrink(1.5),
            corners,
            egui::Stroke::new(crate::theme::FOCUS_RING_WIDTH, colors.focus),
            egui::StrokeKind::Inside,
        );
    }
    let left = rect.left() + 18.0;
    painter.text(
        egui::pos2(left, rect.top() + 13.0),
        egui::Align2::LEFT_TOP,
        section.label(),
        egui::FontId::proportional(16.0),
        colors.text,
    );
    if !compact {
        let description = super::row::layout_text(
            &painter,
            section.description(),
            egui::FontId::proportional(12.5),
            colors.muted,
            (width - 55.0).max(1.0),
            2,
        );
        painter.galley(
            egui::pos2(left, rect.top() + 31.0),
            description,
            colors.muted,
        );
    }
    let chevron = egui::pos2(rect.right() - 22.0, rect.center().y);
    let stroke = egui::Stroke::new(1.8, colors.muted);
    painter.line_segment(
        [
            chevron + egui::vec2(-3.0, -6.0),
            chevron + egui::vec2(3.0, 0.0),
        ],
        stroke,
    );
    painter.line_segment(
        [
            chevron + egui::vec2(3.0, 0.0),
            chevron + egui::vec2(-3.0, 6.0),
        ],
        stroke,
    );
    let label = section.label();
    response
        .widget_info(move || egui::WidgetInfo::selected(egui::Role::Button, true, selected, label));
    response
}

fn section_page(
    ui: &mut Ui,
    app: &mut KattriApp,
    state: &mut SettingsPageState,
    colors: Palette,
    section: SettingsSection,
    side_by_side: bool,
) {
    ui.set_max_width(ui.available_width().min(760.0));
    let reveal = std::mem::take(&mut state.reveal_focus);
    if side_by_side {
        // The category list stays visible beside the page, so a Back button would be redundant;
        // a sub-page still needs its own way back to the category.
        let sub_page_back = if section == SettingsSection::Server
            && (state.profiles_servers || state.service_connections)
        {
            Some("Back to Server settings")
        } else if section == SettingsSection::Playback && state.series_memory {
            Some(ui_text(ids::SETTINGS_BUTTON_BACK_TO_PLAYBACK))
        } else {
            None
        };
        if let Some(label) = sub_page_back {
            let back = ui.button(label);
            if reveal {
                back.request_focus();
            }
            if back.clicked() {
                if state.service_connections {
                    clear_service_connection_key_drafts(ui.ctx());
                    state.service_connections = false;
                } else if state.profiles_servers {
                    state.profiles_servers = false;
                } else {
                    state.series_memory = false;
                }
            }
        }
    } else {
        let back_label = if section == SettingsSection::Server
            && (state.profiles_servers || state.service_connections)
        {
            "Back to Server settings"
        } else if state.series_memory {
            ui_text(ids::SETTINGS_BUTTON_BACK_TO_PLAYBACK)
        } else {
            ui_text(ids::SETTINGS_BUTTON_BACK_TO_SETTINGS)
        };
        ui.horizontal_wrapped(|ui| {
            let back = ui.button(back_label);
            if reveal {
                back.request_focus();
            }
            if back.clicked() {
                *state = page_back(*state);
            }
            mode_switch(ui, colors);
        });
        ui.add_space(14.0);
    }
    let page_id = (
        "settings_page",
        section.label(),
        state.service_connections,
        state.profiles_servers,
        state.series_memory,
        show_advanced(ui.ctx()),
    );
    let mut scroll = egui::ScrollArea::vertical()
        .id_salt(page_id)
        .auto_shrink([false, false]);
    if reveal {
        scroll = scroll.vertical_scroll_offset(0.0);
    }
    scroll.show(ui, |ui| {
        section_content(ui, app, state, colors, section);
        if app.tv_mode
            && let Some(id) = ui.memory(|m| m.focused())
            && let Some(control) = ui.ctx().read_response(id)
            && control.gained_focus()
            && control.layer_id == ui.layer_id()
            && ui.max_rect().x_range().contains(control.rect.center().x)
        {
            ui.scroll_to_rect(control.rect.expand(8.0), None);
        }
        ui.add_space(16.0);
    });
}

fn section_content(
    ui: &mut Ui,
    app: &mut KattriApp,
    state: &mut SettingsPageState,
    colors: Palette,
    section: SettingsSection,
) {
    if section == SettingsSection::Server && state.service_connections {
        heading(ui, "Service Connections", colors);
        ui.add_space(8.0);
        service_connections_page(ui, app, colors);
        return;
    }
    if section == SettingsSection::Server && state.profiles_servers {
        heading(ui, "Profiles & Servers", colors);
        ui.add_space(8.0);
        profiles_servers::page(ui, app, colors);
        return;
    }
    if state.series_memory {
        heading(ui, ui_text(ids::SETTINGS_MEMORY_HEADING), colors);
        ui.add_space(8.0);
        series_memory::series_memory_page(ui, app, colors);
        return;
    }
    heading(ui, section.label(), colors);
    ui.add_space(8.0);
    match section {
        SettingsSection::General => general_page(ui, app, colors),
        SettingsSection::Server => server_page(ui, app, colors),
        SettingsSection::Playback => {
            settings_media::playback_page(ui, app, colors);
            ui.add_space(18.0);
            if ui.button(ui_text(ids::SETTINGS_MEMORY_HEADING)).clicked() {
                state.series_memory = true;
                state.reveal_focus = true;
            }
        }
        SettingsSection::Audio => settings_media::audio_page(ui, app, colors),
        SettingsSection::Subtitles => {
            settings_media::subtitles_page(ui, app, colors);
            subtitle_style_page(ui, app, colors);
        }
        SettingsSection::Video => {
            settings_media::video_page(ui, app, colors);
            video_preferences_page(ui, app, colors);
        }
        SettingsSection::Input => settings_input::input_page(ui, app, colors),
        SettingsSection::About => about_page(ui, app, colors),
    }
}

/// Saves the page's changes and shows a notice when the save failed.
pub(super) fn finish_page(ui: &mut Ui, app: &mut KattriApp, colors: Palette, before: &Settings) {
    app.commit_settings(before);
    if let Some(notice) = app.settings.notice() {
        ui.add_space(12.0);
        ui.label(RichText::new(notice).size(12.0).color(colors.text));
        if app.settings.can_retry_save() && ui.button("Retry save").clicked() {
            app.settings.retry_save();
        }
    }
}

/// A filled, rounded card that groups a page's controls, like the settings list.
pub(super) fn settings_card(ui: &mut Ui, add_contents: impl FnOnce(&mut Ui)) {
    egui::Frame::new()
        .fill(crate::theme::palette().surface())
        .stroke(crate::theme::palette().rim())
        .corner_radius(crate::theme::corner_radius(crate::theme::RADIUS_CARD))
        .inner_margin(egui::Margin::symmetric(20, 16))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            add_contents(ui);
        });
}

pub(super) fn subsection_heading(ui: &mut Ui, text: &str, colors: Palette) {
    ui.label(RichText::new(text).size(16.0).strong().color(colors.text));
    ui.add_space(6.0);
}

/// One labelled choice from a fixed list. The list order is the display order.
pub(super) fn choice<T: PartialEq + Clone>(
    ui: &mut Ui,
    label: &str,
    id_salt: &'static str,
    value: &mut T,
    options: &[(T, &str)],
) {
    let current = options
        .iter()
        .find(|(option, _)| option == &*value)
        .map_or(ui_text(ids::SETTINGS_VALUE_UNKNOWN), |(_, text)| *text);
    ui.horizontal(|ui| {
        let caption = ui.label(label);
        egui::ComboBox::from_id_salt(id_salt)
            .selected_text(current)
            .show_ui(ui, |ui| {
                for (option, text) in options {
                    ui.selectable_value(value, option.clone(), *text);
                }
            })
            .response
            .labelled_by(caption.id);
    });
}

/// The language choices the picker offers, from the shipped catalogs. A testing locale is
/// labelled as such instead of pretending to be a translation.
pub(super) fn language_options() -> Vec<(kattri_settings::InterfaceLocale, &'static str)> {
    crate::ui::localization::LOCALES
        .iter()
        .filter_map(|choice| {
            let locale = kattri_settings::InterfaceLocale::parse(choice.tag).ok()?;
            let label = if choice.testing {
                ui_text(ids::SETTINGS_GENERAL_LANGUAGE_TESTING)
            } else {
                choice.name
            };
            Some((locale, label))
        })
        .collect()
}

/// A small painter-drawn triangle button for reordering a fixed list. Shapes instead of glyphs,
/// so no font fallback can turn the arrow into a box.
fn reorder_button(ui: &mut Ui, up: bool, enabled: bool, accessible_name: &str) -> bool {
    let sense = if enabled {
        egui::Sense::click()
    } else {
        egui::Sense::hover()
    };
    let (rect, response) = ui.allocate_exact_size(egui::vec2(26.0, 26.0), sense);
    let visuals = ui.style().interact(&response);
    let radius = crate::theme::corner_radius(crate::theme::RADIUS_CONTROL);
    ui.painter().rect_filled(rect, radius, visuals.weak_bg_fill);
    if response.has_focus() {
        ui.painter().rect_stroke(
            rect,
            radius,
            egui::Stroke::new(1.5, ui.visuals().selection.stroke.color),
            egui::StrokeKind::Inside,
        );
    }
    let color = if enabled {
        visuals.text_color()
    } else {
        ui.visuals().weak_text_color()
    };
    let centre = rect.center();
    let tip = if up { centre.y - 4.0 } else { centre.y + 4.0 };
    let base = if up { centre.y + 3.0 } else { centre.y - 3.0 };
    ui.painter().add(egui::Shape::convex_polygon(
        vec![
            egui::pos2(centre.x - 5.0, base),
            egui::pos2(centre.x + 5.0, base),
            egui::pos2(centre.x, tip),
        ],
        color,
        egui::Stroke::NONE,
    ));
    response.widget_info(|| {
        egui::WidgetInfo::labeled(egui::Role::Button, enabled, accessible_name.to_owned())
    });
    let response = response.on_hover_text(accessible_name.to_owned());
    enabled && response.clicked()
}

/// A height percentage slider with its reset button, a small live preview card and the help
/// text. Returns the validated value; the caller stores it in the settings.
fn height_slider(
    ui: &mut Ui,
    colors: Palette,
    label: &str,
    help: &str,
    current: LayoutHeightPercent,
    preview_max_height: f32,
) -> LayoutHeightPercent {
    let mut percent = current.get();
    ui.horizontal(|ui| {
        ui.add(
            egui::Slider::new(&mut percent, LAYOUT_HEIGHT_PCT_MIN..=LAYOUT_HEIGHT_PCT_MAX)
                .step_by(5.0)
                .suffix("%")
                .text(label),
        );
        if ui
            .add_enabled(
                percent != LAYOUT_HEIGHT_PCT_DEFAULT,
                egui::Button::new(ui_text(ids::SETTINGS_GENERAL_LAYOUT_RESET)),
            )
            .clicked()
        {
            percent = LAYOUT_HEIGHT_PCT_DEFAULT;
        }
    });
    let percent = LayoutHeightPercent::new(percent);
    // Live wireframe preview showing hero/backdrop proportion vs content rows below.
    let width = ui.available_width().min(320.0);
    let (rect, _) = ui.allocate_exact_size(
        egui::vec2(width, preview_max_height + 26.0),
        egui::Sense::hover(),
    );
    let painter = ui.painter();
    let frame_rounding = egui::CornerRadius::same(8);
    painter.rect_filled(rect, frame_rounding, colors.inset());
    painter.rect_stroke(rect, frame_rounding, colors.rim(), egui::StrokeKind::Inside);

    let pad = 6.0;
    let inner_w = (width - pad * 2.0).max(20.0);
    let hero_h = percent
        .scale(preview_max_height, 14.0)
        .min((rect.height() - pad * 2.0 - 18.0).max(14.0));
    let hero_rect =
        egui::Rect::from_min_size(rect.min + egui::vec2(pad, pad), egui::vec2(inner_w, hero_h));
    painter.rect_filled(
        hero_rect,
        egui::CornerRadius::same(5),
        colors.accent.gamma_multiply(0.28),
    );
    // Subtle lower scrim band so the hero reads like an artwork frame, not a flat swatch.
    let scrim_h = (hero_h * 0.45).min(hero_h);
    let scrim_rect = egui::Rect::from_min_max(
        egui::pos2(hero_rect.left(), hero_rect.bottom() - scrim_h),
        hero_rect.max,
    );
    painter.rect_filled(
        scrim_rect,
        egui::CornerRadius {
            nw: 0,
            ne: 0,
            sw: 5,
            se: 5,
        },
        egui::Color32::from_black_alpha(64),
    );
    // Mini title line + primary action pill inside the hero region.
    if hero_h >= 24.0 {
        let bar_y = hero_rect.bottom() - 15.0;
        painter.rect_filled(
            egui::Rect::from_min_size(
                egui::pos2(hero_rect.left() + 8.0, bar_y),
                egui::vec2((inner_w * 0.42).min(96.0), 5.0),
            ),
            egui::CornerRadius::same(2),
            egui::Color32::from_white_alpha(190),
        );
        painter.rect_filled(
            egui::Rect::from_min_size(
                egui::pos2(hero_rect.left() + 8.0, bar_y + 7.5),
                egui::vec2(34.0, 4.0),
            ),
            egui::CornerRadius::same(2),
            colors.accent.gamma_multiply(0.85),
        );
    }
    // Mini poster row beneath the hero so resizing visibly trades hero for rows.
    let row_top = hero_rect.bottom() + 6.0;
    let row_h = (rect.bottom() - pad - row_top).max(0.0);
    if row_h >= 8.0 {
        let card_gap = 5.0;
        let card_count = 5usize;
        let card_w = (inner_w - card_gap * (card_count as f32 - 1.0)) / card_count as f32;
        for i in 0..card_count {
            let x = hero_rect.left() + i as f32 * (card_w + card_gap);
            let card_rect = egui::Rect::from_min_size(
                egui::pos2(x, row_top),
                egui::vec2(card_w, row_h.min(34.0)),
            );
            painter.rect_filled(
                card_rect,
                egui::CornerRadius::same(3),
                colors.panel.gamma_multiply(0.9),
            );
            painter.rect_stroke(
                card_rect,
                egui::CornerRadius::same(3),
                egui::Stroke::new(1.0, egui::Color32::from_white_alpha(20)),
                egui::StrokeKind::Inside,
            );
        }
    }
    muted(ui, colors, help, 12.0);
    ui.add_space(8.0);
    percent
}

fn general_page(ui: &mut Ui, app: &mut KattriApp, colors: Palette) {
    let before = app.settings.settings().clone();
    settings_card(ui, |ui| {
        subsection_heading(ui, ui_text(ids::SETTINGS_HEADING_DISPLAY), colors);
        let general = &mut app.settings.settings_mut().general;
        ui.checkbox(
            &mut general.reduce_motion,
            ui_text(ids::SETTINGS_GENERAL_REDUCE_MOTION),
        );
        ui.add(
            egui::Slider::new(
                &mut general.screensaver_idle_seconds,
                0..=crate::ui::screensaver::MAX_IDLE_SECONDS,
            )
            .step_by(5.0)
            .suffix(format!(
                " {}",
                ui_text(ids::SETTINGS_GENERAL_SCREENSAVER_UNIT)
            ))
            .text(ui_text(ids::SETTINGS_GENERAL_SCREENSAVER)),
        );
        muted(
            ui,
            colors,
            ui_text(ids::SETTINGS_GENERAL_SCREENSAVER_HELP),
            12.0,
        );
        choice(
            ui,
            "Display brand",
            "general_brand_display",
            &mut general.brand_display,
            &[
                (BrandDisplay::Jetfin, "Jetfin"),
                (BrandDisplay::Jellyfin, "Jellyfin"),
            ],
        );
        let mut displayed_preset = general.theme_preset;
        let previous_preset = displayed_preset;
        choice(
            ui,
            ui_text(ids::SETTINGS_GENERAL_THEME),
            "general_theme_preset",
            &mut displayed_preset,
            &[
                (
                    ThemePreset::JellyfinDark,
                    ui_text(ids::SETTINGS_GENERAL_THEME_JELLYFIN_DARK),
                ),
                (
                    ThemePreset::WarmDark,
                    ui_text(ids::SETTINGS_GENERAL_THEME_WARM_DARK),
                ),
                (ThemePreset::Light, "Light"),
                (ThemePreset::System, "System"),
            ],
        );
        if displayed_preset != previous_preset {
            general.theme_preset = displayed_preset;
        }
        crate::theme::set_current_preset(general.theme_preset);
        // After the line above this is the host-resolved preset, so the custom
        // color previews match what System is drawing.
        let default_preset = crate::theme::active_preset();
        if show_advanced(ui.ctx()) {
            custom_theme_controls(
                ui,
                general,
                crate::theme::palette_for(default_preset),
                colors,
            );
        }
        let mut contrast = general.contrast_level().percent();
        ui.horizontal(|ui| {
            ui.add(
                egui::Slider::new(
                    &mut contrast,
                    ContrastLevel::MIN_PERCENT..=ContrastLevel::MAX_PERCENT,
                )
                .step_by(5.0)
                .suffix("%")
                .text(ui_text(ids::SETTINGS_GENERAL_CONTRAST)),
            );
            if ui
                .add_enabled(
                    contrast != ContrastLevel::DEFAULT_PERCENT,
                    egui::Button::new(ui_text(ids::SETTINGS_GENERAL_LAYOUT_RESET)),
                )
                .clicked()
            {
                contrast = ContrastLevel::DEFAULT_PERCENT;
            }
        });
        general.set_contrast_level(ContrastLevel::from_percent(contrast));
        ui.horizontal(|ui| {
            for (preset, label) in [
                (
                    ContrastPreset::Standard,
                    ids::SETTINGS_GENERAL_CONTRAST_STANDARD,
                ),
                (ContrastPreset::High, ids::SETTINGS_GENERAL_CONTRAST_HIGH),
            ] {
                let selected = general.contrast_level() == preset.level();
                if ui.selectable_label(selected, ui_text(label)).clicked() {
                    general.set_contrast_level(preset.level());
                }
            }
        });
        muted(
            ui,
            colors,
            ui_text(ids::SETTINGS_GENERAL_CONTRAST_HELP),
            12.0,
        );
        ui.add_space(8.0);
        let mut locale = general.interface_locale().clone();
        choice(
            ui,
            ui_text(ids::SETTINGS_GENERAL_LANGUAGE),
            "general_interface_locale",
            &mut locale,
            &language_options(),
        );
        if locale != *general.interface_locale() {
            general.set_interface_locale(locale.clone());
            super::install_locale(locale.as_str());
        }
        muted(
            ui,
            colors,
            ui_text(ids::SETTINGS_GENERAL_LANGUAGE_HELP),
            12.0,
        );
        ui.add_space(8.0);
        choice(
            ui,
            ui_text(ids::SETTINGS_GENERAL_LIBRARY_LAYOUT),
            "general_library_layout",
            &mut general.library_layout,
            &[
                (
                    kattri_settings::LibraryLayout::Grid,
                    ui_text(ids::SETTINGS_GENERAL_LIBRARY_LAYOUT_GRID),
                ),
                (
                    kattri_settings::LibraryLayout::List,
                    ui_text(ids::SETTINGS_GENERAL_LIBRARY_LAYOUT_LIST),
                ),
            ],
        );
        choice(
            ui,
            ui_text(ids::SETTINGS_GENERAL_ARTWORK_SIZE),
            "general_library_artwork_size",
            &mut general.library_artwork_size,
            &[
                (
                    kattri_settings::LibraryArtworkSize::Small,
                    ui_text(ids::SETTINGS_GENERAL_ARTWORK_SIZE_SMALL),
                ),
                (
                    kattri_settings::LibraryArtworkSize::Medium,
                    ui_text(ids::SETTINGS_GENERAL_ARTWORK_SIZE_MEDIUM),
                ),
                (
                    kattri_settings::LibraryArtworkSize::Large,
                    ui_text(ids::SETTINGS_GENERAL_ARTWORK_SIZE_LARGE),
                ),
            ],
        );
        choice(
            ui,
            ui_text(ids::SETTINGS_GENERAL_BACKDROP),
            "general_backdrop",
            &mut general.backdrop,
            &[
                (
                    kattri_settings::BackdropPreference::Server,
                    ui_text(ids::SETTINGS_GENERAL_BACKDROP_SERVER),
                ),
                (
                    kattri_settings::BackdropPreference::Custom,
                    ui_text(ids::SETTINGS_GENERAL_BACKDROP_CUSTOM),
                ),
                (
                    kattri_settings::BackdropPreference::Off,
                    ui_text(ids::SETTINGS_GENERAL_BACKDROP_OFF),
                ),
            ],
        );
        if general.backdrop == kattri_settings::BackdropPreference::Custom {
            let mut path = general
                .custom_backdrop_path
                .as_ref()
                .map(|value| value.to_string_lossy().into_owned())
                .unwrap_or_default();
            ui.label(ui_text(ids::SETTINGS_GENERAL_BACKDROP_PATH));
            if ui
                .text_edit_singleline(&mut path)
                .on_hover_text(ui_text(ids::SETTINGS_GENERAL_BACKDROP_PATH))
                .changed()
            {
                general.custom_backdrop_path =
                    (!path.trim().is_empty()).then(|| std::path::PathBuf::from(path.trim()));
            }
            if ui
                .button(ui_text(ids::SETTINGS_GENERAL_BACKDROP_CLEAR))
                .clicked()
            {
                general.custom_backdrop_path = None;
            }
            muted(
                ui,
                colors,
                ui_text(ids::SETTINGS_GENERAL_BACKDROP_PATH_HELP),
                12.0,
            );
        }
        let backdrop_height = height_slider(
            ui,
            colors,
            ui_text(ids::SETTINGS_GENERAL_DETAILS_BACKDROP_HEIGHT),
            ui_text(ids::SETTINGS_GENERAL_DETAILS_BACKDROP_HEIGHT_HELP),
            general.details_backdrop_height_percent(),
            52.0,
        );
        general.set_details_backdrop_height_percent(backdrop_height);
        ui.checkbox(
            &mut general.home_hero_auto_rotate,
            ui_text(ids::SETTINGS_GENERAL_HOME_HERO_AUTO_ROTATE),
        );
        ui.add(
            egui::Slider::new(
                &mut general.home_hero_rotation_seconds,
                kattri_settings::schema::HOME_HERO_ROTATION_SECONDS_MIN
                    ..=kattri_settings::schema::HOME_HERO_ROTATION_SECONDS_MAX,
            )
            .suffix(" s")
            .text(ui_text(ids::SETTINGS_GENERAL_HOME_HERO_ROTATION_SECONDS)),
        );
        muted(
            ui,
            colors,
            ui_text(ids::SETTINGS_GENERAL_HOME_HERO_ROTATION_HELP),
            12.0,
        );
        let hero_height = height_slider(
            ui,
            colors,
            ui_text(ids::SETTINGS_GENERAL_HOME_HERO_HEIGHT),
            ui_text(ids::SETTINGS_GENERAL_HOME_HERO_HEIGHT_HELP),
            general.home_hero_height_percent(),
            64.0,
        );
        general.set_home_hero_height_percent(hero_height);
        let mut scale = general
            .home_card_scale
            .unwrap_or(kattri_settings::InterfaceScale::DEFAULT)
            .percent();
        ui.horizontal_wrapped(|ui| {
            ui.label(ui_text(ids::SETTINGS_GENERAL_HOME_CARD_SIZE));
            if ui
                .add(egui::Slider::new(&mut scale, 80..=160).suffix("%"))
                .changed()
            {
                general.home_card_scale =
                    (scale != 100).then(|| kattri_settings::InterfaceScale::from_percent(scale));
            }
            if ui
                .button(ui_text(ids::SETTINGS_GENERAL_HOME_CARD_SIZE_RESET))
                .clicked()
            {
                general.home_card_scale = None;
            }
        });
        app.reduce_motion = kattri_platform::appearance::reduce_motion(general.reduce_motion);
        muted(ui, colors, ui_text(ids::SETTINGS_GENERAL_MOTION_HELP), 12.0);
        ui.add_space(8.0);
        ui.label(ui_text(ids::SETTINGS_GENERAL_INTERFACE_SIZE));
        let mut percent = general.effective_interface_scale().percent();
        if ui
            .add(
                egui::Slider::new(
                    &mut percent,
                    InterfaceScale::MIN_PERCENT..=InterfaceScale::MAX_PERCENT,
                )
                .suffix("%")
                .step_by(5.0),
            )
            .changed()
        {
            general.set_interface_scale(InterfaceScale::from_percent(percent));
        }
        ui.horizontal(|ui| {
            for (size, label) in [
                (
                    InterfaceSize::Standard,
                    ids::SETTINGS_GENERAL_INTERFACE_SIZE_STANDARD,
                ),
                (
                    InterfaceSize::Large,
                    ids::SETTINGS_GENERAL_INTERFACE_SIZE_LARGE,
                ),
                (
                    InterfaceSize::TenFoot,
                    ids::SETTINGS_GENERAL_INTERFACE_SIZE_TEN_FOOT,
                ),
            ] {
                let selected = general.interface_size == size && general.interface_scale.is_none();
                if ui.selectable_label(selected, ui_text(label)).clicked() {
                    general.set_interface_size(size);
                }
            }
        });
        app.interface_scale = general.effective_interface_scale();
        muted(
            ui,
            colors,
            ui_text(ids::SETTINGS_GENERAL_INTERFACE_SIZE_HELP),
            12.0,
        );
        ui.add_space(8.0);
        ui.label(ui_text(ids::SETTINGS_GENERAL_HOME_SECTIONS));
        for (value, label) in [
            (
                &mut general.home_continue_watching,
                ids::HOME_ROW_CONTINUE_WATCHING,
            ),
            (&mut general.home_next_up, ids::HOME_ROW_NEXT_UP),
            (&mut general.home_latest, ids::HOME_ROW_LATEST),
            (&mut general.home_my_media, ids::HOME_HEADING_MY_MEDIA),
            (&mut general.home_collections, ids::HOME_HEADING_COLLECTIONS),
        ] {
            ui.checkbox(value, ui_text(label));
        }
        ui.checkbox(
            &mut general.home_combine_continue_next_up,
            "Combine Continue Watching and Next Up into one row",
        );
        muted(
            ui,
            colors,
            "When combined, the row uses the earliest enabled source position in the saved order.",
            12.0,
        );
        ui.add_space(6.0);
        ui.checkbox(
            &mut general.hide_unwatched_episode_spoilers,
            ui_text(ids::SETTINGS_GENERAL_HIDE_EPISODE_SPOILERS),
        );
        muted(
            ui,
            colors,
            ui_text(ids::SETTINGS_GENERAL_HIDE_EPISODE_SPOILERS_HELP),
            12.0,
        );
        ui.checkbox(
            &mut general.personal_discovery_insights,
            ui_text(ids::SETTINGS_GENERAL_PERSONAL_INSIGHTS),
        );
        muted(
            ui,
            colors,
            ui_text(ids::SETTINGS_GENERAL_PERSONAL_INSIGHTS_HELP),
            12.0,
        );
        let order = normalized_home_section_order(&general.home_section_order);
        for (index, section) in order.iter().enumerate() {
            let label = home_section_label(section);
            let mut moved = false;
            ui.horizontal(|ui| {
                ui.label(label.as_str());
                ui.add_space(4.0);
                if reorder_button(
                    ui,
                    true,
                    index > 0,
                    &ui_text_args(
                        ids::SETTINGS_GENERAL_HOME_MOVE_EARLIER,
                        &[("section", label.as_str())],
                    ),
                ) {
                    move_home_section(&mut general.home_section_order, section, -1);
                    moved = true;
                }
                if reorder_button(
                    ui,
                    false,
                    index + 1 < order.len(),
                    &ui_text_args(
                        ids::SETTINGS_GENERAL_HOME_MOVE_LATER,
                        &[("section", label.as_str())],
                    ),
                ) {
                    move_home_section(&mut general.home_section_order, section, 1);
                    moved = true;
                }
            });
            if moved {
                break;
            }
        }
    });
    if app.settings.running_name().is_some() {
        let hidden_series = app.settings.settings().home_hidden_series.clone();
        let hidden_items = app.settings.settings().home_hidden_items.clone();
        let mut unhide_series = Vec::new();
        let mut unhide_items = Vec::new();
        settings_card(ui, |ui| {
            subsection_heading(ui, "Hidden Home items", colors);
            if hidden_series.is_empty() && hidden_items.is_empty() {
                muted(ui, colors, "Nothing is hidden for this profile.", 12.0);
            }
            for record in &hidden_series {
                ui.horizontal(|ui| {
                    muted(
                        ui,
                        colors,
                        &format!(
                            "Profile {} · server {} · series {}",
                            record.profile, record.server_id, record.series_id
                        ),
                        12.0,
                    );
                    if ui.button("Unhide").clicked() {
                        unhide_series.push((
                            record.profile.clone(),
                            record.server_id.clone(),
                            record.series_id.clone(),
                        ));
                    }
                });
            }
            for record in &hidden_items {
                ui.horizontal(|ui| {
                    muted(
                        ui,
                        colors,
                        &format!(
                            "Profile {} · server {} · item {}",
                            record.profile, record.server_id, record.item_id
                        ),
                        12.0,
                    );
                    if ui.button("Unhide").clicked() {
                        unhide_items.push((
                            record.profile.clone(),
                            record.server_id.clone(),
                            record.item_id.clone(),
                        ));
                    }
                });
            }
        });
        if !unhide_series.is_empty() {
            app.settings
                .settings_mut()
                .home_hidden_series
                .retain(|record| {
                    !unhide_series.iter().any(|(profile, server_id, series_id)| {
                        record.profile == profile.as_str()
                            && record.server_id == server_id.as_str()
                            && record.series_id == series_id.as_str()
                    })
                });
        }
        if !unhide_items.is_empty() {
            app.settings
                .settings_mut()
                .home_hidden_items
                .retain(|record| {
                    !unhide_items.iter().any(|(profile, server_id, item_id)| {
                        record.profile == profile.as_str()
                            && record.server_id == server_id.as_str()
                            && record.item_id == item_id.as_str()
                    })
                });
        }
    }
    ui.add_space(12.0);
    settings_card(ui, |ui| {
        subsection_heading(ui, "Window", colors);
        let window = &mut app.settings.settings_mut().window;
        ui.checkbox(&mut window.fullscreen, "Start in fullscreen");
        ui.checkbox(
            &mut window.always_on_top,
            "Keep window on top (when supported)",
        );
        ui.add_enabled(
            cfg!(windows),
            egui::Checkbox::new(
                &mut window.minimize_on_defocus,
                "Minimize when the window loses focus",
            ),
        );
        if !cfg!(windows) {
            muted(
                ui,
                colors,
                "Minimize on defocus is available on Windows. Window stacking is a hint and may be ignored by the desktop compositor.",
                12.0,
            );
        }
        muted(
            ui,
            colors,
            "Window placement is saved automatically when supported.",
            12.0,
        );
    });
    ui.add_space(12.0);
    if show_advanced(ui.ctx()) {
        diagnostics_section(ui, app, colors);
        ui.add_space(12.0);
    }
    let parental = ui.scope(|ui| super::settings_parental::show(ui, app, colors));
    if ui
        .ctx()
        .data_mut(|data| data.remove_temp::<bool>(egui::Id::unique(REVEAL_PARENTAL)))
        .unwrap_or(false)
    {
        parental.response.scroll_to_me(Some(egui::Align::Min));
    }
    finish_page(ui, app, colors, &before);
}

fn custom_theme_controls(
    ui: &mut Ui,
    general: &mut GeneralSettings,
    defaults: Palette,
    colors: Palette,
) {
    subsection_heading(ui, "Custom theme colors", colors);
    ui.horizontal(|ui| {
        let enabled = general.custom_theme_enabled;
        let enable = ui.checkbox(&mut general.custom_theme_enabled, "Use custom theme colors");
        enable.widget_info(|| {
            egui::WidgetInfo::labeled(egui::Role::CheckBox, enabled, "Use custom theme colors")
        });
        let reset = ui.button("Reset to preset colors");
        reset.widget_info(|| {
            egui::WidgetInfo::labeled(egui::Role::Button, true, "Reset to preset colors")
        });
        if reset.clicked() {
            general.custom_theme_enabled = false;
            general.custom_accent = None;
            general.custom_background = None;
            general.custom_surface = None;
        }
    });
    if !general.custom_theme_enabled {
        return;
    }
    ui.horizontal_wrapped(|ui| {
        ui.label("Color presets");
        for (label, accent, bg, surface) in [
            (
                "Jetfin Red",
                [0xE1, 0x1D, 0x2E],
                [0x12, 0x0C, 0x0F],
                [0x1C, 0x14, 0x18],
            ),
            (
                "Ocean",
                [0x38, 0xBD, 0xF8],
                [0x0B, 0x13, 0x20],
                [0x13, 0x1E, 0x30],
            ),
            (
                "Emerald",
                [0x34, 0xD3, 0x99],
                [0x0B, 0x17, 0x13],
                [0x12, 0x24, 0x1D],
            ),
            (
                "Night sky",
                [0x9E, 0xC6, 0xFA],
                [0x0B, 0x10, 0x1C],
                [0x17, 0x21, 0x34],
            ),
            (
                "Copper",
                [0xEF, 0xB5, 0x86],
                [0x1F, 0x16, 0x15],
                [0x33, 0x24, 0x22],
            ),
            (
                "Violet",
                [0xA7, 0x8B, 0xFA],
                [0x11, 0x0E, 0x1C],
                [0x1B, 0x16, 0x2B],
            ),
        ] {
            if ui.button(label).clicked() {
                general.custom_accent = Some(accent);
                general.custom_background = Some(bg);
                general.custom_surface = Some(surface);
            }
        }
    });
    custom_color_control(
        ui,
        "Accent color",
        &mut general.custom_accent,
        defaults.accent,
    );
    custom_color_control(
        ui,
        "Background color",
        &mut general.custom_background,
        defaults.background,
    );
    custom_color_control(
        ui,
        "Surface color",
        &mut general.custom_surface,
        defaults.panel,
    );
}

fn custom_color_control(
    ui: &mut Ui,
    label: &'static str,
    value: &mut Option<[u8; 3]>,
    default: egui::Color32,
) {
    ui.horizontal(|ui| {
        ui.label(label);
        let mut rgb = value.unwrap_or([default.r(), default.g(), default.b()]);
        let response = ui.color_edit_button_srgb(&mut rgb);
        response
            .widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, label.to_owned()));
        if response.changed() {
            *value = Some(rgb);
        }
    });
}

fn home_section_label(section: &str) -> String {
    match section {
        kattri_settings::HOME_SECTION_CONTINUE_WATCHING => {
            ui_text(ids::HOME_ROW_CONTINUE_WATCHING).to_owned()
        }
        kattri_settings::HOME_SECTION_NEXT_UP => ui_text(ids::HOME_ROW_NEXT_UP).to_owned(),
        kattri_settings::HOME_SECTION_LATEST => ui_text(ids::HOME_ROW_LATEST).to_owned(),
        kattri_settings::HOME_SECTION_MY_MEDIA => ui_text(ids::HOME_HEADING_MY_MEDIA).to_owned(),
        kattri_settings::HOME_SECTION_COLLECTIONS => {
            ui_text(ids::HOME_HEADING_COLLECTIONS).to_owned()
        }
        _ => ui_text(ids::SETTINGS_GENERAL_HOME_SECTIONS).to_owned(),
    }
}

fn canonical_home_section(section: &str) -> Option<&'static str> {
    match section {
        kattri_settings::HOME_SECTION_CONTINUE_WATCHING => {
            Some(kattri_settings::HOME_SECTION_CONTINUE_WATCHING)
        }
        kattri_settings::HOME_SECTION_NEXT_UP => Some(kattri_settings::HOME_SECTION_NEXT_UP),
        kattri_settings::HOME_SECTION_LATEST => Some(kattri_settings::HOME_SECTION_LATEST),
        kattri_settings::HOME_SECTION_MY_MEDIA => Some(kattri_settings::HOME_SECTION_MY_MEDIA),
        kattri_settings::HOME_SECTION_COLLECTIONS => {
            Some(kattri_settings::HOME_SECTION_COLLECTIONS)
        }
        _ => None,
    }
}

fn normalized_home_section_order(order: &[String]) -> Vec<String> {
    let mut normalized = Vec::with_capacity(kattri_settings::DEFAULT_HOME_SECTION_ORDER.len());
    for section in order {
        if let Some(canonical) = canonical_home_section(section)
            && !normalized.iter().any(|existing| existing == canonical)
        {
            normalized.push(canonical.to_owned());
        }
    }
    for section in kattri_settings::DEFAULT_HOME_SECTION_ORDER {
        if !normalized.iter().any(|existing| existing == section) {
            normalized.push(section.to_owned());
        }
    }
    normalized
}

fn move_home_section(order: &mut Vec<String>, section: &str, direction: isize) {
    let mut normalized = Vec::with_capacity(kattri_settings::DEFAULT_HOME_SECTION_ORDER.len());
    for existing in order
        .iter()
        .filter_map(|value| canonical_home_section(value))
    {
        if !normalized.iter().any(|known| known == existing) {
            normalized.push(existing.to_owned());
        }
    }
    for default in kattri_settings::DEFAULT_HOME_SECTION_ORDER {
        if !normalized.iter().any(|known| known == default) {
            normalized.push(default.to_owned());
        }
    }
    let Some(current_index) = normalized.iter().position(|existing| *existing == section) else {
        return;
    };
    let Some(neighbor) = current_index.checked_add_signed(direction) else {
        return;
    };
    if neighbor >= normalized.len() {
        return;
    }
    normalized.swap(current_index, neighbor);
    normalized.extend(
        order
            .iter()
            .filter(|existing| canonical_home_section(existing).is_none())
            .cloned(),
    );
    *order = normalized;
}

/// Local crash reports (M4-21). Off by default. The hook follows this switch live.
fn diagnostics_section(ui: &mut Ui, app: &mut KattriApp, colors: Palette) {
    settings_card(ui, |ui| {
        subsection_heading(ui, ui_text(ids::SETTINGS_HEADING_DIAGNOSTICS), colors);
        let mut crash_reporting = app.settings.settings().diagnostics.crash_reporting;
        if ui
            .checkbox(
                &mut crash_reporting,
                ui_text(ids::SETTINGS_DIAGNOSTICS_CRASH_REPORTS),
            )
            .changed()
        {
            let before = app.settings.settings().clone();
            app.set_crash_reporting_enabled(crash_reporting, &before);
        }
        muted(ui, colors, ui_text(ids::SETTINGS_DIAGNOSTICS_HELP), 12.0);
        if !crash_reporting {
            muted(
                ui,
                colors,
                "Crash reports are off. No new reports are written; saved reports stay until you delete them.",
                12.0,
            );
        }
        choice(
            ui,
            ui_text(ids::SETTINGS_DIAGNOSTICS_LOG_LEVEL),
            "settings_log_level",
            &mut app.settings.settings_mut().diagnostics.log_level,
            &[
                (
                    LogDetail::Error,
                    ui_text(ids::SETTINGS_DIAGNOSTICS_LOG_ERROR),
                ),
                (LogDetail::Warn, ui_text(ids::SETTINGS_DIAGNOSTICS_LOG_WARN)),
                (LogDetail::Info, ui_text(ids::SETTINGS_DIAGNOSTICS_LOG_INFO)),
                (
                    LogDetail::Debug,
                    ui_text(ids::SETTINGS_DIAGNOSTICS_LOG_DEBUG),
                ),
            ],
        );
        muted(
            ui,
            colors,
            ui_text(ids::SETTINGS_DIAGNOSTICS_LOG_HELP),
            12.0,
        );
    });
}

fn server_page(ui: &mut Ui, app: &mut KattriApp, colors: Palette) {
    let before = app.settings.settings().clone();
    settings_card(ui, |ui| {
        ui.horizontal(|ui| {
            if ui.button("Profiles & Servers").clicked() {
                profiles_servers::request_open(ui.ctx());
            }
            if ui.button("Service Connections").clicked() {
                request_open_service_connections(ui.ctx());
            }
        });
        ui.add_space(12.0);
        if let Some(server) = &app.server {
            ui.label(RichText::new(&server.name).size(16.0).color(colors.text));
            muted(
                ui,
                colors,
                &ui_text_args(
                    ids::SETTINGS_LABEL_ADDRESS,
                    &[("address", &server_address_text(&app.server_url))],
                ),
                12.0,
            );
            ui.add_space(12.0);
            if !app.server_url.trim().is_empty() {
                subsection_heading(ui, "Failover server", colors);
                if let Some(notice) = app.saved_servers.notice() {
                    ui.label(egui::RichText::new(notice).color(colors.warning));
                }
                let current_url = app.server_url.trim().to_owned();
                let draft_id = egui::Id::unique(("settings_fallback_url", &current_url));
                let err_id = egui::Id::unique(("settings_fallback_err", &current_url));
                let mut draft = ui
                    .data(|d| d.get_temp::<String>(draft_id))
                    .unwrap_or_else(|| {
                        app.saved_servers
                            .fallback_url_for(&current_url)
                            .unwrap_or("")
                            .to_owned()
                    });
                ui.horizontal(|ui| {
                    ui.label("Remote fallback URL:");
                    let edit = ui.add(
                        egui::TextEdit::singleline(&mut draft)
                            .id(draft_id.with("editor"))
                            .hint_text("https://jellyfin.example.com")
                            .desired_width(260.0),
                    );
                    if edit.changed() {
                        ui.data_mut(|d| d.insert_temp(draft_id, draft.clone()));
                    }
                    if ui.button("Save").clicked() {
                        match app
                            .saved_servers
                            .set_fallback_url(&current_url, Some(draft.as_str()))
                        {
                            Ok(()) => ui.data_mut(|d| d.remove::<String>(err_id)),
                            Err(err) => ui.data_mut(|d| {
                                d.insert_temp(err_id, err);
                            }),
                        }
                    }
                });
                if let Some(err) = ui.data(|d| d.get_temp::<String>(err_id)) {
                    ui.label(egui::RichText::new(err).size(12.0).color(colors.danger));
                }
                muted(
                    ui,
                    colors,
                    "Used automatically if the primary local address cannot be reached.",
                    12.0,
                );
                ui.add_space(8.0);
            }
            if ui.button(ui_text(ids::SETTINGS_BUTTON_SIGN_OUT)).clicked() {
                app.disconnect();
            }
        } else {
            muted(ui, colors, ui_text(ids::SETTINGS_VALUE_NOT_SIGNED_IN), 14.0);
            ui.add_space(12.0);
            if ui
                .button(ui_text(ids::SETTINGS_BUTTON_RETURN_TO_SIGN_IN))
                .clicked()
            {
                app.navigate_to(Page::Home);
            }
        }
        if !show_advanced(ui.ctx()) {
            return;
        }
        ui.add_space(18.0);
        subsection_heading(ui, ui_text(ids::SETTINGS_SERVER_TLS_HEADING), colors);
        let general = &mut app.settings.settings_mut().general;
        path_field(
            ui,
            ui_text(ids::SETTINGS_SERVER_CUSTOM_CA),
            &mut general.custom_ca_path,
        );
        path_field(
            ui,
            ui_text(ids::SETTINGS_SERVER_CLIENT_CERT),
            &mut general.client_cert_path,
        );
        path_field(
            ui,
            ui_text(ids::SETTINGS_SERVER_CLIENT_KEY),
            &mut general.client_key_path,
        );
        muted(ui, colors, ui_text(ids::SETTINGS_SERVER_TLS_HELP), 12.0);
    });
    finish_page(ui, app, colors, &before);
}

/// A single-line path field. An empty value stores `None`, so the default trust store applies.
fn clear_service_connection_key_drafts(ctx: &egui::Context) {
    ctx.data_mut(|data| {
        for label in ["Seerr", "Radarr", "Sonarr"] {
            data.remove::<zeroize::Zeroizing<String>>(egui::Id::unique(("svc_conn_key", label)));
        }
    });
}

/// Build a placeholder URL for a companion service (Seerr/Radarr/Sonarr)
/// sharing the active Jellyfin server's scheme and host.
fn service_url_hint(jellyfin_url: &str, default_port: u16) -> String {
    let trimmed = jellyfin_url.trim();
    if let Some((scheme, rest)) = trimmed.split_once("://")
        && matches!(scheme, "http" | "https")
    {
        let authority = rest.split('/').next().unwrap_or("");
        let authority = authority.split('?').next().unwrap_or("");
        let authority = authority.split('#').next().unwrap_or("");
        let authority = authority.rsplit('@').next().unwrap_or(authority);
        let host = if authority.starts_with('[') {
            authority
                .find(']')
                .map(|end| &authority[..=end])
                .unwrap_or("")
        } else {
            authority.split(':').next().unwrap_or("")
        };
        if !host.is_empty() {
            return format!("{scheme}://{host}:{default_port}");
        }
    }
    format!("http://127.0.0.1:{default_port}")
}

/// Build the clickable browser link to a service's API-key settings page.
/// Accepts only `http`/`https` URLs and refuses userinfo, queries, or fragments.
fn service_settings_link(base_url: &str, settings_path: &str) -> Option<String> {
    let trimmed = base_url.trim().trim_end_matches('/');
    let (scheme, rest) = trimmed.split_once("://")?;
    if !matches!(scheme, "http" | "https") {
        return None;
    }
    if rest.is_empty() || rest.contains('@') || rest.contains('?') || rest.contains('#') {
        return None;
    }
    Some(format!("{trimmed}{settings_path}"))
}

/// Fill an empty focused service URL field with its greyed-out placeholder when Tab is pressed.
/// Returns `true` when the key was consumed and `value` was populated.
fn accept_hint_on_tab(
    ctx: &egui::Context,
    editor_id: egui::Id,
    value: &mut String,
    hint: &str,
) -> bool {
    let hint = hint.trim();
    if hint.is_empty() || !value.trim().is_empty() {
        return false;
    }
    if !ctx.memory(|m| m.has_focus(editor_id)) {
        return false;
    }
    let tab_pressed = ctx.input_mut(|i| {
        let mut count = 0usize;
        i.events.retain(|event| {
            let matched = matches!(
                event,
                egui::Event::Key {
                    key: egui::Key::Tab,
                    pressed: true,
                    modifiers,
                    ..
                } if *modifiers == egui::Modifiers::NONE
            );
            if matched {
                count += 1;
            }
            !matched
        });
        count > 0
    });
    if !tab_pressed {
        return false;
    }
    *value = hint.to_owned();
    if let Some(mut state) = egui::TextEdit::load_state(ctx, editor_id) {
        let cursor = egui::text::CCursor::new(value.chars().count());
        state
            .cursor
            .set_char_range(Some(egui::text::CCursorRange::one(cursor)));
        state.store(ctx, editor_id);
    }
    true
}

fn service_connections_page(ui: &mut Ui, app: &mut KattriApp, colors: Palette) {
    use super::media_requests::Service;

    // Clear unsaved API key drafts whenever the session/config generation changes.
    let gen_id = egui::Id::unique("svc_conn_session_gen");
    let current_gen = app.requests_config_generation;
    let last_gen = ui.data(|data| data.get_temp::<u64>(gen_id));
    if last_gen != Some(current_gen) {
        clear_service_connection_key_drafts(ui.ctx());
        ui.data_mut(|data| data.insert_temp(gen_id, current_gen));
    }

    settings_card(ui, |ui| {
        muted(
            ui,
            colors,
            "Jellyfin admins can use Sonarr and Radarr through the Jetfin Services plugin. \
             Leave those fields empty to use the server. Local connections take priority \
             and store keys in the operating system credential store.",
            12.5,
        );
        ui.add_space(12.0);
        if let Some(notice) = app.requests_notice.clone() {
            ui.horizontal(|ui| {
                ui.label(RichText::new(notice).color(colors.muted).size(12.5));
                if ui.button("Dismiss").clicked() {
                    app.requests_notice = None;
                }
            });
            ui.add_space(8.0);
        }

        let services = [
            (
                Service::Seerr,
                "Seerr",
                5055_u16,
                "/settings/main",
                "API key: Settings \u{2192} General \u{2192} API Key (requires an admin account).",
            ),
            (
                Service::Radarr,
                "Radarr",
                7878_u16,
                "/settings/general",
                "API key: Settings \u{2192} General \u{2192} Security \u{2192} API Key.",
            ),
            (
                Service::Sonarr,
                "Sonarr",
                8989_u16,
                "/settings/general",
                "API key: Settings \u{2192} General \u{2192} Security \u{2192} API Key.",
            ),
        ];
        for (service, label, default_port, settings_path, key_hint) in services {
            let hint = service_url_hint(&app.server_url, default_port);
            let configured = app.requests.services().configured(service);
            let busy = app.service_connection_busy(service);
            let status_text = app.service_connection_status(service);

            let url_id = egui::Id::unique(("svc_conn_url", label));
            let key_id = egui::Id::unique(("svc_conn_key", label));
            let err_id = egui::Id::unique(("svc_conn_err", label));
            let editor_id = url_id.with("editor");
            let mut url = ui
                .data(|data| data.get_temp::<String>(url_id))
                .unwrap_or_else(|| app.service_connection_url(service).to_owned());
            let mut api_key = ui
                .data(|data| data.get_temp::<zeroize::Zeroizing<String>>(key_id))
                .unwrap_or_else(|| zeroize::Zeroizing::new(String::new()));

            accept_hint_on_tab(ui.ctx(), editor_id, &mut url, &hint);
            let shift_held = ui.ctx().input(|i| i.modifiers.shift);
            let lock_tab_for_hint = url.trim().is_empty() && !shift_held;
            let settings_link = service_settings_link(
                if url.trim().is_empty() {
                    &hint
                } else {
                    url.trim()
                },
                settings_path,
            );

            egui::Frame::new()
                .fill(colors.raised)
                .stroke(egui::Stroke::new(1.0, colors.divider))
                .corner_radius(egui::CornerRadius::same(10))
                .inner_margin(egui::Margin::same(14))
                .show(ui, |ui| {
                    ui.horizontal(|ui| {
                        let dot_color = if configured && !busy {
                            colors.success
                        } else {
                            colors.muted
                        };
                        ui.label(RichText::new("\u{25cf}").color(dot_color).size(11.0));
                        ui.label(RichText::new(label).strong().color(colors.text).size(15.5));
                        let badge_bg = dot_color.gamma_multiply(0.16);
                        egui::Frame::new()
                            .fill(badge_bg)
                            .corner_radius(egui::CornerRadius::same(10))
                            .inner_margin(egui::Margin::symmetric(8, 2))
                            .show(ui, |ui| {
                                ui.label(RichText::new(status_text).color(dot_color).size(11.5));
                            });
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if let Some(link) = &settings_link
                                && ui
                                    .link(
                                        RichText::new("Open settings \u{2197}")
                                            .size(12.0)
                                            .color(colors.accent),
                                    )
                                    .on_hover_text(link)
                                    .clicked()
                            {
                                ui.ctx().open_url(egui::OpenUrl::new_tab(link.clone()));
                            }
                        });
                    });

                    ui.add_space(10.0);
                    ui.horizontal(|ui| {
                        ui.add_sized(
                            [72.0, 22.0],
                            egui::Label::new(RichText::new("Base URL").color(colors.text)),
                        );
                        ui.add(
                            egui::TextEdit::singleline(&mut url)
                                .id(editor_id)
                                .lock_focus(lock_tab_for_hint)
                                .hint_text(&hint)
                                .desired_width(320.0),
                        )
                        .on_hover_text("Press Tab to accept the suggested address");
                        if url.trim().is_empty() {
                            let use_btn = egui::Button::new(
                                RichText::new("Use suggested").size(11.5).color(colors.text),
                            )
                            .fill(colors.surface())
                            .stroke(colors.rim())
                            .corner_radius(egui::CornerRadius::same(10));
                            if ui
                                .add(use_btn)
                                .on_hover_text("Press Tab in Base URL to fill this address")
                                .clicked()
                            {
                                url = hint.clone();
                            }
                        }
                    });
                    ui.add_space(4.0);
                    ui.horizontal(|ui| {
                        ui.add_sized(
                            [72.0, 22.0],
                            egui::Label::new(RichText::new("API key").color(colors.text)),
                        );
                        ui.add(
                            egui::TextEdit::singleline(&mut *api_key)
                                .id(key_id.with("editor"))
                                .password(true)
                                .hint_text("Stored in OS keyring")
                                .desired_width(320.0),
                        );
                    });
                    ui.add_space(6.0);
                    ui.label(RichText::new(key_hint).color(colors.muted).size(11.5));
                    ui.add_space(8.0);
                    ui.horizontal(|ui| {
                        if ui
                            .add_enabled(!busy, egui::Button::new("Save & Connect"))
                            .clicked()
                        {
                            let secret = std::mem::take(&mut api_key);
                            match app.save_service_connection(service, &url, secret) {
                                Ok(()) => {
                                    ui.data_mut(|data| {
                                        data.remove::<zeroize::Zeroizing<String>>(key_id);
                                        data.remove::<String>(err_id);
                                    });
                                }
                                Err(message) => {
                                    ui.data_mut(|data| {
                                        data.remove::<zeroize::Zeroizing<String>>(key_id);
                                        data.insert_temp(err_id, message);
                                    });
                                }
                            }
                        }
                        if ui.button("Disconnect").clicked() {
                            api_key.clear();
                            match app.disconnect_service_connection(service) {
                                Ok(()) => {
                                    url.clear();
                                    ui.data_mut(|data| {
                                        data.remove::<String>(url_id);
                                        data.remove::<zeroize::Zeroizing<String>>(key_id);
                                        data.remove::<String>(err_id);
                                    });
                                }
                                Err(message) => {
                                    ui.data_mut(|data| {
                                        data.remove::<zeroize::Zeroizing<String>>(key_id);
                                        data.insert_temp(err_id, message);
                                    });
                                }
                            }
                        }
                    });
                    let error = app
                        .service_connection_error(service)
                        .map(str::to_owned)
                        .or_else(|| ui.data(|data| data.get_temp::<String>(err_id)));
                    if let Some(error) = error {
                        ui.add_space(4.0);
                        ui.label(RichText::new(error).color(colors.danger).size(12.0));
                    }
                });
            ui.data_mut(|data| {
                data.insert_temp(url_id, url);
                if api_key.is_empty() {
                    data.remove::<zeroize::Zeroizing<String>>(key_id);
                } else {
                    data.insert_temp(key_id, api_key);
                }
            });
            ui.add_space(10.0);
        }

        ui.separator();
        ui.add_space(6.0);
        ui.collapsing("Advanced: External Stream Source URL (optional)", |ui| {
            let stream_addon_configured = app.requests.services().stream_addon_configured();
            let stream_addon_busy = app.stream_addon_busy();
            let stream_addon_status = app.stream_addon_status();
            ui.horizontal(|ui| {
                ui.label(
                    RichText::new(stream_addon_status)
                        .color(if stream_addon_configured && !stream_addon_busy {
                            colors.accent
                        } else {
                            colors.muted
                        })
                        .size(12.0),
                );
            });
            muted(
                ui,
                colors,
                "Not needed for Radarr/Sonarr torrent streaming (use Find Torrents right on any \
                 missing movie or episode). Only paste a URL here if you want an extra external \
                 stream source. Stored exclusively in the OS keyring.",
                12.0,
            );
            let stream_addon_id =
                egui::Id::unique(("svc_conn_stream_addon_url", app.connection_generation()));
            let stream_addon_err_id = stream_addon_id.with("error");
            let mut stream_addon_url = ui
                .data(|data| data.get_temp::<zeroize::Zeroizing<String>>(stream_addon_id))
                .unwrap_or_default();
            ui.add(
                egui::TextEdit::singleline(&mut *stream_addon_url)
                    .id(stream_addon_id.with("editor"))
                    .password(true)
                    .hint_text("https://addon.example.com/manifest.json")
                    .desired_width(360.0),
            );
            ui.horizontal(|ui| {
                if ui
                    .add_enabled(!stream_addon_busy, egui::Button::new("Save addon"))
                    .clicked()
                {
                    match app.save_stream_addon(&stream_addon_url) {
                        Ok(()) => {
                            stream_addon_url = Default::default();
                            ui.data_mut(|data| data.remove::<String>(stream_addon_err_id));
                        }
                        Err(err) => {
                            ui.data_mut(|data| data.insert_temp(stream_addon_err_id, err));
                        }
                    }
                }
                if stream_addon_configured
                    && ui
                        .add_enabled(!stream_addon_busy, egui::Button::new("Disconnect addon"))
                        .clicked()
                {
                    app.disconnect_stream_addon();
                    ui.data_mut(|data| data.remove::<String>(stream_addon_err_id));
                }
            });
            let stream_addon_err = app
                .stream_addon_error()
                .map(str::to_owned)
                .or_else(|| ui.data(|data| data.get_temp::<String>(stream_addon_err_id)));
            if let Some(err) = stream_addon_err {
                ui.label(RichText::new(err).color(colors.danger).size(12.0));
            }
            ui.data_mut(|data| {
                if stream_addon_url.is_empty() {
                    data.remove::<zeroize::Zeroizing<String>>(stream_addon_id);
                } else {
                    data.insert_temp(stream_addon_id, stream_addon_url);
                }
            });
        });
    });
}

fn path_field(ui: &mut Ui, label: &str, value: &mut Option<PathBuf>) {
    let mut text = value
        .as_ref()
        .map(|path| path.display().to_string())
        .unwrap_or_default();
    ui.horizontal(|ui| {
        let caption = ui.label(label);
        let response = ui.text_edit_singleline(&mut text).labelled_by(caption.id);
        response.widget_info(|| {
            egui::WidgetInfo::labeled(egui::Role::TextInput, true, label.to_owned())
        });
        if response.changed() {
            let trimmed = text.trim();
            *value = (!trimmed.is_empty()).then(|| PathBuf::from(trimmed));
        }
    });
}

fn release_channel_selector(
    ui: &mut Ui,
    app: &mut KattriApp,
    colors: Palette,
    id_salt: &'static str,
) {
    let prev_channel = app.settings.settings().updates.channel;
    choice(
        ui,
        ui_text(ids::UPDATE_CHANNEL_LABEL),
        id_salt,
        &mut app.settings.settings_mut().updates.channel,
        &[
            (
                kattri_settings::UpdateChannel::Stable,
                ui_text(ids::UPDATE_CHANNEL_STABLE),
            ),
            (
                kattri_settings::UpdateChannel::Nightly,
                ui_text(ids::UPDATE_CHANNEL_NIGHTLY),
            ),
        ],
    );
    muted(ui, colors, ui_text(ids::UPDATE_CHANNEL_HELP), 12.0);
    if app.settings.settings().updates.channel != prev_channel && app.worker.is_some() {
        app.check_releases();
    }
}

fn about_page(ui: &mut Ui, app: &mut KattriApp, colors: Palette) {
    let before = app.settings.settings().clone();
    let advanced = show_advanced(ui.ctx());
    let device_id_label = ui_text(ids::SETTINGS_ABOUT_DEVICE_ID_FILE);
    let log_folder_label = ui_text(ids::SETTINGS_ABOUT_LOG_FOLDER);
    settings_card(ui, |ui| {
        for (label, value) in about_rows(&AboutInfo::current(
            app.runtime_about(),
            EngineProvenanceView::current(),
        )) {
            if !advanced && (label == device_id_label || label == log_folder_label) {
                continue;
            }
            ui.horizontal_wrapped(|ui| {
                ui.label(RichText::new(label).strong().color(colors.text));
                ui.label(RichText::new(value).color(colors.muted));
            });
        }
    });
    ui.add_space(12.0);
    settings_card(ui, |ui| {
        subsection_heading(ui, ui_text(ids::UPDATE_HEADING_TITLE), colors);
        ui.checkbox(
            &mut app.settings.settings_mut().updates.check_for_updates,
            "Check for updates on startup",
        );
        ui.add_space(6.0);
        release_channel_selector(ui, app, colors, "about_updates_release_channel");
        ui.add_space(8.0);
        super::update::show(ui, app, colors);
        if advanced {
            super::update::show_install(ui, app, colors);
        }
    });
    finish_page(ui, app, colors, &before);
}

fn subtitle_style_page(ui: &mut Ui, app: &mut KattriApp, colors: Palette) {
    let before = app.settings.settings().clone();
    settings_card(ui, |ui| {
        subsection_heading(ui, "Subtitle style", colors);
        let subtitles = &mut app.settings.settings_mut().subtitles;
        optional_choice(
            ui,
            "Text color",
            "settings_subtitle_color",
            &mut subtitles.color,
            &[
                ("", "Player default"),
                ("#FFFFFF", "White"),
                ("#FFFF00", "Yellow"),
                ("#00FFFF", "Cyan"),
                ("#00FF00", "Green"),
            ],
        );
        optional_choice(
            ui,
            "Outline color",
            "settings_subtitle_outline_color",
            &mut subtitles.border_color,
            &[
                ("", "Player default"),
                ("#000000", "Black"),
                ("#FFFFFF", "White"),
                ("#202020", "Charcoal"),
            ],
        );
        optional_choice(
            ui,
            "Background color",
            "settings_subtitle_background_color",
            &mut subtitles.background_color,
            &[
                ("", "Player default"),
                ("#000000", "Black"),
                ("#202020", "Charcoal"),
                ("#FFFFFF", "White"),
            ],
        );
        muted(
            ui,
            colors,
            "Subtitle offset can be adjusted from the player controls.",
            12.0,
        );
        let mut background_transparency =
            kattri_client_core::subtitle_style::subtitle_background_option(
                None,
                subtitles.background_transparency.as_deref(),
            )
            .ok()
            .and_then(|option| {
                option
                    .value
                    .get(1..3)
                    .and_then(|alpha| u8::from_str_radix(alpha, 16).ok())
            })
            .map(|alpha| ((255 - u32::from(alpha)) * 100 + 127) / 255)
            .unwrap_or(100);
        ui.horizontal(|ui| {
            if ui
                .add(
                    egui::Slider::new(&mut background_transparency, 0..=100)
                        .text("Background transparency")
                        .suffix("%"),
                )
                .changed()
            {
                subtitles.background_transparency = Some(format!("{background_transparency}%"));
            }
            if ui.button("Use default").clicked() {
                subtitles.background_transparency = None;
            }
        });
        muted(
            ui,
            colors,
            "0% is opaque and 100% is clear. Changes apply when the next item loads.",
            12.0,
        );
        optional_choice(
            ui,
            "Placement",
            "settings_subtitle_placement",
            &mut subtitles.placement,
            &[
                ("", "Player default"),
                ("left,bottom", "Bottom left"),
                ("center,bottom", "Bottom center"),
                ("right,bottom", "Bottom right"),
                ("left,top", "Top left"),
                ("center,top", "Top center"),
                ("right,top", "Top right"),
            ],
        );
    });
    finish_page(ui, app, colors, &before);
}

fn optional_choice(
    ui: &mut Ui,
    label: &str,
    id: &str,
    value: &mut Option<String>,
    options: &[(&str, &str)],
) {
    let mut selected = value.clone().unwrap_or_default();
    ui.horizontal(|ui| {
        let caption = ui.label(label);
        let selected_text = options
            .iter()
            .find(|(option, _)| *option == selected.as_str())
            .map_or("Custom value", |(_, name)| *name);
        egui::ComboBox::from_id_salt(id)
            .selected_text(selected_text)
            .show_ui(ui, |ui| {
                for (option, name) in options {
                    ui.selectable_value(&mut selected, (*option).to_owned(), *name);
                }
            })
            .response
            .labelled_by(caption.id);
    });
    *value = (!selected.is_empty()).then_some(selected);
}

fn video_preferences_page(ui: &mut Ui, app: &mut KattriApp, colors: Palette) {
    let before = app.settings.settings().clone();
    settings_card(ui, |ui| {
        subsection_heading(ui, "Video preferences", colors);
        let video = &mut app.settings.settings_mut().video;
        // Capability comes from the running session: Windows and macOS have display
        // backends; Wayland, X11 and other hosts keep the current mode and say so.
        let display_server = DisplayServerKind::detect();
        let switching_available = display_server.capability().can_switch_rate;
        ui.add_enabled(
            switching_available,
            egui::Checkbox::new(
                &mut video.refresh_rate_auto_switch,
                "Switch display refresh rate automatically",
            ),
        );
        ui.add_enabled(
            switching_available && video.refresh_rate_auto_switch,
            egui::Checkbox::new(
                &mut video.refresh_rate_avoid_25_30_hz,
                "Avoid 25/30 Hz refresh rates",
            ),
        );
        if switching_available {
            muted(
                ui,
                colors,
                "Matches the display to the video's frame rate while it plays and puts the original mode back afterwards. Takes effect for the next video.",
                12.0,
            );
        } else {
            let unavailable = display_server.unsupported_note().map_or_else(
                || ui_text(ids::SETTINGS_MEDIA_REFRESH_SWITCH_UNAVAILABLE).to_owned(),
                str::to_owned,
            );
            muted(ui, colors, &unavailable, 12.0);
        }
        ui.add_space(12.0);
        subsection_heading(ui, "Screenshots", colors);
        let screenshot = &mut video.screenshot;
        ui.horizontal(|ui| {
            let caption = ui.label("Screenshot folder (blank uses Pictures)");
            ui.text_edit_singleline(&mut screenshot.directory)
                .labelled_by(caption.id);
        });
        ui.horizontal(|ui| {
            let caption = ui.label("Screenshot filename template");
            ui.text_edit_singleline(&mut screenshot.template)
                .labelled_by(caption.id);
        });
        choice(
            ui,
            "Screenshot format",
            "settings_screenshot_format",
            &mut screenshot.format,
            &[
                (ImageFormat::Png, "PNG"),
                (ImageFormat::Jpg, "JPG"),
                (ImageFormat::Webp, "WebP"),
            ],
        );
    });
    finish_page(ui, app, colors, &before);
}

fn heading(ui: &mut Ui, text: &str, colors: Palette) {
    ui.label(RichText::new(text).size(20.0).strong().color(colors.text));
}

pub(super) fn muted(ui: &mut Ui, colors: Palette, text: &str, size: f32) {
    ui.label(RichText::new(text).size(size).color(colors.muted));
}

#[cfg(test)]
mod tests {
    use super::{
        AboutInfo, EngineProvenanceView, SettingsPageState, SettingsSection, about_rows,
        activate_gamepad_focus, custom_theme_controls, focus_direction, language_options,
        list_action, move_gamepad_focus, move_home_section, next_focus_index,
        normalized_home_section_order, page_back, path_field, server_address_text,
    };
    use std::path::PathBuf;

    use kattri_client_core::focus::NavAction;
    use kattri_settings::{GeneralSettings, ThemePreset};

    const LEN: usize = SettingsSection::ALL.len();

    #[test]
    fn language_options_cover_every_shipped_locale() {
        let options = language_options();
        assert_eq!(options.len(), crate::ui::localization::LOCALES.len());
        for (locale, label) in options {
            assert!(!label.is_empty());
            assert!(
                kattri_i18n::LocaleId::parse(locale.as_str()).is_ok(),
                "{locale}"
            );
        }
    }

    #[test]
    fn home_section_order_drops_duplicates_and_unknown_ids() {
        let order = normalized_home_section_order(&[
            "latest".to_owned(),
            "latest".to_owned(),
            "future_row".to_owned(),
            kattri_settings::HOME_SECTION_CONTINUE_WATCHING.to_owned(),
            kattri_settings::HOME_SECTION_NEXT_UP.to_owned(),
        ]);
        assert_eq!(
            order,
            vec![
                kattri_settings::HOME_SECTION_LATEST.to_owned(),
                kattri_settings::HOME_SECTION_CONTINUE_WATCHING.to_owned(),
                kattri_settings::HOME_SECTION_NEXT_UP.to_owned(),
                kattri_settings::HOME_SECTION_MY_MEDIA.to_owned(),
                kattri_settings::HOME_SECTION_COLLECTIONS.to_owned(),
            ]
        );
        assert_eq!(
            normalized_home_section_order(&[]),
            kattri_settings::DEFAULT_HOME_SECTION_ORDER
                .iter()
                .map(|section| (*section).to_owned())
                .collect::<Vec<_>>()
        );
    }

    #[test]
    fn move_home_section_swaps_neighbors_and_stops_at_the_edges() {
        let mut order = kattri_settings::DEFAULT_HOME_SECTION_ORDER
            .iter()
            .map(|section| (*section).to_owned())
            .collect::<Vec<_>>();

        move_home_section(&mut order, kattri_settings::HOME_SECTION_COLLECTIONS, -1);
        assert_eq!(
            order.last().map(String::as_str),
            Some(kattri_settings::HOME_SECTION_MY_MEDIA)
        );

        let before = order.clone();
        move_home_section(
            &mut order,
            kattri_settings::HOME_SECTION_CONTINUE_WATCHING,
            -1,
        );
        move_home_section(&mut order, kattri_settings::HOME_SECTION_MY_MEDIA, 1);
        assert_eq!(order, before, "moving past an edge is a no-op");

        move_home_section(&mut order, "future_row", -1);
        assert_eq!(order, before, "an unknown section is ignored");

        let mut legacy = vec![
            kattri_settings::HOME_SECTION_CONTINUE_WATCHING.to_owned(),
            "future_row".to_owned(),
            kattri_settings::HOME_SECTION_NEXT_UP.to_owned(),
            kattri_settings::HOME_SECTION_LATEST.to_owned(),
        ];
        move_home_section(
            &mut legacy,
            kattri_settings::HOME_SECTION_CONTINUE_WATCHING,
            1,
        );
        assert_eq!(
            legacy,
            vec![
                kattri_settings::HOME_SECTION_NEXT_UP.to_owned(),
                kattri_settings::HOME_SECTION_CONTINUE_WATCHING.to_owned(),
                kattri_settings::HOME_SECTION_LATEST.to_owned(),
                kattri_settings::HOME_SECTION_MY_MEDIA.to_owned(),
                kattri_settings::HOME_SECTION_COLLECTIONS.to_owned(),
                "future_row".to_owned(),
            ]
        );
    }

    #[test]
    fn move_home_section_fills_a_partial_order_before_swapping() {
        let mut order = vec!["latest".to_owned()];
        move_home_section(&mut order, "latest", 1);
        assert_eq!(
            order,
            vec![
                kattri_settings::HOME_SECTION_CONTINUE_WATCHING.to_owned(),
                "latest".to_owned(),
                kattri_settings::HOME_SECTION_NEXT_UP.to_owned(),
                kattri_settings::HOME_SECTION_MY_MEDIA.to_owned(),
                kattri_settings::HOME_SECTION_COLLECTIONS.to_owned(),
            ]
        );
    }

    #[test]
    fn gamepad_navigation_moves_egui_focus_and_select_reaches_focused_control() {
        let ctx = egui::Context::default();
        let mut actions = vec![NavAction::Right, NavAction::Select];
        move_gamepad_focus(&ctx, &mut actions);
        assert_eq!(actions, vec![NavAction::Select]);
        activate_gamepad_focus(&ctx, &mut actions);
        assert!(actions.is_empty());
        assert!(ctx.input(|input| input.events.iter().any(|event| matches!(
            event,
            egui::Event::Key {
                key: egui::Key::Enter,
                pressed: true,
                ..
            }
        ))));
    }

    fn list_at(focus: usize) -> SettingsPageState {
        SettingsPageState {
            focus,
            ..SettingsPageState::default()
        }
    }

    #[test]
    fn down_visits_every_category_in_order_then_stops_at_the_last() {
        let mut focus = 0;
        let mut visited = vec![focus];
        for _ in 0..LEN + 2 {
            focus = next_focus_index(focus, LEN, NavAction::Down);
            visited.push(focus);
        }
        assert_eq!(visited, [0, 1, 2, 3, 4, 5, 6, 7, 7, 7, 7]);
    }

    #[test]
    fn up_stops_at_the_first_category() {
        assert_eq!(next_focus_index(0, LEN, NavAction::Up), 0);
        assert_eq!(next_focus_index(3, LEN, NavAction::Up), 2);
    }

    #[test]
    fn focus_outside_the_list_is_clamped_before_moving() {
        assert_eq!(next_focus_index(42, LEN, NavAction::Up), LEN - 2);
        assert_eq!(next_focus_index(42, LEN, NavAction::Down), LEN - 1);
    }

    #[test]
    fn empty_list_keeps_focus_at_zero() {
        assert_eq!(next_focus_index(3, 0, NavAction::Down), 0);
        assert_eq!(next_focus_index(3, 0, NavAction::Up), 0);
    }

    #[test]
    fn non_movement_actions_keep_the_focus() {
        for action in [
            NavAction::Select,
            NavAction::Back,
            NavAction::Left,
            NavAction::Right,
        ] {
            assert_eq!(next_focus_index(5, LEN, action), 5);
        }
    }

    #[test]
    fn select_opens_the_focused_category() {
        let state = list_action(list_at(1), NavAction::Select);
        assert_eq!(state.open, Some(SettingsSection::Server));
        assert!(state.reveal_focus);
    }

    #[test]
    fn moving_down_seven_times_then_select_opens_about() {
        let mut state = list_at(0);
        for _ in 0..LEN - 1 {
            state = list_action(state, NavAction::Down);
        }
        let opened = list_action(state, NavAction::Select);
        assert_eq!(opened.open, Some(SettingsSection::About));
    }

    #[test]
    fn list_leaves_back_to_the_app_shell() {
        let state = list_at(4);
        assert_eq!(list_action(state, NavAction::Back), state);
        assert_eq!(list_action(state, NavAction::Menu), state);
    }

    #[test]
    fn back_from_a_category_returns_to_the_list_with_the_same_entry_focused() {
        let opened = list_action(list_at(7), NavAction::Select);
        let back = page_back(opened);
        assert_eq!(back.open, None);
        assert_eq!(back.focus, 7);
        assert!(back.reveal_focus);
    }

    #[test]
    fn back_on_the_series_sub_page_returns_to_playback_before_the_list() {
        let sub_page = SettingsPageState {
            open: Some(SettingsSection::Playback),
            focus: 2,
            reveal_focus: false,
            series_memory: true,
            profiles_servers: false,
            service_connections: false,
        };
        let back = page_back(sub_page);
        assert_eq!(back.open, Some(SettingsSection::Playback));
        assert!(!back.series_memory);
        assert_eq!(page_back(back).open, None);
    }

    #[test]
    fn back_on_the_profiles_servers_sub_page_returns_to_server_before_the_list() {
        let sub_page = SettingsPageState {
            open: Some(SettingsSection::Server),
            focus: 1,
            reveal_focus: false,
            series_memory: false,
            profiles_servers: true,
            service_connections: false,
        };
        let back = page_back(sub_page);
        assert_eq!(back.open, Some(SettingsSection::Server));
        assert!(!back.profiles_servers);
        assert_eq!(page_back(back).open, None);
    }

    #[test]
    fn back_on_the_service_connections_sub_page_returns_to_server_before_the_list() {
        let sub_page = SettingsPageState {
            open: Some(SettingsSection::Server),
            focus: 1,
            reveal_focus: false,
            series_memory: false,
            profiles_servers: false,
            service_connections: true,
        };
        let back = page_back(sub_page);
        assert_eq!(back.open, Some(SettingsSection::Server));
        assert!(!back.service_connections);
        assert_eq!(page_back(back).open, None);
    }

    #[test]
    fn each_arrow_key_moves_focus_in_its_own_direction_and_other_actions_do_not() {
        use egui::FocusDirection;
        assert_eq!(focus_direction(NavAction::Up), Some(FocusDirection::Up));
        assert_eq!(focus_direction(NavAction::Down), Some(FocusDirection::Down));
        assert_eq!(focus_direction(NavAction::Left), Some(FocusDirection::Left));
        assert_eq!(
            focus_direction(NavAction::Right),
            Some(FocusDirection::Right)
        );
        assert_eq!(focus_direction(NavAction::Select), None);
        assert_eq!(focus_direction(NavAction::Back), None);
    }

    fn about_fixture(libmpv_version: Option<&str>) -> AboutInfo {
        AboutInfo {
            version: env!("CARGO_PKG_VERSION").to_owned(),
            target: "x86_64-windows".to_owned(),
            libmpv_version: libmpv_version.map(str::to_owned),
            ffmpeg_version: None,
            gpu_name: None,
            device_id_path: Some("C:/config/Kattri/device-id".to_owned()),
            log_folder: Some("C:/data/Kattri/logs".to_owned()),
            engine: EngineProvenanceView::default(),
        }
    }

    fn value(rows: &[(&'static str, String)], label: &str) -> String {
        rows.iter()
            .find(|(name, _)| *name == label)
            .map(|(_, value)| value.clone())
            .unwrap_or_default()
    }

    #[test]
    fn categories_appear_in_spec_order() {
        let labels: Vec<&str> = SettingsSection::ALL
            .iter()
            .map(|section| section.label())
            .collect();
        assert_eq!(
            labels,
            [
                "General",
                "Server",
                "Playback",
                "Audio",
                "Subtitles",
                "Video",
                "Input",
                "About",
            ]
        );
    }

    #[test]
    fn about_reports_app_version_from_the_package() {
        // The About page, ClientVersion, and update check all read this one crate version.
        assert_eq!(
            AboutInfo::current(
                &crate::app::RuntimeAbout::default(),
                EngineProvenanceView::default()
            )
            .version,
            env!("CARGO_PKG_VERSION")
        );
        let rows = about_rows(&about_fixture(None));
        assert_eq!(value(&rows, "App version"), env!("CARGO_PKG_VERSION"));
    }

    #[test]
    fn about_reports_missing_libmpv_without_failing() {
        let rows = about_rows(&about_fixture(None));
        assert_eq!(value(&rows, "libmpv"), "libmpv not loaded");
    }

    #[test]
    fn about_reports_loaded_libmpv_version() {
        let rows = about_rows(&about_fixture(Some("mpv 0.40.0")));
        assert_eq!(value(&rows, "libmpv"), "mpv 0.40.0");
    }

    #[test]
    fn about_rows_keep_a_fixed_order_and_show_the_device_id_path() {
        let rows = about_rows(&about_fixture(None));
        let labels: Vec<&str> = rows.iter().map(|(label, _)| *label).collect();
        assert_eq!(
            labels,
            [
                "App version",
                "Build target",
                "libmpv",
                "Media engine",
                "FFmpeg",
                "GPU",
                "Device ID file",
                "Log folder"
            ]
        );
        assert_eq!(value(&rows, "Device ID file"), "C:/config/Kattri/device-id");
        assert_eq!(value(&rows, "Log folder"), "C:/data/Kattri/logs");
        assert_eq!(
            value(&rows, "Media engine"),
            "System library (no managed engine)"
        );
    }

    #[test]
    fn about_shows_a_verified_managed_engine_and_its_previous_version() {
        use crate::ui::engine::{EngineRecordView, EngineSignatureView};

        let mut info = about_fixture(Some("mpv 0.40.0"));
        info.engine = EngineProvenanceView {
            active: Some(EngineRecordView {
                version: "2.0.0".to_owned(),
                source: "updates.example.org".to_owned(),
            }),
            previous: Some(EngineRecordView {
                version: "1.0.0".to_owned(),
                source: "updates.example.org".to_owned(),
            }),
            signature: EngineSignatureView::Verified {
                kid: "test-key".to_owned(),
            },
        };
        let rows = about_rows(&info);
        assert_eq!(value(&rows, "Media engine"), "2.0.0");
        assert_eq!(value(&rows, "Engine source"), "updates.example.org");
        assert!(value(&rows, "Engine signature").contains("test-key"));
        assert_eq!(value(&rows, "Previous engine"), "1.0.0");
    }

    #[test]
    fn settings_show_one_updater_and_only_applicable_controls() {
        use egui::accesskit::Role;
        for advanced in [false, true] {
            for section in [
                SettingsSection::Server,
                SettingsSection::Subtitles,
                SettingsSection::Video,
                SettingsSection::Audio,
                SettingsSection::About,
            ] {
                let ctx = egui::Context::default();
                ctx.enable_accesskit();
                super::set_show_advanced(&ctx, advanced);
                let mut app = crate::app::KattriApp::new_for_test(ctx.clone());
                let mut state = SettingsPageState {
                    open: Some(section),
                    ..Default::default()
                };
                let mut output = ctx.run_ui(Default::default(), |ui| {
                    super::section_content(
                        ui,
                        &mut app,
                        &mut state,
                        crate::theme::palette_for(ThemePreset::JellyfinDark),
                        section,
                    );
                });
                output.textures_delta.clear();
                let tree = output.platform_output.accesskit_update.unwrap();
                let count = |role, label: &str| {
                    tree.nodes
                        .iter()
                        .filter(|(_, n)| n.role() == role && n.label() == Some(label))
                        .count()
                };
                assert_eq!(
                    count(Role::Button, "Check for updates"),
                    usize::from(section == SettingsSection::About)
                );
                assert_eq!(
                    count(Role::TextInput, "CA certificate (PEM)"),
                    usize::from(section == SettingsSection::Server && advanced)
                );
                for (_, node) in &tree.nodes {
                    let text = node.label().unwrap_or_default();
                    for forbidden in [
                        "HDR preference",
                        "Allow HDR passthrough",
                        "Request HEVC transcoding",
                        "Resync subtitles when playback starts",
                        "equalizer, and loudness tuning",
                    ] {
                        assert!(!text.contains(forbidden), "{section:?}: {text}");
                    }
                }
            }
        }
    }

    #[test]
    fn server_page_settings_use_the_normal_save_flow() {
        let dir = std::env::temp_dir().join(format!(
            "kattri-server-tls-settings-{}",
            uuid::Uuid::new_v4()
        ));
        let mut app = crate::app::KattriApp::new_for_test(egui::Context::default());
        app.settings = crate::settings_state::SettingsState::open(Some(&dir), None);
        let before = app.settings.settings().clone();
        let ca_path = PathBuf::from("C:/certs/private-ca.pem");
        let cert_path = PathBuf::from("C:/certs/client.pem");
        let key_path = PathBuf::from("C:/certs/client-key.pem");
        app.settings.settings_mut().general.custom_ca_path = Some(ca_path.clone());
        app.settings.settings_mut().general.client_cert_path = Some(cert_path.clone());
        app.settings.settings_mut().general.client_key_path = Some(key_path.clone());
        app.commit_settings(&before);
        app.settings.wait_for_pending_save();
        app.settings.poll_save_results();

        let reopened = crate::settings_state::SettingsState::open(Some(&dir), None);
        assert_eq!(reopened.settings().general.custom_ca_path, Some(ca_path));
        assert_eq!(
            reopened.settings().general.client_cert_path,
            Some(cert_path)
        );
        assert_eq!(reopened.settings().general.client_key_path, Some(key_path));
        drop(reopened);
        drop(app);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn server_tls_path_fields_have_accesskit_labels() {
        let context = egui::Context::default();
        context.enable_accesskit();
        let mut ca = None;
        let mut cert = None;
        let mut key = None;
        let mut output = context.run_ui(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(800.0, 600.0),
                )),
                ..Default::default()
            },
            |ui| {
                path_field(ui, "CA certificate (PEM)", &mut ca);
                path_field(ui, "Client certificate (PEM)", &mut cert);
                path_field(ui, "Client key (PEM)", &mut key);
            },
        );
        // No renderer consumes the test frame's texture uploads; discard them before any assertion
        // can unwind, so the TexturesDelta destructor does not mask a test failure.
        output.textures_delta.clear();
        let tree = output
            .platform_output
            .accesskit_update
            .expect("TLS path fields produce an accessibility tree");
        for label in [
            "CA certificate (PEM)",
            "Client certificate (PEM)",
            "Client key (PEM)",
        ] {
            assert!(
                tree.nodes.iter().any(|(_, node)| {
                    node.role() == egui::accesskit::Role::TextInput && node.label() == Some(label)
                }),
                "missing accessible path field named {label:?}; nodes={:?}",
                tree.nodes
                    .iter()
                    .map(|(_, node)| (node.role(), node.label()))
                    .collect::<Vec<_>>()
            );
        }
    }

    #[test]
    fn dolby_vision_preference_is_not_offered_when_output_is_unproven() {
        for hdr in [false, true] {
            let display = kattri_client_core::hdr_policy::Display {
                hdr,
                dolby_vision_output_proven: false,
            };
            assert!(!kattri_client_core::hdr_policy::dolby_vision_preference_offered(display));
        }
    }

    #[test]
    fn server_page_shows_host_and_port_only() {
        assert_eq!(
            server_address_text("http://10.0.0.10:8096/"),
            "10.0.0.10:8096"
        );
    }

    #[test]
    fn server_page_never_shows_query_token_path_or_userinfo() {
        let shown = server_address_text(
            "https://user:hunter2@jf.example:8920/jellyfin/web?api_key=SECRET-TOKEN#frag",
        );
        assert_eq!(shown, "jf.example:8920");
        assert!(!shown.contains("SECRET-TOKEN"));
        assert!(!shown.contains("hunter2"));
        assert!(!shown.contains('?'));
        assert!(!shown.contains('/'));
    }

    #[test]
    fn server_page_falls_back_when_no_host_is_present() {
        assert_eq!(server_address_text("   "), "Address not available");
        assert_eq!(
            server_address_text("https:///path"),
            "Address not available"
        );
    }

    #[test]
    fn custom_theme_controls_expose_headless_accessible_names() {
        let context = egui::Context::default();
        context.enable_accesskit();
        let mut general = GeneralSettings {
            custom_theme_enabled: true,
            ..GeneralSettings::default()
        };
        let mut output = context.run_ui(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(800.0, 600.0),
                )),
                ..Default::default()
            },
            |ui| {
                let palette = crate::theme::palette_for(ThemePreset::JellyfinDark);
                custom_theme_controls(ui, &mut general, palette, palette);
            },
        );
        output.textures_delta.clear();
        let tree = output
            .platform_output
            .accesskit_update
            .expect("custom theme controls produce an accessibility tree");
        for (role, label) in [
            (egui::accesskit::Role::CheckBox, "Use custom theme colors"),
            (egui::accesskit::Role::Button, "Accent color"),
            (egui::accesskit::Role::Button, "Background color"),
            (egui::accesskit::Role::Button, "Surface color"),
            (egui::accesskit::Role::Button, "Reset to preset colors"),
        ] {
            assert!(
                tree.nodes
                    .iter()
                    .any(|(_, node)| node.role() == role && node.label() == Some(label)),
                "missing accessible {role:?} named {label:?}; nodes={:?}",
                tree.nodes
                    .iter()
                    .map(|(_, node)| (node.role(), node.label()))
                    .collect::<Vec<_>>()
            );
        }
    }

    #[test]
    fn service_url_hint_follows_jellyfin_host_and_scheme() {
        assert_eq!(
            super::service_url_hint("http://192.0.2.10:8096", 5055),
            "http://192.0.2.10:5055"
        );
        assert_eq!(
            super::service_url_hint("https://media.example.com/jellyfin", 7878),
            "https://media.example.com:7878"
        );
        assert_eq!(
            super::service_url_hint("http://[::1]:8096/", 8989),
            "http://[::1]:8989"
        );
        assert_eq!(super::service_url_hint("", 5055), "http://127.0.0.1:5055");
    }

    #[test]
    fn service_settings_link_validates_http_and_appends_path() {
        assert_eq!(
            super::service_settings_link("http://192.0.2.10:5055/", "/settings/main"),
            Some("http://192.0.2.10:5055/settings/main".to_owned())
        );
        assert_eq!(
            super::service_settings_link("https://radarr.example", "/settings/general"),
            Some("https://radarr.example/settings/general".to_owned())
        );
        assert!(super::service_settings_link("javascript:alert(1)", "/settings/main").is_none());
        assert!(
            super::service_settings_link("http://user:pw@host:5055", "/settings/main").is_none()
        );
        assert!(super::service_settings_link("http://host:5055?a=1", "/settings/main").is_none());
    }

    #[test]
    fn tab_accepts_suggested_service_url_when_empty() {
        let context = egui::Context::default();
        let editor_id = egui::Id::unique(("svc_conn_url", "Seerr")).with("editor");
        let hint = "http://192.0.2.10:5055";
        let mut url = String::new();

        // Prime and focus the TextEdit first.
        let mut out = context.run_ui(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(800.0, 400.0),
                )),
                ..Default::default()
            },
            |ui| {
                ui.add(
                    egui::TextEdit::singleline(&mut url)
                        .id(editor_id)
                        .lock_focus(true)
                        .hint_text(hint),
                )
                .request_focus();
            },
        );
        out.textures_delta.clear();
        assert!(context.memory(|m| m.has_focus(editor_id)));

        let mut accepted = false;
        let mut out = context.run_ui(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(800.0, 400.0),
                )),
                events: vec![egui::Event::Key {
                    key: egui::Key::Tab,
                    physical_key: Some(egui::Key::Tab),
                    pressed: true,
                    repeat: false,
                    modifiers: egui::Modifiers::NONE,
                }],
                ..Default::default()
            },
            |ui| {
                accepted = super::accept_hint_on_tab(ui.ctx(), editor_id, &mut url, hint);
                let lock_focus = url.trim().is_empty();
                ui.add(
                    egui::TextEdit::singleline(&mut url)
                        .id(editor_id)
                        .lock_focus(lock_focus)
                        .hint_text(hint),
                );
            },
        );
        out.textures_delta.clear();
        assert!(accepted);
        assert_eq!(url, hint);
    }

    #[test]
    fn tab_does_not_overwrite_typed_service_url() {
        let context = egui::Context::default();
        let editor_id = egui::Id::unique(("svc_conn_url", "Radarr")).with("editor");
        let mut url = "http://10.0.0.5:7878".to_owned();
        let mut out = context.run_ui(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(800.0, 400.0),
                )),
                ..Default::default()
            },
            |ui| {
                ui.add(egui::TextEdit::singleline(&mut url).id(editor_id))
                    .request_focus();
            },
        );
        out.textures_delta.clear();
        let mut accepted = false;
        let mut out = context.run_ui(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(800.0, 400.0),
                )),
                events: vec![egui::Event::Key {
                    key: egui::Key::Tab,
                    physical_key: Some(egui::Key::Tab),
                    pressed: true,
                    repeat: false,
                    modifiers: egui::Modifiers::NONE,
                }],
                ..Default::default()
            },
            |ui| {
                accepted = super::accept_hint_on_tab(
                    ui.ctx(),
                    editor_id,
                    &mut url,
                    "http://192.0.2.10:7878",
                );
            },
        );
        out.textures_delta.clear();
        assert!(!accepted);
        assert_eq!(url, "http://10.0.0.5:7878");
    }

    #[test]
    fn shift_tab_does_not_fill_hint() {
        let context = egui::Context::default();
        let editor_id = egui::Id::unique(("svc_conn_url", "Sonarr")).with("editor");
        let mut url = String::new();
        let mut out = context.run_ui(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(800.0, 400.0),
                )),
                ..Default::default()
            },
            |ui| {
                ui.add(egui::TextEdit::singleline(&mut url).id(editor_id))
                    .request_focus();
            },
        );
        out.textures_delta.clear();
        let mut accepted = false;
        let mut out = context.run_ui(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(800.0, 400.0),
                )),
                events: vec![egui::Event::Key {
                    key: egui::Key::Tab,
                    physical_key: Some(egui::Key::Tab),
                    pressed: true,
                    repeat: false,
                    modifiers: egui::Modifiers::SHIFT,
                }],
                ..Default::default()
            },
            |ui| {
                accepted = super::accept_hint_on_tab(
                    ui.ctx(),
                    editor_id,
                    &mut url,
                    "http://192.0.2.10:8989",
                );
            },
        );
        out.textures_delta.clear();
        assert!(!accepted);
        assert!(url.is_empty());
    }

    #[test]
    fn about_page_renders_updates_section_across_themes_and_statuses() {
        use crate::app::KattriApp;
        use crate::worker::update::ReleaseCheckStatus;

        let statuses = [
            ReleaseCheckStatus::Idle,
            ReleaseCheckStatus::Current {
                version: "1.0.14".to_owned(),
            },
            ReleaseCheckStatus::Newer {
                version: "2.0.0".to_owned(),
                download_url: Some(
                    "https://github.com/Archerkattri/jetfin/releases/download/v2.0.0/Jetfin.msi"
                        .to_owned(),
                ),
                sha256_url: Some(
                    "https://github.com/Archerkattri/jetfin/releases/download/v2.0.0/Jetfin.msi.sha256"
                        .to_owned(),
                ),
            },
        ];
        for preset in [
            ThemePreset::JellyfinDark,
            ThemePreset::WarmDark,
            ThemePreset::Light,
        ] {
            let colors = crate::theme::palette_for(preset);
            for status in &statuses {
                let context = egui::Context::default();
                context.enable_accesskit();
                let mut app = KattriApp::new_for_test(context.clone());
                app.update.release_check = status.clone();
                let mut output = context.run_ui(
                    egui::RawInput {
                        screen_rect: Some(egui::Rect::from_min_size(
                            egui::Pos2::ZERO,
                            egui::vec2(1024.0, 768.0),
                        )),
                        ..Default::default()
                    },
                    |ui| {
                        super::about_page(ui, &mut app, colors);
                    },
                );
                output.textures_delta.clear();
                let tree = output
                    .platform_output
                    .accesskit_update
                    .expect("about page produces an accessibility tree");
                let has_check_button = tree.nodes.iter().any(|(_, node)| {
                    node.role() == egui::accesskit::Role::Button
                        && node.label() == Some("Check for updates")
                });
                assert!(
                    has_check_button,
                    "missing Check for updates button for {preset:?} / {status:?}"
                );
                let has_update_now = tree.nodes.iter().any(|(_, node)| {
                    node.role() == egui::accesskit::Role::Button
                        && node.label() == Some("Update now")
                });
                assert_eq!(
                    has_update_now,
                    matches!(status, ReleaseCheckStatus::Newer { .. }),
                    "unexpected Update now button visibility for {preset:?} / {status:?}"
                );
            }
        }
    }
}
