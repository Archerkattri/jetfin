//! Bounded, presentation-only playlist controls.
//!
//! Call [`show`] with playlist cards, an optional ordered playlist, and the
//! media choices that may be added. The component performs no I/O: it returns
//! typed [`PlaylistIntent`] values for its caller to handle.

use super::{ui_text, ui_text_args};
use crate::theme::{self, Palette};
use egui::{self, Role};
use kattri_i18n::ids;
use std::collections::BTreeSet;

/// Maximum number of playlist cards laid out by one call to [`show`].
pub const MAX_PLAYLIST_CARDS: usize = 200;
/// Maximum number of ordered entries laid out by one call to [`show`].
pub const MAX_PLAYLIST_ENTRIES: usize = kattri_client_core::playlist::MAX_ENTRIES;
/// Maximum number of candidate media items laid out by one call to [`show`].
pub const MAX_ADDABLE_MEDIA: usize = 500;
/// Jellyfin playlist names are accepted locally only when they contain 1–100
/// non-whitespace Unicode characters.
pub const MAX_PLAYLIST_NAME_CHARS: usize = 100;

const MAX_LABEL_CHARS: usize = 512;
const MAX_IDENTIFIER_CHARS: usize = 256;

/// A playlist shown in the card/list portion of the component.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PlaylistCard {
    /// Stable server playlist identifier.
    pub playlist_id: String,
    /// Display name.
    pub name: String,
    /// Number of entries reported by the caller.
    pub entry_count: Option<usize>,
}

/// One ordered playlist entry. Repeated media is represented by distinct
/// `playlist_entry_id` values; entries are never deduplicated by `media_id`.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PlaylistEntry {
    /// Stable identifier of this playlist entry, distinct from the media ID.
    pub playlist_entry_id: String,
    /// ID of the media item referenced by this entry.
    pub media_id: String,
    /// Display title for the referenced item.
    pub title: String,
}

/// A media item that can be selected for an add intent.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct AddableMedia {
    /// Stable media identifier.
    pub media_id: String,
    /// Display title.
    pub title: String,
}

/// An opened playlist and its entries in the order supplied by the caller.
#[derive(Clone, Copy, Debug)]
pub struct OpenPlaylist<'a> {
    /// Playlist identifier.
    pub playlist_id: &'a str,
    /// Playlist display name.
    pub name: &'a str,
    /// Ordered entries, including repeated media items.
    pub entries: &'a [PlaylistEntry],
}

/// Immutable data presented by the component. `error` is rendered verbatim so
/// callers can supply suitable messages for unavailable or forbidden playlists.
#[derive(Clone, Copy, Debug)]
pub struct PlaylistInput<'a> {
    /// Available playlist cards, in caller-selected order.
    pub playlists: &'a [PlaylistCard],
    /// The currently opened playlist, if any.
    pub opened_playlist: Option<OpenPlaylist<'a>>,
    /// Media candidates for the add-selection list.
    pub addable_media: &'a [AddableMedia],
    /// Caller-provided error text, displayed without rewriting it.
    pub error: Option<&'a str>,
}

/// Ephemeral component state only; it contains no server or persistence logic.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct PlaylistUiState {
    /// Current create-playlist text field value.
    pub create_name: String,
    /// Selected media IDs from the current candidate list.
    pub selected_media_ids: BTreeSet<String>,
    name_error: Option<PlaylistNameError>,
}

/// Direction for a one-position playlist-entry move intent.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum MoveDirection {
    /// Move the selected entry one position toward the beginning.
    Up,
    /// Move the selected entry one position toward the end.
    Down,
}

/// User actions requested by the playlist component. These are descriptions
/// for the caller to handle, not claims that a server operation succeeded.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum PlaylistIntent {
    /// Open the selected playlist card.
    OpenPlaylist { playlist_id: String },
    /// Submit a locally validated, trimmed playlist name for creation.
    SubmitCreateName { name: String },
    /// Start playback of the opened playlist.
    PlayPlaylist { playlist_id: String },
    /// Queue every entry of the opened playlist for download, in order.
    DownloadAll {
        playlist_id: String,
        items: Vec<(String, String)>,
    },
    /// Add the selected media IDs to the opened playlist, in candidate order.
    AddSelectedMedia {
        playlist_id: String,
        media_ids: Vec<String>,
    },
    /// Remove one entry, addressed by its playlist-entry ID rather than media ID.
    RemoveEntry {
        playlist_id: String,
        playlist_entry_id: String,
    },
    /// Move one entry by one position, addressed by playlist-entry ID.
    MoveEntry {
        playlist_id: String,
        playlist_entry_id: String,
        direction: MoveDirection,
    },
}

/// Actions emitted during a single egui frame.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct PlaylistResponse {
    /// Typed intents in the order the user activated them.
    pub intents: Vec<PlaylistIntent>,
}

/// Local validation failure for the create-name field.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PlaylistNameError {
    /// Name is empty or contains only whitespace.
    Blank,
    /// Trimmed name is longer than [`MAX_PLAYLIST_NAME_CHARS`].
    TooLong,
}

impl PlaylistNameError {
    fn message(self) -> &'static str {
        match self {
            Self::Blank => ui_text(ids::PLAYLISTS_ERROR_BLANK),
            Self::TooLong => ui_text(ids::PLAYLISTS_ERROR_TOO_LONG),
        }
    }
}

/// Validate and normalize a name without contacting a server.
pub fn validate_playlist_name(name: &str) -> Result<String, PlaylistNameError> {
    let name = name.trim();
    if name.is_empty() {
        return Err(PlaylistNameError::Blank);
    }
    if name.chars().count() > MAX_PLAYLIST_NAME_CHARS {
        return Err(PlaylistNameError::TooLong);
    }
    Ok(name.to_owned())
}

/// Draw a bounded playlist component and return presentation intents.
pub fn show(
    ui: &mut egui::Ui,
    input: PlaylistInput<'_>,
    state: &mut PlaylistUiState,
) -> PlaylistResponse {
    let colors = crate::theme::active_palette();
    let mut response = PlaylistResponse::default();
    ui.horizontal(|ui| {
        ui.label(
            egui::RichText::new(ui_text(ids::PLAYLISTS_HEADING_TITLE))
                .size(28.0)
                .strong()
                .color(colors.text),
        );
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            ui.horizontal(|ui| {
                create_playlist_controls(ui, state, &mut response, colors);
            });
        });
    });
    ui.add_space(16.0);
    if let Some(error) = input.error {
        ui.colored_label(colors.danger, error);
        ui.add_space(8.0);
    }

    playlist_cards(ui, input.playlists, &mut response, colors);

    if let Some(opened) = input.opened_playlist {
        ui.add_space(18.0);
        opened_playlist(
            ui,
            opened,
            input.addable_media,
            state,
            &mut response,
            colors,
        );
    } else if !input.playlists.is_empty() {
        ui.add_space(8.0);
        ui.label(
            egui::RichText::new(ui_text(ids::PLAYLISTS_EMPTY_CHOOSE))
                .size(13.0)
                .color(colors.muted),
        );
    }
    response
}

fn create_playlist_controls(
    ui: &mut egui::Ui,
    state: &mut PlaylistUiState,
    response: &mut PlaylistResponse,
    colors: Palette,
) {
    ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
        let name_input = ui.add(
            egui::TextEdit::singleline(&mut state.create_name)
                .id(egui::Id::unique("playlists-create-name"))
                .char_limit(MAX_PLAYLIST_NAME_CHARS)
                .hint_text(ui_text(ids::PLAYLISTS_HINT_NAME)),
        );
        name_input.widget_info(|| {
            egui::WidgetInfo::labeled(
                Role::TextInput,
                true,
                ui_text(ids::PLAYLISTS_LABEL_NAME_HELP).to_owned(),
            )
        });
        if name_input.changed() {
            state.name_error = None;
        }

        let submit = ui.add(
            egui::Button::new(ui_text(ids::PLAYLISTS_BUTTON_CREATE))
                .corner_radius(theme::corner_radius(theme::RADIUS_CONTROL)),
        );
        submit.widget_info(|| {
            egui::WidgetInfo::labeled(
                Role::Button,
                true,
                ui_text(ids::PLAYLISTS_HEADING_CREATE).to_owned(),
            )
        });
        if submit.clicked() {
            match validate_playlist_name(&state.create_name) {
                Ok(name) => {
                    state.name_error = None;
                    response
                        .intents
                        .push(PlaylistIntent::SubmitCreateName { name });
                }
                Err(error) => state.name_error = Some(error),
            }
        }
    });
    if let Some(error) = state.name_error {
        ui.colored_label(colors.danger, error.message());
    }
}

fn playlist_cards(
    ui: &mut egui::Ui,
    playlists: &[PlaylistCard],
    response: &mut PlaylistResponse,
    colors: Palette,
) {
    ui.label(
        egui::RichText::new(ui_text(ids::PLAYLISTS_HEADING_YOURS))
            .size(17.0)
            .strong()
            .color(colors.text),
    );
    ui.add_space(6.0);
    let shown = playlists.len().min(MAX_PLAYLIST_CARDS);
    if shown == 0 {
        ui.label(ui_text(ids::PLAYLISTS_EMPTY_NONE));
        return;
    }
    show_omitted(
        ui,
        playlists.len() - shown,
        ui_text(ids::PLAYLISTS_NOUN_PLAYLISTS),
    );

    let card_radius = egui::CornerRadius::same(14);
    let row_height = 68.0;
    egui::ScrollArea::vertical()
        .id_salt("playlist_cards")
        .max_height(400.0)
        .auto_shrink([false, true])
        .show_rows(ui, row_height, shown, |ui, range| {
            for index in range {
                let card = &playlists[index];
                let name = bounded_label(&card.name);
                let initial = name
                    .chars()
                    .next()
                    .map(|c| c.to_uppercase().to_string())
                    .unwrap_or_else(|| "P".to_owned());
                let subtitle = card
                    .entry_count
                    .map(|count| format!("{count} items"))
                    .unwrap_or_else(|| "Playlist".to_owned());
                let enabled = valid_id(&card.playlist_id);
                let (rect, response_btn) = ui.allocate_exact_size(
                    egui::vec2(ui.available_width(), 58.0),
                    if enabled {
                        egui::Sense::click()
                    } else {
                        egui::Sense::hover()
                    },
                );
                let bg = if (response_btn.hovered() || response_btn.has_focus()) && enabled {
                    colors.raised
                } else {
                    colors.panel
                };
                let painter = ui.painter_at(rect);
                painter.rect_filled(rect, card_radius, bg);
                if response_btn.has_focus() {
                    painter.rect_stroke(
                        rect,
                        card_radius,
                        egui::Stroke::new(crate::theme::FOCUS_RING_WIDTH, colors.focus),
                        egui::StrokeKind::Inside,
                    );
                }
                center_focused_row(&response_btn);
                let badge = egui::Rect::from_center_size(
                    egui::pos2(rect.left() + 34.0, rect.center().y),
                    egui::vec2(40.0, 40.0),
                );
                painter.rect_filled(badge, egui::CornerRadius::same(10), colors.raised);
                painter.text(
                    badge.center(),
                    egui::Align2::CENTER_CENTER,
                    initial,
                    egui::FontId::proportional(16.0),
                    colors.text,
                );
                painter.text(
                    egui::pos2(rect.left() + 68.0, rect.center().y - 9.0),
                    egui::Align2::LEFT_CENTER,
                    &name,
                    egui::FontId::proportional(15.5),
                    colors.text,
                );
                painter.text(
                    egui::pos2(rect.left() + 68.0, rect.center().y + 10.0),
                    egui::Align2::LEFT_CENTER,
                    subtitle,
                    egui::FontId::proportional(12.0),
                    colors.muted,
                );
                painter.text(
                    egui::pos2(rect.right() - 22.0, rect.center().y),
                    egui::Align2::CENTER_CENTER,
                    "›",
                    egui::FontId::proportional(20.0),
                    colors.muted,
                );
                response_btn.widget_info(|| {
                    egui::WidgetInfo::labeled(
                        Role::Button,
                        enabled,
                        ui_text_args(ids::PLAYLISTS_A11Y_OPEN, &[("name", name.as_str())]),
                    )
                });
                if response_btn.clicked() {
                    response.intents.push(PlaylistIntent::OpenPlaylist {
                        playlist_id: card.playlist_id.clone(),
                    });
                }
                ui.add_space(6.0);
            }
        });
}

fn opened_playlist(
    ui: &mut egui::Ui,
    opened: OpenPlaylist<'_>,
    addable_media: &[AddableMedia],
    state: &mut PlaylistUiState,
    response: &mut PlaylistResponse,
    colors: Palette,
) {
    ui.label(
        egui::RichText::new(bounded_label(opened.name))
            .size(22.0)
            .strong()
            .color(colors.text),
    );
    ui.add_space(theme::SPACE_XS);
    let playlist_id_valid = valid_id(opened.playlist_id);
    let control_radius = theme::corner_radius(theme::RADIUS_CONTROL);
    ui.horizontal_wrapped(|ui| {
        let play = ui.add_enabled(
            playlist_id_valid,
            egui::Button::new(ui_text(ids::PLAYLISTS_BUTTON_PLAY)).corner_radius(control_radius),
        );
        play.widget_info(|| {
            egui::WidgetInfo::labeled(
                Role::Button,
                playlist_id_valid,
                ui_text(ids::PLAYLISTS_BUTTON_PLAY),
            )
        });
        if play.clicked() {
            response.intents.push(PlaylistIntent::PlayPlaylist {
                playlist_id: opened.playlist_id.to_owned(),
            });
        }
    });

    ui.label(ui_text(ids::PLAYLISTS_HEADING_ADD_MEDIA));
    addable_media_list(ui, addable_media, state);
    let selected_ids = selected_media_in_candidate_order(addable_media, state);
    let can_add = playlist_id_valid && !selected_ids.is_empty();
    let add = ui.add_enabled(
        can_add,
        egui::Button::new(ui_text(ids::PLAYLISTS_BUTTON_ADD_SELECTED))
            .corner_radius(control_radius),
    );
    add.widget_info(|| {
        egui::WidgetInfo::labeled(
            Role::Button,
            can_add,
            ui_text(ids::PLAYLISTS_BUTTON_ADD_SELECTED),
        )
    });
    if add.clicked() {
        response.intents.push(PlaylistIntent::AddSelectedMedia {
            playlist_id: opened.playlist_id.to_owned(),
            media_ids: selected_ids,
        });
    }

    ui.label(ui_text(ids::PLAYLISTS_HEADING_ENTRIES));
    playlist_entries(ui, opened, response, colors);
}

fn addable_media_list(ui: &mut egui::Ui, media: &[AddableMedia], state: &mut PlaylistUiState) {
    let shown = media.len().min(MAX_ADDABLE_MEDIA);
    if shown == 0 {
        ui.label(ui_text(ids::PLAYLISTS_EMPTY_NO_MEDIA));
        return;
    }
    show_omitted(
        ui,
        media.len() - shown,
        ui_text(ids::PLAYLISTS_NOUN_MEDIA_ITEMS),
    );
    let row_height = (ui.spacing().interact_size.y + ui.spacing().item_spacing.y).max(26.0);
    egui::ScrollArea::vertical()
        .id_salt("playlist_addable_media")
        .max_height(300.0)
        .auto_shrink([false, true])
        .show_rows(ui, row_height, shown, |ui, range| {
            for index in range {
                let item = &media[index];
                let enabled = valid_id(&item.media_id);
                let mut selected = state.selected_media_ids.contains(&item.media_id);
                let checkbox = ui.add_enabled(
                    enabled,
                    egui::Checkbox::new(&mut selected, bounded_label(&item.title)),
                );
                center_focused_row(&checkbox);
                checkbox.widget_info(|| {
                    egui::WidgetInfo::labeled(
                        Role::CheckBox,
                        enabled,
                        ui_text_args(
                            ids::PLAYLISTS_A11Y_SELECT_TO_ADD,
                            &[("title", bounded_label(&item.title).as_str())],
                        ),
                    )
                });
                if checkbox.changed() {
                    if selected {
                        state.selected_media_ids.insert(item.media_id.clone());
                    } else {
                        state.selected_media_ids.remove(&item.media_id);
                    }
                }
            }
        });
}

fn playlist_entries(
    ui: &mut egui::Ui,
    opened: OpenPlaylist<'_>,
    response: &mut PlaylistResponse,
    colors: Palette,
) {
    let entries = opened.entries;
    let shown = entries.len().min(MAX_PLAYLIST_ENTRIES);
    if shown == 0 {
        ui.label(ui_text(ids::PLAYLISTS_EMPTY_ENTRIES));
        return;
    }
    show_omitted(
        ui,
        entries.len() - shown,
        ui_text(ids::PLAYLISTS_NOUN_ENTRIES),
    );
    let control_radius = theme::corner_radius(theme::RADIUS_CONTROL);
    if ui
        .add(
            egui::Button::new(ui_text(ids::PLAYLISTS_BUTTON_DOWNLOAD_ALL))
                .corner_radius(control_radius),
        )
        .clicked()
    {
        response.intents.push(PlaylistIntent::DownloadAll {
            playlist_id: opened.playlist_id.to_owned(),
            items: entries
                .iter()
                .map(|entry| (entry.media_id.clone(), entry.title.clone()))
                .collect(),
        });
    }
    let row_height = (ui.spacing().interact_size.y + ui.spacing().item_spacing.y).max(32.0);
    egui::ScrollArea::vertical()
        .id_salt("playlist_entries")
        .max_height(360.0)
        .auto_shrink([false, true])
        .show_rows(ui, row_height, shown, |ui, range| {
            for index in range {
                let entry = &entries[index];
                let entry_id_valid = valid_id(&entry.playlist_entry_id);
                ui.push_id(("playlist_entry", index, &entry.playlist_entry_id), |ui| {
                    ui.horizontal(|ui| {
                        ui.label(
                            egui::RichText::new(format!(
                                "{}. {}",
                                index + 1,
                                bounded_label(&entry.title)
                            ))
                            .color(colors.text),
                        );

                        let move_up = ui.add_enabled(
                            entry_id_valid && index > 0,
                            egui::Button::new(ui_text(ids::PLAYLISTS_BUTTON_MOVE_UP))
                                .corner_radius(control_radius),
                        );
                        move_up.widget_info(|| {
                            egui::WidgetInfo::labeled(
                                Role::Button,
                                entry_id_valid && index > 0,
                                ui_text_args(
                                    ids::PLAYLISTS_A11Y_MOVE_UP,
                                    &[("title", bounded_label(&entry.title).as_str())],
                                ),
                            )
                        });
                        if move_up.clicked() {
                            response.intents.push(PlaylistIntent::MoveEntry {
                                playlist_id: opened.playlist_id.to_owned(),
                                playlist_entry_id: entry.playlist_entry_id.clone(),
                                direction: MoveDirection::Up,
                            });
                        }

                        let move_down = ui.add_enabled(
                            entry_id_valid && index + 1 < shown,
                            egui::Button::new(ui_text(ids::PLAYLISTS_BUTTON_MOVE_DOWN))
                                .corner_radius(control_radius),
                        );
                        move_down.widget_info(|| {
                            egui::WidgetInfo::labeled(
                                Role::Button,
                                entry_id_valid && index + 1 < shown,
                                ui_text_args(
                                    ids::PLAYLISTS_A11Y_MOVE_DOWN,
                                    &[("title", bounded_label(&entry.title).as_str())],
                                ),
                            )
                        });
                        if move_down.clicked() {
                            response.intents.push(PlaylistIntent::MoveEntry {
                                playlist_id: opened.playlist_id.to_owned(),
                                playlist_entry_id: entry.playlist_entry_id.clone(),
                                direction: MoveDirection::Down,
                            });
                        }

                        let remove = ui.add_enabled(
                            entry_id_valid,
                            egui::Button::new(ui_text(ids::PLAYLISTS_BUTTON_REMOVE))
                                .corner_radius(control_radius),
                        );
                        remove.widget_info(|| {
                            egui::WidgetInfo::labeled(
                                Role::Button,
                                entry_id_valid,
                                ui_text_args(
                                    ids::PLAYLISTS_A11Y_REMOVE,
                                    &[("title", bounded_label(&entry.title).as_str())],
                                ),
                            )
                        });
                        for control in [&move_up, &move_down, &remove] {
                            center_focused_row(control);
                        }
                        if remove.clicked() {
                            response.intents.push(PlaylistIntent::RemoveEntry {
                                playlist_id: opened.playlist_id.to_owned(),
                                playlist_entry_id: entry.playlist_entry_id.clone(),
                            });
                        }
                    });
                });
            }
        });
}

fn selected_media_in_candidate_order(
    media: &[AddableMedia],
    state: &PlaylistUiState,
) -> Vec<String> {
    let mut seen = BTreeSet::new();
    media
        .iter()
        .take(MAX_ADDABLE_MEDIA)
        .filter(|item| {
            valid_id(&item.media_id) && state.selected_media_ids.contains(&item.media_id)
        })
        .filter(|item| seen.insert(item.media_id.as_str()))
        .map(|item| item.media_id.clone())
        .collect()
}

fn valid_id(id: &str) -> bool {
    !id.trim().is_empty() && id.chars().count() <= MAX_IDENTIFIER_CHARS
}

fn bounded_label(label: &str) -> String {
    let mut chars = label.chars();
    let visible: String = chars.by_ref().take(MAX_LABEL_CHARS).collect();
    if chars.next().is_some() {
        format!("{visible}…")
    } else {
        visible
    }
}

// Keep the next row inside the virtualized range before the next remote press.
fn center_focused_row(response: &egui::Response) {
    if response.gained_focus() {
        response.scroll_to_me(Some(egui::Align::Center));
    }
}

fn show_omitted(ui: &mut egui::Ui, count: usize, noun: &str) {
    if count > 0 {
        ui.label(ui_text_args(
            ids::PLAYLISTS_LIMIT_OMITTED,
            &[("count", &count.to_string()), ("noun", noun)],
        ));
    }
}

#[cfg(test)]
mod tests {
    use super::{
        AddableMedia, MAX_PLAYLIST_NAME_CHARS, MoveDirection, OpenPlaylist, PlaylistCard,
        PlaylistEntry, PlaylistInput, PlaylistIntent, PlaylistNameError, PlaylistUiState, show,
        validate_playlist_name,
    };
    use egui::{FullOutput, Pos2, RawInput, Rect, Shape, Vec2};

    fn playlist() -> PlaylistCard {
        PlaylistCard {
            playlist_id: "playlist-1".into(),
            name: "Road trip".into(),
            entry_count: Some(2),
        }
    }

    fn entry(entry_id: &str, media_id: &str, title: &str) -> PlaylistEntry {
        PlaylistEntry {
            playlist_entry_id: entry_id.into(),
            media_id: media_id.into(),
            title: title.into(),
        }
    }

    fn opened<'a>(entries: &'a [PlaylistEntry]) -> OpenPlaylist<'a> {
        OpenPlaylist {
            playlist_id: "playlist-1",
            name: "Road trip",
            entries,
        }
    }

    fn frame(
        context: &egui::Context,
        cards: &[PlaylistCard],
        opened: Option<OpenPlaylist<'_>>,
        media: &[AddableMedia],
        state: &mut PlaylistUiState,
        click: Option<Pos2>,
    ) -> (FullOutput, super::PlaylistResponse) {
        let events = click.map_or_else(Vec::new, |position| {
            vec![
                egui::Event::PointerMoved(position),
                egui::Event::PointerButton {
                    pos: position,
                    button: egui::PointerButton::Primary,
                    pressed: true,
                    modifiers: Default::default(),
                },
                egui::Event::PointerButton {
                    pos: position,
                    button: egui::PointerButton::Primary,
                    pressed: false,
                    modifiers: Default::default(),
                },
            ]
        });
        let mut response = super::PlaylistResponse::default();
        let mut output = context.run_ui(
            RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1600.0, 1200.0))),
                events,
                ..Default::default()
            },
            |ui| {
                response = show(
                    ui,
                    PlaylistInput {
                        playlists: cards,
                        opened_playlist: opened,
                        addable_media: media,
                        error: None,
                    },
                    state,
                )
            },
        );
        output.textures_delta.clear();
        (output, response)
    }

    fn text_positions(output: &FullOutput, needle: &str) -> Vec<Pos2> {
        fn visit(shape: &Shape, needle: &str, positions: &mut Vec<Pos2>) {
            match shape {
                Shape::Text(text) if text.galley.job.text.contains(needle) => {
                    positions.push(text.pos + text.galley.size() * 0.5);
                }
                Shape::Vec(shapes) => {
                    for shape in shapes {
                        visit(shape, needle, positions);
                    }
                }
                _ => {}
            }
        }
        let mut positions = Vec::new();
        for clipped in &output.shapes {
            visit(&clipped.shape, needle, &mut positions);
        }
        positions
    }

    fn playlist_input<'a>(
        cards: &'a [PlaylistCard],
        opened: Option<OpenPlaylist<'a>>,
        media: &'a [AddableMedia],
    ) -> PlaylistInput<'a> {
        PlaylistInput {
            playlists: cards,
            opened_playlist: opened,
            addable_media: media,
            error: None,
        }
    }

    fn click_text(
        context: &egui::Context,
        input: PlaylistInput<'_>,
        state: &mut PlaylistUiState,
        output: &FullOutput,
        needle: &str,
        occurrence: usize,
    ) -> super::PlaylistResponse {
        let position = *text_positions(output, needle)
            .get(occurrence)
            .expect("expected a matching widget label");
        frame(
            context,
            input.playlists,
            input.opened_playlist,
            input.addable_media,
            state,
            Some(position),
        )
        .1
    }

    fn has_text(output: &FullOutput, needle: &str) -> bool {
        !text_positions(output, needle).is_empty()
    }

    #[test]
    fn duplicate_media_entries_render_as_distinct_rows_and_remove_by_entry_id() {
        let entries = [
            entry("entry-a", "same-media", "Twin track"),
            entry("entry-b", "same-media", "Twin track"),
        ];
        let context = egui::Context::default();
        let cards = [];
        let media = [];
        let mut state = PlaylistUiState::default();
        let (output, _) = frame(
            &context,
            &cards,
            Some(opened(&entries)),
            &media,
            &mut state,
            None,
        );
        assert_eq!(text_positions(&output, "Twin track").len(), 2);

        let removed = click_text(
            &context,
            playlist_input(&cards, Some(opened(&entries)), &media),
            &mut state,
            &output,
            "Remove",
            1,
        );
        assert_eq!(
            removed.intents,
            [PlaylistIntent::RemoveEntry {
                playlist_id: "playlist-1".into(),
                playlist_entry_id: "entry-b".into(),
            }]
        );
    }

    #[test]
    fn component_emits_typed_intents_for_playlist_actions() {
        let cards = [playlist()];
        let entries = [
            entry("entry-a", "media-a", "First"),
            entry("entry-b", "media-b", "Second"),
        ];
        let media = [
            AddableMedia {
                media_id: "media-z".into(),
                title: "Z track".into(),
            },
            AddableMedia {
                media_id: "media-a".into(),
                title: "A track".into(),
            },
        ];
        let context = egui::Context::default();

        let mut state = PlaylistUiState::default();
        let (output, _) = frame(&context, &cards, None, &[], &mut state, None);
        assert_eq!(
            click_text(
                &context,
                playlist_input(&cards, None, &[]),
                &mut state,
                &output,
                "Road trip",
                0
            )
            .intents,
            [PlaylistIntent::OpenPlaylist {
                playlist_id: "playlist-1".into()
            }]
        );

        let mut state = PlaylistUiState {
            create_name: "  Night drive  ".into(),
            ..Default::default()
        };
        let (output, _) = frame(&context, &[], None, &[], &mut state, None);
        assert_eq!(
            click_text(
                &context,
                playlist_input(&[], None, &[]),
                &mut state,
                &output,
                "Create",
                0,
            )
            .intents,
            [PlaylistIntent::SubmitCreateName {
                name: "Night drive".into()
            }]
        );

        let mut state = PlaylistUiState::default();
        let (output, _) = frame(
            &context,
            &[],
            Some(opened(&entries)),
            &media,
            &mut state,
            None,
        );
        assert_eq!(
            click_text(
                &context,
                playlist_input(&[], Some(opened(&entries)), &media),
                &mut state,
                &output,
                "Play playlist",
                0,
            )
            .intents,
            [PlaylistIntent::PlayPlaylist {
                playlist_id: "playlist-1".into()
            }]
        );

        let mut state = PlaylistUiState {
            selected_media_ids: ["media-a".into(), "media-z".into()].into(),
            ..Default::default()
        };
        let (output, _) = frame(
            &context,
            &[],
            Some(opened(&entries)),
            &media,
            &mut state,
            None,
        );
        assert_eq!(
            click_text(
                &context,
                playlist_input(&[], Some(opened(&entries)), &media),
                &mut state,
                &output,
                "Add selected media",
                0,
            )
            .intents,
            [PlaylistIntent::AddSelectedMedia {
                playlist_id: "playlist-1".into(),
                media_ids: vec!["media-z".into(), "media-a".into()],
            }]
        );

        let mut state = PlaylistUiState::default();
        let (output, _) = frame(&context, &[], Some(opened(&entries)), &[], &mut state, None);
        let moved_up = click_text(
            &context,
            playlist_input(&[], Some(opened(&entries)), &[]),
            &mut state,
            &output,
            "Move up",
            1,
        );
        assert_eq!(
            moved_up.intents,
            [PlaylistIntent::MoveEntry {
                playlist_id: "playlist-1".into(),
                playlist_entry_id: "entry-b".into(),
                direction: MoveDirection::Up,
            }]
        );

        let mut state = PlaylistUiState::default();
        let (output, _) = frame(&context, &[], Some(opened(&entries)), &[], &mut state, None);
        let moved_down = click_text(
            &context,
            playlist_input(&[], Some(opened(&entries)), &[]),
            &mut state,
            &output,
            "Move down",
            0,
        );
        assert_eq!(
            moved_down.intents,
            [PlaylistIntent::MoveEntry {
                playlist_id: "playlist-1".into(),
                playlist_entry_id: "entry-a".into(),
                direction: MoveDirection::Down,
            }]
        );
    }

    #[test]
    fn invalid_blank_or_overlength_names_emit_no_create_intent() {
        assert_eq!(
            validate_playlist_name(" \t "),
            Err(PlaylistNameError::Blank)
        );
        assert_eq!(
            validate_playlist_name(&"n".repeat(MAX_PLAYLIST_NAME_CHARS + 1)),
            Err(PlaylistNameError::TooLong)
        );

        for (name, expected_error) in [
            ("  ".to_owned(), "Enter a playlist name."),
            (
                "x".repeat(MAX_PLAYLIST_NAME_CHARS + 1),
                "Playlist names must be 100 characters or fewer.",
            ),
        ] {
            let context = egui::Context::default();
            let mut state = PlaylistUiState {
                create_name: name,
                ..Default::default()
            };
            let (output, _) = frame(&context, &[], None, &[], &mut state, None);
            assert_eq!(
                click_text(
                    &context,
                    playlist_input(&[], None, &[]),
                    &mut state,
                    &output,
                    "Create",
                    0,
                )
                .intents,
                []
            );
            let (output, _) = frame(&context, &[], None, &[], &mut state, None);
            assert!(has_text(&output, expected_error));
        }
    }

    #[test]
    fn caller_error_is_presented_verbatim_and_lists_are_bounded() {
        let context = egui::Context::default();
        let cards: Vec<_> = (0..super::MAX_PLAYLIST_CARDS + 1)
            .map(|index| PlaylistCard {
                playlist_id: format!("playlist-{index}"),
                name: format!("Playlist {index}"),
                entry_count: None,
            })
            .collect();
        let mut state = PlaylistUiState::default();
        let mut response = super::PlaylistResponse::default();
        let mut output = context.run_ui(
            RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1200.0, 1000.0))),
                ..Default::default()
            },
            |ui| {
                response = show(
                    ui,
                    PlaylistInput {
                        playlists: &cards,
                        opened_playlist: None,
                        addable_media: &[],
                        error: Some("This playlist no longer exists (404)."),
                    },
                    &mut state,
                )
            },
        );
        output.textures_delta.clear();
        assert!(has_text(&output, "This playlist no longer exists (404)."));
        assert_eq!(response.intents.len(), 0);
        assert!(has_text(&output, "1 additional playlists omitted"));
    }
}
