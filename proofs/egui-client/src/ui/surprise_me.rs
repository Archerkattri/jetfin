//! "Surprise Me": a bounded random picker over the library items already loaded by the client.
//! The picker is pure Rust state plus one modal renderer; it always applies the active profile's
//! parental rating ceiling through [`crate::parental::item_is_shown`].

use std::collections::BTreeMap;

use super::detail::format_runtime;
use super::direction;
use crate::catalog::{MediaItem, MediaKind};
use crate::parental::item_is_shown;
use crate::theme::{self, Palette};
use egui::{Align, Color32, CornerRadius, Id, RichText};
use jellyfin_api::BaseItemDto;

const TICKS_PER_MINUTE: i64 = 10_000_000 * 60;
const MAX_TRACKED_ITEMS: usize = 600;
const MAX_ID_CHARS: usize = 128;
const MAX_TITLE_CHARS: usize = 160;
const MAX_OVERVIEW_CHARS: usize = 900;
const OVERVIEW_SNIPPET_CHARS: usize = 220;
const MAX_GENRES_PER_ITEM: usize = 8;
const MAX_GENRE_CHARS: usize = 48;
const MAX_GENRES_OFFERED: usize = 80;
const MAX_RATING_CHARS: usize = 32;

/// Media kind filter offered by the picker.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum KindFilter {
    #[default]
    Any,
    Movies,
    Series,
}

impl KindFilter {
    pub const ALL: [Self; 3] = [Self::Any, Self::Movies, Self::Series];

    pub fn label(self) -> &'static str {
        match self {
            Self::Any => "Any",
            Self::Movies => "Movies",
            Self::Series => "Series",
        }
    }
}

/// Maximum runtime filter offered by the picker.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum RuntimeFilter {
    #[default]
    Any,
    UpTo90Minutes,
    UpTo2Hours,
}

impl RuntimeFilter {
    pub const ALL: [Self; 3] = [Self::Any, Self::UpTo90Minutes, Self::UpTo2Hours];

    pub fn label(self) -> &'static str {
        match self {
            Self::Any => "Any",
            Self::UpTo90Minutes => "<= 90m",
            Self::UpTo2Hours => "<= 2h",
        }
    }

    fn max_minutes(self) -> Option<i64> {
        match self {
            Self::Any => None,
            Self::UpTo90Minutes => Some(90),
            Self::UpTo2Hours => Some(120),
        }
    }
}

/// The filter state of the Surprise Me modal.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SurpriseFilters {
    pub kind: KindFilter,
    pub genre: Option<String>,
    pub max_runtime: RuntimeFilter,
    pub unwatched_only: bool,
}

impl SurpriseFilters {
    /// Whether `item` passes every active filter. The parental ceiling is checked separately
    /// wherever items are selected so it can never be bypassed by a filter combination.
    pub fn matches(&self, item: &SurpriseItem) -> bool {
        let kind_matches = match self.kind {
            KindFilter::Any => true,
            KindFilter::Movies => item.kind == MediaKind::Movie,
            KindFilter::Series => item.kind == MediaKind::Series,
        };
        if !kind_matches {
            return false;
        }
        if let Some(genre) = self.genre.as_deref()
            && !item
                .genres
                .iter()
                .any(|candidate| candidate.eq_ignore_ascii_case(genre))
        {
            return false;
        }
        if let Some(limit_minutes) = self.max_runtime.max_minutes() {
            let limit_ticks = limit_minutes.saturating_mul(TICKS_PER_MINUTE);
            let fits = item
                .run_time_ticks
                .is_some_and(|ticks| ticks > 0 && ticks <= limit_ticks);
            if !fits {
                return false;
            }
        }
        if self.unwatched_only && item.played {
            return false;
        }
        true
    }
}

/// A snapshot of one loaded library item, bounded to what the picker card displays.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SurpriseItem {
    pub id: String,
    pub title: String,
    pub kind: MediaKind,
    playable: bool,
    pub genres: Vec<String>,
    pub official_rating: Option<String>,
    pub production_year: Option<i32>,
    pub run_time_ticks: Option<i64>,
    pub overview: Option<String>,
    pub played: bool,
}

impl SurpriseItem {
    /// Converts a server item into the bounded picker snapshot. Oversized or missing IDs are
    /// rejected because they cannot be used to open or play the item safely.
    pub fn from_dto(item: &BaseItemDto) -> Option<Self> {
        let id = item.id.trim();
        if id.is_empty() || id.chars().count() > MAX_ID_CHARS {
            return None;
        }
        let title =
            bounded_trimmed(&item.name, MAX_TITLE_CHARS).unwrap_or_else(|| "Untitled".into());
        let genres = bounded_genres(item.genres.as_deref());
        let official_rating = item
            .official_rating
            .as_deref()
            .and_then(|rating| bounded_trimmed(rating, MAX_RATING_CHARS));
        let overview = item
            .overview
            .as_deref()
            .and_then(|overview| bounded_trimmed(overview, MAX_OVERVIEW_CHARS));
        let played = item.user_data.as_ref().is_some_and(|data| {
            data.played == Some(true) || data.play_count.is_some_and(|count| count > 0)
        });
        Some(Self {
            id: id.to_owned(),
            title,
            kind: MediaKind::from_server_type(item.item_type.as_deref()),
            playable: super::is_playable_item_type(item.item_type.as_deref()),
            genres,
            official_rating,
            production_year: item.production_year.filter(|year| *year > 0),
            run_time_ticks: item.run_time_ticks.filter(|ticks| *ticks > 0),
            overview,
            played,
        })
    }

    /// Converts a catalog/home media entry so manually loaded or already converted media still
    /// participates in the picker when it has not arrived through a raw DTO event.
    pub fn from_media(media: &MediaItem) -> Option<Self> {
        let id = media.id.trim();
        if id.is_empty() || id.chars().count() > MAX_ID_CHARS {
            return None;
        }
        Some(Self {
            id: id.to_owned(),
            title: bounded_trimmed(&media.title, MAX_TITLE_CHARS)
                .unwrap_or_else(|| "Untitled".into()),
            kind: media.kind,
            playable: super::is_playable_item_type(media.remote_type.as_deref()),
            genres: Vec::new(),
            official_rating: media
                .official_rating
                .as_deref()
                .and_then(|rating| bounded_trimmed(rating, MAX_RATING_CHARS)),
            production_year: media.production_year.filter(|year| *year > 0),
            run_time_ticks: media.run_time_ticks.filter(|ticks| *ticks > 0),
            overview: media
                .overview
                .as_deref()
                .and_then(|overview| bounded_trimmed(overview, MAX_OVERVIEW_CHARS)),
            played: media.played,
        })
    }
}

fn bounded_genres(genres: Option<&[String]>) -> Vec<String> {
    let mut unique: Vec<String> = Vec::new();
    for genre in genres
        .unwrap_or_default()
        .iter()
        .take(MAX_GENRES_PER_ITEM * 2)
    {
        let Some(genre) = bounded_trimmed(genre, MAX_GENRE_CHARS) else {
            continue;
        };
        if unique
            .iter()
            .any(|existing| existing.eq_ignore_ascii_case(&genre))
        {
            continue;
        }
        unique.push(genre);
        if unique.len() >= MAX_GENRES_PER_ITEM {
            break;
        }
    }
    unique
}

fn bounded_trimmed(text: &str, max_chars: usize) -> Option<String> {
    let trimmed = text.trim();
    (!trimmed.is_empty()).then(|| truncate_chars(trimmed, max_chars))
}

fn truncate_chars(text: &str, max_chars: usize) -> String {
    if max_chars == 0 {
        return String::new();
    }
    if text.chars().count() <= max_chars {
        return text.to_owned();
    }
    let mut prefix: String = text.chars().take(max_chars.saturating_sub(1)).collect();
    let trimmed_len = prefix.trim_end().len();
    prefix.truncate(trimmed_len);
    prefix.push('…');
    prefix
}

fn overview_snippet(text: &str) -> String {
    truncate_chars(text.trim(), OVERVIEW_SNIPPET_CHARS)
}

/// Per-frame result of the Surprise Me modal.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum SurpriseAction {
    #[default]
    None,
    Close,
    Play(String),
    OpenDetails(String),
}

/// State of the Surprise Me picker: bounded loaded item snapshot, filters, and last pick.
#[derive(Debug)]
pub struct SurpriseMe {
    open: bool,
    items: Vec<SurpriseItem>,
    pub filters: SurpriseFilters,
    // Resolve the current card against the latest rating, including while the modal is open.
    picked: Option<usize>,
    last_pick: Option<String>,
    rng_state: u64,
    needs_roll: bool,
}

impl Default for SurpriseMe {
    fn default() -> Self {
        Self {
            open: false,
            items: Vec::new(),
            filters: SurpriseFilters::default(),
            picked: None,
            last_pick: None,
            rng_state: 0x9E37_79B9_7F4A_7C15,
            needs_roll: false,
        }
    }
}

impl SurpriseMe {
    pub fn is_open(&self) -> bool {
        self.open
    }

    #[cfg(test)]
    pub fn items(&self) -> &[SurpriseItem] {
        &self.items
    }

    pub fn picked(&self) -> Option<&SurpriseItem> {
        self.items.get(self.picked?)
    }

    /// Opens the modal and re-seeds its random stream. The first pick is made by [`Self::roll`]
    /// or by the modal's next draw with the active parental ceiling.
    pub fn open(&mut self, seed: u64) {
        self.open = true;
        self.rng_state = normalize_seed(seed);
        self.needs_roll = true;
    }

    pub fn close(&mut self) {
        self.open = false;
        self.needs_roll = false;
    }

    /// Adds or updates raw server items from a loaded catalog page or home row.
    pub fn record_dtos(&mut self, items: &[BaseItemDto]) {
        for item in items {
            if let Some(snapshot) = SurpriseItem::from_dto(item) {
                self.upsert(snapshot);
            }
        }
    }

    /// Adds or updates converted media entries, preserving richer metadata already recorded
    /// from a raw DTO.
    pub fn record_media<'a>(&mut self, items: impl IntoIterator<Item = &'a MediaItem>) {
        for media in items.into_iter().take(MAX_TRACKED_ITEMS) {
            // A cached Home card can predate a newer rating from the catalog.
            if let Some(existing) = self
                .items
                .iter_mut()
                .find(|item| item.id == media.id.trim())
            {
                existing.played = media.played;
            } else if let Some(snapshot) = SurpriseItem::from_media(media) {
                self.upsert(snapshot);
            }
        }
    }

    fn upsert(&mut self, item: SurpriseItem) {
        if self.open && self.picked.is_none() {
            self.needs_roll = true;
        }
        if let Some(existing) = self.items.iter_mut().find(|entry| entry.id == item.id) {
            let mut merged = item;
            if merged.genres.is_empty() {
                merged.genres = std::mem::take(&mut existing.genres);
            }
            if merged.production_year.is_none() {
                merged.production_year = existing.production_year;
            }
            if merged.run_time_ticks.is_none() {
                merged.run_time_ticks = existing.run_time_ticks;
            }
            if merged.overview.is_none() {
                merged.overview = existing.overview.clone();
            }
            *existing = merged;
            return;
        }
        if self.items.len() >= MAX_TRACKED_ITEMS {
            self.items.remove(0);
            self.picked = self.picked.and_then(|index| index.checked_sub(1));
            if self.picked.is_none() {
                self.needs_roll = true;
            }
        }
        self.items.push(item);
    }

    /// Unique genres offered by the genre picker, derived from the currently loaded items that
    /// the parental ceiling allows. Sorted case-insensitively and bounded.
    pub fn available_genres(&self, ceiling: Option<u32>) -> Vec<String> {
        let mut genres: BTreeMap<String, String> = BTreeMap::new();
        for item in &self.items {
            if !item_is_shown(ceiling, item.official_rating.as_deref()) {
                continue;
            }
            for genre in &item.genres {
                let key = genre.to_lowercase();
                genres.entry(key).or_insert_with(|| genre.clone());
            }
        }
        genres.into_values().take(MAX_GENRES_OFFERED).collect()
    }

    /// Item IDs currently eligible under the filters and parental ceiling.
    #[cfg(test)]
    pub fn matching_ids(&self, ceiling: Option<u32>) -> Vec<&str> {
        self.items
            .iter()
            .filter(|item| {
                item_is_shown(ceiling, item.official_rating.as_deref())
                    && self.filters.matches(item)
            })
            .map(|item| item.id.as_str())
            .collect()
    }

    /// Draws with the next value of the internal random stream, avoiding an immediate repeat.
    pub fn roll(&mut self, ceiling: Option<u32>) -> bool {
        let seed = self.next_random();
        self.pick_with_seed(ceiling, seed)
    }

    /// Deterministic roll used by tests and by [`Self::roll`]. The immediately previous pick is
    /// excluded while more than one eligible item exists.
    pub fn pick_with_seed(&mut self, ceiling: Option<u32>, seed: u64) -> bool {
        let mut candidates: Vec<usize> = self
            .items
            .iter()
            .enumerate()
            .filter(|(_, item)| {
                item_is_shown(ceiling, item.official_rating.as_deref())
                    && self.filters.matches(item)
            })
            .map(|(index, _)| index)
            .collect();
        if candidates.is_empty() {
            self.picked = None;
            self.needs_roll = false;
            return false;
        }
        if candidates.len() > 1
            && let Some(last) = self.last_pick.as_deref()
        {
            let without_last: Vec<usize> = candidates
                .iter()
                .copied()
                .filter(|index| self.items[*index].id != last)
                .collect();
            if !without_last.is_empty() {
                candidates = without_last;
            }
        }
        let Some(index) = candidates.get((seed as usize) % candidates.len()).copied() else {
            return false;
        };
        let Some(item) = self.items.get(index) else {
            return false;
        };
        self.last_pick = Some(item.id.clone());
        self.picked = Some(index);
        self.needs_roll = false;
        true
    }

    fn ensure_pick(&mut self, ceiling: Option<u32>) {
        let valid = self.picked().is_some_and(|item| {
            item_is_shown(ceiling, item.official_rating.as_deref()) && self.filters.matches(item)
        });
        if self.needs_roll || (self.picked.is_some() && !valid) {
            if self.items.is_empty() {
                self.picked = None;
                self.needs_roll = false;
            } else {
                let _ = self.roll(ceiling);
            }
        }
    }

    fn next_random(&mut self) -> u64 {
        let mut x = normalize_seed(self.rng_state);
        x ^= x >> 12;
        x ^= x << 25;
        x ^= x >> 27;
        self.rng_state = x;
        x.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }
}

fn normalize_seed(seed: u64) -> u64 {
    if seed == 0 {
        0x9E37_79B9_7F4A_7C15
    } else {
        seed
    }
}

/// Draws the Surprise Me modal when open and returns the action it produced.
pub fn show(
    ctx: &egui::Context,
    state: &mut SurpriseMe,
    ceiling: Option<u32>,
    colors: Palette,
) -> SurpriseAction {
    if !state.open {
        return SurpriseAction::None;
    }
    state.ensure_pick(ceiling);
    let genres = state.available_genres(ceiling);
    if let Some(selected) = state.filters.genre.as_deref()
        && !genres
            .iter()
            .any(|genre| genre.eq_ignore_ascii_case(selected))
    {
        state.filters.genre = None;
        state.needs_roll = true;
        state.ensure_pick(ceiling);
    }

    let mut action = SurpriseAction::None;
    let modal = egui::Modal::new(Id::unique("surprise-me-modal"))
        .backdrop_color(Color32::from_rgba_unmultiplied(9, 8, 19, 164))
        .frame(colors.dialog_frame())
        .show(ctx, |ui| {
            ui.set_width((ctx.content_rect().width() - 72.0).clamp(200.0, 510.0));
            ui.spacing_mut().button_padding = egui::vec2(12.0, 7.0);
            // A floating Area starts at the default window height. Use the available
            // TV safe area before falling back to scrolling the picker.
            let height = (ctx.content_rect().height() - 80.0).max(100.0);
            ui.set_max_height(height);
            egui::ScrollArea::vertical()
                .max_height(height)
                .auto_shrink([false, true])
                .show(ui, |ui| {
                    action = picker_content(ui, state, ceiling, colors, &genres);
                });
        });

    if action == SurpriseAction::None && modal.should_close() {
        state.close();
        return SurpriseAction::Close;
    }
    if action == SurpriseAction::Close {
        state.close();
    }
    action
}

fn picker_content(
    ui: &mut egui::Ui,
    state: &mut SurpriseMe,
    ceiling: Option<u32>,
    colors: Palette,
    genres: &[String],
) -> SurpriseAction {
    let mut action = SurpriseAction::None;
    ui.set_width(ui.available_width());
    ui.horizontal(|ui| {
        let (die, _) = ui.allocate_exact_size(egui::vec2(26.0, 26.0), egui::Sense::hover());
        let fill = colors.primary_fill();
        ui.painter().rect_filled(die, 7, fill);
        for (x, y) in [
            (-5.5, -5.5),
            (5.5, -5.5),
            (0.0, 0.0),
            (-5.5, 5.5),
            (5.5, 5.5),
        ] {
            ui.painter().circle_filled(
                die.center() + egui::vec2(x, y),
                1.8,
                theme::readable_on(fill),
            );
        }
        ui.label(
            RichText::new("Surprise Me")
                .size(24.0)
                .strong()
                .color(colors.text),
        );
        ui.with_layout(direction::trailing(Align::Center), |ui| {
            if ui
                .add(
                    egui::Button::new(RichText::new("Close").size(13.0).color(colors.muted))
                        .frame(false),
                )
                .clicked()
            {
                action = SurpriseAction::Close;
            }
        });
    });
    ui.label(
        RichText::new("Choose from titles already loaded in your library.")
            .size(12.5)
            .color(colors.muted),
    );
    ui.add_space(14.0);

    let before = state.filters.clone();
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing.x = 6.0;
        ui.label(RichText::new("Kind").size(13.0).color(colors.muted));
        for kind in KindFilter::ALL {
            ui.selectable_value(&mut state.filters.kind, kind, kind.label());
        }
    });
    ui.add_space(5.0);
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing.x = 6.0;
        ui.label(RichText::new("Runtime").size(13.0).color(colors.muted));
        for runtime in RuntimeFilter::ALL {
            ui.selectable_value(&mut state.filters.max_runtime, runtime, runtime.label());
        }
    });
    ui.add_space(7.0);
    ui.horizontal_wrapped(|ui| {
        ui.label(RichText::new("Genre").size(13.0).color(colors.muted));
        let selected_genre = state.filters.genre.as_deref().unwrap_or("Any").to_owned();
        egui::ComboBox::from_id_salt("surprise-me-genre")
            .selected_text(selected_genre)
            .width(ui.available_width().min(175.0))
            .show_ui(ui, |ui| {
                ui.selectable_value(&mut state.filters.genre, None, "Any");
                for genre in genres {
                    ui.selectable_value(&mut state.filters.genre, Some(genre.clone()), genre);
                }
            });
        ui.add_space(6.0);
        ui.checkbox(&mut state.filters.unwatched_only, "Unwatched only");
    });
    if state.filters != before {
        state.needs_roll = true;
        state.ensure_pick(ceiling);
    }

    ui.add_space(14.0);
    let picked = state.picked().cloned();
    match picked {
        Some(item) => {
            egui::Frame::new()
                .fill(colors.inset())
                .stroke(colors.rim())
                .corner_radius(theme::corner_radius(theme::RADIUS_PANEL))
                .inner_margin(egui::Margin::same(16))
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.label(
                        RichText::new(&item.title)
                            .size(22.0)
                            .strong()
                            .color(colors.text),
                    );
                    ui.add_space(4.0);
                    let metadata = item_metadata(&item);
                    if !metadata.is_empty() {
                        ui.label(
                            RichText::new(metadata.join("  ·  "))
                                .size(13.0)
                                .color(colors.muted),
                        );
                    }
                    if !item.genres.is_empty() {
                        ui.add_space(3.0);
                        ui.label(
                            RichText::new(item.genres.join("  ·  "))
                                .size(12.5)
                                .color(colors.accent),
                        );
                    }
                    if let Some(overview) = item.overview.as_deref() {
                        ui.add_space(8.0);
                        ui.add(
                            egui::Label::new(
                                RichText::new(overview_snippet(overview))
                                    .size(13.5)
                                    .color(colors.text),
                            )
                            .wrap(),
                        );
                    }
                    ui.add_space(12.0);
                    ui.horizontal_wrapped(|ui| {
                        ui.spacing_mut().item_spacing.x = 10.0;
                        if item.playable && super::connect::primary(ui, colors, "Play").clicked() {
                            action = SurpriseAction::Play(item.id.clone());
                        }
                        if ui
                            .add(modal_secondary_button("Open Details", colors))
                            .clicked()
                        {
                            action = SurpriseAction::OpenDetails(item.id.clone());
                        }
                        if ui
                            .add(modal_secondary_button("Roll Again", colors))
                            .clicked()
                        {
                            let _ = state.roll(ceiling);
                        }
                    });
                });
        }
        None => {
            egui::Frame::new()
                        .fill(colors.inset())
                        .stroke(colors.rim())
                        .corner_radius(theme::corner_radius(theme::RADIUS_PANEL))
                        .inner_margin(egui::Margin::same(16))
                        .show(ui, |ui| {
                            ui.set_width(ui.available_width());
                            let message = if state.items.is_empty() {
                                "No library items are loaded yet."
                            } else {
                                "No titles match these filters."
                            };
                            ui.label(
                                RichText::new(message)
                                    .size(16.0)
                                    .strong()
                                    .color(colors.text),
                            );
                            ui.add_space(4.0);
                            ui.label(
                                RichText::new(
                                    "Try widening the filters or roll again after more of your library loads.",
                                )
                                .size(12.5)
                                .color(colors.muted),
                            );
                            ui.add_space(10.0);
                            if ui
                                .add(modal_secondary_button("Roll Again", colors))
                                .clicked()
                            {
                                let _ = state.roll(ceiling);
                            }
                        });
        }
    }
    action
}

fn item_metadata(item: &SurpriseItem) -> Vec<String> {
    let mut parts = Vec::with_capacity(4);
    if let Some(year) = item.production_year {
        parts.push(year.to_string());
    }
    if let Some(runtime) = format_runtime(item.run_time_ticks) {
        parts.push(runtime);
    }
    if let Some(rating) = item.official_rating.as_deref() {
        parts.push(rating.to_owned());
    }
    if !matches!(item.kind, MediaKind::Movie | MediaKind::Series) {
        parts.push(item.kind.label().to_owned());
    }
    parts
}

fn modal_secondary_button(label: &str, colors: Palette) -> egui::Button<'static> {
    egui::Button::new(
        RichText::new(label.to_owned())
            .size(14.0)
            .color(colors.text),
    )
    .fill(colors.surface())
    .stroke(colors.rim())
    .corner_radius(CornerRadius::same(9))
    .min_size(egui::vec2(0.0, 38.0))
}

#[cfg(test)]
mod tests {
    use super::{
        KindFilter, RuntimeFilter, SurpriseAction, SurpriseFilters, SurpriseItem, SurpriseMe,
        TICKS_PER_MINUTE, show,
    };
    use crate::catalog::MediaKind;
    use egui::{Pos2, RawInput, Rect, Shape, Vec2};
    use jellyfin_api::BaseItemDto;
    use serde_json::{Value, json};

    fn dto(
        id: &str,
        name: &str,
        item_type: &str,
        genres: &[&str],
        runtime_minutes: Option<i64>,
        rating: Option<&str>,
        played: bool,
    ) -> BaseItemDto {
        let mut value = json!({
            "Id": id,
            "Name": name,
            "Type": item_type,
            "Genres": genres,
            "UserData": { "Played": played }
        });
        if let Some(minutes) = runtime_minutes {
            value["RunTimeTicks"] = Value::from(minutes * TICKS_PER_MINUTE);
        }
        if let Some(rating) = rating {
            value["OfficialRating"] = Value::from(rating);
        }
        serde_json::from_value(value).expect("surprise fixture parses")
    }

    fn library() -> Vec<BaseItemDto> {
        vec![
            dto(
                "m-short",
                "Short Drama",
                "Movie",
                &["Drama", "Comedy"],
                Some(84),
                Some("PG"),
                false,
            ),
            dto(
                "m-long",
                "Long Drama",
                "Movie",
                &["Drama"],
                Some(150),
                Some("PG-13"),
                true,
            ),
            dto(
                "s-series",
                "Series Show",
                "Series",
                &["Sci-Fi", "Drama"],
                Some(48),
                Some("TV-PG"),
                false,
            ),
            dto(
                "m-two-hours",
                "Almost Two Hours",
                "Movie",
                &["Comedy"],
                Some(115),
                Some("PG"),
                false,
            ),
        ]
    }

    fn picker_with_library() -> SurpriseMe {
        let mut picker = SurpriseMe::default();
        picker.record_dtos(&library());
        picker
    }

    #[test]
    fn filters_by_kind_genre_runtime_and_unwatched() {
        let mut picker = picker_with_library();
        assert_eq!(picker.items().len(), 4);
        assert_eq!(
            picker.available_genres(None),
            vec!["Comedy", "Drama", "Sci-Fi"]
        );

        picker.filters.kind = KindFilter::Movies;
        let mut ids = picker.matching_ids(None);
        ids.sort_unstable();
        assert_eq!(ids, vec!["m-long", "m-short", "m-two-hours"]);

        picker.filters.kind = KindFilter::Series;
        assert_eq!(picker.matching_ids(None), vec!["s-series"]);

        picker.filters = SurpriseFilters {
            genre: Some("Drama".to_owned()),
            ..SurpriseFilters::default()
        };
        let mut ids = picker.matching_ids(None);
        ids.sort_unstable();
        assert_eq!(ids, vec!["m-long", "m-short", "s-series"]);

        picker.filters.max_runtime = RuntimeFilter::UpTo90Minutes;
        let mut ids = picker.matching_ids(None);
        ids.sort_unstable();
        assert_eq!(ids, vec!["m-short", "s-series"]);

        picker.filters.max_runtime = RuntimeFilter::UpTo2Hours;
        let mut ids = picker.matching_ids(None);
        ids.sort_unstable();
        assert_eq!(ids, vec!["m-short", "s-series"]);
        picker.filters.genre = Some("Comedy".to_owned());
        let mut ids = picker.matching_ids(None);
        ids.sort_unstable();
        assert_eq!(ids, vec!["m-short", "m-two-hours"]);

        picker.filters.unwatched_only = true;
        picker.filters.genre = None;
        let mut ids = picker.matching_ids(None);
        ids.sort_unstable();
        assert_eq!(ids, vec!["m-short", "m-two-hours", "s-series"]);

        picker.filters.unwatched_only = false;
        picker.filters.max_runtime = RuntimeFilter::Any;
        picker.filters.genre = Some("Comedy".to_owned());
        assert_eq!(picker.matching_ids(None), vec!["m-short", "m-two-hours"]);
    }

    #[test]
    fn roll_never_repeats_the_previous_pick_when_more_than_one_matches() {
        let mut picker = picker_with_library();
        picker.filters.genre = Some("Comedy".to_owned());
        assert!(picker.pick_with_seed(None, 0));
        let first = picker.picked().map(|item| item.id.clone());
        assert_eq!(first.as_deref(), Some("m-short"));
        assert!(picker.pick_with_seed(None, 0));
        let second = picker.picked().map(|item| item.id.clone());
        assert_eq!(second.as_deref(), Some("m-two-hours"));
        assert_ne!(first, second);

        for _ in 0..16 {
            let previous = picker.picked().map(|item| item.id.clone());
            assert!(picker.roll(None));
            assert_ne!(previous, picker.picked().map(|item| item.id.clone()));
        }

        picker.filters.genre = Some("Sci-Fi".to_owned());
        assert!(picker.pick_with_seed(None, 1));
        assert_eq!(
            picker.picked().map(|item| item.id.as_str()),
            Some("s-series")
        );
        assert!(picker.pick_with_seed(None, 1));
        assert_eq!(
            picker.picked().map(|item| item.id.as_str()),
            Some("s-series"),
            "the single remaining match may repeat"
        );
    }

    #[test]
    fn open_picker_rechecks_updated_and_missing_ratings() {
        let mut picker = SurpriseMe::default();
        picker.open(1);
        let ceiling = Some(4);
        for rating in [Some("PG"), Some("R"), Some("PG"), None] {
            picker.record_dtos(&[dto("film", "Film", "Movie", &[], None, rating, false)]);
            picker.ensure_pick(ceiling);
            assert_eq!(
                picker.picked().is_some(),
                rating == Some("PG"),
                "{rating:?}"
            );
        }
    }

    #[test]
    fn older_home_card_cannot_restore_a_superseded_rating() {
        let mut picker = SurpriseMe::default();
        let mut film = dto("film", "Film", "Movie", &[], None, Some("PG"), false);
        let cached = crate::catalog::MediaItem::from_api(film.clone());
        film.official_rating = Some("R".into());
        picker.record_dtos(&[film]);
        picker.record_media([&cached]);
        assert!(!picker.roll(Some(4)));
    }

    #[test]
    fn evicting_an_earlier_item_keeps_the_same_pick_until_it_too_is_evicted() {
        let mut picker = SurpriseMe::default();
        picker.open(1);
        for i in 0..super::MAX_TRACKED_ITEMS {
            picker.record_dtos(&[dto(&i.to_string(), "Film", "Movie", &[], None, None, false)]);
        }
        assert!(picker.pick_with_seed(None, 1));
        picker.record_dtos(&[dto("extra", "Film", "Movie", &[], None, None, false)]);
        assert_eq!(picker.picked().unwrap().id, "1");
        picker.record_dtos(&[dto("another", "Film", "Movie", &[], None, None, false)]);
        assert!(picker.picked().is_none());
        picker.ensure_pick(None);
        assert!(picker.picked().is_some());
    }

    #[test]
    fn parental_ceiling_is_always_enforced() {
        let items = [
            dto(
                "kid",
                "Kid Film",
                "Movie",
                &["Family"],
                Some(80),
                Some("PG"),
                false,
            ),
            dto(
                "teen",
                "Teen Film",
                "Movie",
                &["Drama"],
                Some(95),
                Some("PG-13"),
                false,
            ),
            dto(
                "adult",
                "Adult Film",
                "Movie",
                &["Thriller"],
                Some(90),
                Some("R"),
                false,
            ),
            dto(
                "unrated",
                "Unrated Film",
                "Movie",
                &["Drama"],
                Some(85),
                None,
                false,
            ),
        ];
        let mut picker = SurpriseMe::default();
        picker.record_dtos(&items);
        let ceiling = Some(4); // PG on the shared rating ladder.

        assert_eq!(picker.matching_ids(ceiling), vec!["kid"]);
        assert_eq!(picker.available_genres(ceiling), vec!["Family"]);

        for seed in 0..32 {
            assert!(picker.pick_with_seed(ceiling, seed));
            assert_eq!(
                picker.picked().map(|item| item.id.as_str()),
                Some("kid"),
                "seed {seed}"
            );
        }

        picker.filters.genre = Some("Drama".to_owned());
        assert!(!picker.pick_with_seed(ceiling, 0));
        assert!(picker.picked().is_none());

        // Without a ceiling all ratings remain eligible.
        picker.filters.genre = None;
        let mut ids = picker.matching_ids(None);
        ids.sort_unstable();
        assert_eq!(ids, vec!["adult", "kid", "teen", "unrated"]);
    }

    #[test]
    fn snapshots_bound_long_external_text() {
        let long_genre = "A".repeat(200);
        let long_rating = "R".repeat(80);
        let item = dto(
            "long",
            &"T".repeat(400),
            "Movie",
            &[long_genre.as_str(), long_genre.as_str(), "B"],
            Some(90),
            Some(long_rating.as_str()),
            false,
        );
        let snapshot = SurpriseItem::from_dto(&item).expect("valid snapshot");
        assert!(snapshot.title.chars().count() <= 160);
        assert!(
            snapshot
                .official_rating
                .as_deref()
                .unwrap_or("")
                .chars()
                .count()
                <= 32
        );
        assert_eq!(snapshot.genres.len(), 2);
        assert!(
            snapshot
                .genres
                .iter()
                .all(|genre| genre.chars().count() <= 48)
        );

        let long_overview: BaseItemDto = serde_json::from_value(json!({
            "Id": "long-overview",
            "Name": "Long Overview",
            "Type": "Movie",
            "Overview": "word ".repeat(500)
        }))
        .expect("overview fixture parses");
        let snapshot = SurpriseItem::from_dto(&long_overview).expect("valid snapshot");
        assert!(snapshot.overview.as_deref().unwrap_or("").chars().count() <= 900);
        assert_eq!(snapshot.kind, MediaKind::Movie);
    }

    fn contains_text(output: &egui::FullOutput, expected: &str) -> bool {
        fn find(shape: &Shape, expected: &str) -> bool {
            match shape {
                Shape::Text(text) => text.galley.job.text == expected,
                Shape::Vec(shapes) => shapes.iter().any(|shape| find(shape, expected)),
                _ => false,
            }
        }
        output
            .shapes
            .iter()
            .any(|clipped| find(&clipped.shape, expected))
    }

    #[test]
    fn non_playable_picks_offer_details_without_play() {
        let colors = crate::theme::palette_for(kattri_settings::ThemePreset::JellyfinDark);
        for kind in ["Book", "Series", "MusicAlbum", "Folder"] {
            let item = dto("pick", "Pick", kind, &[], None, None, false);
            let media = crate::catalog::MediaItem::from_api(item.clone());
            assert!(!SurpriseItem::from_media(&media).unwrap().playable);
            let mut picker = SurpriseMe::default();
            picker.record_dtos(&[item]);
            picker.open(42);
            let context = egui::Context::default();
            for frame in 0..2 {
                let mut output = context.run_ui(RawInput::default(), |ui| {
                    show(ui.ctx(), &mut picker, None, colors);
                });
                output.textures_delta.clear();
                if frame == 1 {
                    assert!(contains_text(&output, "Open Details"), "{kind}");
                    assert!(!contains_text(&output, "Play"), "{kind}");
                    assert!(contains_text(&output, "Roll Again"), "{kind}");
                }
            }
        }
    }

    #[test]
    fn picker_actions_fit_a_720p_tv_without_scrolling() {
        let ctx = egui::Context::default();
        let mut picker = picker_with_library();
        picker.open(42);
        for frame in 0..3 {
            let mut out = ctx.run_ui(
                RawInput {
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1138., 640.))),
                    ..Default::default()
                },
                |ui| {
                    ui.spacing_mut().interact_size.y = 34.;
                    show(ui.ctx(), &mut picker, None, crate::theme::palette());
                },
            );
            out.textures_delta.clear();
            if frame == 2 {
                for label in ["Roll Again", "Open Details"] {
                    assert!(out.shapes.iter().any(|s|matches!(&s.shape,egui::Shape::Text(text)
                        if text.galley.text()==label && s.clip_rect.contains_rect(text.visual_bounding_rect()))),"{label} must fit");
                }
            }
        }
    }

    #[test]
    fn modal_renders_headlessly_across_themes() {
        use kattri_settings::ThemePreset;

        for preset in [
            ThemePreset::JellyfinDark,
            ThemePreset::WarmDark,
            ThemePreset::Light,
        ] {
            crate::theme::set_current_preset(preset);
            let colors = crate::theme::palette_for(preset);
            let mut picker = picker_with_library();
            picker.filters.kind = KindFilter::Movies;
            picker.open(42);
            let context = egui::Context::default();
            // Modal areas size themselves on their first frame; inspect the second frame.
            let mut rendered = false;
            for _ in 0..2 {
                let mut output = context.run_ui(
                    RawInput {
                        screen_rect: Some(Rect::from_min_size(
                            Pos2::ZERO,
                            Vec2::new(1280.0, 800.0),
                        )),
                        ..Default::default()
                    },
                    |ui| {
                        let action = show(ui.ctx(), &mut picker, None, colors);
                        assert_eq!(action, SurpriseAction::None);
                    },
                );
                output.textures_delta.clear();
                if contains_text(&output, "Surprise Me") {
                    assert!(contains_text(&output, "Movies"), "{preset:?}");
                    assert!(contains_text(&output, "<= 90m"), "{preset:?}");
                    assert!(contains_text(&output, "Unwatched only"), "{preset:?}");
                    assert!(contains_text(&output, "Play"), "{preset:?}");
                    assert!(contains_text(&output, "Open Details"), "{preset:?}");
                    assert!(contains_text(&output, "Roll Again"), "{preset:?}");
                    let picked_title = picker
                        .picked()
                        .map(|item| item.title.clone())
                        .expect("a pick is shown");
                    assert!(contains_text(&output, &picked_title), "{preset:?}");
                    rendered = true;
                    break;
                }
            }
            assert!(rendered, "modal renders for {preset:?}");
            assert!(picker.picked().is_some(), "a pick exists for {preset:?}");
        }
        crate::theme::set_current_preset(ThemePreset::JellyfinDark);
    }
}
