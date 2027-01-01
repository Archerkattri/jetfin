//! Read-only metadata panel for a Jellyfin library item.

use super::{direction, ui_text, ui_text_args};
use egui::{Color32, FontId, RichText, Ui};
use jellyfin_api::{BaseItemDto, UserItemDataDto};
use kattri_i18n::ids;
use kattri_settings::LayoutHeightPercent;

const TICKS_PER_MINUTE: i64 = 10_000_000 * 60;
const OVERVIEW_MAX_LINES: usize = 6;
const OVERVIEW_FONT_SIZE: f32 = 16.0;
const OVERVIEW_SEARCH_CHAR_BUDGET: usize = 1024;
/// Smallest header kept when the viewer shrinks the backdrop. The text block still expands
/// the header past this when it needs the room, so nothing overlaps.
const BACKDROP_MIN_USABLE_HEIGHT: f32 = 240.0;

/// Height of the details header backdrop for a content width and the viewer's percentage.
///
/// 100% is exactly the shipped responsive height (16:9 of the width, clamped to 320..=460);
/// lower percentages shrink it but never below a usable minimum.
fn backdrop_height(width: f32, percent: LayoutHeightPercent) -> f32 {
    let base = (width.max(1.0) * 9.0 / 16.0).clamp(320.0, 460.0);
    percent.scale(base, BACKDROP_MIN_USABLE_HEIGHT)
}

/// Watched-toggle state for one item. The flag flips as soon as a change is
/// requested, further changes are refused while that request is in flight, and
/// a failed request restores the value from before the change.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WatchedToggle {
    played: bool,
    /// The played value to restore if the in-flight request fails.
    revert_to: Option<bool>,
}

impl WatchedToggle {
    /// Missing `UserData` or a missing `Played` flag both mean unplayed.
    pub fn from_user_data(user_data: Option<&UserItemDataDto>) -> Self {
        Self {
            played: user_data.and_then(|data| data.played).unwrap_or(false),
            revert_to: None,
        }
    }

    pub fn played(&self) -> bool {
        self.played
    }

    pub fn is_pending(&self) -> bool {
        self.revert_to.is_some()
    }

    /// Flips the flag and returns the played value to send, or `None` when a
    /// request is already in flight.
    pub fn begin(&mut self) -> Option<bool> {
        if self.is_pending() {
            return None;
        }
        self.revert_to = Some(self.played);
        self.played = !self.played;
        Some(self.played)
    }

    /// Accepts the server's confirmed value and clears the in-flight state.
    pub fn succeed(&mut self, played: bool) {
        self.played = played;
        self.revert_to = None;
    }

    /// Restores the value from before the failed request.
    pub fn fail(&mut self) {
        if let Some(previous) = self.revert_to.take() {
            self.played = previous;
        }
    }
}

/// What the details header reports back to its caller.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DetailHeaderResponse {
    /// The Back pill was pressed.
    pub back: bool,
    /// A clickable crew credit was pressed; open this person's filmography.
    pub person_id: Option<String>,
}

/// Local presentation state for the expandable overview. It deliberately owns
/// no item actions; callers decide how selection and playback are handled.
#[derive(Debug, Default)]
pub struct DetailPanel {
    overview_expanded: bool,
    cached_overview: Option<CachedClampedOverview>,
    requested_chapter_ticks: Option<u64>,
    logo: Option<egui::load::SizedTexture>,
    /// Viewer height preference for the header backdrop, 45-100% of the shipped height.
    backdrop_height_percent: LayoutHeightPercent,
    /// Hide plot summaries on unwatched episodes until watched or explicitly revealed.
    hide_unwatched_spoilers: bool,
    /// Item ID whose hidden episode summary the viewer explicitly revealed in this view.
    revealed_spoiler_item_id: Option<String>,
    /// Compact specifications from the selected available media source, shown in the header.
    media_specs: Option<String>,
    pub(super) subtitle_draft: Option<kattri_settings::SubtitleSettings>,
}

#[derive(Debug)]
struct CachedClampedOverview {
    item_id: String,
    width_bucket_px: u32,
    overview_len: usize,
    clamped_text: String,
    has_more: bool,
}

impl DetailPanel {
    /// Set or clear the optional ClearLogo texture drawn in place of the text title.
    pub fn set_logo(&mut self, logo: Option<egui::load::SizedTexture>) {
        self.logo = logo;
    }

    /// Set the header backdrop height preference, 45-100% of the shipped responsive height.
    pub fn set_backdrop_height_percent(&mut self, percent: LayoutHeightPercent) {
        self.backdrop_height_percent = percent;
    }

    /// Hide plot summaries on unwatched episodes until watched or explicitly revealed.
    pub fn set_hide_unwatched_spoilers(&mut self, hide: bool) {
        self.hide_unwatched_spoilers = hide;
    }

    /// Attach the selected available media source so its compact resolution, codec,
    /// HDR and audio specifications stay readable in the header without another request.
    pub fn set_media_source(&mut self, source: Option<&jellyfin_api::MediaSourceInfo>) {
        self.media_specs = source
            .map(super::media_source::SourceSpecs::from_source)
            .and_then(|specs| specs.compact());
    }

    pub(super) fn use_cached_specs(&mut self, item: &BaseItemDto, cached: Option<&str>) {
        if self.media_specs.is_none() {
            self.media_specs = item
                .media_streams
                .as_ref()
                .and_then(|streams| {
                    super::media_source::SourceSpecs::from_streams(streams.streams()).compact()
                })
                .or_else(|| cached.map(str::to_owned));
        }
    }

    /// Returns and clears any chapter seek requested by clicking a chapter card.
    pub fn take_requested_chapter_ticks(&mut self) -> Option<u64> {
        self.requested_chapter_ticks.take()
    }

    /// Draws the header and the overview. The header is the backdrop with the title, metadata
    /// and genres over it and a Back pill at its top left. `actions` draws the buttons at the
    /// bottom of the header's text block.
    pub fn show(
        &mut self,
        ui: &mut Ui,
        item: &BaseItemDto,
        artwork: Option<&egui::TextureHandle>,
        chapter_texture: impl Fn(usize) -> Option<egui::TextureId>,
        actions: impl FnOnce(&mut Ui),
    ) -> DetailHeaderResponse {
        let width = ui.available_width().max(1.0);
        let min_hero_height = backdrop_height(width, self.backdrop_height_percent);
        let inset = 20.0;
        let text_width = (width * 0.62)
            .max((width - 2.0 * inset).min(360.0))
            .min(700.0)
            .min((width - 2.0 * inset).max(1.0));
        let metadata = metadata_labels(item);
        let specs = self.media_specs.as_ref();
        let genres = visible_genres(item);
        let title_height = ui
            .fonts_mut(|fonts| {
                fonts.layout(
                    item.name.clone(),
                    FontId::proportional(42.0),
                    Color32::WHITE,
                    text_width,
                )
            })
            .size()
            .y;
        let metadata_height = if metadata.is_empty() { 0.0 } else { 8.0 + 22.0 };
        let reserve_specs = matches!(
            item.item_type.as_deref(),
            Some("Movie" | "Video" | "Episode")
        );
        let empty_height = if reserve_specs { 26.0 } else { 0.0 };
        let specs_height = specs.map_or(empty_height, |text| {
            let h = ui
                .fonts_mut(|fonts| {
                    fonts.layout(
                        text.clone(),
                        FontId::proportional(15.0),
                        Color32::WHITE,
                        text_width,
                    )
                })
                .size()
                .y;
            8.0 + h
        });
        let genres_height = genres.as_ref().map_or(0.0, |text| {
            let h = ui
                .fonts_mut(|fonts| {
                    fonts.layout(
                        text.clone(),
                        FontId::proportional(14.0),
                        Color32::WHITE,
                        text_width,
                    )
                })
                .size()
                .y;
            8.0 + h
        });
        let estimated_block_height =
            title_height + metadata_height + specs_height + genres_height + 8.0 + 48.0 + inset;
        let top_row_height = inset + 36.0;
        let spacer = (min_hero_height - top_row_height - estimated_block_height).max(16.0);

        let colors = crate::theme::active_palette();
        let has_artwork = artwork.is_some();
        let header_text = if has_artwork {
            Color32::WHITE
        } else {
            colors.text
        };
        let header_muted = if has_artwork {
            Color32::from_gray(205)
        } else {
            colors.muted
        };
        let bg_idx = ui.painter().add(egui::Shape::Noop);
        let mut back = false;
        let hero_response = ui.scope(|ui| {
            ui.set_min_width(width);
            ui.set_max_width(width);
            ui.set_min_height(min_hero_height);
            ui.add_space(inset);
            ui.horizontal(|ui| {
                ui.add_space(inset);
                back = ui
                    .add_sized(
                        egui::vec2(104.0, 36.0),
                        egui::Button::new(
                            RichText::new(format!(
                                "{}  {}",
                                direction::back_glyph(),
                                ui_text(ids::DETAIL_BUTTON_BACK)
                            ))
                            .size(16.0)
                            .strong()
                            .color(colors.text),
                        )
                        .fill(colors.overlay_fill())
                        .stroke(colors.rim())
                        .corner_radius(egui::CornerRadius::same(18)),
                    )
                    .clicked();
            });
            ui.add_space(spacer);
            ui.horizontal(|ui| {
                ui.add_space(inset);
                ui.with_layout(direction::vertical(), |ui| {
                    ui.set_max_width(text_width);
                    if let Some(logo) = self.logo {
                        let is_episode = item
                            .item_type
                            .as_deref()
                            .is_some_and(|kind| kind.eq_ignore_ascii_case("Episode"));
                        let max_w = text_width.min(340.0);
                        let max_h = if is_episode { 64.0 } else { 96.0 };
                        let scale = (max_w / logo.size.x.max(1.0))
                            .min(max_h / logo.size.y.max(1.0))
                            .min(1.0);
                        let draw_size = egui::vec2(
                            (logo.size.x * scale).max(1.0),
                            (logo.size.y * scale).max(1.0),
                        );
                        ui.add(
                            egui::Image::new(logo)
                                .fit_to_exact_size(draw_size)
                                .alt_text(&item.name),
                        );
                        if is_episode {
                            ui.add_space(6.0);
                            ui.add(
                                egui::Label::new(
                                    RichText::new(&item.name)
                                        .size(28.0)
                                        .strong()
                                        .color(header_text),
                                )
                                .wrap(),
                            );
                        }
                    } else {
                        ui.add(
                            egui::Label::new(
                                RichText::new(&item.name)
                                    .size(42.0)
                                    .strong()
                                    .color(header_text),
                            )
                            .wrap(),
                        );
                    }
                    if !metadata.is_empty() {
                        ui.add_space(8.0);
                        ui.horizontal_wrapped(|ui| {
                            ui.spacing_mut().item_spacing.x = 9.0;
                            for (index, label) in metadata.iter().enumerate() {
                                if index > 0 {
                                    ui.label(RichText::new("·").color(header_muted));
                                }
                                ui.label(
                                    RichText::new(label).strong().size(15.0).color(header_text),
                                );
                            }
                        });
                    }
                    if let Some(specs) = specs {
                        ui.add_space(8.0);
                        ui.add(
                            egui::Label::new(
                                RichText::new(specs.as_str())
                                    .strong()
                                    .size(15.0)
                                    .color(header_text),
                            )
                            .wrap(),
                        );
                    } else if reserve_specs {
                        ui.add_space(empty_height);
                    }
                    if let Some(genres) = genres {
                        ui.add_space(8.0);
                        ui.add(egui::Label::new(RichText::new(genres).color(header_muted)).wrap());
                    }
                    ui.add_space(8.0);
                    actions(ui);
                    show_external_links(ui, item);
                });
            });
            ui.add_space(inset);
        });

        let hero_rect = egui::Rect::from_min_size(
            hero_response.response.rect.min,
            egui::vec2(
                width,
                hero_response.response.rect.height().max(min_hero_height),
            ),
        );
        let hero_radius = crate::theme::corner_radius(crate::theme::RADIUS_OVERLAY);
        let mut bg_shapes = Vec::with_capacity(4);
        match artwork {
            Some(texture) => {
                let uv = super::row::cover_uv(texture.size_vec2(), hero_rect.size());
                bg_shapes.push(
                    egui::epaint::RectShape::filled(hero_rect, hero_radius, Color32::WHITE)
                        .with_texture(texture.id(), uv)
                        .into(),
                );
            }
            None => {
                bg_shapes.push(egui::Shape::rect_filled(
                    hero_rect,
                    hero_radius,
                    colors.raised,
                ));
                let unavailable = ui.fonts_mut(|fonts| {
                    fonts.layout_no_wrap(
                        ui_text(ids::DETAIL_ARTWORK_UNAVAILABLE).to_owned(),
                        FontId::proportional(14.0),
                        colors.muted,
                    )
                });
                let text_pos = egui::pos2(
                    if direction::is_rtl() {
                        hero_rect.left() + 28.0
                    } else {
                        hero_rect.right() - 28.0 - unavailable.size().x
                    },
                    hero_rect.top() + inset + 18.0 - unavailable.size().y * 0.5,
                );
                bg_shapes.push(egui::Shape::galley(text_pos, unavailable, colors.muted));
            }
        }
        if has_artwork {
            // Darken the side behind the text and the bottom so white copy reads on artwork.
            let dark = Color32::from_black_alpha(215);
            let clear = Color32::TRANSPARENT;
            let text_band = if direction::is_rtl() {
                egui::Rect::from_min_max(
                    egui::pos2(
                        hero_rect.right() - hero_rect.width() * 0.65,
                        hero_rect.top(),
                    ),
                    hero_rect.right_bottom(),
                )
            } else {
                egui::Rect::from_min_max(
                    hero_rect.left_top(),
                    egui::pos2(
                        hero_rect.left() + hero_rect.width() * 0.65,
                        hero_rect.bottom(),
                    ),
                )
            };
            let band_gradient = if direction::is_rtl() {
                [clear, dark, dark, clear]
            } else {
                [dark, clear, clear, dark]
            };
            bg_shapes.push(rounded_gradient_quad_shape(
                text_band,
                hero_radius,
                band_gradient,
            ));
            let bottom_band = egui::Rect::from_min_max(
                egui::pos2(hero_rect.left(), hero_rect.top() + hero_rect.height() * 0.4),
                hero_rect.right_bottom(),
            );
            bg_shapes.push(rounded_gradient_quad_shape(
                bottom_band,
                hero_radius,
                [clear, clear, dark, dark],
            ));
        }
        ui.painter().set(bg_idx, egui::Shape::Vec(bg_shapes));

        if let Some(tagline) = item
            .taglines
            .as_deref()
            .and_then(|list| list.iter().map(|s| s.trim()).find(|s| !s.is_empty()))
        {
            ui.scope(|ui| {
                ui.set_max_width(width.min(860.0));
                ui.add_space(10.0);
                ui.add(
                    egui::Label::new(
                        RichText::new(tagline)
                            .italics()
                            .size(15.0)
                            .color(colors.muted),
                    )
                    .wrap(),
                );
            });
        }

        let is_episode = item.item_type.as_deref() == Some("Episode");
        let is_played = item
            .user_data
            .as_ref()
            .and_then(|data| data.played)
            .unwrap_or(false);
        let spoiler_revealed = self.revealed_spoiler_item_id.as_deref() == Some(item.id.as_str());
        let hide_spoiler = self.hide_unwatched_spoilers && !spoiler_revealed;
        if let Some(overview) = kattri_client_core::discovery_insights::spoiler_safe_overview(
            item.overview.as_deref(),
            is_episode,
            is_played,
            hide_spoiler,
        ) {
            ui.scope(|ui| {
                ui.set_max_width(width.min(860.0));
                if hide_spoiler && is_episode && !is_played {
                    ui.add_space(14.0);
                    ui.horizontal_wrapped(|ui| {
                        ui.label(
                            RichText::new(ui_text(ids::DISCOVERY_SPOILER_HIDDEN))
                                .italics()
                                .size(OVERVIEW_FONT_SIZE)
                                .color(colors.muted),
                        );
                        if ui
                            .small_button(ui_text(ids::DISCOVERY_REVEAL_SUMMARY))
                            .clicked()
                        {
                            self.revealed_spoiler_item_id = Some(item.id.clone());
                        }
                    });
                } else {
                    self.show_overview_for(ui, &item.id, &overview);
                }
            });
        }
        let person_id = show_crew_credits(ui, item, width);
        self.show_chapters_strip(ui, item, chapter_texture);
        DetailHeaderResponse { back, person_id }
    }

    #[cfg(test)]
    fn show_overview(&mut self, ui: &mut Ui, overview: &str) {
        self.show_overview_for(ui, "", overview);
    }

    fn show_overview_for(&mut self, ui: &mut Ui, item_id: &str, overview: &str) {
        ui.add_space(14.0);
        let width = ui.available_width().max(1.0);
        let (preview, has_more) = if self.overview_expanded {
            (overview.to_owned(), false)
        } else {
            let width_bucket_px = width.round().max(1.0) as u32;
            let cache_hit = self.cached_overview.as_ref().filter(|cached| {
                cached.item_id == item_id
                    && cached.width_bucket_px == width_bucket_px
                    && cached.overview_len == overview.len()
            });
            if let Some(cached) = cache_hit {
                (cached.clamped_text.clone(), cached.has_more)
            } else {
                let (clamped_text, has_more) = clamp_overview(ui, overview, width);
                self.cached_overview = Some(CachedClampedOverview {
                    item_id: item_id.to_owned(),
                    width_bucket_px,
                    overview_len: overview.len(),
                    clamped_text: clamped_text.clone(),
                    has_more,
                });
                (clamped_text, has_more)
            }
        };
        ui.add(egui::Label::new(RichText::new(preview).size(OVERVIEW_FONT_SIZE)).wrap());
        ui.add_space(4.0);

        if !self.overview_expanded && has_more {
            if ui.button(ui_text(ids::DETAIL_BUTTON_MORE)).clicked() {
                self.overview_expanded = true;
            }
        } else if self.overview_expanded && ui.button(ui_text(ids::DETAIL_BUTTON_LESS)).clicked() {
            self.overview_expanded = false;
        }
    }

    fn show_chapters_strip(
        &mut self,
        ui: &mut Ui,
        item: &BaseItemDto,
        chapter_texture: impl Fn(usize) -> Option<egui::TextureId>,
    ) {
        let Some(chapters) = item.chapters.as_deref().filter(|list| !list.is_empty()) else {
            return;
        };
        let colors = crate::theme::active_palette();
        ui.add_space(18.0);
        ui.label(
            RichText::new("Scenes")
                .size(20.0)
                .strong()
                .color(colors.text),
        );
        ui.add_space(8.0);
        egui::ScrollArea::horizontal()
            .id_salt(("detail_chapters", &item.id))
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 12.0;
                    for (index, chapter) in chapters.iter().take(64).enumerate() {
                        let name = chapter
                            .name
                            .as_deref()
                            .map(str::trim)
                            .filter(|s| !s.is_empty())
                            .map(str::to_owned)
                            .unwrap_or_else(|| format!("Chapter {}", index + 1));
                        let ticks = chapter.start_position_ticks.unwrap_or(0);
                        let timestamp = format_chapter_timestamp(ticks);
                        let card_w = 200.0;
                        let thumb_h = 112.0;
                        let (card_rect, response) = ui.allocate_exact_size(
                            egui::vec2(card_w, thumb_h + 28.0),
                            egui::Sense::click(),
                        );
                        let response = response.on_hover_cursor(egui::CursorIcon::PointingHand);
                        let thumb_rect = egui::Rect::from_min_size(
                            card_rect.left_top(),
                            egui::vec2(card_w, thumb_h),
                        );
                        let rounding = crate::theme::corner_radius(crate::theme::RADIUS_CONTROL);
                        ui.painter()
                            .rect_filled(thumb_rect, rounding, colors.raised);
                        if let Some(texture) = chapter_texture(index) {
                            ui.painter().add(
                                egui::epaint::RectShape::filled(
                                    thumb_rect,
                                    rounding,
                                    Color32::WHITE,
                                )
                                .with_texture(
                                    texture,
                                    egui::Rect::from_min_max(
                                        egui::pos2(0.0, 0.0),
                                        egui::pos2(1.0, 1.0),
                                    ),
                                ),
                            );
                        }
                        let (border_color, border_width) = if response.has_focus() {
                            (colors.focus, crate::theme::FOCUS_RING_WIDTH)
                        } else if response.hovered() {
                            (colors.accent, 1.5)
                        } else {
                            (colors.divider, 1.0)
                        };
                        ui.painter().rect_stroke(
                            thumb_rect,
                            rounding,
                            egui::Stroke::new(border_width, border_color),
                            egui::StrokeKind::Inside,
                        );
                        // Timestamp pill in bottom-right corner of the thumbnail.
                        let ts_galley = ui.painter().layout_no_wrap(
                            timestamp.clone(),
                            egui::FontId::proportional(11.5),
                            Color32::WHITE,
                        );
                        let ts_pad = egui::vec2(6.0, 2.0);
                        let ts_rect = egui::Rect::from_min_size(
                            egui::pos2(
                                thumb_rect.right() - ts_galley.size().x - ts_pad.x * 2.0 - 6.0,
                                thumb_rect.bottom() - ts_galley.size().y - ts_pad.y * 2.0 - 6.0,
                            ),
                            ts_galley.size() + ts_pad * 2.0,
                        );
                        ui.painter().rect_filled(
                            ts_rect,
                            egui::CornerRadius::same(5),
                            Color32::from_black_alpha(190),
                        );
                        ui.painter()
                            .galley(ts_rect.left_top() + ts_pad, ts_galley, Color32::WHITE);
                        let title_color = if response.hovered() || response.has_focus() {
                            colors.accent
                        } else {
                            colors.text
                        };
                        let mut title_job = egui::text::LayoutJob::simple_singleline(
                            name.clone(),
                            egui::FontId::proportional(13.5),
                            title_color,
                        );
                        title_job.wrap = egui::text::TextWrapping::truncate_at_width(card_w);
                        let title_galley = ui.painter().layout_job(title_job);
                        ui.painter().galley(
                            egui::pos2(thumb_rect.left() + 2.0, thumb_rect.bottom() + 6.0),
                            title_galley,
                            title_color,
                        );
                        response.widget_info(|| {
                            egui::WidgetInfo::labeled(
                                egui::Role::Button,
                                true,
                                format!("{name} {timestamp}"),
                            )
                        });
                        if response.clicked() {
                            self.requested_chapter_ticks = Some(ticks);
                        }
                    }
                });
            });
    }
}

/// Draws the compact, clickable crew credits line below the synopsis. Only non-empty roles are
/// shown, and only credited people with an ID report a `person_id` when activated.
fn show_crew_credits(ui: &mut Ui, item: &BaseItemDto, width: f32) -> Option<String> {
    let credits = super::people::crew_credits(item.people.as_deref());
    if credits.is_empty() {
        return None;
    }
    let colors = crate::theme::active_palette();
    let mut activated = None;
    ui.scope(|ui| {
        ui.set_max_width(width.min(860.0));
        ui.add_space(10.0);
        ui.vertical(|ui| {
            ui.spacing_mut().item_spacing.y = 5.0;
            for credit in credits {
                ui.horizontal_wrapped(|ui| {
                    ui.spacing_mut().item_spacing.x = 6.0;
                    ui.add(
                        egui::Label::new(
                            RichText::new(credit.role.label())
                                .size(13.5)
                                .color(colors.muted),
                        )
                        .wrap(),
                    );
                    for (index, member) in credit.members.iter().enumerate() {
                        if index > 0 {
                            ui.label(RichText::new(",").size(13.5).color(colors.muted));
                        }
                        if let Some(id) = member.id.as_ref() {
                            let response = ui
                                .add(
                                    egui::Button::new(
                                        RichText::new(&member.name)
                                            .size(13.5)
                                            .strong()
                                            .color(colors.text),
                                    )
                                    .frame(false),
                                )
                                .on_hover_cursor(egui::CursorIcon::PointingHand);
                            if response.hovered() || response.has_focus() {
                                let y = (response.rect.bottom() - 1.0).max(response.rect.top());
                                ui.painter().line_segment(
                                    [
                                        egui::pos2(response.rect.left(), y),
                                        egui::pos2(response.rect.right(), y),
                                    ],
                                    egui::Stroke::new(1.0, colors.accent),
                                );
                            }
                            if response.clicked() {
                                activated = Some(id.clone());
                            }
                        } else {
                            ui.label(
                                RichText::new(&member.name)
                                    .size(13.5)
                                    .strong()
                                    .color(colors.muted),
                            );
                        }
                    }
                });
            }
        });
    });
    activated
}

fn valid_external_provider_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 64
        && id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
}

fn external_links_for_item(item: &BaseItemDto) -> Vec<(&'static str, String)> {
    let Some(provider_ids) = item.provider_ids.as_ref() else {
        return Vec::new();
    };
    let tmdb_kind = if item.item_type.as_deref().is_some_and(|kind| {
        kind.eq_ignore_ascii_case("Series")
            || kind.eq_ignore_ascii_case("Season")
            || kind.eq_ignore_ascii_case("Episode")
    }) {
        "tv"
    } else {
        "movie"
    };
    let mut links = Vec::with_capacity(3);
    if let Some(id) = provider_ids
        .get("Imdb")
        .map(String::as_str)
        .map(str::trim)
        .filter(|id| valid_external_provider_id(id))
    {
        links.push(("IMDb", format!("https://www.imdb.com/title/{id}")));
    }
    if let Some(id) = provider_ids
        .get("Tmdb")
        .map(String::as_str)
        .map(str::trim)
        .filter(|id| valid_external_provider_id(id))
    {
        links.push((
            "TMDB",
            format!("https://www.themoviedb.org/{tmdb_kind}/{id}"),
        ));
    }
    if let Some(id) = provider_ids
        .get("Tvdb")
        .map(String::as_str)
        .map(str::trim)
        .filter(|id| valid_external_provider_id(id))
    {
        links.push(("TVDb", format!("https://thetvdb.com/?tab=series&id={id}")));
    }
    links
}

fn show_external_links(ui: &mut Ui, item: &BaseItemDto) {
    let links = external_links_for_item(item);
    if links.is_empty() {
        return;
    }
    ui.add_space(6.0);
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing.x = 6.0;
        for (label, url) in links {
            if ui
                .add(
                    egui::Button::new(RichText::new(label).size(12.0))
                        .fill(crate::theme::active_palette().overlay_fill())
                        .corner_radius(crate::theme::corner_radius(crate::theme::RADIUS_OVERLAY)),
                )
                .clicked()
            {
                ui.ctx().open_url(egui::OpenUrl::new_tab(url));
            }
        }
    });
}

fn format_chapter_timestamp(ticks: u64) -> String {
    const TICKS_PER_SECOND: u64 = 10_000_000;
    let total_seconds = ticks / TICKS_PER_SECOND;
    let hours = total_seconds / 3600;
    let minutes = (total_seconds % 3600) / 60;
    let seconds = total_seconds % 60;
    if hours > 0 {
        format!("{hours:02}:{minutes:02}:{seconds:02}")
    } else {
        format!("{minutes:02}:{seconds:02}")
    }
}

fn rounded_rect_points(rect: egui::Rect, radius: egui::CornerRadius) -> Vec<egui::Pos2> {
    let r = (radius.nw as f32).clamp(0.0, (rect.width() * 0.5).min(rect.height() * 0.5));
    if r <= 0.0 {
        return vec![
            rect.left_top(),
            rect.right_top(),
            rect.right_bottom(),
            rect.left_bottom(),
        ];
    }
    const STEPS: usize = 6;
    let corners = [
        (
            egui::pos2(rect.left() + r, rect.top() + r),
            std::f32::consts::PI,
            std::f32::consts::FRAC_PI_2 * 3.0,
        ),
        (
            egui::pos2(rect.right() - r, rect.top() + r),
            std::f32::consts::FRAC_PI_2 * 3.0,
            std::f32::consts::TAU,
        ),
        (
            egui::pos2(rect.right() - r, rect.bottom() - r),
            0.0,
            std::f32::consts::FRAC_PI_2,
        ),
        (
            egui::pos2(rect.left() + r, rect.bottom() - r),
            std::f32::consts::FRAC_PI_2,
            std::f32::consts::PI,
        ),
    ];
    let mut points = Vec::with_capacity(corners.len() * (STEPS + 1));
    for (center, start_angle, end_angle) in corners {
        for step in 0..=STEPS {
            let t = step as f32 / STEPS as f32;
            let angle = start_angle + (end_angle - start_angle) * t;
            let (sin, cos) = angle.sin_cos();
            points.push(egui::pos2(center.x + cos * r, center.y + sin * r));
        }
    }
    points
}

fn lerp_color(from: Color32, to: Color32, t: f32) -> Color32 {
    let t = t.clamp(0.0, 1.0);
    let mix =
        |a: u8, b: u8| -> u8 { (f32::from(a) + (f32::from(b) - f32::from(a)) * t).round() as u8 };
    Color32::from_rgba_unmultiplied(
        mix(from.r(), to.r()),
        mix(from.g(), to.g()),
        mix(from.b(), to.b()),
        mix(from.a(), to.a()),
    )
}

fn rounded_gradient_quad_shape(
    rect: egui::Rect,
    radius: egui::CornerRadius,
    corners: [Color32; 4],
) -> egui::Shape {
    if rect.width() <= 0.0 || rect.height() <= 0.0 {
        return egui::Shape::Noop;
    }
    let points = rounded_rect_points(rect, radius);
    let sample = |pos: egui::Pos2| -> Color32 {
        let tx = ((pos.x - rect.left()) / rect.width()).clamp(0.0, 1.0);
        let ty = ((pos.y - rect.top()) / rect.height()).clamp(0.0, 1.0);
        let top = lerp_color(corners[0], corners[1], tx);
        let bottom = lerp_color(corners[3], corners[2], tx);
        lerp_color(top, bottom, ty)
    };
    let center = rect.center();
    let mut mesh = egui::Mesh::default();
    mesh.colored_vertex(center, sample(center));
    for point in &points {
        mesh.colored_vertex(*point, sample(*point));
    }
    let count = points.len() as u32;
    for index in 0..count {
        let next = if index + 1 == count { 1 } else { index + 2 };
        mesh.add_triangle(0, index + 1, next);
    }
    egui::Shape::mesh(mesh)
}

/// Formats Jellyfin's 100-nanosecond runtime ticks as a compact `h m` label.
pub fn format_runtime(runtime_ticks: Option<i64>) -> Option<String> {
    let ticks = runtime_ticks.filter(|ticks| *ticks > 0)?;
    let total_minutes = ticks / TICKS_PER_MINUTE;
    if total_minutes == 0 {
        return None;
    }

    let hours = total_minutes / 60;
    let minutes = total_minutes % 60;
    if hours > 0 {
        Some(ui_text_args(
            ids::TIME_HOURS_MINUTES,
            &[
                ("hours", &hours.to_string()),
                ("minutes", &minutes.to_string()),
            ],
        ))
    } else {
        Some(ui_text_args(
            ids::TIME_MINUTES,
            &[("minutes", &minutes.to_string())],
        ))
    }
}

fn metadata_labels(item: &BaseItemDto) -> Vec<String> {
    let mut labels = Vec::with_capacity(6);
    if let Some(year) = item.production_year {
        labels.push(year.to_string());
    }
    if let Some(runtime) = format_runtime(item.run_time_ticks) {
        labels.push(runtime);
    }
    if let Some(rating) = item
        .official_rating
        .as_deref()
        .map(str::trim)
        .filter(|rating| !rating.is_empty())
    {
        labels.push(rating.to_owned());
    }
    if let Some(rating) = item
        .community_rating
        .filter(|rating| rating.is_finite() && *rating > 0.0)
    {
        labels.push(format!("★ {rating:.1}"));
    }
    if let Some(rating) = item
        .critic_rating
        .filter(|rating| rating.is_finite() && *rating > 0.0)
    {
        labels.push(format!("{}%", rating.round() as i32));
    }
    let position_ticks = item
        .user_data
        .as_ref()
        .and_then(|user_data| user_data.playback_position_ticks);
    let show_ends_at = !matches!(
        item.item_type.as_deref(),
        Some(
            "Series"
                | "Season"
                | "BoxSet"
                | "MusicAlbum"
                | "MusicArtist"
                | "Playlist"
                | "Folder"
                | "CollectionFolder"
                | "Person"
                | "Book"
                | "Photo"
                | "PhotoAlbum"
        )
    );
    if show_ends_at && let Some(ends_at) = format_ends_at(item.run_time_ticks, position_ticks) {
        labels.push(ends_at);
    }
    labels
}

fn format_ends_at(run_time_ticks: Option<i64>, position_ticks: Option<i64>) -> Option<String> {
    const TICKS_PER_SECOND: i64 = 10_000_000;
    let total_ticks = run_time_ticks.filter(|ticks| *ticks > 0)?;
    let pos_ticks = position_ticks.unwrap_or(0).max(0);
    let remaining_ticks = total_ticks.saturating_sub(pos_ticks);
    if remaining_ticks <= 0 {
        return None;
    }
    let remaining_secs = remaining_ticks / TICKS_PER_SECOND;
    let now_secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .ok()?
        .as_secs() as i64;
    let end_secs = now_secs.checked_add(remaining_secs)?;
    let hh_mm = local_hh_mm(end_secs)?;
    Some(format!("Ends at {hh_mm}"))
}

#[cfg(unix)]
fn local_hh_mm(unix_seconds: i64) -> Option<String> {
    use std::ffi::CStr;

    let timestamp = libc::time_t::try_from(unix_seconds).ok()?;
    let mut broken_down: libc::tm = unsafe { std::mem::zeroed() };
    let mut output = [0 as libc::c_char; 16];
    let format = c"%H:%M";
    unsafe {
        if libc::localtime_r(&timestamp, &mut broken_down).is_null() {
            return None;
        }
        if libc::strftime(
            output.as_mut_ptr(),
            output.len(),
            format.as_ptr(),
            &broken_down,
        ) == 0
        {
            return None;
        }
        CStr::from_ptr(output.as_ptr())
            .to_str()
            .ok()
            .map(str::to_owned)
    }
}

#[cfg(windows)]
fn local_hh_mm(unix_seconds: i64) -> Option<String> {
    use std::ffi::{CStr, c_char};

    unsafe extern "C" {
        fn strftime(
            output: *mut c_char,
            capacity: usize,
            format: *const c_char,
            time: *const libc::tm,
        ) -> usize;
    }

    let timestamp: libc::time_t = unix_seconds;
    let mut broken_down: libc::tm = unsafe { std::mem::zeroed() };
    let mut output = [0 as libc::c_char; 16];
    let format = c"%H:%M";
    unsafe {
        if libc::localtime_s(&mut broken_down, &timestamp) != 0 {
            return None;
        }
        if strftime(
            output.as_mut_ptr(),
            output.len(),
            format.as_ptr(),
            &broken_down,
        ) == 0
        {
            return None;
        }
        CStr::from_ptr(output.as_ptr())
            .to_str()
            .ok()
            .map(str::to_owned)
    }
}

#[cfg(not(any(unix, windows)))]
fn local_hh_mm(_unix_seconds: i64) -> Option<String> {
    None
}

fn visible_genres(item: &BaseItemDto) -> Option<String> {
    let genres = item
        .genres
        .as_deref()?
        .iter()
        .map(|genre| genre.trim())
        .filter(|genre| !genre.is_empty())
        .collect::<Vec<_>>();
    (!genres.is_empty()).then(|| genres.join(" · "))
}

fn clamp_overview(ui: &Ui, text: &str, width: f32) -> (String, bool) {
    let (bounded_text, has_unmeasured_tail) = bounded_prefix(text);
    if !has_unmeasured_tail
        && layout_overview(ui, &bounded_text, width).rows.len() <= OVERVIEW_MAX_LINES
    {
        return (bounded_text, false);
    }

    let char_count = bounded_text.chars().count();
    let mut low = 0;
    let mut high = char_count;
    while low < high {
        let middle = low + (high - low).div_ceil(2);
        let candidate = format!("{}…", prefix_chars(&bounded_text, middle).trim_end());
        if layout_overview(ui, &candidate, width).rows.len() <= OVERVIEW_MAX_LINES {
            low = middle;
        } else {
            high = middle - 1;
        }
    }
    (
        format!("{}…", prefix_chars(&bounded_text, low).trim_end()),
        true,
    )
}

/// Inspects at most the preview budget plus one character to detect a tail.
fn bounded_prefix(text: &str) -> (String, bool) {
    let mut chars = text.chars();
    let prefix = chars
        .by_ref()
        .take(OVERVIEW_SEARCH_CHAR_BUDGET)
        .collect::<String>();
    (prefix, chars.next().is_some())
}

fn prefix_chars(text: &str, count: usize) -> &str {
    text.char_indices()
        .nth(count)
        .map_or(text, |(byte_index, _)| &text[..byte_index])
}

fn layout_overview(ui: &Ui, text: &str, width: f32) -> std::sync::Arc<egui::Galley> {
    let font = FontId::proportional(OVERVIEW_FONT_SIZE);
    ui.fonts_mut(|fonts| fonts.layout(text.to_owned(), font, Color32::WHITE, width))
}

#[cfg(test)]
mod tests {
    use super::{
        BACKDROP_MIN_USABLE_HEIGHT, DetailHeaderResponse, DetailPanel, OVERVIEW_SEARCH_CHAR_BUDGET,
        WatchedToggle, backdrop_height, bounded_prefix, direction, format_runtime, metadata_labels,
    };
    use egui::{Event, Modifiers, PointerButton, Pos2, RawInput, Rect, Shape, Vec2};
    use jellyfin_api::{BaseItemDto, UserItemDataDto};
    use kattri_settings::LayoutHeightPercent;
    use serde_json::json;

    const TICKS_PER_MINUTE: i64 = 10_000_000 * 60;

    #[test]
    fn backdrop_height_keeps_the_shipped_layout_by_default() {
        for width in [0.0_f32, 320.0, 640.0, 1000.0, 4000.0] {
            let shipped = (width.max(1.0) * 9.0 / 16.0).clamp(320.0, 460.0);
            assert_eq!(
                backdrop_height(width, LayoutHeightPercent::DEFAULT),
                shipped,
                "{width}"
            );
        }
    }

    #[test]
    fn backdrop_height_shrinks_to_the_floor_and_never_grows() {
        // 640 wide ships 360; 45% is 162, lifted to the floor.
        assert_eq!(
            backdrop_height(640.0, LayoutHeightPercent::MIN),
            BACKDROP_MIN_USABLE_HEIGHT
        );
        // 1000 wide is at the 460 cap; 45% of it is 207, also lifted.
        assert_eq!(
            backdrop_height(1000.0, LayoutHeightPercent::MIN),
            BACKDROP_MIN_USABLE_HEIGHT
        );
        assert_eq!(
            backdrop_height(640.0, LayoutHeightPercent::MAX),
            backdrop_height(640.0, LayoutHeightPercent::DEFAULT)
        );
    }

    #[test]
    fn watched_toggle_flips_and_blocks_a_second_change_while_pending() {
        let mut toggle = WatchedToggle::from_user_data(None);
        assert!(!toggle.played());

        assert_eq!(toggle.begin(), Some(true));
        assert!(toggle.played());
        assert!(toggle.is_pending());
        assert_eq!(toggle.begin(), None);
        assert!(toggle.played());
    }

    #[test]
    fn watched_toggle_takes_the_server_value_on_success() {
        let mut toggle = WatchedToggle::from_user_data(None);
        toggle.begin();
        toggle.succeed(true);
        assert!(toggle.played());
        assert!(!toggle.is_pending());

        assert_eq!(toggle.begin(), Some(false));
        toggle.succeed(false);
        assert!(!toggle.played());
        assert!(!toggle.is_pending());
    }

    #[test]
    fn watched_toggle_reverts_on_failure() {
        let mut toggle = WatchedToggle::from_user_data(Some(&played_user_data(true)));
        assert!(toggle.played());

        assert_eq!(toggle.begin(), Some(false));
        toggle.fail();
        assert!(toggle.played());
        assert!(!toggle.is_pending());

        toggle.fail();
        assert!(toggle.played());
    }

    #[test]
    fn watched_toggle_reads_played_flag_and_treats_missing_as_unplayed() {
        assert!(WatchedToggle::from_user_data(Some(&played_user_data(true))).played());
        assert!(!WatchedToggle::from_user_data(Some(&played_user_data(false))).played());
        assert!(!WatchedToggle::from_user_data(Some(&UserItemDataDto::default())).played());
    }

    fn played_user_data(played: bool) -> UserItemDataDto {
        UserItemDataDto {
            played: Some(played),
            ..Default::default()
        }
    }

    #[test]
    fn runtime_is_hidden_when_missing_or_zero() {
        assert_eq!(format_runtime(None), None);
        assert_eq!(format_runtime(Some(0)), None);
    }

    #[test]
    fn runtime_under_one_hour_uses_minutes() {
        assert_eq!(
            format_runtime(Some(42 * TICKS_PER_MINUTE)),
            Some("42m".into())
        );
    }

    #[test]
    fn runtime_over_one_hour_uses_hours_and_minutes() {
        assert_eq!(
            format_runtime(Some(2 * 60 * TICKS_PER_MINUTE + 7 * TICKS_PER_MINUTE)),
            Some("2h 7m".into())
        );
    }

    #[test]
    fn very_long_overview_is_bounded_before_layout() {
        let long_text = "x".repeat(100_000);
        let (prefix, has_more) = bounded_prefix(&long_text);

        assert_eq!(prefix.chars().count(), OVERVIEW_SEARCH_CHAR_BUDGET);
        assert!(has_more);
    }

    #[test]
    fn metadata_includes_non_empty_official_rating_only() {
        let item: BaseItemDto = serde_json::from_value(json!({
            "Id": "item-1",
            "Name": "Example",
            "OfficialRating": " PG-13 "
        }))
        .expect("fixture parses");
        assert_eq!(metadata_labels(&item), vec!["PG-13".to_owned()]);

        let unrated: BaseItemDto = serde_json::from_value(json!({
            "Id": "item-2",
            "Name": "Unrated",
            "OfficialRating": "  "
        }))
        .expect("fixture parses");
        assert!(metadata_labels(&unrated).is_empty());
    }

    #[test]
    fn metadata_omits_ends_at_for_series_and_containers() {
        let series: BaseItemDto = serde_json::from_value(json!({
            "Id": "series-1",
            "Name": "Example Series",
            "Type": "Series",
            "ProductionYear": 2026,
            "RunTimeTicks": 27_000_000_000i64
        }))
        .expect("series fixture parses");
        let series_labels = metadata_labels(&series);
        assert!(
            !series_labels
                .iter()
                .any(|label| label.starts_with("Ends at")),
            "Series should not show Ends at: {series_labels:?}"
        );

        let movie: BaseItemDto = serde_json::from_value(json!({
            "Id": "movie-1",
            "Name": "Example Movie",
            "Type": "Movie",
            "ProductionYear": 2026,
            "RunTimeTicks": 54_000_000_000i64
        }))
        .expect("movie fixture parses");
        let movie_labels = metadata_labels(&movie);
        assert!(
            movie_labels
                .iter()
                .any(|label| label.starts_with("Ends at")),
            "Movie should keep Ends at: {movie_labels:?}"
        );
    }

    #[test]
    fn overview_is_six_lines_until_more_expands_it() {
        let overview = format!(
            "{}.",
            "A distinctive overview sentence with enough words to wrap across lines".repeat(40)
        );
        let context = egui::Context::default();
        let mut panel = DetailPanel::default();

        let collapsed = show_overview(&context, &mut panel, &overview, Vec::new());
        let preview = text_shape_ending_with(&collapsed, '…')
            .expect("collapsed overview preview is rendered");
        assert!(preview.galley.rows.len() <= 6);
        assert_ne!(preview.galley.job.text, overview);
        assert!(text_shape(&collapsed, "More").is_some());
        assert!(text_shape(&collapsed, &overview).is_none());

        let more = text_shape(&collapsed, "More").expect("More button is rendered");
        let click_position = more.pos + more.galley.rect.size() / 2.0;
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
        let _ = show_overview(&context, &mut panel, &overview, pointer_events(true));
        let _ = show_overview(&context, &mut panel, &overview, pointer_events(false));

        let expanded = show_overview(&context, &mut panel, &overview, Vec::new());
        let full_overview = text_shape(&expanded, &overview).expect("full overview is rendered");
        assert!(full_overview.galley.rows.len() > 6);
        assert!(text_shape(&expanded, "Less").is_some());
        assert!(text_shape(&expanded, "More").is_none());
    }

    fn show_overview(
        context: &egui::Context,
        panel: &mut DetailPanel,
        overview: &str,
        events: Vec<Event>,
    ) -> egui::FullOutput {
        let mut output = context.run_ui(
            RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(800.0, 600.0))),
                events,
                ..Default::default()
            },
            |ui| {
                ui.allocate_ui(Vec2::new(800.0, 600.0), |ui| {
                    panel.show_overview(ui, overview);
                });
            },
        );
        output.textures_delta.clear();
        output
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

    fn text_shape_ending_with(
        output: &egui::FullOutput,
        suffix: char,
    ) -> Option<&egui::epaint::TextShape> {
        fn find(shape: &Shape, suffix: char) -> Option<&egui::epaint::TextShape> {
            match shape {
                Shape::Text(shape) if shape.galley.job.text.ends_with(suffix) => Some(shape),
                Shape::Vec(shapes) => shapes.iter().find_map(|shape| find(shape, suffix)),
                _ => None,
            }
        }

        output
            .shapes
            .iter()
            .find_map(|clipped| find(&clipped.shape, suffix))
    }

    #[test]
    fn long_title_and_wrapped_actions_expand_hero_without_overlapping_back_button() {
        let item: BaseItemDto = serde_json::from_value(json!({
            "Id": "item-long",
            "Name": "An Extraordinarily Long Movie Title That Wraps Across Several Lines In Narrower Heroes",
            "ProductionYear": 2024,
            "RunTimeTicks": 72000000000_i64,
            "OfficialRating": "PG-13",
            "Genres": ["Science Fiction", "Adventure", "Mystery", "Drama"],
            "Overview": "Overview text rendered below the hero."
        }))
        .expect("fixture parses");

        let context = egui::Context::default();
        let mut panel = DetailPanel::default();
        let mut output = context.run_ui(
            RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(640.0, 1000.0))),
                ..Default::default()
            },
            |ui| {
                panel.show(
                    ui,
                    &item,
                    None,
                    |_| None,
                    |ui| {
                        ui.horizontal_wrapped(|ui| {
                            for label in [
                                "Play",
                                "Trailer",
                                "Mark watched",
                                "Add to favorites",
                                "Download",
                                "More options",
                            ] {
                                let _ =
                                    ui.add_sized(Vec2::new(140.0, 44.0), egui::Button::new(label));
                            }
                        });
                    },
                );
            },
        );
        output.textures_delta.clear();

        let back_label = format!("{}  Back", direction::back_glyph());
        let back = text_shape(&output, &back_label).expect("Back button is rendered");
        let title = text_shape(&output, &item.name).expect("Title is rendered");
        let overview = text_shape(&output, "Overview text rendered below the hero.")
            .expect("Overview rendered");
        let more_options =
            text_shape(&output, "More options").expect("Last wrapped action rendered");

        assert!(
            back.pos.y >= 16.0,
            "Back button should stay near top: {back:?}"
        );
        let back_bottom = back.pos.y + back.galley.size().y;
        assert!(
            title.pos.y > back_bottom + 8.0,
            "Title top ({}) must stay below Back button bottom ({back_bottom})",
            title.pos.y
        );
        assert!(
            overview.pos.y > more_options.pos.y + more_options.galley.size().y,
            "Overview ({}) must render below wrapped hero actions ({})",
            overview.pos.y,
            more_options.pos.y
        );
    }

    #[test]
    fn chapter_timestamp_formats_minutes_and_hours() {
        assert_eq!(super::format_chapter_timestamp(0), "00:00");
        assert_eq!(super::format_chapter_timestamp(125 * 10_000_000), "02:05");
        assert_eq!(
            super::format_chapter_timestamp(3_661 * 10_000_000),
            "01:01:01"
        );
    }

    #[test]
    fn external_links_build_expected_urls_for_movie_and_series() {
        let movie: BaseItemDto = serde_json::from_value(json!({
            "Id": "m1",
            "Name": "Movie",
            "Type": "Movie",
            "ProviderIds": {
                "Imdb": "tt0133093",
                "Tmdb": "603",
                "Tvdb": ""
            }
        }))
        .expect("movie fixture parses");
        assert_eq!(
            super::external_links_for_item(&movie),
            vec![
                ("IMDb", "https://www.imdb.com/title/tt0133093".to_owned()),
                ("TMDB", "https://www.themoviedb.org/movie/603".to_owned()),
            ]
        );

        let series: BaseItemDto = serde_json::from_value(json!({
            "Id": "s1",
            "Name": "Series",
            "Type": "Series",
            "ProviderIds": {
                "Tmdb": "1399",
                "Tvdb": "121361"
            }
        }))
        .expect("series fixture parses");
        assert_eq!(
            super::external_links_for_item(&series),
            vec![
                ("TMDB", "https://www.themoviedb.org/tv/1399".to_owned()),
                (
                    "TVDb",
                    "https://thetvdb.com/?tab=series&id=121361".to_owned()
                ),
            ]
        );
    }

    #[test]
    fn chapters_strip_renders_and_clicking_chapter_records_ticks() {
        let item: BaseItemDto = serde_json::from_value(json!({
            "Id": "item-chapters",
            "Name": "Chaptered Movie",
            "Chapters": [
                { "StartPositionTicks": 0_u64, "Name": "Opening" },
                { "StartPositionTicks": 900_000_000_u64, "Name": "" }
            ]
        }))
        .expect("fixture parses");

        let context = egui::Context::default();
        let mut panel = DetailPanel::default();
        let mut output = context.run_ui(
            RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(800.0, 900.0))),
                ..Default::default()
            },
            |ui| {
                panel.show(ui, &item, None, |_| None, |_| {});
            },
        );
        output.textures_delta.clear();

        assert!(text_shape(&output, "Scenes").is_some());
        assert!(text_shape(&output, "Opening").is_some());
        assert!(text_shape(&output, "00:00").is_some());
        assert!(text_shape(&output, "Chapter 2").is_some());
        assert!(text_shape(&output, "01:30").is_some());

        let chapter_two = text_shape(&output, "Chapter 2").expect("Chapter 2 rendered");
        let click_pos = chapter_two.pos + chapter_two.galley.rect.size() / 2.0;
        let click_events = |pressed| {
            vec![
                Event::PointerMoved(click_pos),
                Event::PointerButton {
                    pos: click_pos,
                    button: PointerButton::Primary,
                    pressed,
                    modifiers: Modifiers::NONE,
                },
            ]
        };
        let _ = context.run_ui(
            RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(800.0, 900.0))),
                events: click_events(true),
                ..Default::default()
            },
            |ui| {
                panel.show(ui, &item, None, |_| None, |_| {});
            },
        );
        let _ = context.run_ui(
            RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(800.0, 900.0))),
                events: click_events(false),
                ..Default::default()
            },
            |ui| {
                panel.show(ui, &item, None, |_| None, |_| {});
            },
        );
        assert_eq!(panel.take_requested_chapter_ticks(), Some(900_000_000));
        assert_eq!(panel.take_requested_chapter_ticks(), None);
    }

    fn credited_item() -> BaseItemDto {
        serde_json::from_value(json!({
            "Id": "item-credits",
            "Name": "Credited Film",
            "Type": "Movie",
            "Overview": "A film with a crew.",
            "People": [
                { "Id": "p-dir", "Name": "Ada Vale", "Type": "Director" },
                { "Id": "p-writer", "Name": "Noah Reed", "Type": "Writer" },
                { "Id": "p-dop", "Name": "Iris Chen", "Type": "Director of Photography" },
                { "Id": "", "Name": "Solo Producer", "Type": "Producer" }
            ]
        }))
        .expect("credits fixture parses")
    }

    fn credits_frame(
        context: &egui::Context,
        panel: &mut DetailPanel,
        item: &BaseItemDto,
        events: Vec<Event>,
    ) -> (egui::FullOutput, DetailHeaderResponse) {
        let mut header = DetailHeaderResponse::default();
        let mut output = context.run_ui(
            RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(900.0, 1400.0))),
                events,
                ..Default::default()
            },
            |ui| {
                header = panel.show(ui, item, None, |_| None, |_| {});
            },
        );
        output.textures_delta.clear();
        (output, header)
    }

    fn pointer_events(position: Pos2, pressed: bool) -> Vec<Event> {
        vec![
            Event::PointerMoved(position),
            Event::PointerButton {
                pos: position,
                button: PointerButton::Primary,
                pressed,
                modifiers: Modifiers::NONE,
            },
        ]
    }

    fn click_text(
        context: &egui::Context,
        panel: &mut DetailPanel,
        item: &BaseItemDto,
        text: &str,
    ) -> DetailHeaderResponse {
        let (output, _) = credits_frame(context, panel, item, Vec::new());
        let shape = text_shape(&output, text).unwrap_or_else(|| panic!("{text} rendered"));
        let click_pos = shape.pos + shape.galley.rect.size() / 2.0;
        let _ = credits_frame(context, panel, item, pointer_events(click_pos, true));
        let (_, header) = credits_frame(context, panel, item, pointer_events(click_pos, false));
        header
    }

    #[test]
    fn crew_credits_render_below_synopsis_and_click_opens_person_id() {
        let item = credited_item();
        let context = egui::Context::default();
        let mut panel = DetailPanel::default();
        let (output, header) = credits_frame(&context, &mut panel, &item, Vec::new());

        let overview = text_shape(&output, "A film with a crew.").expect("overview rendered");
        let directed = text_shape(&output, "Directed by").expect("director label rendered");
        let written = text_shape(&output, "Written by").expect("writer label rendered");
        let cinematography =
            text_shape(&output, "Cinematography").expect("cinematography label rendered");
        let produced = text_shape(&output, "Produced by").expect("producer label rendered");
        let director = text_shape(&output, "Ada Vale").expect("director name rendered");
        assert!(director.pos.y >= directed.pos.y);
        assert!(directed.pos.y > overview.pos.y);
        assert!(written.pos.y > directed.pos.y);
        assert!(cinematography.pos.y > written.pos.y);
        assert!(produced.pos.y > cinematography.pos.y);
        assert_eq!(header.person_id, None);

        let unlinked = click_text(&context, &mut panel, &item, "Solo Producer");
        assert_eq!(unlinked.person_id, None);

        let linked = click_text(&context, &mut panel, &item, "Ada Vale");
        assert_eq!(linked.person_id.as_deref(), Some("p-dir"));
    }

    #[test]
    fn crew_credits_only_show_non_empty_roles() {
        let item: BaseItemDto = serde_json::from_value(json!({
            "Id": "item-one-role",
            "Name": "One Role",
            "Type": "Movie",
            "People": [
                { "Id": "p-dir", "Name": "Ada Vale", "Type": "Director" }
            ]
        }))
        .expect("fixture parses");
        let context = egui::Context::default();
        let mut panel = DetailPanel::default();
        let (output, _) = credits_frame(&context, &mut panel, &item, Vec::new());

        assert!(text_shape(&output, "Directed by").is_some());
        assert!(text_shape(&output, "Written by").is_none());
        assert!(text_shape(&output, "Cinematography").is_none());
        assert!(text_shape(&output, "Produced by").is_none());
    }

    #[test]
    fn crew_credits_render_headlessly_across_themes() {
        use kattri_settings::ThemePreset;

        let item = credited_item();
        for preset in [
            ThemePreset::JellyfinDark,
            ThemePreset::WarmDark,
            ThemePreset::Light,
        ] {
            crate::theme::set_current_preset(preset);
            let context = egui::Context::default();
            let mut panel = DetailPanel::default();
            let (output, _) = credits_frame(&context, &mut panel, &item, Vec::new());
            assert!(text_shape(&output, "Directed by").is_some(), "{preset:?}");
            assert!(text_shape(&output, "Ada Vale").is_some(), "{preset:?}");
            assert!(
                text_shape(&output, "Cinematography").is_some(),
                "{preset:?}"
            );
        }
        crate::theme::set_current_preset(ThemePreset::JellyfinDark);
    }

    #[test]
    fn media_specs_stay_readable_in_the_detail_header_without_hover() {
        use jellyfin_api::MediaSourceInfo;

        let item: BaseItemDto = serde_json::from_value(json!({
            "Id": "movie-specs",
            "Name": "Specification Film",
            "Type": "Movie",
            "ProductionYear": 2026
        }))
        .expect("fixture parses");
        let source: MediaSourceInfo = serde_json::from_value(json!({
            "Id": "source",
            "MediaStreams": [
                {"Type": "Video", "Codec": "hevc", "Width": 3840, "Height": 2160,
                 "BitDepth": 10, "VideoRangeType": "HDR10"},
                {"Type": "Audio", "Codec": "eac3", "ChannelLayout": "5.1", "IsDefault": true}
            ]
        }))
        .expect("source fixture");
        let expected = "4K · HEVC · HDR10 · E-AC-3 5.1";
        for width in [900.0, 320.0] {
            let context = egui::Context::default();
            let mut panel = DetailPanel::default();
            panel.use_cached_specs(&item, Some("720p"));
            assert_eq!(panel.media_specs.as_deref(), Some("720p"));
            panel.set_media_source(Some(&source));
            panel.use_cached_specs(&item, Some("720p"));
            let mut output = context.run_ui(
                RawInput {
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(width, 900.0))),
                    ..Default::default()
                },
                |ui| {
                    panel.show(ui, &item, None, |_| None, |_| {});
                },
            );
            output.textures_delta.clear();
            let specs = text_shape(&output, expected).expect("specs line is rendered");
            assert!(
                specs.pos.x < width,
                "width={width} specs escaped right edge"
            );
            assert!(
                specs.pos.y + specs.galley.size().y < 900.0,
                "width={width} specs escaped bottom edge"
            );
            if width == 900.0 {
                let title = text_shape(&output, &item.name).expect("title rendered");
                assert!(specs.pos.y > title.pos.y, "specs sit below the title");
            }
        }
        let context = egui::Context::default();
        let mut panel = DetailPanel::default();
        panel.set_media_source(Some(&source));
        panel.set_media_source(None);
        let mut output = context.run_ui(
            RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(900.0, 900.0))),
                ..Default::default()
            },
            |ui| {
                panel.show(ui, &item, None, |_| None, |_| {});
            },
        );
        output.textures_delta.clear();
        assert!(text_shape(&output, expected).is_none());
    }
}
