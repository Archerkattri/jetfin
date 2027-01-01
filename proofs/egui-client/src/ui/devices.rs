//! Devices / Play On: the Jellyfin sessions this user may control, and the
//! remote commands sent to them (FM-13).
//!
//! Every command goes through the API worker. This page never queues local
//! playback: a remote play, pause, resume or seek only updates the row's
//! feedback. Feedback is inline and replaced per row, so a failing device can
//! not open a dialog storm, and nothing is retried automatically.

use std::collections::{BTreeMap, BTreeSet};

use egui::{Color32, RichText};
use jellyfin_api::{ErrorClass, JellyfinTicks, RemoteSession};
use kattri_client_core::focus::NavAction;

use crate::app::KattriApp;
use crate::theme::{self, Palette};
use crate::worker::{RemoteControlAction, RemoteControlKind};

/// Jellyfin ticks per second.
const TICKS_PER_SECOND: i64 = 10_000_000;
/// One seek nudge on the focused seek control.
const SEEK_STEP_TICKS: i64 = 10 * TICKS_PER_SECOND;
/// How far past the current position the seek slider reaches when the remote
/// session does not report a run time.
const SEEK_FALLBACK_WINDOW_TICKS: i64 = 10 * 60 * TICKS_PER_SECOND;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum LoadState {
    #[default]
    NotLoaded,
    Loading,
    Loaded,
    Failed,
}

/// The last outcome shown on one device row. A new outcome replaces it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum RowFeedback {
    Sent,
    NotAllowed,
    Unavailable,
    SignInAgain,
    CouldNotSend,
}

impl RowFeedback {
    fn label(self) -> &'static str {
        match self {
            Self::Sent => "Sent",
            Self::NotAllowed => "Not allowed",
            Self::Unavailable => "Server unreachable - retry",
            Self::SignInAgain => "Sign in again",
            Self::CouldNotSend => "Could not send",
        }
    }

    fn color(self, colors: Palette) -> Color32 {
        match self {
            Self::Sent => colors.accent,
            Self::NotAllowed => colors.muted,
            Self::Unavailable => colors.warning,
            Self::SignInAgain | Self::CouldNotSend => colors.danger,
        }
    }
}

/// The one page-level outcome. It is replaced, never appended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Notice {
    DeviceGone,
    SignInAgain,
    Unavailable,
    CouldNotSend,
}

impl Notice {
    fn message(self) -> &'static str {
        match self {
            Self::DeviceGone => "That device is no longer available. The list was refreshed.",
            Self::SignInAgain => "Your sign-in has expired. Sign in again to control devices.",
            Self::Unavailable => {
                "The server is unreachable right now. The list is kept; retry when it is back."
            }
            Self::CouldNotSend => "Could not send that command.",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Inflight {
    request_id: u64,
    kind: RemoteControlKind,
}

/// One focusable control on the page. Columns are contiguous inside a row.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct FocusTarget {
    pub(crate) row: usize,
    pub(crate) col: usize,
    pub(crate) action: Option<DeviceAction>,
}

/// What activating a focus target does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum DeviceAction {
    PlayItem,
    TogglePlayback,
    Seek,
}

/// Devices / Play On state. Session identifiers stay in this model and are
/// never rendered; only display names reach the page.
#[derive(Default)]
pub(crate) struct DevicesScreenState {
    sessions: Vec<RemoteSession>,
    load_state: LoadState,
    load_request: Option<u64>,
    load_error: Option<ErrorClass>,
    inflight: BTreeMap<String, Inflight>,
    feedback: BTreeMap<String, RowFeedback>,
    denied: BTreeSet<String>,
    /// A device vanished; the app issues exactly one list refresh.
    pending_refresh: bool,
    /// Last device the user focused. Display only: it is never turned into a
    /// command target without being present in the current list.
    selected_id: Option<String>,
    focus_row: usize,
    focus_col: usize,
    seek_draft: BTreeMap<String, i64>,
    notice: Option<Notice>,
}

impl DevicesScreenState {
    pub(crate) fn sessions(&self) -> &[RemoteSession] {
        &self.sessions
    }

    pub(crate) fn is_loading(&self) -> bool {
        self.load_state == LoadState::Loading
    }

    pub(crate) fn loaded(&self) -> bool {
        self.load_state == LoadState::Loaded
    }

    pub(crate) fn load_failed(&self) -> bool {
        self.load_state == LoadState::Failed
    }

    pub(crate) fn load_error(&self) -> Option<ErrorClass> {
        self.load_error
    }

    pub(crate) fn notice(&self) -> Option<Notice> {
        self.notice
    }

    pub(crate) fn feedback(&self, target: &str) -> Option<RowFeedback> {
        self.feedback.get(target).copied()
    }

    pub(crate) fn is_denied(&self, target: &str) -> bool {
        self.denied.contains(target)
    }

    pub(crate) fn command_in_flight(&self, target: &str) -> bool {
        self.inflight.contains_key(target)
    }

    /// What the in-flight command on `target` is doing, for the row's chip.
    pub(crate) fn inflight_label(&self, target: &str) -> Option<&'static str> {
        self.inflight.get(target).map(|entry| match entry.kind {
            RemoteControlKind::PlayItem => "Starting playback…",
            RemoteControlKind::Pause => "Pausing…",
            RemoteControlKind::Resume => "Resuming…",
            RemoteControlKind::Stop => "Stopping…",
            RemoteControlKind::NextTrack => "Skipping next…",
            RemoteControlKind::PreviousTrack => "Skipping previous…",
            RemoteControlKind::Seek => "Seeking…",
            RemoteControlKind::SetVolume => "Setting volume…",
            RemoteControlKind::ToggleMute => "Toggling mute…",
            RemoteControlKind::SendMessage => "Sending message…",
        })
    }

    pub(crate) fn selected_id(&self) -> Option<&str> {
        self.selected_id.as_deref()
    }

    pub(crate) fn focus_position(&self) -> (usize, usize) {
        (self.focus_row, self.focus_col)
    }

    /// Start one list request. The previous list stays visible while it loads.
    pub(crate) fn begin_list(&mut self, request_id: u64) {
        self.load_request = Some(request_id);
        self.load_state = LoadState::Loading;
        self.load_error = None;
    }

    /// Accept the list answered by `request_id`. A stale answer changes nothing.
    pub(crate) fn list_loaded(&mut self, request_id: u64, sessions: Vec<RemoteSession>) -> bool {
        if self.load_request != Some(request_id) {
            return false;
        }
        self.load_request = None;
        self.load_state = LoadState::Loaded;
        self.load_error = None;
        self.sessions = sessions
            .into_iter()
            .filter(|session| !session.id.is_empty())
            .take(jellyfin_api::MAX_REMOTE_SESSIONS)
            .collect();
        let present: BTreeSet<&str> = self.sessions.iter().map(|s| s.id.as_str()).collect();
        // In-flight commands are kept: their completion is still the only event
        // that may re-enable that target, even if it dropped out of this list.
        self.feedback.retain(|id, _| present.contains(id.as_str()));
        self.denied.retain(|id| present.contains(id.as_str()));
        self.seek_draft
            .retain(|id, _| present.contains(id.as_str()));
        if self
            .selected_id
            .as_deref()
            .is_some_and(|id| !present.contains(id))
        {
            self.selected_id = None;
        }
        self.notice = None;
        self.clamp_focus();
        true
    }

    /// Record a failed list request. The last list is kept.
    pub(crate) fn list_failed(&mut self, request_id: u64, error: ErrorClass) -> bool {
        if self.load_request != Some(request_id) {
            return false;
        }
        self.load_request = None;
        self.load_state = LoadState::Failed;
        self.load_error = Some(error);
        true
    }

    /// Submit-command gate. The target must come from the last loaded list, be
    /// controllable, not denied and have no command in flight.
    pub(crate) fn begin_command(
        &mut self,
        request_id: u64,
        target: &str,
        kind: RemoteControlKind,
    ) -> bool {
        let Some(session) = self.sessions.iter().find(|session| session.id == target) else {
            return false;
        };
        if !session.controllable()
            || self.denied.contains(target)
            || self.inflight.contains_key(target)
        {
            return false;
        }
        if self
            .inflight
            .values()
            .any(|entry| entry.request_id == request_id)
        {
            return false;
        }
        self.inflight
            .insert(target.to_owned(), Inflight { request_id, kind });
        self.feedback.remove(target);
        self.notice = None;
        true
    }

    /// Resolve one command. Only the matching `(request_id, target)` pair is
    /// accepted, so a result from an abandoned profile cannot clear a newer one.
    pub(crate) fn command_finished(
        &mut self,
        request_id: u64,
        target: &str,
        result: Result<(), ErrorClass>,
    ) -> bool {
        let Some(entry) = self.inflight.get(target) else {
            return false;
        };
        if entry.request_id != request_id {
            return false;
        }
        self.inflight.remove(target);
        match result {
            Ok(()) => {
                self.feedback.insert(target.to_owned(), RowFeedback::Sent);
            }
            Err(error) => self.apply_command_error(target, error),
        }
        true
    }

    fn apply_command_error(&mut self, target: &str, error: ErrorClass) {
        match error {
            ErrorClass::NotFound => {
                self.sessions.retain(|session| session.id != target);
                self.feedback.remove(target);
                self.denied.remove(target);
                self.seek_draft.remove(target);
                if self.selected_id.as_deref() == Some(target) {
                    self.selected_id = None;
                }
                self.notice = Some(Notice::DeviceGone);
                // One refresh, and only when no refresh is already running.
                if self.load_state != LoadState::Loading {
                    self.pending_refresh = true;
                }
                self.clamp_focus();
            }
            ErrorClass::Forbidden => {
                self.denied.insert(target.to_owned());
                self.feedback
                    .insert(target.to_owned(), RowFeedback::NotAllowed);
            }
            ErrorClass::AuthExpired => {
                self.feedback
                    .insert(target.to_owned(), RowFeedback::SignInAgain);
                self.notice = Some(Notice::SignInAgain);
            }
            ErrorClass::Offline | ErrorClass::Timeout | ErrorClass::ServerUnavailable => {
                self.feedback
                    .insert(target.to_owned(), RowFeedback::Unavailable);
                self.notice = Some(Notice::Unavailable);
            }
            _ => {
                self.feedback
                    .insert(target.to_owned(), RowFeedback::CouldNotSend);
                self.notice = Some(Notice::CouldNotSend);
            }
        }
    }

    /// Whether a vanished device asked for one refresh. Consumed by the caller.
    pub(crate) fn take_pending_refresh(&mut self) -> bool {
        std::mem::take(&mut self.pending_refresh)
    }

    /// Drop every row, command and selection. Used at each profile/session
    /// boundary so no command from the previous profile can be shown or re-sent.
    pub(crate) fn reset(&mut self) {
        *self = Self::default();
    }

    pub(crate) fn select(&mut self, target: &str) {
        if self.sessions.iter().any(|session| session.id == target) {
            self.selected_id = Some(target.to_owned());
        }
    }

    /// The identifier to remember for `target`: the server's persistent `DeviceId`, or the
    /// session id when the server omits it.
    pub(crate) fn persistent_id(&self, target: &str) -> Option<String> {
        let session = self.sessions.iter().find(|session| session.id == target)?;
        let device_id = session
            .device_id
            .as_deref()
            .filter(|device_id| !device_id.is_empty());
        Some(device_id.unwrap_or(session.id.as_str()).to_owned())
    }

    /// Select the row matching a remembered identifier: the persistent `DeviceId` first,
    /// then the session id. Returns whether a row was selected.
    pub(crate) fn select_remembered(&mut self, remembered: &str) -> bool {
        let matched = self
            .sessions
            .iter()
            .find(|session| session.device_id.as_deref() == Some(remembered))
            .or_else(|| {
                self.sessions
                    .iter()
                    .find(|session| session.id == remembered)
            })
            .map(|session| session.id.clone());
        match matched {
            Some(id) => {
                self.selected_id = Some(id);
                true
            }
            None => false,
        }
    }

    pub(crate) fn clamp_focus(&mut self) {
        if self.sessions.is_empty() {
            self.focus_row = 0;
            self.focus_col = 0;
            return;
        }
        self.focus_row = self.focus_row.min(self.sessions.len() - 1);
        self.focus_col = self.focus_col.min(MAX_ACTIONS_PER_ROW.saturating_sub(1));
    }

    /// The controls currently offered, in draw order. A row without actions
    /// still has one target so it can be selected from a remote.
    pub(crate) fn focus_targets(&self, play_item: bool) -> Vec<FocusTarget> {
        let mut targets = Vec::new();
        for (row, session) in self.sessions.iter().enumerate() {
            let mut actions = Vec::new();
            if session.controllable() {
                if play_item {
                    actions.push(DeviceAction::PlayItem);
                }
                if session.now_playing.is_some() {
                    actions.push(DeviceAction::TogglePlayback);
                }
                if Self::can_seek(session) {
                    actions.push(DeviceAction::Seek);
                }
            }
            if actions.is_empty() {
                targets.push(FocusTarget {
                    row,
                    col: 0,
                    action: None,
                });
            } else {
                for (col, action) in actions.into_iter().enumerate() {
                    targets.push(FocusTarget {
                        row,
                        col,
                        action: Some(action),
                    });
                }
            }
        }
        targets
    }

    /// Move the focus ring over `targets`. Returns whether it moved.
    pub(crate) fn move_focus(&mut self, action: NavAction, targets: &[FocusTarget]) -> bool {
        if targets.is_empty() {
            return false;
        }
        let last_row = targets.iter().map(|target| target.row).max().unwrap_or(0);
        let columns = |row: usize| targets.iter().filter(|target| target.row == row).count();
        let before = (self.focus_row, self.focus_col);
        match action {
            NavAction::Up => {
                if self.focus_row > 0 {
                    self.focus_row -= 1;
                }
            }
            NavAction::Down => {
                if self.focus_row < last_row {
                    self.focus_row += 1;
                }
            }
            NavAction::Left => {
                if self.focus_col > 0 {
                    self.focus_col -= 1;
                }
            }
            NavAction::Right => {
                if self.focus_col + 1 < columns(self.focus_row) {
                    self.focus_col += 1;
                }
            }
            _ => return false,
        }
        self.focus_col = self
            .focus_col
            .min(columns(self.focus_row).saturating_sub(1));
        if (self.focus_row, self.focus_col) != before {
            self.selected_id = targets
                .iter()
                .find(|target| target.row == self.focus_row && target.col == self.focus_col)
                .and_then(|target| self.sessions.get(target.row))
                .map(|session| session.id.clone());
            true
        } else {
            false
        }
    }

    pub(crate) fn focused_target(&self, targets: &[FocusTarget]) -> Option<FocusTarget> {
        targets
            .iter()
            .find(|target| target.row == self.focus_row && target.col == self.focus_col)
            .cloned()
    }

    pub(crate) fn can_seek(session: &RemoteSession) -> bool {
        session.controllable()
            && session.play_state.as_ref().and_then(|state| state.can_seek) == Some(true)
    }

    pub(crate) fn seek_max_ticks(session: &RemoteSession) -> i64 {
        if let Some(run_time) = session
            .now_playing
            .as_ref()
            .and_then(|now| now.run_time_ticks)
            .filter(|ticks| *ticks > 0)
        {
            return run_time;
        }
        let position = session
            .play_state
            .as_ref()
            .and_then(|state| state.position_ticks)
            .unwrap_or(0)
            .max(0);
        position.saturating_add(SEEK_FALLBACK_WINDOW_TICKS)
    }

    /// The row's seek draft, clamped to the current run time. The draft starts
    /// at the remote position.
    pub(crate) fn seek_draft_ticks(&mut self, session: &RemoteSession) -> i64 {
        let max = Self::seek_max_ticks(session);
        let position = session
            .play_state
            .as_ref()
            .and_then(|state| state.position_ticks)
            .unwrap_or(0);
        let draft = self
            .seek_draft
            .entry(session.id.clone())
            .or_insert(position);
        *draft = (*draft).clamp(0, max);
        *draft
    }

    pub(crate) fn set_seek_draft(&mut self, target: &str, ticks: i64) {
        self.seek_draft.insert(target.to_owned(), ticks.max(0));
    }

    pub(crate) fn nudge_seek(&mut self, session: &RemoteSession, delta: i64) {
        let current = self.seek_draft_ticks(session);
        let max = Self::seek_max_ticks(session);
        self.set_seek_draft(&session.id, current.saturating_add(delta).clamp(0, max));
    }

    pub(crate) fn toggle_label(session: &RemoteSession) -> &'static str {
        if Self::is_paused(session) {
            "Resume"
        } else {
            "Pause"
        }
    }

    pub(crate) fn toggle_action(session: &RemoteSession) -> RemoteControlAction {
        if Self::is_paused(session) {
            RemoteControlAction::Resume
        } else {
            RemoteControlAction::Pause
        }
    }

    fn is_paused(session: &RemoteSession) -> bool {
        session
            .play_state
            .as_ref()
            .and_then(|state| state.is_paused)
            == Some(true)
    }
}

/// The most action columns one row can offer.
const MAX_ACTIONS_PER_ROW: usize = 3;

fn format_ticks(ticks: i64) -> String {
    let seconds = (ticks.max(0) / TICKS_PER_SECOND).max(0);
    format!("{}:{:02}", seconds / 60, seconds % 60)
}

fn decode_device_name(raw: &str) -> String {
    let bytes = raw.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'+' => {
                out.push(b' ');
                i += 1;
            }
            b'%' if i + 2 < bytes.len() => {
                if let (Ok(hi), Ok(lo)) = (
                    std::str::from_utf8(&bytes[i + 1..i + 2]),
                    std::str::from_utf8(&bytes[i + 2..i + 3]),
                ) && let (Ok(h), Ok(l)) =
                    (u8::from_str_radix(hi, 16), u8::from_str_radix(lo, 16))
                {
                    out.push((h << 4) | l);
                    i += 3;
                    continue;
                }
                out.push(b'%');
                i += 1;
            }
            byte => {
                out.push(byte);
                i += 1;
            }
        }
    }
    String::from_utf8(out).unwrap_or_else(|_| raw.replace('+', " "))
}

fn display_name(session: &RemoteSession) -> String {
    let raw = session
        .device_name
        .as_deref()
        .filter(|name| !name.trim().is_empty())
        .or_else(|| {
            session
                .client
                .as_deref()
                .filter(|client| !client.trim().is_empty())
        })
        .unwrap_or("Unknown device");
    decode_device_name(raw)
}

fn now_playing_label(session: &RemoteSession) -> Option<String> {
    let now = session.now_playing.as_ref()?;
    let name = now.name.as_deref().filter(|name| !name.trim().is_empty())?;
    let mut label = match now.kind.as_deref().filter(|kind| !kind.is_empty()) {
        Some(kind) => format!("{name} ({kind})"),
        None => name.to_owned(),
    };
    if DevicesScreenState::is_paused(session) {
        label.push_str(" · Paused");
    }
    if let Some(position) = session
        .play_state
        .as_ref()
        .and_then(|state| state.position_ticks)
    {
        label.push_str(&format!(" · {}", format_ticks(position)));
        if let Some(run_time) = now.run_time_ticks {
            label.push_str(&format!(" / {}", format_ticks(run_time)));
        }
    }
    Some(label)
}

fn online_badge(ui: &mut egui::Ui, session: &RemoteSession, colors: Palette) {
    let (text, dot, fill) = match session.is_active {
        Some(true) => (
            "Online",
            colors.success,
            Color32::from_rgba_unmultiplied(
                colors.success.r(),
                colors.success.g(),
                colors.success.b(),
                26,
            ),
        ),
        Some(false) => ("Offline", colors.muted, colors.raised),
        None => ("Unknown", colors.muted, colors.raised),
    };
    egui::Frame::new()
        .fill(fill)
        .stroke(egui::Stroke::new(1.0, dot.gamma_multiply(0.35)))
        .corner_radius(egui::CornerRadius::same(12))
        .inner_margin(egui::Margin::symmetric(10, 4))
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 6.0;
                let (dot_rect, _) =
                    ui.allocate_exact_size(egui::vec2(7.0, 7.0), egui::Sense::hover());
                ui.painter().circle_filled(dot_rect.center(), 3.5, dot);
                ui.label(RichText::new(text).size(11.5).strong().color(dot));
            });
        });
}

pub(crate) fn show(
    ui: &mut egui::Ui,
    app: &mut KattriApp,
    colors: Palette,
    gamepad_actions: &mut Vec<NavAction>,
) {
    // The TV remote emits real keys. Keep the controller matrix only for
    // separately polled gamepads, which do not emit egui key events.
    let native_focus = app.tv_mode && {
        let mode = ui.make_persistent_id("devices-gamepad");
        let key = ui.input(|i| {
            i.events
                .iter()
                .any(|event| matches!(event, egui::Event::Key { pressed: true, .. }))
        });
        if key || !gamepad_actions.is_empty() {
            ui.data_mut(|data| data.insert_temp(mode, !key));
        }
        !ui.data(|data| data.get_temp::<bool>(mode).unwrap_or_default())
    };
    if app.tv_mode
        && !native_focus
        && !ui.ctx().text_edit_focused()
        && !egui::Popup::is_any_open(ui.ctx())
        && let Some(id) = ui.memory(|m| m.focused())
    {
        ui.memory_mut(|m| m.surrender_focus(id));
    }
    let mut refresh_button = None;
    ui.horizontal(|ui| {
        ui.vertical(|ui| {
            ui.label(
                RichText::new("Devices")
                    .size(28.0)
                    .strong()
                    .color(colors.text),
            );
            ui.label(
                RichText::new("Control another Jellyfin session, or play the selected item on it.")
                    .size(13.0)
                    .color(colors.muted),
            );
        });
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            let refresh = ui.add_enabled(
                !app.devices.is_loading(),
                egui::Button::new(
                    RichText::new(if app.devices.is_loading() {
                        "Refreshing…"
                    } else {
                        "Refresh"
                    })
                    .size(13.0)
                    .strong(),
                )
                .corner_radius(egui::CornerRadius::same(18))
                .min_size(egui::vec2(96.0, 34.0)),
            );
            if native_focus
                && refresh.enabled()
                && ui.memory(|m| m.focused().is_none() && m.top_modal_layer().is_none())
                && !egui::Popup::is_any_open(ui.ctx())
            {
                refresh.request_focus();
            }
            if refresh.clicked() {
                app.request_remote_sessions();
            }
            refresh_button = Some(refresh);
            if app.devices.is_loading() {
                ui.spinner();
            }
        });
    });
    ui.add_space(16.0);

    if let Some(notice) = app.devices.notice() {
        ui.add_space(6.0);
        ui.colored_label(colors.warning, notice.message());
    }
    if let Some(error) = app.devices.load_error() {
        ui.add_space(6.0);
        ui.colored_label(
            colors.danger,
            format!("Could not load devices: {}", super::status::message(error)),
        );
    }

    ui.add_space(10.0);
    let sessions = app.devices.sessions().to_vec();
    if sessions.is_empty() {
        if app.devices.is_loading() {
            ui.horizontal(|ui| {
                ui.spinner();
                ui.label(RichText::new("Loading devices…").color(colors.muted));
            });
        } else if app.devices.load_failed() {
            if ui.button("Try again").clicked() {
                app.request_remote_sessions();
            }
        } else if app.devices.loaded() {
            super::centered_empty_state(
                ui,
                colors,
                "No other devices",
                "Open Jellyfin on another device, then choose Refresh.",
            );
        } else {
            ui.label(
                RichText::new("Choose Refresh to find other Jellyfin sessions.")
                    .color(colors.muted),
            );
        }
        return;
    }

    let remote_item_title = app.remote_play_item_title().map(str::to_owned);
    let play_item_available = remote_item_title.is_some();
    if let Some(title) = remote_item_title {
        ui.label(
            RichText::new(format!("Selected item: {title}"))
                .small()
                .color(colors.muted),
        );
        ui.add_space(6.0);
    }
    let targets = app.devices.focus_targets(play_item_available);
    let mut slider_focused = false;
    // Refresh sits on the far right. Spatial navigation cannot always find
    // the first session's buttons on the opposite side of a wide screen.
    let mut first_action = None;
    let mut action_button = |ui: &mut egui::Ui, colors, focused, enabled, label: &str| {
        let response = action_button(ui, colors, focused, enabled, label);
        if native_focus && response.enabled() && first_action.is_none() {
            first_action = Some(response.clone());
        }
        response
    };

    egui::ScrollArea::vertical()
        .id_salt("devices_sessions")
        .auto_shrink([false, false])
        .show(ui, |ui| {
            for (index, session) in sessions.iter().enumerate() {
                let target = session.id.clone();
                let in_flight = app.devices.command_in_flight(&target);
                let denied = app.devices.is_denied(&target);
                let controllable = session.controllable() && !denied;
                let feedback = app.devices.feedback(&target);
                egui::Frame::new()
                    .fill(colors.surface())
                    .stroke(colors.rim())
                    .corner_radius(egui::CornerRadius::same(14))
                    .inner_margin(egui::Margin::symmetric(20, 16))
                    .show(ui, |ui| {
                        ui.set_min_width(ui.available_width());
                        ui.horizontal(|ui| {
                            let dname = display_name(session);
                            let initials: String = dname
                                .split_whitespace()
                                .filter_map(|w| w.chars().next())
                                .take(2)
                                .collect::<String>()
                                .to_uppercase();
                            let (tile, _) = ui
                                .allocate_exact_size(egui::vec2(44.0, 44.0), egui::Sense::hover());
                            ui.painter().rect_filled(
                                tile,
                                egui::CornerRadius::same(10),
                                colors.raised,
                            );
                            ui.painter().text(
                                tile.center(),
                                egui::Align2::CENTER_CENTER,
                                if initials.is_empty() { "DV" } else { &initials },
                                egui::FontId::proportional(14.0),
                                colors.text,
                            );
                            ui.add_space(12.0);
                            ui.vertical(|ui| {
                                ui.label(
                                    RichText::new(dname).size(16.5).strong().color(colors.text),
                                );
                                let mut details = Vec::new();
                                if let Some(client) = session
                                    .client
                                    .as_deref()
                                    .filter(|client| !client.trim().is_empty())
                                {
                                    details.push(client.to_owned());
                                }
                                if let Some(user) = session
                                    .user_name
                                    .as_deref()
                                    .filter(|user| !user.trim().is_empty())
                                {
                                    details.push(user.to_owned());
                                }
                                if !details.is_empty() {
                                    ui.label(
                                        RichText::new(details.join(" · "))
                                            .size(12.5)
                                            .color(colors.muted),
                                    );
                                }
                                if app.devices.selected_id() == Some(target.as_str()) {
                                    ui.label(
                                        RichText::new("Selected").small().color(colors.accent),
                                    );
                                }
                            });
                            ui.with_layout(
                                egui::Layout::right_to_left(egui::Align::Center),
                                |ui| online_badge(ui, session, colors),
                            );
                        });

                        ui.add_space(10.0);
                        if let Some(playing) = now_playing_label(session) {
                            ui.label(
                                RichText::new(playing)
                                    .size(13.0)
                                    .strong()
                                    .color(colors.text),
                            );
                            if DevicesScreenState::can_seek(session) {
                                let max = DevicesScreenState::seek_max_ticks(session);
                                let pos = app.devices.seek_draft_ticks(session);
                                let frac = if max > 0 {
                                    (pos as f32 / max as f32).clamp(0.0, 1.0)
                                } else {
                                    0.0
                                };
                                ui.add_space(4.0);
                                let bar_w = ui.available_width().min(420.0);
                                let (bar_rect, _) = ui.allocate_exact_size(
                                    egui::vec2(bar_w, 5.0),
                                    egui::Sense::hover(),
                                );
                                ui.painter().rect_filled(
                                    bar_rect,
                                    egui::CornerRadius::same(3),
                                    colors.raised,
                                );
                                let fill_rect = egui::Rect::from_min_size(
                                    bar_rect.min,
                                    egui::vec2(bar_rect.width() * frac, bar_rect.height()),
                                );
                                ui.painter().rect_filled(
                                    fill_rect,
                                    egui::CornerRadius::same(3),
                                    colors.accent,
                                );
                            }
                        } else {
                            ui.label(
                                RichText::new("Nothing playing")
                                    .size(12.5)
                                    .color(colors.muted),
                            );
                        }

                        ui.add_space(10.0);
                        ui.horizontal_wrapped(|ui| {
                            let mut col = 0;
                            let focus = app.devices.focus_position();
                            let focused = |col: usize| !native_focus && focus == (index, col);
                            if session.controllable() && play_item_available {
                                let response = action_button(
                                    ui,
                                    colors,
                                    focused(col),
                                    controllable && !in_flight,
                                    "Play selected item",
                                );
                                if response.clicked() {
                                    app.play_remote_item_on_session(target.clone());
                                }
                                col += 1;
                            }
                            if session.controllable() && session.now_playing.is_some() {
                                if action_button(
                                    ui,
                                    colors,
                                    false,
                                    controllable && !in_flight,
                                    "Prev",
                                )
                                .clicked()
                                {
                                    app.send_remote_control(
                                        target.clone(),
                                        RemoteControlAction::PreviousTrack,
                                    );
                                }
                                let response = action_button(
                                    ui,
                                    colors,
                                    focused(col),
                                    controllable && !in_flight,
                                    DevicesScreenState::toggle_label(session),
                                );
                                if response.clicked() {
                                    app.send_remote_control(
                                        target.clone(),
                                        DevicesScreenState::toggle_action(session),
                                    );
                                }
                                if action_button(
                                    ui,
                                    colors,
                                    false,
                                    controllable && !in_flight,
                                    "Stop",
                                )
                                .clicked()
                                {
                                    app.send_remote_control(
                                        target.clone(),
                                        RemoteControlAction::Stop,
                                    );
                                }
                                if action_button(
                                    ui,
                                    colors,
                                    false,
                                    controllable && !in_flight,
                                    "Next",
                                )
                                .clicked()
                                {
                                    app.send_remote_control(
                                        target.clone(),
                                        RemoteControlAction::NextTrack,
                                    );
                                }
                                col += 1;
                            }
                            if DevicesScreenState::can_seek(session) {
                                let max = DevicesScreenState::seek_max_ticks(session);
                                let mut draft = app.devices.seek_draft_ticks(session);
                                let slider = ui.add_enabled(
                                    controllable && !in_flight,
                                    egui::Slider::new(&mut draft, 0..=max).show_value(false),
                                );
                                slider_focused |= slider.has_focus();
                                if slider.changed() {
                                    app.devices.set_seek_draft(&target, draft);
                                }
                                ui.label(
                                    RichText::new(format!(
                                        "{} / {}",
                                        format_ticks(draft),
                                        format_ticks(max)
                                    ))
                                    .small()
                                    .color(colors.muted),
                                );
                                let response = action_button(
                                    ui,
                                    colors,
                                    focused(col),
                                    controllable && !in_flight,
                                    "Seek",
                                );
                                if response.clicked() {
                                    app.send_remote_control(
                                        target.clone(),
                                        RemoteControlAction::Seek {
                                            position: JellyfinTicks::from_ticks(draft),
                                        },
                                    );
                                }
                            }
                            if !session.controllable() {
                                ui.label(
                                    RichText::new("This device cannot be controlled")
                                        .small()
                                        .color(colors.muted),
                                );
                            } else if denied {
                                ui.label(
                                    RichText::new("Not allowed by the server")
                                        .small()
                                        .color(colors.muted),
                                );
                            }
                            if let Some(label) = app.devices.inflight_label(&target) {
                                ui.spinner();
                                ui.label(RichText::new(label).small().color(colors.muted));
                            }
                            if let Some(feedback) = feedback {
                                ui.label(
                                    RichText::new(feedback.label())
                                        .small()
                                        .color(feedback.color(colors)),
                                );
                            }
                        });

                        if session.controllable() && !denied {
                            ui.add_space(10.0);
                            ui.horizontal_wrapped(|ui| {
                                ui.spacing_mut().item_spacing.x = 8.0;
                                let is_muted = session
                                    .play_state
                                    .as_ref()
                                    .and_then(|s| s.is_muted)
                                    .unwrap_or(false);
                                if action_button(
                                    ui,
                                    colors,
                                    false,
                                    !in_flight,
                                    if is_muted { "Unmute" } else { "Mute" },
                                )
                                .clicked()
                                {
                                    app.send_remote_control(
                                        target.clone(),
                                        RemoteControlAction::ToggleMute,
                                    );
                                }
                                let vol_id = ui.scope_id().with(("device_vol", &target));
                                let server_vol = session
                                    .play_state
                                    .as_ref()
                                    .and_then(|s| s.volume_level)
                                    .unwrap_or(100)
                                    .clamp(0, 100)
                                    as u8;
                                let mut vol = ui
                                    .ctx()
                                    .data_mut(|d| d.get_temp::<u8>(vol_id))
                                    .unwrap_or(server_vol);
                                let vol_slider = ui.add_enabled(
                                    !in_flight,
                                    egui::Slider::new(&mut vol, 0..=100)
                                        .suffix("%")
                                        .text("Volume"),
                                );
                                slider_focused |= vol_slider.has_focus();
                                if vol_slider.changed() {
                                    ui.ctx().data_mut(|d| d.insert_temp(vol_id, vol));
                                }
                                if vol_slider.drag_stopped()
                                    || (vol_slider.lost_focus() && vol != server_vol)
                                {
                                    app.send_remote_control(
                                        target.clone(),
                                        RemoteControlAction::SetVolume { volume: vol },
                                    );
                                }

                                ui.add_space(8.0);
                                let msg_id = ui.scope_id().with(("device_msg", &target));
                                let mut msg = ui
                                    .ctx()
                                    .data_mut(|d| d.get_temp::<String>(msg_id))
                                    .unwrap_or_default();
                                let msg_edit = ui.add_enabled(
                                    !in_flight,
                                    egui::TextEdit::singleline(&mut msg)
                                        .desired_width(180.0)
                                        .hint_text("Send message to screen…"),
                                );
                                if msg_edit.changed() {
                                    ui.ctx().data_mut(|d| d.insert_temp(msg_id, msg.clone()));
                                }
                                let send_clicked = action_button(
                                    ui,
                                    colors,
                                    false,
                                    !in_flight && !msg.trim().is_empty(),
                                    "Send",
                                )
                                .clicked()
                                    || (msg_edit.lost_focus()
                                        && ui.input(|i| i.key_pressed(egui::Key::Enter))
                                        && !msg.trim().is_empty());
                                if send_clicked {
                                    let text = msg.trim().to_owned();
                                    ui.ctx().data_mut(|d| d.insert_temp(msg_id, String::new()));
                                    app.send_remote_control(
                                        target.clone(),
                                        RemoteControlAction::SendMessage {
                                            header: "Jetfin".to_owned(),
                                            text,
                                        },
                                    );
                                }
                            });

                            let quick_picks: Vec<(String, String)> = app
                                .home
                                .media()
                                .take(4)
                                .map(|item| (item.id.clone(), item.title.clone()))
                                .collect();
                            if !quick_picks.is_empty() {
                                ui.add_space(8.0);
                                ui.horizontal_wrapped(|ui| {
                                    ui.spacing_mut().item_spacing.x = 6.0;
                                    ui.label(
                                        RichText::new("Quick cast:").small().color(colors.muted),
                                    );
                                    for (item_id, item_title) in quick_picks {
                                        let short: String = item_title.chars().take(26).collect();
                                        let label = if item_title.chars().count() > 26 {
                                            format!("{short}…")
                                        } else {
                                            short
                                        };
                                        if action_button(ui, colors, false, !in_flight, &label)
                                            .clicked()
                                        {
                                            app.send_remote_control(
                                                target.clone(),
                                                RemoteControlAction::PlayItem {
                                                    item_id,
                                                    start_position_ticks: None,
                                                },
                                            );
                                        }
                                    }
                                });
                            }
                        }
                    });
                ui.add_space(12.0);
            }
        });

    // Android delivers D-pad keys to egui. The smaller controller matrix omits
    // e.g. Stop and Mute, and would also activate Pause on the same press.
    if native_focus {
        if let (Some(refresh), Some(first)) = (refresh_button, first_action)
            && refresh.enabled()
            && !egui::Popup::is_any_open(ui.ctx())
            && ui.memory(|m| m.top_modal_layer().is_none())
        {
            let arrow = |key| ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, key));
            if refresh.has_focus() && arrow(egui::Key::ArrowDown) {
                super::focus_destination(&first);
                first.scroll_to_me(None);
            } else if first.has_focus() && arrow(egui::Key::ArrowUp) {
                super::focus_destination(&refresh);
            }
        }
        return;
    }
    if !ui.ctx().text_edit_focused() && !egui::Popup::is_any_open(ui.ctx()) && !slider_focused {
        let accepted = [
            NavAction::Left,
            NavAction::Right,
            NavAction::Up,
            NavAction::Down,
            NavAction::Select,
        ];
        let action = crate::input::take_action(
            ui.ctx(),
            &accepted,
            app.settings.settings().input.key_repeat,
        )
        .or_else(|| super::take_gamepad_action(gamepad_actions, &accepted));
        if let Some(action) = action {
            let focused = app.devices.focused_target(&targets);
            match action {
                NavAction::Select => {
                    if let Some(focused) = focused {
                        activate(app, &sessions, focused);
                    }
                }
                NavAction::Left | NavAction::Right
                    if focused
                        .as_ref()
                        .is_some_and(|target| target.action == Some(DeviceAction::Seek)) =>
                {
                    if let Some(session) = focused.and_then(|target| sessions.get(target.row)) {
                        let delta = if action == NavAction::Left {
                            -SEEK_STEP_TICKS
                        } else {
                            SEEK_STEP_TICKS
                        };
                        app.devices.nudge_seek(session, delta);
                    }
                }
                action => {
                    app.devices.move_focus(action, &targets);
                }
            }
            ui.ctx().request_repaint();
        }
    }
}

fn activate(app: &mut KattriApp, sessions: &[RemoteSession], target: FocusTarget) {
    let Some(session) = sessions.get(target.row) else {
        return;
    };
    let target_id = session.id.clone();
    match target.action {
        Some(DeviceAction::PlayItem) => app.play_remote_item_on_session(target_id),
        Some(DeviceAction::TogglePlayback) => {
            app.send_remote_control(target_id, DevicesScreenState::toggle_action(session));
        }
        Some(DeviceAction::Seek) => {
            let ticks = app.devices.seek_draft_ticks(session);
            app.send_remote_control(
                target_id,
                RemoteControlAction::Seek {
                    position: JellyfinTicks::from_ticks(ticks),
                },
            );
        }
        None => app.devices.select(&target_id),
    }
}

fn action_button(
    ui: &mut egui::Ui,
    colors: Palette,
    focused: bool,
    enabled: bool,
    label: &str,
) -> egui::Response {
    let response = ui.add_enabled(enabled, egui::Button::new(label));
    if focused {
        ui.painter().rect_stroke(
            response.rect.expand(2.0),
            theme::corner_radius(theme::RADIUS_CONTROL),
            egui::Stroke::new(theme::FOCUS_RING_WIDTH, colors.focus),
            egui::StrokeKind::Outside,
        );
    }
    response
}

#[cfg(test)]
mod tests {
    use super::{
        DeviceAction, DevicesScreenState, Notice, RowFeedback, SEEK_FALLBACK_WINDOW_TICKS,
        format_ticks,
    };
    use crate::worker::{RemoteControlAction, RemoteControlKind};
    use jellyfin_api::{ErrorClass, RemoteNowPlaying, RemotePlayState, RemoteSession};
    use kattri_client_core::focus::NavAction;

    fn remote_session(id: &str, controllable: bool) -> RemoteSession {
        RemoteSession {
            id: id.to_owned(),
            device_name: Some("Living Room TV".to_owned()),
            client: Some("Jetfin".to_owned()),
            supports_remote_control: Some(controllable),
            ..RemoteSession::default()
        }
    }

    fn playing_session(id: &str, paused: bool, can_seek: bool) -> RemoteSession {
        RemoteSession {
            now_playing: Some(RemoteNowPlaying {
                id: Some("item-1".to_owned()),
                name: Some("A movie".to_owned()),
                kind: Some("Movie".to_owned()),
                run_time_ticks: Some(60 * 60 * 10_000_000),
            }),
            play_state: Some(RemotePlayState {
                position_ticks: Some(5 * 60 * 10_000_000),
                is_paused: Some(paused),
                can_seek: Some(can_seek),
                ..RemotePlayState::default()
            }),
            ..remote_session(id, true)
        }
    }

    #[test]
    fn a_list_result_replaces_the_rows_and_a_stale_one_is_ignored() {
        let mut state = DevicesScreenState::default();
        state.begin_list(1);
        assert!(!state.list_loaded(0, vec![remote_session("old", true)]));
        assert!(state.sessions().is_empty());
        assert!(state.list_loaded(
            1,
            vec![remote_session("one", true), remote_session("two", true)]
        ));
        assert_eq!(state.sessions().len(), 2);
        assert!(state.loaded());
    }

    #[test]
    fn a_failed_list_keeps_the_last_rows() {
        let mut state = DevicesScreenState::default();
        state.begin_list(1);
        state.list_loaded(1, vec![remote_session("one", true)]);
        state.begin_list(2);
        assert!(state.list_failed(2, ErrorClass::Offline));
        assert_eq!(state.sessions().len(), 1);
        assert!(state.load_failed());
        assert_eq!(state.load_error(), Some(ErrorClass::Offline));
    }

    #[test]
    fn commands_only_target_a_controllable_session_from_the_last_list() {
        let mut state = DevicesScreenState::default();
        state.begin_list(1);
        state.list_loaded(
            1,
            vec![
                remote_session("controllable", true),
                remote_session("passive", false),
            ],
        );
        assert!(!state.begin_command(10, "missing", RemoteControlKind::Pause));
        assert!(!state.begin_command(11, "passive", RemoteControlKind::Pause));
        assert!(state.begin_command(12, "controllable", RemoteControlKind::Pause));
        assert!(state.command_in_flight("controllable"));
    }

    #[test]
    fn one_command_in_flight_per_target_and_each_request_is_used_once() {
        let mut state = DevicesScreenState::default();
        state.begin_list(1);
        state.list_loaded(
            1,
            vec![remote_session("one", true), remote_session("two", true)],
        );
        assert!(state.begin_command(20, "one", RemoteControlKind::Pause));
        assert!(!state.begin_command(21, "one", RemoteControlKind::Seek));
        assert!(state.begin_command(22, "two", RemoteControlKind::Pause));
        assert!(!state.begin_command(20, "two", RemoteControlKind::Pause));
    }

    #[test]
    fn a_stale_completion_does_not_clear_a_newer_command() {
        let mut state = DevicesScreenState::default();
        state.begin_list(1);
        state.list_loaded(1, vec![remote_session("one", true)]);
        assert!(state.begin_command(30, "one", RemoteControlKind::Pause));
        assert!(state.command_finished(30, "one", Ok(())));
        assert!(state.begin_command(31, "one", RemoteControlKind::Resume));
        // The old request's late duplicate must not resolve the new one.
        assert!(!state.command_finished(30, "one", Err(ErrorClass::NotFound)));
        assert!(state.command_in_flight("one"));
        assert!(state.sessions().len() == 1);
        assert!(state.command_finished(31, "one", Ok(())));
        assert_eq!(state.feedback("one"), Some(RowFeedback::Sent));
    }

    #[test]
    fn a_vanished_device_is_removed_and_asks_for_exactly_one_refresh() {
        let mut state = DevicesScreenState::default();
        state.begin_list(1);
        state.list_loaded(
            1,
            vec![remote_session("one", true), remote_session("two", true)],
        );
        state.begin_command(40, "one", RemoteControlKind::Pause);
        state.begin_command(41, "two", RemoteControlKind::Pause);
        assert!(state.command_finished(40, "one", Err(ErrorClass::NotFound)));
        assert!(state.command_finished(41, "two", Err(ErrorClass::NotFound)));
        assert!(state.sessions().is_empty());
        assert_eq!(state.notice(), Some(Notice::DeviceGone));
        assert!(state.take_pending_refresh());
        assert!(!state.take_pending_refresh());
    }

    #[test]
    fn a_vanished_device_while_refreshing_does_not_queue_another_refresh() {
        let mut state = DevicesScreenState::default();
        state.begin_list(1);
        state.list_loaded(1, vec![remote_session("one", true)]);
        state.begin_command(40, "one", RemoteControlKind::Pause);
        state.begin_list(2);
        assert!(state.command_finished(40, "one", Err(ErrorClass::NotFound)));
        assert!(!state.take_pending_refresh());
    }

    #[test]
    fn a_forbidden_command_disables_its_row_and_keeps_it() {
        let mut state = DevicesScreenState::default();
        state.begin_list(1);
        state.list_loaded(1, vec![remote_session("one", true)]);
        state.begin_command(50, "one", RemoteControlKind::Pause);
        assert!(state.command_finished(50, "one", Err(ErrorClass::Forbidden)));
        assert_eq!(state.sessions().len(), 1);
        assert!(state.is_denied("one"));
        assert_eq!(state.feedback("one"), Some(RowFeedback::NotAllowed));
        assert!(!state.begin_command(51, "one", RemoteControlKind::Pause));
    }

    #[test]
    fn auth_expiry_keeps_the_list_and_points_at_signing_in() {
        let mut state = DevicesScreenState::default();
        state.begin_list(1);
        state.list_loaded(1, vec![remote_session("one", true)]);
        state.begin_command(60, "one", RemoteControlKind::Pause);
        assert!(state.command_finished(60, "one", Err(ErrorClass::AuthExpired)));
        assert_eq!(state.sessions().len(), 1);
        assert_eq!(state.notice(), Some(Notice::SignInAgain));
    }

    #[test]
    fn an_unavailable_server_is_reported_without_an_automatic_retry() {
        let mut state = DevicesScreenState::default();
        state.begin_list(1);
        state.list_loaded(1, vec![remote_session("one", true)]);
        state.begin_command(70, "one", RemoteControlKind::Pause);
        assert!(state.command_finished(70, "one", Err(ErrorClass::ServerUnavailable)));
        assert_eq!(state.feedback("one"), Some(RowFeedback::Unavailable));
        assert!(!state.take_pending_refresh());
        assert!(!state.command_in_flight("one"));
        assert!(state.begin_command(71, "one", RemoteControlKind::Pause));
    }

    #[test]
    fn repeated_failures_replace_one_feedback_entry_per_row() {
        let mut state = DevicesScreenState::default();
        state.begin_list(1);
        state.list_loaded(1, vec![remote_session("one", true)]);
        for request in 80..85 {
            state.begin_command(request, "one", RemoteControlKind::Pause);
            state.command_finished(request, "one", Err(ErrorClass::Unexpected));
        }
        assert_eq!(state.feedback.len(), 1);
        assert_eq!(state.feedback("one"), Some(RowFeedback::CouldNotSend));
        assert_eq!(state.notice(), Some(Notice::CouldNotSend));
    }

    #[test]
    fn seek_is_offered_only_when_reported_and_clamped_to_the_run_time() {
        let seekable = playing_session("one", false, true);
        let unseekable = playing_session("two", false, false);
        assert!(DevicesScreenState::can_seek(&seekable));
        assert!(!DevicesScreenState::can_seek(&unseekable));

        let mut state = DevicesScreenState::default();
        assert_eq!(state.seek_draft_ticks(&seekable), 5 * 60 * 10_000_000);
        state.set_seek_draft("one", i64::MAX);
        assert_eq!(
            state.seek_draft_ticks(&seekable),
            60 * 60 * 10_000_000,
            "clamped to the reported run time"
        );
        state.set_seek_draft("one", -10);
        assert_eq!(state.seek_draft_ticks(&seekable), 0);

        let mut unknown_length = playing_session("three", false, true);
        unknown_length.now_playing = Some(RemoteNowPlaying {
            name: Some("Stream".to_owned()),
            ..RemoteNowPlaying::default()
        });
        assert_eq!(
            DevicesScreenState::seek_max_ticks(&unknown_length),
            5 * 60 * 10_000_000 + SEEK_FALLBACK_WINDOW_TICKS
        );
    }

    #[test]
    fn pause_and_resume_share_one_button_labelled_from_the_play_state() {
        let paused = playing_session("one", true, false);
        let playing = playing_session("two", false, false);
        assert_eq!(DevicesScreenState::toggle_label(&paused), "Resume");
        assert_eq!(
            DevicesScreenState::toggle_action(&paused),
            RemoteControlAction::Resume
        );
        assert_eq!(DevicesScreenState::toggle_label(&playing), "Pause");
        assert_eq!(
            DevicesScreenState::toggle_action(&playing),
            RemoteControlAction::Pause
        );
    }

    #[test]
    fn a_remembered_identifier_matches_the_device_id_before_the_session_id() {
        let mut state = DevicesScreenState::default();
        state.begin_list(1);
        state.list_loaded(
            1,
            vec![
                remote_session("shared", true),
                RemoteSession {
                    device_id: Some("shared".to_owned()),
                    ..remote_session("fresh", true)
                },
            ],
        );
        assert!(state.select_remembered("shared"));
        assert_eq!(
            state.selected_id(),
            Some("fresh"),
            "the persistent DeviceId wins over a session id"
        );
        assert_eq!(state.persistent_id("fresh").as_deref(), Some("shared"));
        assert_eq!(
            state.persistent_id("shared").as_deref(),
            Some("shared"),
            "a session without DeviceId falls back to its id"
        );
        assert_eq!(state.persistent_id("missing"), None);
        assert!(!state.select_remembered("missing"));
    }

    #[test]
    fn reset_drops_rows_commands_and_the_selection_at_a_profile_boundary() {
        let mut state = DevicesScreenState::default();
        state.begin_list(1);
        state.list_loaded(1, vec![remote_session("one", true)]);
        state.begin_command(90, "one", RemoteControlKind::Pause);
        state.select("one");
        state.reset();
        assert!(state.sessions().is_empty());
        assert!(!state.command_in_flight("one"));
        assert!(state.selected_id().is_none());
        assert!(!state.take_pending_refresh());
    }

    #[test]
    fn focus_moves_between_rows_and_actions_and_clamps_after_a_shorter_list() {
        let mut state = DevicesScreenState::default();
        state.begin_list(1);
        state.list_loaded(
            1,
            vec![
                playing_session("one", false, true),
                playing_session("two", false, true),
            ],
        );
        let targets = state.focus_targets(true);
        assert!(state.move_focus(NavAction::Right, &targets));
        assert_eq!(state.focus_position(), (0, 1));
        assert!(state.move_focus(NavAction::Down, &targets));
        assert_eq!(state.focus_position(), (1, 1));
        assert_eq!(state.selected_id(), Some("two"));
        state.begin_list(2);
        state.list_loaded(2, vec![remote_session("only", true)]);
        state.clamp_focus();
        assert_eq!(state.focus_position(), (0, 1));
    }

    #[test]
    fn a_row_without_actions_still_has_one_focus_target() {
        let mut state = DevicesScreenState::default();
        state.begin_list(1);
        state.list_loaded(1, vec![remote_session("passive", false)]);
        let targets = state.focus_targets(false);
        assert_eq!(targets.len(), 1);
        assert_eq!(targets[0].action, None);
    }

    #[test]
    fn play_item_target_appears_only_when_an_item_is_available() {
        let mut state = DevicesScreenState::default();
        state.begin_list(1);
        state.list_loaded(1, vec![playing_session("one", false, true)]);
        assert!(
            state
                .focus_targets(false)
                .iter()
                .all(|target| target.action != Some(DeviceAction::PlayItem))
        );
        assert_eq!(
            state.focus_targets(true)[0].action,
            Some(DeviceAction::PlayItem)
        );
    }

    fn press(
        ctx: &egui::Context,
        app: &mut crate::app::KattriApp,
        key: Option<egui::Key>,
        gamepad: Vec<NavAction>,
    ) {
        let mut actions = gamepad;
        let input = egui::RawInput {
            events: key
                .map(|key| {
                    vec![egui::Event::Key {
                        key,
                        physical_key: None,
                        pressed: true,
                        repeat: false,
                        modifiers: egui::Modifiers::NONE,
                    }]
                })
                .unwrap_or_default(),
            ..egui::RawInput::default()
        };
        let mut output = ctx.run_ui(input, |ui| {
            super::show(ui, app, crate::theme::palette(), &mut actions);
        });
        output.textures_delta.clear();
    }

    #[test]
    fn tv_remote_uses_widget_focus_without_moving_the_controller_matrix() {
        let ctx = egui::Context::default();
        let mut app = crate::app::KattriApp::new_for_test(ctx.clone());
        app.tv_mode = true;
        app.devices.begin_list(1);
        app.devices
            .list_loaded(1, vec![playing_session("one", false, true)]);
        press(&ctx, &mut app, None, Vec::new());
        let refresh = ctx.memory(|m| m.focused()).expect("initial focus");
        press(&ctx, &mut app, Some(egui::Key::ArrowDown), Vec::new());
        press(&ctx, &mut app, None, Vec::new());
        assert_ne!(
            ctx.memory(|m| m.focused()).expect("session action"),
            refresh
        );
        press(&ctx, &mut app, Some(egui::Key::ArrowUp), Vec::new());
        assert_eq!(ctx.memory(|m| m.focused()), Some(refresh));
        press(&ctx, &mut app, Some(egui::Key::ArrowDown), Vec::new());
        press(&ctx, &mut app, Some(egui::Key::ArrowRight), Vec::new());
        assert_eq!(app.devices.focus_position(), (0, 0));
        press(&ctx, &mut app, None, vec![NavAction::Right]);
        assert_eq!(app.devices.focus_position(), (0, 1));
    }

    #[test]
    fn keyboard_and_remote_actions_move_the_focus_ring() {
        let ctx = egui::Context::default();
        let mut app = crate::app::KattriApp::new_for_test(ctx.clone());
        app.devices.begin_list(1);
        app.devices.list_loaded(
            1,
            vec![
                playing_session("one", false, true),
                playing_session("two", false, true),
            ],
        );

        press(&ctx, &mut app, Some(egui::Key::ArrowRight), Vec::new());
        assert_eq!(app.devices.focus_position(), (0, 1));
        // A remote's Down goes through the same focus matrix.
        press(&ctx, &mut app, None, vec![NavAction::Down]);
        assert_eq!(app.devices.focus_position(), (1, 1));
    }

    #[test]
    fn tick_labels_are_bounded_to_non_negative_minutes() {
        assert_eq!(format_ticks(0), "0:00");
        assert_eq!(format_ticks(10_000_000 * 61), "1:01");
        assert_eq!(format_ticks(-5), "0:00");
    }
}
