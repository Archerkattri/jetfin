//! Presentation-only series seasons and episodes for the egui client.
//!
//! This component owns the selected season and rendering state, but leaves data
//! loading, errors, and playback actions to its caller.

use super::{direction, ui_text, ui_text_args};
use egui::{Color32, ProgressBar, RichText, Ui};
use jellyfin_api::BaseItemDto;
use kattri_i18n::ids;

const TICKS_PER_MINUTE: i64 = 10_000_000 * 60;

/// Stateful season selector. The selected season is retained by item ID when
/// refreshed data arrives, and otherwise falls back to the first ordered season.
#[derive(Debug, Default)]
pub struct SeriesPresentation {
    selected_season_id: Option<String>,
    hide_unwatched_spoilers: bool,
}

/// User-visible result of drawing the series presentation.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct SeriesPresentationResponse {
    pub selected_season_id: Option<String>,
    /// The episode whose play button was pressed.
    pub activated_episode_id: Option<String>,
    pub start_over: bool,
    /// The episode whose title was pressed, to open its page.
    pub opened_episode_id: Option<String>,
    /// The next bounded episode page requested by the viewer.
    pub requested_page_start_index: Option<u32>,
}

/// Paging state supplied by the parent app for the selected season.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct EpisodePageState {
    pub start_index: u32,
    pub has_next_page: bool,
    pub loading: bool,
}

impl SeriesPresentation {
    /// Hide plot summaries for unwatched episodes in the season list.
    pub fn set_hide_unwatched_spoilers(&mut self, hide: bool) {
        self.hide_unwatched_spoilers = hide;
    }

    /// Draws season tabs and the episodes belonging to the selected season.
    pub fn show(
        &mut self,
        ui: &mut Ui,
        seasons: &[BaseItemDto],
        episodes: &[BaseItemDto],
        thumbnails: &std::collections::HashMap<String, egui::TextureHandle>,
    ) -> SeriesPresentationResponse {
        self.show_paged(
            ui,
            seasons,
            episodes,
            thumbnails,
            EpisodePageState::default(),
        )
    }

    /// Draws one bounded episode page and its Previous/Next controls.
    pub fn show_paged(
        &mut self,
        ui: &mut Ui,
        seasons: &[BaseItemDto],
        episodes: &[BaseItemDto],
        thumbnails: &std::collections::HashMap<String, egui::TextureHandle>,
        page: EpisodePageState,
    ) -> SeriesPresentationResponse {
        let colors = crate::theme::active_palette();
        let ordered = ordered_seasons(seasons);
        if ordered.is_empty() {
            self.selected_season_id = None;
            ui.label(RichText::new(ui_text(ids::SERIES_EMPTY_NO_SEASONS)).weak());
            return SeriesPresentationResponse::default();
        }

        if !ordered.iter().any(|season| {
            self.selected_season_id
                .as_deref()
                .is_some_and(|selected| selected == season.id)
        }) {
            self.selected_season_id = Some(ordered[0].id.clone());
        }

        ui.add_space(6.0);
        let season_tab_width = (ui.available_width() / 4.0).clamp(112.0, 170.0);
        ui.horizontal_wrapped(|ui| {
            for season in &ordered {
                let label = season_label(season);
                let selected = self.selected_season_id.as_deref() == Some(season.id.as_str());
                let response = ui.add_sized(
                    egui::vec2(season_tab_width, 42.0),
                    egui::Button::selectable(selected, label),
                );
                if response.clicked() {
                    self.selected_season_id = Some(season.id.clone());
                }
            }
        });

        let selected_season = ordered
            .iter()
            .find(|season| self.selected_season_id.as_deref() == Some(season.id.as_str()));
        let mut activated_episode_id = None;
        let mut start_over = false;
        let mut opened_episode_id = None;
        let mut requested_page_start_index = None;
        if let Some(season) = selected_season {
            let season_index = season.index_number;
            let matching_episodes = episodes
                .iter()
                .filter(|episode| episode.parent_index_number == season_index)
                .collect::<Vec<_>>();
            let matching_episodes = ordered_episode_refs(&matching_episodes);
            let matching_episode_count = matching_episodes.len();

            ui.add_space(8.0);
            if matching_episodes.is_empty() {
                egui::Frame::new()
                    .fill(colors.raised)
                    .stroke(egui::Stroke::new(1.0, colors.divider))
                    .corner_radius(crate::theme::corner_radius(crate::theme::RADIUS_OVERLAY))
                    .inner_margin(egui::Margin::symmetric(18, 16))
                    .show(ui, |ui| {
                        ui.label(
                            RichText::new(ui_text(ids::SERIES_EMPTY_NO_EPISODES))
                                .color(colors.muted),
                        );
                    });
            } else {
                ui.add_space(4.0);
                for episode in matching_episodes {
                    match episode_row(
                        ui,
                        episode,
                        thumbnails.get(&episode.id),
                        self.hide_unwatched_spoilers,
                    ) {
                        Some(EpisodeRowAction::Play { from_start }) => {
                            activated_episode_id = Some(episode.id.clone());
                            start_over = from_start;
                        }
                        Some(EpisodeRowAction::Open) => {
                            opened_episode_id = Some(episode.id.clone());
                        }
                        None => {}
                    }
                }
            }

            if page.start_index > 0 || page.has_next_page {
                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    let previous = ui.add_enabled(
                        !page.loading && page.start_index > 0,
                        egui::Button::new(ui_text(ids::PHOTOS_BUTTON_PREVIOUS_PAGE)),
                    );
                    if previous.clicked() {
                        requested_page_start_index = previous_page_start_index(page.start_index);
                    }
                    let next = ui.add_enabled(
                        !page.loading && page.has_next_page,
                        egui::Button::new(ui_text(ids::PHOTOS_BUTTON_NEXT_PAGE)),
                    );
                    if next.clicked() {
                        requested_page_start_index =
                            next_page_start_index(page.start_index, matching_episode_count);
                    }
                });
            }
        }

        SeriesPresentationResponse {
            selected_season_id: self.selected_season_id.clone(),
            activated_episode_id,
            start_over,
            opened_episode_id,
            requested_page_start_index,
        }
    }
}

/// Orders numbered seasons numerically, then Specials (season zero), then
/// seasons without an index. IDs make ties deterministic.
pub fn ordered_seasons(seasons: &[BaseItemDto]) -> Vec<&BaseItemDto> {
    let mut ordered = seasons.iter().collect::<Vec<_>>();
    ordered.sort_by_key(|season| season_order(season));
    ordered
}

fn season_order(season: &BaseItemDto) -> (u8, i32, &str) {
    match season.index_number {
        Some(0) => (1, 0, &season.id),
        Some(number) => (0, number, &season.id),
        None => (2, 0, &season.id),
    }
}

fn ordered_episode_refs<'a>(episodes: &[&'a BaseItemDto]) -> Vec<&'a BaseItemDto> {
    let mut ordered = episodes.to_vec();
    ordered.sort_by(
        |left, right| match (left.index_number, right.index_number) {
            (Some(left_number), Some(right_number)) => left_number
                .cmp(&right_number)
                .then_with(|| left.id.cmp(&right.id)),
            (Some(_), None) => std::cmp::Ordering::Less,
            (None, Some(_)) => std::cmp::Ordering::Greater,
            (None, None) => left
                .premiere_date
                .is_none()
                .cmp(&right.premiere_date.is_none())
                .then_with(|| left.premiere_date.cmp(&right.premiere_date))
                .then_with(|| left.id.cmp(&right.id)),
        },
    );
    ordered
}

fn season_label(season: &BaseItemDto) -> String {
    let name = season.name.trim();
    if !name.is_empty() {
        name.to_owned()
    } else if season.index_number == Some(0) {
        ui_text(ids::SERIES_SEASON_SPECIALS).to_owned()
    } else {
        season.index_number.map_or_else(
            || ui_text(ids::SERIES_SEASON_DEFAULT).to_owned(),
            |number| {
                ui_text_args(
                    ids::SERIES_SEASON_NUMBERED,
                    &[("number", &number.to_string())],
                )
            },
        )
    }
}

fn previous_page_start_index(start_index: u32) -> Option<u32> {
    (start_index > 0)
        .then(|| start_index.saturating_sub(jellyfin_api::JellyfinClient::MAX_EPISODE_PAGE_SIZE))
}

fn next_page_start_index(start_index: u32, episode_count: usize) -> Option<u32> {
    let loaded = u32::try_from(episode_count).ok()?;
    (loaded > 0).then(|| start_index.saturating_add(loaded))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum EpisodeRowAction {
    Play { from_start: bool },
    Open,
}

/// Size of the still shown at the start of an episode row (16:9).
const EPISODE_THUMBNAIL: egui::Vec2 = egui::vec2(160.0, 90.0);

fn episode_row(
    ui: &mut Ui,
    episode: &BaseItemDto,
    thumbnail: Option<&egui::TextureHandle>,
    hide_unwatched_spoilers: bool,
) -> Option<EpisodeRowAction> {
    let colors = crate::theme::active_palette();
    let thumb_radius = crate::theme::corner_radius(crate::theme::RADIUS_CONTROL);
    ui.push_id(&episode.id, |ui| {
        egui::Frame::new()
            .fill(colors.surface())
            .stroke(colors.rim())
            .corner_radius(crate::theme::corner_radius(crate::theme::RADIUS_CARD))
            .inner_margin(egui::Margin::symmetric(12, 10))
            .show(ui, |ui| {
                let mut action = None;
                let resume_ticks = super::item_resume_ticks(episode);
                ui.horizontal(|ui| {
                    // The still is the play target, the way a media row reads at a glance.
                    let (rect, response) =
                        ui.allocate_exact_size(EPISODE_THUMBNAIL, egui::Sense::click());
                    response.widget_info(|| {
                        egui::WidgetInfo::labeled(
                            egui::Role::Button,
                            true,
                            ui_text(if resume_ticks.is_some() {
                                ids::PLAYBACK_BUTTON_RESUME
                            } else {
                                ids::SERIES_EPISODE_PLAY
                            }),
                        )
                    });
                    match thumbnail {
                        Some(texture) => {
                            ui.painter().add(
                                egui::epaint::RectShape::filled(rect, thumb_radius, Color32::WHITE)
                                    .with_texture(
                                        texture.id(),
                                        super::artwork::cover_uv(texture.size_vec2(), rect.size()),
                                    ),
                            );
                        }
                        None => {
                            ui.painter().rect_filled(rect, thumb_radius, colors.raised);
                        }
                    }
                    if response.has_focus() {
                        ui.painter().rect_stroke(
                            rect,
                            thumb_radius,
                            egui::Stroke::new(crate::theme::FOCUS_RING_WIDTH, colors.focus),
                            egui::StrokeKind::Outside,
                        );
                    } else if response.hovered() {
                        ui.painter().rect_stroke(
                            rect,
                            thumb_radius,
                            egui::Stroke::new(1.5, colors.accent),
                            egui::StrokeKind::Outside,
                        );
                    }
                    // A small play badge so the still reads as playable.
                    let badge = egui::Rect::from_center_size(rect.center(), egui::vec2(34.0, 34.0));
                    ui.painter().circle_filled(
                        badge.center(),
                        badge.width() / 2.0,
                        Color32::from_black_alpha(168),
                    );
                    ui.painter().text(
                        badge.center(),
                        egui::Align2::CENTER_CENTER,
                        "▶",
                        egui::FontId::proportional(15.0),
                        Color32::WHITE,
                    );
                    if response.clicked() {
                        action = Some(EpisodeRowAction::Play { from_start: false });
                    }

                    ui.add_space(4.0);
                    ui.vertical(|ui| {
                        ui.horizontal(|ui| {
                            if let Some(index) = episode.index_number {
                                ui.label(
                                    RichText::new(format!("E{index}"))
                                        .size(12.0)
                                        .strong()
                                        .color(colors.muted),
                                );
                            }
                            // The badge already shows the E-number, so the title drops the prefix
                            // that the full label carries for other callers.
                            let full_label = episode_label(episode);
                            let title = match episode.index_number {
                                Some(index) => full_label
                                    .strip_prefix(&format!("E{index}  "))
                                    .unwrap_or(&full_label)
                                    .to_owned(),
                                None => full_label.clone(),
                            };
                            let open = ui.add(
                                egui::Label::new(
                                    RichText::new(title).size(15.5).strong().color(colors.text),
                                )
                                .sense(egui::Sense::click())
                                .truncate(),
                            );
                            open.widget_info(|| {
                                egui::WidgetInfo::labeled(egui::Role::Button, true, &full_label)
                            });
                            if open.clicked() {
                                action = Some(EpisodeRowAction::Open);
                            }
                            ui.with_layout(direction::trailing(egui::Align::Center), |ui| {
                                if let Some(progress) = progress_fraction(episode) {
                                    ui.add(
                                        ProgressBar::new(progress)
                                            .desired_width(96.0)
                                            .desired_height(ui.spacing().interact_size.y)
                                            .show_percentage(),
                                    );
                                } else if is_played(episode) {
                                    ui.label(
                                        RichText::new(ui_text(ids::SERIES_EPISODE_WATCHED))
                                            .size(12.0)
                                            .color(colors.muted),
                                    );
                                }
                                if let Some(runtime) = format_runtime(episode.run_time_ticks) {
                                    ui.label(RichText::new(runtime).size(12.0).color(colors.muted));
                                }
                            });
                        });
                        let played = is_played(episode);
                        if let Some(overview) =
                            kattri_client_core::discovery_insights::spoiler_safe_overview(
                                episode.overview.as_deref(),
                                true,
                                played,
                                hide_unwatched_spoilers,
                            )
                        {
                            let mut text = if hide_unwatched_spoilers && !played {
                                RichText::new(ui_text(ids::DISCOVERY_SPOILER_HIDDEN)).italics()
                            } else {
                                RichText::new(overview)
                            };
                            text = text.size(12.5).color(colors.muted);
                            ui.add(egui::Label::new(text).truncate());
                        }
                        if resume_ticks.is_some() {
                            ui.horizontal_wrapped(|ui| {
                                if let Some(from_start) =
                                    super::compact_play_buttons(ui, resume_ticks)
                                {
                                    action = Some(EpisodeRowAction::Play { from_start });
                                }
                            });
                        }
                    });
                });
                action
            })
            .inner
    })
    .inner
}

fn is_played(episode: &BaseItemDto) -> bool {
    episode
        .user_data
        .as_ref()
        .is_some_and(|user_data| user_data.played == Some(true))
}

fn episode_label(episode: &BaseItemDto) -> String {
    match episode.index_number {
        Some(index) => format!("E{index}  {}", episode.name),
        None => episode.name.clone(),
    }
}

fn format_runtime(runtime_ticks: Option<i64>) -> Option<String> {
    let total_minutes = runtime_ticks.filter(|ticks| *ticks > 0)? / TICKS_PER_MINUTE;
    if total_minutes == 0 {
        return None;
    }
    let hours = total_minutes / 60;
    let minutes = total_minutes % 60;
    Some(if hours > 0 {
        ui_text_args(
            ids::TIME_HOURS_MINUTES,
            &[
                ("hours", &hours.to_string()),
                ("minutes", &minutes.to_string()),
            ],
        )
    } else {
        ui_text_args(ids::TIME_MINUTES, &[("minutes", &minutes.to_string())])
    })
}

fn progress_fraction(episode: &BaseItemDto) -> Option<f32> {
    let user_data = episode.user_data.as_ref()?;
    if let Some(percentage) = user_data
        .played_percentage
        .filter(|percentage| percentage.is_finite() && *percentage > 0.0)
    {
        return Some((percentage / 100.0).clamp(0.0, 1.0) as f32);
    }

    let position = user_data.playback_position_ticks?;
    let runtime = episode.run_time_ticks?;
    if position <= 0 || runtime <= 0 {
        return None;
    }
    Some((position as f64 / runtime as f64).clamp(0.0, 1.0) as f32)
}

#[cfg(test)]
mod tests {
    use super::{
        SeriesPresentation, episode_label, format_runtime, next_page_start_index,
        ordered_episode_refs, ordered_seasons, previous_page_start_index, progress_fraction,
    };
    use egui::{Pos2, RawInput, Rect, Shape, Vec2};
    use jellyfin_api::BaseItemDto;
    use serde_json::json;

    const TICKS_PER_MINUTE: i64 = 10_000_000 * 60;

    fn item(id: &str, name: &str, index: Option<i32>) -> BaseItemDto {
        let mut value = json!({ "Id": id, "Name": name, "Type": "Season" });
        if let Some(index) = index {
            value["IndexNumber"] = json!(index);
        }
        serde_json::from_value(value).expect("valid Jellyfin BaseItemDto fixture")
    }

    fn text_shapes(output: &egui::FullOutput) -> Vec<String> {
        fn collect(shape: &Shape, labels: &mut Vec<String>) {
            match shape {
                Shape::Text(text) => labels.push(text.galley.job.text.clone()),
                Shape::Vec(shapes) => {
                    for shape in shapes {
                        collect(shape, labels);
                    }
                }
                _ => {}
            }
        }

        let mut labels = Vec::new();
        for clipped in &output.shapes {
            collect(&clipped.shape, &mut labels);
        }
        labels
    }

    #[test]
    fn regular_seasons_are_numbered_with_zero_last() {
        let seasons = [
            item("s0", "Specials", Some(0)),
            item("s2", "Season 2", Some(2)),
            item("s1", "Season 1", Some(1)),
        ];
        let ordered = ordered_seasons(&seasons);
        assert_eq!(
            ordered
                .iter()
                .map(|season| season.id.as_str())
                .collect::<Vec<_>>(),
            ["s1", "s2", "s0"]
        );
    }

    #[test]
    fn missing_index_season_sorts_after_numbered_seasons_and_specials() {
        let seasons = [
            item("missing", "Unnumbered", None),
            item("s0", "Specials", Some(0)),
            item("s3", "Season 3", Some(3)),
        ];
        let ordered = ordered_seasons(&seasons);
        assert_eq!(
            ordered
                .iter()
                .map(|season| season.id.as_str())
                .collect::<Vec<_>>(),
            ["s3", "s0", "missing"]
        );
    }

    #[test]
    fn duplicate_numbers_are_stable_by_item_id() {
        let seasons = [
            item("z-season", "Duplicate", Some(2)),
            item("a-season", "Duplicate", Some(2)),
        ];
        let ordered = ordered_seasons(&seasons);
        assert_eq!(ordered[0].id, "a-season");
        assert_eq!(ordered[1].id, "z-season");
    }

    #[test]
    fn episode_page_offsets_stay_within_the_bounded_page_size() {
        let page_size = jellyfin_api::JellyfinClient::MAX_EPISODE_PAGE_SIZE;
        assert_eq!(previous_page_start_index(0), None);
        assert_eq!(previous_page_start_index(page_size), Some(0));
        assert_eq!(previous_page_start_index(page_size * 2), Some(page_size));
        assert_eq!(
            next_page_start_index(0, page_size as usize),
            Some(page_size)
        );
        assert_eq!(next_page_start_index(page_size, 17), Some(page_size + 17));
        assert_eq!(next_page_start_index(page_size, 0), None);
    }

    #[test]
    fn unnumbered_episodes_follow_numbered_episodes_by_date_then_id() {
        let make_episode = |id: &str, index: Option<i32>, date: Option<&str>| {
            let mut value = json!({ "Id": id, "Name": id, "Type": "Episode" });
            if let Some(index) = index {
                value["IndexNumber"] = json!(index);
            }
            if let Some(date) = date {
                value["PremiereDate"] = json!(date);
            }
            serde_json::from_value::<BaseItemDto>(value).expect("valid episode fixture")
        };
        let episodes = [
            make_episode("later", None, Some("2022-01-01")),
            make_episode("number-2", Some(2), None),
            make_episode("undated-z", None, None),
            make_episode("number-1", Some(1), None),
            make_episode("earlier", None, Some("2021-01-01")),
            make_episode("undated-a", None, None),
        ];
        let ordered = ordered_episode_refs(&episodes.iter().collect::<Vec<_>>());
        assert_eq!(
            ordered
                .iter()
                .map(|item| item.id.as_str())
                .collect::<Vec<_>>(),
            [
                "number-1",
                "number-2",
                "earlier",
                "later",
                "undated-a",
                "undated-z"
            ]
        );
    }

    #[test]
    fn selection_defaults_to_first_ordered_season_and_preserves_valid_choice() {
        let seasons = [
            item("s2", "Season 2", Some(2)),
            item("s1", "Season 1", Some(1)),
        ];
        let mut component = SeriesPresentation::default();
        let context = egui::Context::default();
        let mut output = context.run_ui(RawInput::default(), |ui| {
            component.show(ui, &seasons, &[], &std::collections::HashMap::new());
        });
        output.textures_delta.clear();
        assert_eq!(component.selected_season_id.as_deref(), Some("s1"));

        component.selected_season_id = Some("s2".to_owned());
        let mut output = context.run_ui(RawInput::default(), |ui| {
            component.show(ui, &seasons, &[], &std::collections::HashMap::new());
        });
        output.textures_delta.clear();
        assert_eq!(component.selected_season_id.as_deref(), Some("s2"));
    }

    #[test]
    fn partial_episode_offers_both_actions_even_below_one_percent() {
        let episode = serde_json::from_value(json!({
            "Id":"episode", "Name":"Pilot", "Type":"Episode",
            "RunTimeTicks":45 * TICKS_PER_MINUTE,
            "UserData":{"PlaybackPositionTicks":35_000_000}
        }))
        .unwrap();
        let context = egui::Context::default();
        let mut output = context.run_ui(RawInput::default(), |ui| {
            super::episode_row(ui, &episode, None, false);
        });
        output.textures_delta.clear();
        let labels = text_shapes(&output);
        assert!(labels.iter().any(|label| label == "Resume at 00:00:03"));
        assert!(labels.iter().any(|label| label == "Start over"));
    }

    #[test]
    fn episode_row_renders_index_runtime_and_user_progress() {
        let episode: BaseItemDto = serde_json::from_value(json!({
            "Id": "e2",
            "Name": "The Long Night",
            "Type": "Episode",
            "IndexNumber": 2,
            "ParentIndexNumber": 1,
            "RunTimeTicks": 47 * TICKS_PER_MINUTE,
            "UserData": { "PlayedPercentage": 50.0 }
        }))
        .expect("valid Jellyfin episode fixture");
        let season = item("s1", "Season 1", Some(1));
        let mut component = SeriesPresentation::default();
        let context = egui::Context::default();
        let mut output = context.run_ui(
            RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(800.0, 500.0))),
                ..Default::default()
            },
            |ui| {
                component.show(
                    ui,
                    std::slice::from_ref(&season),
                    std::slice::from_ref(&episode),
                    &std::collections::HashMap::new(),
                );
            },
        );
        output.textures_delta.clear();
        let labels = text_shapes(&output);
        // The row shows the E-number as its own badge, so the title text is the bare name.
        assert!(labels.iter().any(|label| label == "E2"));
        assert!(labels.iter().any(|label| label == "The Long Night"));
        assert!(labels.iter().any(|label| label == "47m"));
        assert!(labels.iter().any(|label| label == "50%"));
    }

    #[test]
    fn progress_prefers_percentage_then_uses_position_and_runtime() {
        let episode: BaseItemDto = serde_json::from_value(json!({
            "Id": "e1", "Name": "Episode", "Type": "Episode",
            "RunTimeTicks": 1000,
            "UserData": { "PlayedPercentage": 25.0, "PlaybackPositionTicks": 500 }
        }))
        .expect("valid Jellyfin episode fixture");
        assert_eq!(progress_fraction(&episode), Some(0.25));

        let position_only: BaseItemDto = serde_json::from_value(json!({
            "Id": "e2", "Name": "Episode", "Type": "Episode",
            "RunTimeTicks": 1000,
            "UserData": { "PlaybackPositionTicks": 500 }
        }))
        .expect("valid Jellyfin episode fixture");
        assert_eq!(progress_fraction(&position_only), Some(0.5));
        assert_eq!(episode_label(&position_only), "Episode");
    }

    #[test]
    fn runtime_formatter_hides_unusable_values() {
        assert_eq!(format_runtime(None), None);
        assert_eq!(format_runtime(Some(0)), None);
        assert_eq!(
            format_runtime(Some(65 * TICKS_PER_MINUTE)),
            Some("1h 5m".into())
        );
    }

    #[test]
    fn unwatched_episode_overview_is_hidden_when_spoiler_guard_enabled() {
        let season: BaseItemDto = serde_json::from_value(json!({
            "Id": "s1", "Name": "Season 1", "Type": "Season", "IndexNumber": 1
        }))
        .expect("valid season fixture");
        let unwatched: BaseItemDto = serde_json::from_value(json!({
            "Id": "e1",
            "Name": "Finale",
            "Type": "Episode",
            "ParentIndexNumber": 1,
            "IndexNumber": 1,
            "Overview": "Secret ending twist revealed here.",
            "UserData": { "Played": false }
        }))
        .expect("valid unwatched episode fixture");
        let watched: BaseItemDto = serde_json::from_value(json!({
            "Id": "e2",
            "Name": "Pilot",
            "Type": "Episode",
            "ParentIndexNumber": 1,
            "IndexNumber": 2,
            "Overview": "Opening pilot summary.",
            "UserData": { "Played": true }
        }))
        .expect("valid watched episode fixture");

        let episodes = [unwatched, watched];
        let mut component = SeriesPresentation::default();
        component.set_hide_unwatched_spoilers(true);
        let context = egui::Context::default();
        let mut output = context.run_ui(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(720.0, 480.0),
                )),
                ..Default::default()
            },
            |ui| {
                component.show(
                    ui,
                    std::slice::from_ref(&season),
                    &episodes,
                    &std::collections::HashMap::new(),
                );
            },
        );
        output.textures_delta.clear();
        let labels = text_shapes(&output);
        assert!(
            !labels.iter().any(|l| l.contains("Secret ending twist")),
            "unwatched episode spoiler should be hidden: {labels:?}"
        );
        assert!(
            labels
                .iter()
                .any(|l| l.contains("Plot summary hidden until watched")),
            "spoiler placeholder should appear: {labels:?}"
        );
        assert!(
            labels.iter().any(|l| l.contains("Opening pilot summary")),
            "watched episode overview should remain visible: {labels:?}"
        );
    }
}
