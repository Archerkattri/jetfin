//! Right-click (secondary click) menu for library cards, modelled on the item context menu in
//! Jellyfin Web (`src/components/itemContextMenu.js`). A card attaches the menu to its
//! response; the chosen entry is parked in egui's temporary memory and the app applies it once
//! per frame with [`take`], so card widgets need no access to the app.

use std::sync::Arc;

use kattri_i18n::ids;

use super::ui_text;
use crate::catalog::{MediaItem, MediaKind};

/// The item a menu entry acts on, copied from the card so the action survives a list reload.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ItemMenuTarget {
    pub item_id: String,
    pub title: String,
    pub series_id: Option<String>,
    /// The playlist or collection chosen under Add to playlist or Add to collection.
    pub list_id: Option<String>,
}

/// The user's playlists as `(id, name)`, published by the app for the Add to playlist submenu.
pub(crate) type MenuPlaylists = Arc<Vec<(String, String)>>;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ItemMenuAction {
    Play,
    PlayFromStart,
    /// Send this item to another Jellyfin session through the Devices page.
    PlayOn,
    Open,
    GoToSeries,
    SetPlayed(bool),
    SetFavorite(bool),
    Download,
    /// Append a music track to the play queue.
    AddToQueue,
    /// Put a music track right after the one playing.
    PlayNextInQueue,
    /// Add the item to the playlist in [`ItemMenuTarget::playlist_id`].
    AddToPlaylist,
    /// Add the item to this profile's local playlist (M6-13). Item IDs only, no server write.
    AddToLocalPlaylist,
    /// Administrators: ask the server to refresh the item's metadata.
    RefreshMetadata,
    /// Administrators: delete the item, after a confirmation.
    Delete,
    /// Administrators: add the item to the collection in [`ItemMenuTarget::list_id`].
    AddToCollection,
    /// Administrators: open the metadata editor.
    EditMetadata,
    /// Administrators: match the item against the server's metadata providers.
    Identify,
    /// Administrators: open the image editor.
    EditImages,
    /// Users allowed to manage subtitles: search and download subtitles for a video.
    SearchSubtitles,
    /// Remove this card from its Home row. Local only; the row offers Undo.
    RemoveFromHome,
}

/// Entries offered for `item`, in menu order. Folders and playlists only open; series and
/// seasons cannot be downloaded as a single file.
pub(crate) fn entries(item: &MediaItem) -> Vec<ItemMenuAction> {
    if matches!(
        item.kind,
        MediaKind::Folder | MediaKind::Playlist | MediaKind::Other
    ) {
        return vec![ItemMenuAction::Open];
    }
    if item.kind == MediaKind::Book {
        // Books are not played; their file can be downloaded to read elsewhere.
        return vec![
            ItemMenuAction::Open,
            ItemMenuAction::SetPlayed(!item.played),
            ItemMenuAction::SetFavorite(!item.favorite),
            ItemMenuAction::Download,
        ];
    }
    let mut entries = vec![ItemMenuAction::Play];
    if item.resume_ticks().is_some() {
        entries.push(ItemMenuAction::PlayFromStart);
    }
    entries.push(ItemMenuAction::PlayOn);
    entries.push(ItemMenuAction::Open);
    if item.series_id.is_some() && item.kind != MediaKind::Series {
        entries.push(ItemMenuAction::GoToSeries);
    }
    entries.push(ItemMenuAction::SetPlayed(!item.played));
    entries.push(ItemMenuAction::SetFavorite(!item.favorite));
    if is_track(item) {
        entries.push(ItemMenuAction::PlayNextInQueue);
        entries.push(ItemMenuAction::AddToQueue);
    }
    if matches!(
        item.kind,
        MediaKind::Movie | MediaKind::Episode | MediaKind::Audio | MediaKind::Video
    ) {
        entries.push(ItemMenuAction::Download);
        // Local list membership stays in this profile; the action never writes to the server.
        entries.push(ItemMenuAction::AddToLocalPlaylist);
    }
    entries
}

/// The normal entries plus the caller's contextual ones, in that order.
fn menu_entries(item: &MediaItem, extra: &[ItemMenuAction]) -> Vec<ItemMenuAction> {
    let mut actions = entries(item);
    actions.extend_from_slice(extra);
    actions
}

/// A single music track; albums share [`MediaKind::Audio`] but cannot join the queue as one.
pub(crate) fn is_track(item: &MediaItem) -> bool {
    item.kind == MediaKind::Audio && item.remote_type.as_deref() == Some("Audio")
}

/// Items a Jellyfin playlist accepts from this menu.
fn can_join_playlist(item: &MediaItem) -> bool {
    matches!(
        item.kind,
        MediaKind::Movie | MediaKind::Episode | MediaKind::Audio | MediaKind::Series
    )
}

fn label(action: ItemMenuAction) -> &'static str {
    ui_text(match action {
        ItemMenuAction::Play => ids::ITEM_MENU_PLAY,
        ItemMenuAction::PlayFromStart => ids::ITEM_MENU_PLAY_FROM_START,
        ItemMenuAction::PlayOn => ids::ITEM_MENU_PLAY_ON,
        ItemMenuAction::Open => ids::ITEM_MENU_OPEN,
        ItemMenuAction::GoToSeries => ids::ITEM_MENU_GO_TO_SERIES,
        ItemMenuAction::SetPlayed(true) => ids::ITEM_MENU_MARK_PLAYED,
        ItemMenuAction::SetPlayed(false) => ids::ITEM_MENU_MARK_UNPLAYED,
        ItemMenuAction::SetFavorite(true) => ids::ITEM_MENU_ADD_FAVORITE,
        ItemMenuAction::SetFavorite(false) => ids::ITEM_MENU_REMOVE_FAVORITE,
        ItemMenuAction::Download => ids::ITEM_MENU_DOWNLOAD,
        ItemMenuAction::AddToQueue => ids::ITEM_MENU_ADD_TO_QUEUE,
        ItemMenuAction::PlayNextInQueue => ids::ITEM_MENU_PLAY_NEXT,
        ItemMenuAction::AddToPlaylist => ids::ITEM_MENU_ADD_TO_PLAYLIST,
        ItemMenuAction::AddToLocalPlaylist => ids::ITEM_MENU_ADD_TO_LOCAL_PLAYLIST,
        ItemMenuAction::RefreshMetadata => ids::ITEM_MENU_REFRESH_METADATA,
        ItemMenuAction::Delete => ids::ITEM_MENU_DELETE,
        ItemMenuAction::AddToCollection => ids::ITEM_MENU_ADD_TO_COLLECTION,
        ItemMenuAction::EditMetadata => ids::ITEM_MENU_EDIT_METADATA,
        ItemMenuAction::Identify => ids::ITEM_MENU_IDENTIFY,
        ItemMenuAction::EditImages => ids::ITEM_MENU_EDIT_IMAGES,
        ItemMenuAction::SearchSubtitles => ids::ITEM_MENU_SEARCH_SUBTITLES,
        ItemMenuAction::RemoveFromHome => ids::ITEM_MENU_REMOVE_FROM_HOME,
    })
}

fn chosen_id() -> egui::Id {
    egui::Id::unique("kattri-item-menu-choice")
}

fn playlists_id() -> egui::Id {
    egui::Id::unique("kattri-item-menu-playlists")
}

fn collections_id() -> egui::Id {
    egui::Id::unique("kattri-item-menu-collections")
}

/// Makes `collections` available to the administrator entries of every card menu.
pub(crate) fn publish_collections(ctx: &egui::Context, collections: MenuPlaylists) {
    ctx.data_mut(|data| data.insert_temp(collections_id(), collections));
}

fn admin_id() -> egui::Id {
    egui::Id::unique("kattri-item-menu-admin")
}

/// Whether card menus drawn after this call offer the administrator entries.
pub(crate) fn publish_admin(ctx: &egui::Context, admin: bool) {
    ctx.data_mut(|data| data.insert_temp(admin_id(), admin));
}

fn subtitles_id() -> egui::Id {
    egui::Id::unique("kattri-item-menu-subtitles")
}

/// Makes subtitle management available only to authorized users.
pub(crate) fn publish_subtitle_management(ctx: &egui::Context, allowed: bool) {
    ctx.data_mut(|data| data.insert_temp(subtitles_id(), allowed));
}

/// Only movies and episodes can be searched for remote subtitles.
pub(crate) fn can_search_subtitles(item: &MediaItem) -> bool {
    matches!(item.kind, MediaKind::Movie | MediaKind::Episode)
}

/// Administrator entries for `item`, as Jellyfin Web offers them: edit metadata and images
/// for everything but library views, identify for the types the providers can match, refresh,
/// and delete for media.
pub(crate) fn admin_entries(item: &MediaItem) -> Vec<ItemMenuAction> {
    let view = matches!(
        item.remote_type.as_deref(),
        Some("UserView" | "CollectionFolder" | "UserRootFolder")
    );
    let mut entries = Vec::new();
    if !view {
        entries.push(ItemMenuAction::EditMetadata);
        if item
            .remote_type
            .as_deref()
            .is_some_and(jellyfin_api::is_identifiable)
        {
            entries.push(ItemMenuAction::Identify);
        }
        entries.push(ItemMenuAction::EditImages);
    }
    entries.push(ItemMenuAction::RefreshMetadata);
    if !matches!(item.kind, MediaKind::Folder | MediaKind::Other) {
        entries.push(ItemMenuAction::Delete);
    }
    entries
}

/// Makes `playlists` available to every card menu drawn after this call.
pub(crate) fn publish_playlists(ctx: &egui::Context, playlists: MenuPlaylists) {
    ctx.data_mut(|data| data.insert_temp(playlists_id(), playlists));
}

fn choose(ui: &egui::Ui, item: &MediaItem, action: ItemMenuAction, list_id: Option<String>) {
    let target = ItemMenuTarget {
        item_id: item.id.clone(),
        title: item.title.clone(),
        series_id: item.series_id.clone(),
        list_id,
    };
    ui.ctx()
        .data_mut(|data| data.insert_temp(chosen_id(), (target, action)));
}

/// Shows the menu when `response` is secondary-clicked, or focused and Shift+F10 or the Menu
/// key is pressed, and records the chosen entry.
pub(crate) fn attach(response: &egui::Response, item: &MediaItem) {
    attach_with_entries(response, item, &[]);
}

/// [`attach`] plus entries only valid in the caller's context, such as Remove from row on Home.
pub(crate) fn attach_with_entries(
    response: &egui::Response,
    item: &MediaItem,
    extra: &[ItemMenuAction],
) {
    // Keep an open menu alive when focus moves to a menu item. Otherwise only
    // the focused or secondary-clicked card can open one this frame.
    if response.secondary_clicked()
        || response.has_focus()
        || egui::Popup::is_any_open(&response.ctx)
    {
        menu_popup(response).show(|ui| show(ui, item, extra));
    }
}

/// The card's context menu. Opened from the keyboard it sits under the card instead of at the
/// pointer.
fn menu_popup(response: &egui::Response) -> egui::Popup<'_> {
    let ctx = &response.ctx;
    let opened_by_keyboard = response.id.with("kattri-keyboard-menu");
    let pressed = response.has_focus()
        && ctx.input_mut(|input| {
            input.consume_key(egui::Modifiers::SHIFT, egui::Key::F10)
                || input.consume_key(egui::Modifiers::NONE, egui::Key::Menu)
        });
    if pressed {
        ctx.data_mut(|data| data.insert_temp(opened_by_keyboard, true));
    }
    let popup = egui::Popup::context_menu(response);
    if response.secondary_clicked() {
        ctx.data_mut(|data| data.remove::<bool>(opened_by_keyboard));
        return popup;
    }
    if !ctx
        .data(|data| data.get_temp::<bool>(opened_by_keyboard))
        .unwrap_or(false)
    {
        return popup;
    }
    let popup = popup.anchor(egui::PopupAnchor::ParentRect(response.rect));
    if pressed {
        popup.open_memory(Some(egui::SetOpenCommand::Bool(true)))
    } else {
        if !popup.is_open() {
            ctx.data_mut(|data| data.remove::<bool>(opened_by_keyboard));
        }
        popup
    }
}

pub(crate) fn menu_row(ui: &mut egui::Ui, text: &str) -> egui::Response {
    let colors = crate::theme::active_palette();
    let width = ui.available_width().max(180.0);
    let (rect, response) = ui.allocate_exact_size(egui::vec2(width, 30.0), egui::Sense::click());
    if ui.is_rect_visible(rect) {
        if response.hovered() || response.has_focus() || response.is_pointer_button_down_on() {
            let fill = if response.is_pointer_button_down_on() {
                colors.active
            } else {
                colors.hover
            };
            ui.painter().rect_filled(
                rect,
                crate::theme::corner_radius(crate::theme::RADIUS_CONTROL),
                fill,
            );
        }
        if response.has_focus() {
            ui.painter().rect_stroke(
                rect,
                crate::theme::corner_radius(crate::theme::RADIUS_CONTROL),
                egui::Stroke::new(crate::theme::FOCUS_RING_WIDTH, colors.focus),
                egui::StrokeKind::Inside,
            );
        }
        let text_pos = egui::pos2(rect.left() + 10.0, rect.center().y);
        ui.painter().text(
            text_pos,
            egui::Align2::LEFT_CENTER,
            text,
            egui::FontId::proportional(14.0),
            colors.text,
        );
    }
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, text));
    response
}

pub(crate) fn menu_separator(ui: &mut egui::Ui) {
    let colors = crate::theme::active_palette();
    let width = ui.available_width().max(180.0);
    let (rect, _) = ui.allocate_exact_size(egui::vec2(width, 9.0), egui::Sense::hover());
    if ui.is_rect_visible(rect) {
        let y = rect.center().y;
        ui.painter().line_segment(
            [
                egui::pos2(rect.left() + 6.0, y),
                egui::pos2(rect.right() - 6.0, y),
            ],
            egui::Stroke::new(1.0, colors.divider),
        );
    }
}

fn show(ui: &mut egui::Ui, item: &MediaItem, extra: &[ItemMenuAction]) {
    let colors = crate::theme::active_palette();
    ui.set_min_width(210.0);
    ui.spacing_mut().item_spacing.y = 4.0;
    ui.visuals_mut().widgets.inactive.weak_bg_fill = egui::Color32::TRANSPARENT;
    ui.visuals_mut().widgets.inactive.bg_stroke = egui::Stroke::NONE;
    ui.visuals_mut().widgets.hovered.weak_bg_fill = colors.hover;
    ui.visuals_mut().widgets.hovered.bg_stroke = egui::Stroke::NONE;
    ui.add_space(2.0);
    ui.horizontal(|ui| {
        ui.add_space(10.0);
        ui.label(egui::RichText::new(&item.title).strong().color(colors.text));
    });
    menu_separator(ui);
    for action in menu_entries(item, extra) {
        let text = if action == ItemMenuAction::Play && item.resume_ticks().is_some() {
            ui_text(ids::PLAYBACK_BUTTON_RESUME)
        } else {
            label(action)
        };
        if menu_row(ui, text).clicked() {
            choose(ui, item, action, None);
            ui.close();
        }
    }
    let playlists: Option<MenuPlaylists> = ui.ctx().data(|data| data.get_temp(playlists_id()));
    if let Some(playlists) = playlists.filter(|playlists| !playlists.is_empty())
        && can_join_playlist(item)
    {
        list_submenu(ui, item, ItemMenuAction::AddToPlaylist, &playlists);
    }
    let subtitles: bool = ui
        .ctx()
        .data(|data| data.get_temp(subtitles_id()))
        .unwrap_or(false);
    if subtitles && can_search_subtitles(item) {
        let action = ItemMenuAction::SearchSubtitles;
        if menu_row(ui, label(action)).clicked() {
            choose(ui, item, action, None);
            ui.close();
        }
    }
    let admin: bool = ui
        .ctx()
        .data(|data| data.get_temp(admin_id()))
        .unwrap_or(false);
    if admin {
        menu_separator(ui);
        let collections: Option<MenuPlaylists> =
            ui.ctx().data(|data| data.get_temp(collections_id()));
        if let Some(collections) = collections.filter(|collections| !collections.is_empty())
            && can_join_playlist(item)
        {
            list_submenu(ui, item, ItemMenuAction::AddToCollection, &collections);
        }
        for action in admin_entries(item) {
            if menu_row(ui, label(action)).clicked() {
                choose(ui, item, action, None);
                ui.close();
            }
        }
    }
}

/// A submenu of named lists (playlists or collections); choosing one records `action` with it.
fn list_submenu(
    ui: &mut egui::Ui,
    item: &MediaItem,
    action: ItemMenuAction,
    lists: &MenuPlaylists,
) {
    ui.menu_button(label(action), |ui| {
        ui.set_min_width(180.0);
        ui.spacing_mut().item_spacing.y = 4.0;
        egui::ScrollArea::vertical()
            .max_height(320.0)
            .show(ui, |ui| {
                for (list_id, name) in lists.iter() {
                    if menu_row(ui, name).clicked() {
                        choose(ui, item, action, Some(list_id.clone()));
                        ui.close();
                    }
                }
            });
    });
}

/// The entry chosen since the last call, if any.
pub(crate) fn take(ctx: &egui::Context) -> Option<(ItemMenuTarget, ItemMenuAction)> {
    ctx.data_mut(|data| {
        let chosen = data.get_temp(chosen_id());
        data.remove::<(ItemMenuTarget, ItemMenuAction)>(chosen_id());
        chosen
    })
}

/// Same menu for a server DTO, for callers that have no catalog entry for it yet. The catalog item
/// is built only when the menu opens, so a frame of results costs nothing.
#[cfg(test)]
pub(crate) fn attach_dto(
    ui: &mut egui::Ui,
    response: &egui::Response,
    dto: &jellyfin_api::BaseItemDto,
) -> bool {
    let item = MediaItem::from_api(dto.clone());
    card_actions(ui, response, &item)
}

/// Inset controls share the card's hover area, so moving onto either control keeps it visible.
/// Return true when an overlay action should take precedence over opening the card.
pub(crate) fn card_actions(ui: &mut egui::Ui, card: &egui::Response, item: &MediaItem) -> bool {
    attach(card, item);
    card_rect_actions(
        ui,
        card.id,
        card.rect,
        card.contains_pointer(),
        card.has_focus(),
        item,
        &[],
    )
}

/// Renders the hover/focus `⋯` menu and `✓` mark-played overlay buttons inside `card_rect`.
/// `extra` adds context-only entries to the `⋯` menu.
pub(crate) fn card_rect_actions(
    ui: &mut egui::Ui,
    card_id: egui::Id,
    card_rect: egui::Rect,
    card_hovered: bool,
    card_has_focus: bool,
    item: &MediaItem,
    extra: &[ItemMenuAction],
) -> bool {
    if !ui.is_rect_visible(card_rect) {
        return false;
    }
    let more_rect = egui::Rect::from_min_size(
        card_rect.right_top() + egui::vec2(-33.0, 5.0),
        egui::vec2(28.0, 27.0),
    );
    let more_id = card_id.with("more-actions");
    let played_id = card_id.with("played-action");
    let popup_id = more_id.with("popup");
    let reveal = card_hovered
        || card_has_focus
        || egui::Popup::is_id_open(ui.ctx(), popup_id)
        || ui.memory(|memory| memory.has_focus(more_id) || memory.has_focus(played_id));
    if !reveal {
        return false;
    }
    let colors = crate::theme::active_palette();
    let more = ui.interact(more_rect, more_id, egui::Sense::click());
    let paint = |response: &egui::Response, glyph: &str, name: &str| {
        response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, name));
        let fill = if response.hovered() || response.has_focus() {
            colors.hover
        } else {
            colors.overlay_fill()
        };
        let radius = crate::theme::corner_radius(crate::theme::RADIUS_CONTROL);
        ui.painter().rect_filled(response.rect, radius, fill);
        if response.has_focus() {
            ui.painter().rect_stroke(
                response.rect,
                radius,
                egui::Stroke::new(crate::theme::FOCUS_RING_WIDTH, colors.focus),
                egui::StrokeKind::Inside,
            );
        }
        ui.painter().text(
            response.rect.center(),
            egui::Align2::CENTER_CENTER,
            glyph,
            egui::FontId::proportional(18.0),
            colors.text,
        );
    };
    paint(&more, "⋯", ui_text(ids::SHELL_NAV_MORE));
    egui::Popup::menu(&more)
        .id(popup_id)
        .show(|ui| show(ui, item, extra));
    let mut handled = more.clicked();
    let action = ItemMenuAction::SetPlayed(!item.played);
    if entries(item).contains(&action) {
        let played = ui.interact(
            more_rect.translate(egui::vec2(-32.0, 0.0)),
            played_id,
            egui::Sense::click(),
        );
        paint(&played, "✓", label(action));
        if played.clone().on_hover_text(label(action)).clicked() {
            choose(ui, item, action, None);
            handled = true;
        }
    }
    handled
}

#[cfg(test)]
mod tests {
    use super::*;

    fn item(json: serde_json::Value) -> MediaItem {
        MediaItem::from_api(serde_json::from_value(json).expect("item fixture"))
    }

    #[test]
    fn episode_menu_offers_resume_series_and_toggles_from_user_data() {
        let episode = item(serde_json::json!({
            "Id": "ep", "Name": "Pilot", "Type": "Episode", "SeriesId": "show",
            "UserData": {"PlaybackPositionTicks": 5, "Played": false, "IsFavorite": true}
        }));
        assert_eq!(
            entries(&episode),
            [
                ItemMenuAction::Play,
                ItemMenuAction::PlayFromStart,
                ItemMenuAction::PlayOn,
                ItemMenuAction::Open,
                ItemMenuAction::GoToSeries,
                ItemMenuAction::SetPlayed(true),
                ItemMenuAction::SetFavorite(false),
                ItemMenuAction::Download,
                ItemMenuAction::AddToLocalPlaylist,
            ]
        );
    }

    #[test]
    fn books_offer_download_instead_of_play_and_videos_play() {
        let book = item(serde_json::json!({"Id": "b", "Name": "Notes", "Type": "Book"}));
        let actions = entries(&book);
        assert!(!actions.contains(&ItemMenuAction::Play));
        assert!(actions.contains(&ItemMenuAction::Download));
        for item_type in ["Video", "MusicVideo"] {
            let video = item(serde_json::json!({"Id": "v", "Name": "Clip", "Type": item_type}));
            let actions = entries(&video);
            assert_eq!(actions.first(), Some(&ItemMenuAction::Play), "{item_type}");
            assert!(actions.contains(&ItemMenuAction::Download), "{item_type}");
        }
    }

    #[test]
    fn series_cannot_be_downloaded_and_folders_only_open() {
        let series = item(serde_json::json!({"Id": "s", "Name": "Show", "Type": "Series"}));
        let actions = entries(&series);
        assert!(!actions.contains(&ItemMenuAction::Download));
        assert!(!actions.contains(&ItemMenuAction::GoToSeries));
        assert!(!actions.contains(&ItemMenuAction::PlayFromStart));
        let folder = item(serde_json::json!({"Id": "f", "Name": "F", "Type": "Folder"}));
        assert_eq!(entries(&folder), [ItemMenuAction::Open]);
    }

    #[test]
    fn play_on_is_offered_for_playable_items_but_not_folders_or_books() {
        let movie = item(serde_json::json!({"Id": "m", "Name": "Film", "Type": "Movie"}));
        assert!(entries(&movie).contains(&ItemMenuAction::PlayOn));
        let folder = item(serde_json::json!({"Id": "f", "Name": "F", "Type": "Folder"}));
        assert!(!entries(&folder).contains(&ItemMenuAction::PlayOn));
        let book = item(serde_json::json!({"Id": "b", "Name": "Notes", "Type": "Book"}));
        assert!(!entries(&book).contains(&ItemMenuAction::PlayOn));
    }

    #[test]
    fn a_search_result_offers_the_menu_a_catalog_card_does() {
        // Search hands the menu a server DTO, so it converts on demand. The entries must match
        // what the same item shows as a library card.
        let dto: jellyfin_api::BaseItemDto = serde_json::from_value(serde_json::json!({
            "Id": "mov", "Name": "Film", "Type": "Movie"
        }))
        .expect("dto fixture");
        assert_eq!(
            entries(&MediaItem::from_api(dto)),
            [
                ItemMenuAction::Play,
                ItemMenuAction::PlayOn,
                ItemMenuAction::Open,
                ItemMenuAction::SetPlayed(true),
                ItemMenuAction::SetFavorite(true),
                ItemMenuAction::Download,
                ItemMenuAction::AddToLocalPlaylist,
            ]
        );
    }

    #[test]
    fn music_tracks_can_join_the_queue_but_albums_cannot() {
        let track = item(serde_json::json!({"Id": "t", "Name": "Song", "Type": "Audio"}));
        let actions = entries(&track);
        assert!(actions.contains(&ItemMenuAction::PlayNextInQueue));
        assert!(actions.contains(&ItemMenuAction::AddToQueue));
        let album = item(serde_json::json!({"Id": "a", "Name": "LP", "Type": "MusicAlbum"}));
        assert!(!entries(&album).contains(&ItemMenuAction::AddToQueue));
        assert!(can_join_playlist(&album));
        let folder = item(serde_json::json!({"Id": "f", "Name": "F", "Type": "Folder"}));
        assert!(!can_join_playlist(&folder));
    }

    #[test]
    fn shift_f10_on_a_focused_card_opens_its_menu() {
        let ctx = egui::Context::default();
        let card = item(serde_json::json!({"Id": "m", "Name": "Film", "Type": "Movie"}));
        let frame = |ctx: &egui::Context, events: Vec<egui::Event>, focus: bool| {
            let mut opened = false;
            let mut output = ctx.run_ui(
                egui::RawInput {
                    events,
                    ..Default::default()
                },
                |ui| {
                    let response = ui.add(egui::Button::new("card").sense(egui::Sense::click()));
                    if focus {
                        response.request_focus();
                    }
                    attach(&response, &card);
                    opened = menu_popup(&response).is_open();
                },
            );
            output.textures_delta.clear();
            opened
        };
        assert!(!frame(&ctx, Vec::new(), true), "closed until asked");
        let shift_f10 = egui::Event::Key {
            key: egui::Key::F10,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::SHIFT,
        };
        assert!(frame(&ctx, vec![shift_f10], false), "opens under the card");
        assert!(frame(&ctx, Vec::new(), false), "and stays open");
    }

    #[test]
    fn admin_entries_follow_jellyfin_web() {
        let movie = item(serde_json::json!({"Id": "m", "Name": "Film", "Type": "Movie"}));
        assert_eq!(
            admin_entries(&movie),
            [
                ItemMenuAction::EditMetadata,
                ItemMenuAction::Identify,
                ItemMenuAction::EditImages,
                ItemMenuAction::RefreshMetadata,
                ItemMenuAction::Delete,
            ]
        );
        let episode = item(serde_json::json!({"Id": "e", "Name": "Pilot", "Type": "Episode"}));
        assert!(!admin_entries(&episode).contains(&ItemMenuAction::Identify));
        let view =
            item(serde_json::json!({"Id": "v", "Name": "Films", "Type": "CollectionFolder"}));
        assert_eq!(admin_entries(&view), [ItemMenuAction::RefreshMetadata]);
    }

    #[test]
    fn remove_from_home_is_offered_only_through_context_entries() {
        let movie = item(serde_json::json!({"Id": "m", "Name": "Film", "Type": "Movie"}));
        assert!(!entries(&movie).contains(&ItemMenuAction::RemoveFromHome));
        assert_eq!(
            menu_entries(&movie, &[ItemMenuAction::RemoveFromHome]).last(),
            Some(&ItemMenuAction::RemoveFromHome)
        );
        assert_eq!(menu_entries(&movie, &[]), entries(&movie));
    }

    #[test]
    fn chosen_entry_is_taken_once() {
        let ctx = egui::Context::default();
        let target = ItemMenuTarget {
            item_id: "a".into(),
            title: "A".into(),
            series_id: None,
            list_id: None,
        };
        ctx.data_mut(|data| data.insert_temp(chosen_id(), (target.clone(), ItemMenuAction::Play)));
        assert_eq!(take(&ctx), Some((target, ItemMenuAction::Play)));
        assert_eq!(take(&ctx), None);
    }
}
