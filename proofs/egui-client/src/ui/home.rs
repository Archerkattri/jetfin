//! Home view: Continue Watching, Next Up and Latest rows under a hero banner.
//!
//! State transitions and item mapping are plain Rust so they can be unit-tested
//! without egui. Rendering only reads the state and reports at most one
//! [`HomeAction`]; the caller applies it after drawing, so no app borrow is held
//! while the frame is built.

use std::collections::BTreeSet;

use super::{direction, ui_text, ui_text_args};
use egui::{FontId, RichText, Sense, Stroke, load::SizedTexture};
use jellyfin_api::{BaseItemDto, UserView};
use kattri_client_core::focus::FocusId;
use kattri_i18n::ids;
use kattri_settings::LayoutHeightPercent;

use super::hero::{HeroBanner, HeroItem, HeroOptions};
use super::row::{PosterRow, PosterView, RowItem, RowOptions};
use super::{CardFocus, HomePosterGroup};
use crate::catalog::{MediaItem, MediaKind};
use crate::parental::item_is_shown;
use crate::theme::Palette;
use crate::worker::{HomeCatalogKind, HomeRowKind};

const HERO_HEIGHT: f32 = 340.0;
const HERO_HEIGHT_MAX: f32 = 640.0;
/// Smallest hero kept when the viewer shrinks it: below this the title and buttons would be
/// clipped by the banner's own painter.
const HERO_MIN_USABLE_HEIGHT: f32 = 280.0;

/// Height of the Home hero for a viewport height and the viewer's height percentage.
///
/// 100% is exactly the shipped responsive height (60% of the viewport, clamped to
/// 340..=640); lower percentages shrink it but never below a usable minimum.
fn hero_height(viewport_height: f32, percent: LayoutHeightPercent) -> f32 {
    let base = (viewport_height.max(0.0) * 0.6).clamp(HERO_HEIGHT, HERO_HEIGHT_MAX);
    percent.scale(base, HERO_MIN_USABLE_HEIGHT)
}

/// Overview lines that still fit a hero of `height` above its title and buttons. The shipped
/// minimum height keeps the full three lines, so the default layout is unchanged.
fn hero_overview_lines(height: f32) -> usize {
    if height < 300.0 {
        1
    } else if height < HERO_HEIGHT {
        2
    } else {
        3
    }
}

/// Load state of one row. A row keeps its last good cards while it reloads.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RowStatus {
    Idle,
    Loading,
    Ready,
    Failed(String),
}

/// One home-screen item with the derived text and progress the card shows.
#[derive(Clone)]
pub struct HomeCard {
    pub media: MediaItem,
    pub subtitle: Option<String>,
    pub progress: Option<f32>,
    /// The server's `OfficialRating`, used by the profile rating ceiling.
    pub official_rating: Option<String>,
}

pub struct HomeRowState {
    kind: HomeRowKind,
    pub status: RowStatus,
    request_id: u64,
    cards: Vec<HomeCard>,
    poster: PosterRow,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HomeViewTarget {
    Movies,
    Series,
    Music,
    Playlists,
    Collections,
    Books,
    HomeVideos,
    MusicVideos,
    Photos,
    LiveTv,
    AllItems,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MyMediaTile {
    pub id: String,
    pub name: String,
    pub target: HomeViewTarget,
}

pub fn route_for_collection_type(collection_type: Option<&str>) -> HomeViewTarget {
    match collection_type {
        Some("movies") => HomeViewTarget::Movies,
        Some("tvshows") => HomeViewTarget::Series,
        Some("music") => HomeViewTarget::Music,
        Some("playlists") => HomeViewTarget::Playlists,
        Some("boxsets") => HomeViewTarget::Collections,
        Some("books") => HomeViewTarget::Books,
        Some("homevideos") => HomeViewTarget::HomeVideos,
        Some("musicvideos") => HomeViewTarget::MusicVideos,
        Some("photos") => HomeViewTarget::Photos,
        Some("livetv") => HomeViewTarget::LiveTv,
        _ => HomeViewTarget::AllItems,
    }
}

fn my_media_tile(view: &UserView) -> MyMediaTile {
    MyMediaTile {
        id: view.id.clone(),
        name: view
            .name
            .as_deref()
            .map(str::trim)
            .filter(|name| !name.is_empty())
            .unwrap_or(ui_text(ids::HOME_LIBRARY_UNTITLED))
            .to_owned(),
        target: route_for_collection_type(view.collection_type.as_deref()),
    }
}

impl HomeRowState {
    fn new(kind: HomeRowKind) -> Self {
        Self {
            kind,
            status: RowStatus::Idle,
            request_id: 0,
            cards: Vec::new(),
            poster: PosterRow::default(),
        }
    }

    fn accepts(&self, request_id: u64) -> bool {
        self.status == RowStatus::Loading && self.request_id == request_id
    }
}

/// Which home sections the viewer chose to show (General settings).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HomeSection {
    ContinueWatching,
    NextUp,
    Latest,
    MyMedia,
    Collections,
}

impl HomeSection {
    fn from_setting(value: &str) -> Option<Self> {
        match value {
            kattri_settings::HOME_SECTION_CONTINUE_WATCHING => Some(Self::ContinueWatching),
            kattri_settings::HOME_SECTION_NEXT_UP => Some(Self::NextUp),
            kattri_settings::HOME_SECTION_LATEST => Some(Self::Latest),
            kattri_settings::HOME_SECTION_MY_MEDIA => Some(Self::MyMedia),
            kattri_settings::HOME_SECTION_COLLECTIONS => Some(Self::Collections),
            _ => None,
        }
    }

    const DEFAULT_ORDER: [Self; 5] = [
        Self::ContinueWatching,
        Self::NextUp,
        Self::Latest,
        Self::MyMedia,
        Self::Collections,
    ];
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HomeSections {
    pub continue_watching: bool,
    pub next_up: bool,
    pub combine_continue_next_up: bool,
    pub latest: bool,
    pub my_media: bool,
    pub collections: bool,
    pub order: [HomeSection; 5],
}

impl Default for HomeSections {
    fn default() -> Self {
        Self {
            continue_watching: true,
            next_up: true,
            combine_continue_next_up: false,
            latest: true,
            my_media: true,
            collections: true,
            order: HomeSection::DEFAULT_ORDER,
        }
    }
}

impl HomeSections {
    pub fn from_settings(general: &kattri_settings::GeneralSettings) -> Self {
        Self {
            continue_watching: general.home_continue_watching,
            next_up: general.home_next_up,
            combine_continue_next_up: general.home_combine_continue_next_up,
            latest: general.home_latest,
            my_media: general.home_my_media,
            collections: general.home_collections,
            order: {
                let mut order = Vec::with_capacity(HomeSection::DEFAULT_ORDER.len());
                for section in &general.home_section_order {
                    if let Some(section) = HomeSection::from_setting(section)
                        && !order.contains(&section)
                    {
                        order.push(section);
                    }
                }
                for section in HomeSection::DEFAULT_ORDER {
                    if !order.contains(&section) {
                        order.push(section);
                    }
                }
                order.try_into().unwrap_or(HomeSection::DEFAULT_ORDER)
            },
        }
    }

    pub fn shows_row(self, kind: HomeRowKind) -> bool {
        match kind {
            HomeRowKind::ContinueWatching => self.continue_watching,
            HomeRowKind::NextUp => self.next_up,
            HomeRowKind::LatestMovies | HomeRowKind::LatestShows => self.latest,
        }
    }

    pub(crate) fn rows_hidden_by(self, next: Self) -> Vec<HomeRowKind> {
        HomeRowKind::ALL
            .into_iter()
            .filter(|kind| self.shows_row(*kind) && !next.shows_row(*kind))
            .collect()
    }

    pub fn shows_continue_next_up(self) -> bool {
        self.continue_watching || self.next_up
    }

    fn combined_row_slot(self) -> Option<HomeSection> {
        if !self.combine_continue_next_up {
            return None;
        }
        self.order.iter().copied().find(|section| match section {
            HomeSection::ContinueWatching => self.continue_watching,
            HomeSection::NextUp => self.next_up,
            HomeSection::Latest | HomeSection::MyMedia | HomeSection::Collections => false,
        })
    }

    pub fn shows_catalog(self, kind: HomeCatalogKind) -> bool {
        match kind {
            HomeCatalogKind::Libraries => self.my_media,
            HomeCatalogKind::Collections => false,
        }
    }
}

/// Home screen data for the signed-in account. Reset on sign-out and on every new connection.
pub struct HomeState {
    /// The sections drawn; hidden ones are neither drawn nor loaded.
    pub sections: HomeSections,
    rows: [HomeRowState; 4],
    suppression: HomeSuppression,
    /// Whether this server/profile may hide cards at all (a valid scope is known).
    can_hide: bool,
    hero: HeroBanner,
    /// Index into the current hero candidate list. `None` means "first candidate".
    /// Whether rotation is currently paused by interaction/focus.
    libraries_status: RowStatus,
    libraries_request_id: u64,
    libraries: Vec<UserView>,
    collections_status: RowStatus,
    collections_request_id: u64,
    collections: Vec<HomeCard>,
    /// True when the Home hero banner is still visible in the scroll viewport this frame.
    pub hero_visible: bool,
    /// Backdrop id of the card currently hovered or keyboard-focused on Home.
    pub hovered_backdrop_id: Option<String>,
    /// Bumped whenever hero candidates or suppression state may have changed.
    hero_content_version: u64,
    /// Inline animated Surprise Me dice card at the end of Next Up.
    surprise_dice: SurpriseDiceState,
}

#[derive(Clone, Default)]
struct SurpriseDiceState {
    rolling_until: Option<f64>,
    roll_seed: u64,
    picked: Option<HomeCard>,
}

/// Hidden Home cards: series ids hide every card of that show, item ids hide one card.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct HomeSuppression {
    pub(crate) series: BTreeSet<String>,
    pub(crate) items: BTreeSet<String>,
}

impl HomeSuppression {
    /// True when the card is hidden by either its series or its own item id.
    fn contains(&self, card: &HomeCard) -> bool {
        card.media
            .series_id
            .as_deref()
            .and_then(canonical_guid)
            .is_some_and(|series_id| self.series.contains(&series_id))
            || canonical_guid(&card.media.id).is_some_and(|item_id| self.items.contains(&item_id))
    }
}

impl Default for HomeState {
    fn default() -> Self {
        Self {
            sections: HomeSections::default(),
            rows: HomeRowKind::ALL.map(HomeRowState::new),
            suppression: HomeSuppression::default(),
            can_hide: false,
            hero: HeroBanner::default(),
            libraries_status: RowStatus::Idle,
            libraries_request_id: 0,
            libraries: Vec::new(),
            collections_status: RowStatus::Idle,
            collections_request_id: 0,
            collections: Vec::new(),
            hero_visible: true,
            hovered_backdrop_id: None,
            hero_content_version: 0,
            surprise_dice: SurpriseDiceState::default(),
        }
    }
}

/// A user intent produced while drawing the home view.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HomeAction {
    /// Open the details and playback-options flow for this item id.
    Select(String),
    /// Start playing this item now (resuming where it was left).
    Play(String),
    StartOver(String),
    /// Reload all three rows.
    Refresh,
    /// Reload one row after a failure.
    Retry(HomeRowKind),
    /// Reload My Media or Collections after a failure.
    RetryCatalog(HomeCatalogKind),
    /// Open a library view in the paged catalog.
    OpenLibrary(MyMediaTile),
    /// Open the Surprise Me random picker modal.
    OpenSurpriseMe,
    /// Toggle the quick Kids Mode ceiling on Home.
    ToggleKidsMode,
}

impl HomeState {
    fn row(&self, kind: HomeRowKind) -> &HomeRowState {
        &self.rows[row_index(kind)]
    }

    fn row_mut(&mut self, kind: HomeRowKind) -> &mut HomeRowState {
        &mut self.rows[row_index(kind)]
    }

    /// Applies only GUIDs from the current server/profile scope. Missing identity disables hide.
    pub fn set_home_suppressions(
        &mut self,
        can_hide: bool,
        series_ids: impl IntoIterator<Item = String>,
        item_ids: impl IntoIterator<Item = String>,
    ) {
        self.can_hide = can_hide;
        self.suppression = if can_hide {
            HomeSuppression {
                series: series_ids
                    .into_iter()
                    .filter_map(|id| canonical_guid(&id))
                    .collect(),
                items: item_ids
                    .into_iter()
                    .filter_map(|id| canonical_guid(&id))
                    .collect(),
            }
        } else {
            HomeSuppression::default()
        };
        self.hero_content_version = self.hero_content_version.wrapping_add(1);
    }

    fn combined_cards(&self) -> Vec<&HomeCard> {
        combined_home_cards(
            &self.rows[row_index(HomeRowKind::ContinueWatching)].cards,
            &self.rows[row_index(HomeRowKind::NextUp)].cards,
            self.sections.continue_watching,
            self.sections.next_up,
            &self.suppression,
        )
    }

    fn hero_card(&self) -> Option<&HomeCard> {
        let combined_slot = self.sections.combined_row_slot();
        for section in self.sections.order {
            if combined_slot == Some(section) {
                if let Some(card) = self.combined_cards().first().copied() {
                    return Some(card);
                }
                continue;
            }
            let card = match section {
                HomeSection::ContinueWatching
                    if !self.sections.combine_continue_next_up
                        && self.sections.continue_watching =>
                {
                    visible_row_cards(
                        HomeRowKind::ContinueWatching,
                        &self.rows[row_index(HomeRowKind::ContinueWatching)].cards,
                        &self.suppression,
                    )
                    .into_iter()
                    .next()
                }
                HomeSection::NextUp
                    if !self.sections.combine_continue_next_up && self.sections.next_up =>
                {
                    visible_row_cards(
                        HomeRowKind::NextUp,
                        &self.rows[row_index(HomeRowKind::NextUp)].cards,
                        &self.suppression,
                    )
                    .into_iter()
                    .next()
                }
                HomeSection::Latest if self.sections.latest => self.rows
                    [row_index(HomeRowKind::LatestMovies)]
                .cards
                .first()
                .or_else(|| self.rows[row_index(HomeRowKind::LatestShows)].cards.first()),
                HomeSection::ContinueWatching
                | HomeSection::NextUp
                | HomeSection::Latest
                | HomeSection::MyMedia
                | HomeSection::Collections => None,
            };
            if card.is_some() {
                return card;
            }
        }
        None
    }

    /// Marks a row as loading under `request_id`; only the matching response is applied.
    pub fn begin_load(&mut self, kind: HomeRowKind, request_id: u64) {
        let row = self.row_mut(kind);
        row.status = RowStatus::Loading;
        row.request_id = request_id;
    }

    /// Cancels a pending row without discarding its last successful cards.
    pub(crate) fn cancel_load(&mut self, kind: HomeRowKind) {
        let row = self.row_mut(kind);
        if row.status == RowStatus::Loading {
            row.status = RowStatus::Idle;
            row.request_id = 0;
        }
    }

    /// True when this exact row is still waiting for `request_id`.
    pub fn is_pending(&self, kind: HomeRowKind, request_id: u64) -> bool {
        self.row(kind).accepts(request_id)
    }

    /// Applies a successful row response. Returns false for stale or unknown responses.
    pub fn apply_items(
        &mut self,
        kind: HomeRowKind,
        request_id: u64,
        cards: Vec<HomeCard>,
    ) -> bool {
        let row = self.row_mut(kind);
        if !row.accepts(request_id) {
            return false;
        }
        row.cards = cards;
        row.status = RowStatus::Ready;
        self.hero_content_version = self.hero_content_version.wrapping_add(1);
        true
    }

    /// Applies a failed row response, keeping the row's previous cards.
    /// Returns false for stale or unknown responses.
    pub fn apply_failure(&mut self, kind: HomeRowKind, request_id: u64, message: String) -> bool {
        let row = self.row_mut(kind);
        if !row.accepts(request_id) {
            return false;
        }
        row.status = RowStatus::Failed(message);
        true
    }

    pub fn begin_catalog_load(&mut self, kind: HomeCatalogKind, request_id: u64) {
        match kind {
            HomeCatalogKind::Libraries => {
                self.libraries_status = RowStatus::Loading;
                self.libraries_request_id = request_id;
            }
            HomeCatalogKind::Collections => {
                self.collections_status = RowStatus::Loading;
                self.collections_request_id = request_id;
            }
        }
    }

    pub fn is_catalog_pending(&self, kind: HomeCatalogKind, request_id: u64) -> bool {
        match kind {
            HomeCatalogKind::Libraries => {
                self.libraries_status == RowStatus::Loading
                    && self.libraries_request_id == request_id
            }
            HomeCatalogKind::Collections => {
                self.collections_status == RowStatus::Loading
                    && self.collections_request_id == request_id
            }
        }
    }

    pub fn apply_libraries(&mut self, request_id: u64, libraries: Vec<UserView>) -> bool {
        if !self.is_catalog_pending(HomeCatalogKind::Libraries, request_id) {
            return false;
        }
        self.libraries = libraries;
        self.libraries_status = RowStatus::Ready;
        true
    }

    pub fn apply_collections(&mut self, request_id: u64, collections: Vec<HomeCard>) -> bool {
        if !self.is_catalog_pending(HomeCatalogKind::Collections, request_id) {
            return false;
        }
        self.collections = collections;
        self.collections_status = RowStatus::Ready;
        true
    }

    pub fn apply_catalog_failure(
        &mut self,
        kind: HomeCatalogKind,
        request_id: u64,
        message: String,
    ) -> bool {
        if !self.is_catalog_pending(kind, request_id) {
            return false;
        }
        match kind {
            HomeCatalogKind::Libraries => self.libraries_status = RowStatus::Failed(message),
            HomeCatalogKind::Collections => self.collections_status = RowStatus::Failed(message),
        }
        true
    }

    /// The user's libraries once `GET /UserViews` has answered; `None` while unknown or failed.
    pub fn library_views(&self) -> Option<&[UserView]> {
        (self.libraries_status == RowStatus::Ready).then_some(self.libraries.as_slice())
    }

    pub fn my_media_tiles(&self) -> Vec<MyMediaTile> {
        self.libraries.iter().map(my_media_tile).collect()
    }

    pub fn my_media_empty_message(&self) -> Option<&'static str> {
        (self.libraries_status == RowStatus::Ready && self.libraries.is_empty())
            .then_some(ui_text(ids::HOME_EMPTY_NO_LIBRARIES))
    }

    /// Shown sections that were never requested, for the app to load.
    pub fn idle_sections(&self) -> (Vec<HomeRowKind>, Vec<HomeCatalogKind>) {
        let rows = self
            .rows
            .iter()
            .filter(|row| self.sections.shows_row(row.kind) && row.status == RowStatus::Idle)
            .map(|row| row.kind)
            .collect();
        let mut catalogs = Vec::new();
        if self.sections.my_media && self.libraries_status == RowStatus::Idle {
            catalogs.push(HomeCatalogKind::Libraries);
        }
        (rows, catalogs)
    }

    /// Applies a graph-selected index to the matching poster row next frame.
    pub(super) fn queue_poster_focus(&mut self, group: HomePosterGroup, index: usize) {
        match group {
            HomePosterGroup::Row(kind) => self.row_mut(kind).poster.queue_focus(index),
        }
    }

    /// Every media entry on the home screen, for lazy artwork bookkeeping.
    pub fn media(&self) -> impl Iterator<Item = &MediaItem> {
        self.rows
            .iter()
            .flat_map(|row| row.cards.iter().map(|card| &card.media))
            .chain(self.collections.iter().map(|card| &card.media))
    }

    pub fn media_mut(&mut self) -> impl Iterator<Item = &mut MediaItem> {
        self.rows
            .iter_mut()
            .flat_map(|row| row.cards.iter_mut().map(|card| &mut card.media))
            .chain(self.collections.iter_mut().map(|card| &mut card.media))
    }

    pub(crate) fn update_position(&mut self, id: &str, ticks: i64) {
        for card in self
            .rows
            .iter_mut()
            .flat_map(|row| &mut row.cards)
            .chain(&mut self.collections)
        {
            if card.media.id == id {
                card.media.playback_position_ticks = Some(ticks);
                card.progress = progress_fraction(None, Some(ticks), card.media.run_time_ticks);
            }
        }
    }
    /// Drops `item_id` from every row, after the server deleted it.
    pub fn remove_item(&mut self, item_id: &str) {
        let mut removed = false;
        for row in &mut self.rows {
            let before = row.cards.len();
            row.cards.retain(|card| card.media.id != item_id);
            removed |= row.cards.len() != before;
        }
        let before = self.collections.len();
        self.collections.retain(|card| card.media.id != item_id);
        removed |= self.collections.len() != before;
        if removed {
            self.hero_content_version = self.hero_content_version.wrapping_add(1);
        }
    }

    /// Drops loaded cards above `ceiling` immediately when a rating ceiling is applied.
    /// `None` leaves the loaded rows untouched; they reload from the server normally.
    pub fn apply_rating_ceiling(&mut self, ceiling: Option<u32>) {
        let Some(ceiling) = ceiling else {
            return;
        };
        let mut changed = false;
        for row in &mut self.rows {
            let before = row.cards.len();
            row.cards
                .retain(|card| item_is_shown(Some(ceiling), card.official_rating.as_deref()));
            changed |= row.cards.len() != before;
        }
        let before = self.collections.len();
        self.collections
            .retain(|card| item_is_shown(Some(ceiling), card.official_rating.as_deref()));
        changed |= self.collections.len() != before;
        if changed {
            self.hero_content_version = self.hero_content_version.wrapping_add(1);
        }
    }
}

impl HomeState {
    fn hero_candidates(&self) -> Vec<&HomeCard> {
        let mut candidates = Vec::new();
        let combined_slot = self.sections.combined_row_slot();
        for section in self.sections.order {
            if combined_slot == Some(section) {
                candidates.extend(self.combined_cards());
                continue;
            }
            match section {
                HomeSection::ContinueWatching
                    if !self.sections.combine_continue_next_up
                        && self.sections.continue_watching =>
                {
                    candidates.extend(visible_row_cards(
                        HomeRowKind::ContinueWatching,
                        &self.rows[row_index(HomeRowKind::ContinueWatching)].cards,
                        &self.suppression,
                    ));
                }
                HomeSection::NextUp
                    if !self.sections.combine_continue_next_up && self.sections.next_up =>
                {
                    candidates.extend(visible_row_cards(
                        HomeRowKind::NextUp,
                        &self.rows[row_index(HomeRowKind::NextUp)].cards,
                        &self.suppression,
                    ));
                }
                HomeSection::Latest if self.sections.latest => {
                    candidates.extend(self.rows[row_index(HomeRowKind::LatestMovies)].cards.iter());
                    candidates.extend(self.rows[row_index(HomeRowKind::LatestShows)].cards.iter());
                }
                _ => {}
            }
        }
        candidates
    }

    /// Version counter bumped whenever Home row cards or suppressions change.
    pub(crate) fn hero_content_version(&self) -> u64 {
        self.hero_content_version
    }

    /// Current hero slide index, if rotation has moved off the first slide.
    pub(crate) fn hero_rotation_index(&self) -> Option<usize> {
        self.hero.rotation_index()
    }

    /// Id of the item the hero currently shows, so the app can fetch its backdrop.
    pub fn hero_item_id(&self) -> Option<String> {
        let candidates = self.hero_candidates();
        let slide_index = self.hero.rotation_index().unwrap_or(0);
        candidates
            .get(slide_index)
            .copied()
            .or_else(|| candidates.first().copied())
            .or_else(|| self.hero_card())
            .map(|card| card.media.backdrop_id.clone())
    }

    /// Backdrop ids for all visible hero carousel slides so every slide has 16:9 artwork ready.
    pub fn hero_candidate_backdrop_ids(&self) -> Vec<String> {
        let mut seen = BTreeSet::new();
        let mut ids = Vec::new();
        for card in self.hero_candidates().into_iter().take(12) {
            if seen.insert(card.media.backdrop_id.clone()) {
                ids.push(card.media.backdrop_id.clone());
            }
        }
        if ids.is_empty()
            && let Some(card) = self.hero_card()
        {
            ids.push(card.media.backdrop_id.clone());
        }
        ids
    }

    pub fn hero_artwork(&self) -> Option<egui::load::SizedTexture> {
        self.hero_card().and_then(card_artwork)
    }
}

/// Builds the combined shelf in source order, keeping the first item for each item and series.
fn combined_home_cards<'a>(
    continue_watching: &'a [HomeCard],
    next_up: &'a [HomeCard],
    include_continue_watching: bool,
    include_next_up: bool,
    suppression: &HomeSuppression,
) -> Vec<&'a HomeCard> {
    let mut item_ids = BTreeSet::new();
    let mut series_ids = BTreeSet::new();
    let mut combined = Vec::new();
    for card in continue_watching
        .iter()
        .filter(|_| include_continue_watching)
        .chain(
            next_up
                .iter()
                .filter(|card| include_next_up && card.progress.is_none_or(|p| p <= 0.0)),
        )
    {
        let series_id = card.media.series_id.as_deref().and_then(canonical_guid);
        if suppression.contains(card) {
            continue;
        }
        let item_id = canonical_guid(&card.media.id).unwrap_or_else(|| card.media.id.clone());
        if !item_ids.insert(item_id) {
            continue;
        }
        if let Some(series_id) = series_id
            && !series_ids.insert(series_id)
        {
            continue;
        }
        combined.push(card);
    }
    combined
}

fn visible_row_cards<'a>(
    kind: HomeRowKind,
    cards: &'a [HomeCard],
    suppression: &HomeSuppression,
) -> Vec<&'a HomeCard> {
    cards
        .iter()
        .filter(|card| match kind {
            HomeRowKind::ContinueWatching => !suppression.contains(card),
            HomeRowKind::NextUp => {
                !suppression.contains(card) && card.progress.is_none_or(|p| p <= 0.0)
            }
            HomeRowKind::LatestMovies | HomeRowKind::LatestShows => true,
        })
        .collect()
}

/// True when a Continue Watching or Next Up row has cards, is Ready, and would draw none of
/// them: every card is hidden (or, for Next Up, already in progress). Such a row collapses
/// instead of drawing an empty shelf.
pub(crate) fn home_row_is_hidden(
    kind: HomeRowKind,
    cards: &[HomeCard],
    suppression: &HomeSuppression,
    status: &RowStatus,
) -> bool {
    matches!(kind, HomeRowKind::ContinueWatching | HomeRowKind::NextUp)
        && !cards.is_empty()
        && *status == RowStatus::Ready
        && visible_row_cards(kind, cards, suppression).is_empty()
}

fn canonical_guid(raw: &str) -> Option<String> {
    let id = uuid::Uuid::parse_str(raw).ok()?;
    (!id.is_nil()).then(|| id.to_string())
}

fn row_index(kind: HomeRowKind) -> usize {
    match kind {
        HomeRowKind::ContinueWatching => 0,
        HomeRowKind::NextUp => 1,
        HomeRowKind::LatestMovies => 2,
        HomeRowKind::LatestShows => 3,
    }
}

pub fn title_for(kind: HomeRowKind) -> &'static str {
    match kind {
        HomeRowKind::ContinueWatching => ui_text(ids::HOME_ROW_CONTINUE_WATCHING),
        HomeRowKind::NextUp => ui_text(ids::HOME_ROW_NEXT_UP),
        HomeRowKind::LatestMovies => "Movies",
        HomeRowKind::LatestShows => "Shows",
    }
}

fn empty_message_for(kind: HomeRowKind) -> &'static str {
    match kind {
        HomeRowKind::ContinueWatching => ui_text(ids::HOME_EMPTY_CONTINUE),
        HomeRowKind::NextUp => ui_text(ids::HOME_EMPTY_NEXT_UP),
        HomeRowKind::LatestMovies | HomeRowKind::LatestShows => ui_text(ids::HOME_EMPTY_LATEST),
    }
}

/// Maps one API item into a home card. Consumes the item because the media entry owns it.
pub fn card_from_item(item: BaseItemDto) -> HomeCard {
    let played_percentage = item
        .user_data
        .as_ref()
        .and_then(|data| data.played_percentage);
    let position_ticks = item
        .user_data
        .as_ref()
        .and_then(|data| data.playback_position_ticks);
    let progress = progress_fraction(played_percentage, position_ticks, item.run_time_ticks);
    let subtitle = card_subtitle(
        item.item_type.as_deref(),
        item.series_name.as_deref(),
        item.parent_index_number,
        item.index_number,
        item.production_year,
    );
    let official_rating = item.official_rating.clone();
    HomeCard {
        media: MediaItem::from_api(item),
        subtitle,
        progress,
        official_rating,
    }
}

fn combined_home_title(sections: HomeSections) -> String {
    match (sections.continue_watching, sections.next_up) {
        (true, true) => format!(
            "{} + {}",
            ui_text(ids::HOME_ROW_CONTINUE_WATCHING),
            ui_text(ids::HOME_ROW_NEXT_UP)
        ),
        (true, false) => ui_text(ids::HOME_ROW_CONTINUE_WATCHING).to_owned(),
        (false, true) => ui_text(ids::HOME_ROW_NEXT_UP).to_owned(),
        (false, false) => String::new(),
    }
}

fn render_combined_source_status(
    ui: &mut egui::Ui,
    kind: HomeRowKind,
    status: &RowStatus,
    colors: Palette,
    action: &mut Option<HomeAction>,
) {
    let title = title_for(kind);
    match status {
        RowStatus::Loading => {
            ui.horizontal(|ui| {
                ui.spinner();
                ui.label(
                    RichText::new(ui_text(ids::HOME_STATUS_REFRESHING))
                        .size(11.0)
                        .color(colors.muted),
                );
            });
        }
        RowStatus::Failed(message) => {
            failure_line(ui, title, message, colors);
            if ui
                .button(ui_text_args(
                    ids::HOME_BUTTON_RETRY_TITLE,
                    &[("title", title)],
                ))
                .clicked()
                && action.is_none()
            {
                *action = Some(HomeAction::Retry(kind));
            }
        }
        RowStatus::Idle | RowStatus::Ready => {}
    }
}

/// Keeps the cards that stay visible under the profile's rating `ceiling`, in their order.
/// Called where a home row is built, so hidden items never reach the row.
pub fn cards_visible_under(cards: Vec<HomeCard>, ceiling: Option<u32>) -> Vec<HomeCard> {
    cards
        .into_iter()
        .filter(|card| item_is_shown(ceiling, card.official_rating.as_deref()))
        .collect()
}

/// Watched fraction in `0..=1`. Prefers Jellyfin's `PlayedPercentage`, then position over
/// runtime. Returns `None` when neither gives a usable value.
pub fn progress_fraction(
    played_percentage: Option<f64>,
    position_ticks: Option<i64>,
    runtime_ticks: Option<i64>,
) -> Option<f32> {
    if let Some(percent) = played_percentage.filter(|percent| percent.is_finite() && *percent > 0.0)
    {
        return Some((percent / 100.0).clamp(0.0, 1.0) as f32);
    }
    let position = position_ticks.filter(|ticks| *ticks > 0)?;
    let runtime = runtime_ticks.filter(|ticks| *ticks > 0)?;
    Some((position as f64 / runtime as f64).clamp(0.0, 1.0) as f32)
}

/// `S1E2` style code. Season and episode are both required for the full form.
pub fn episode_code(season: Option<i32>, episode: Option<i32>) -> Option<String> {
    match (season, episode) {
        (Some(season), Some(episode)) => Some(format!("S{season}E{episode}")),
        (None, Some(episode)) => Some(format!("E{episode}")),
        _ => None,
    }
}

/// Episodes show `Series · S1E2`; other items show their production year.
pub fn card_subtitle(
    item_type: Option<&str>,
    series_name: Option<&str>,
    season: Option<i32>,
    episode: Option<i32>,
    year: Option<i32>,
) -> Option<String> {
    let series = series_name.map(str::trim).filter(|name| !name.is_empty());
    if item_type == Some("Episode") || series.is_some() {
        return match (series, episode_code(season, episode)) {
            (Some(series), Some(code)) => Some(format!("{series} · {code}")),
            (Some(series), None) => Some(series.to_owned()),
            (None, Some(code)) => Some(code),
            (None, None) => None,
        };
    }
    year.filter(|year| *year > 0).map(|year| year.to_string())
}

fn accessible_card_name(card: &HomeCard) -> String {
    let kind = ui_text(match card.media.kind {
        MediaKind::Movie => ids::HOME_MEDIA_KIND_MOVIE,
        MediaKind::Series => ids::HOME_MEDIA_KIND_SERIES,
        MediaKind::Episode => ids::HOME_MEDIA_KIND_EPISODE,
        MediaKind::Audio => ids::HOME_MEDIA_KIND_AUDIO,
        MediaKind::Photo => ids::HOME_MEDIA_KIND_PHOTO,
        MediaKind::Playlist => ids::HOME_MEDIA_KIND_PLAYLIST,
        MediaKind::Folder => ids::HOME_MEDIA_KIND_FOLDER,
        MediaKind::Video => ids::HOME_MEDIA_KIND_VIDEO,
        MediaKind::Book => ids::HOME_MEDIA_KIND_BOOK,
        MediaKind::Other => ids::HOME_MEDIA_KIND_OTHER,
    });
    if let Some(progress) = card.progress.filter(|progress| progress.is_finite()) {
        let progress = (progress.clamp(0.0, 1.0) * 100.0).round().to_string();
        ui_text_args(
            ids::ROW_CARD_ACCESSIBLE_NAME_PROGRESS,
            &[
                ("title", &card.media.title),
                ("kind", kind),
                ("progress", &progress),
            ],
        )
    } else {
        ui_text_args(
            ids::ROW_CARD_ACCESSIBLE_NAME,
            &[("title", &card.media.title), ("kind", kind)],
        )
    }
}

fn card_artwork(card: &HomeCard) -> Option<SizedTexture> {
    card.media
        .artwork_texture
        .as_ref()
        .map(|texture| SizedTexture::new(texture.id(), texture.size_vec2()))
}

impl RowItem for &HomeCard {
    fn poster(&self) -> PosterView<'_> {
        PosterView {
            id: &self.media.id,
            title: &self.media.title,
            subtitle: self.subtitle.as_deref(),
            progress: self.progress,
            image: card_artwork(self),
        }
    }

    fn accessible_name(&self) -> String {
        accessible_card_name(self)
    }
}

/// Hub status passed into the Home chrome for the Kids Mode pill.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct HomeChrome {
    /// A kid-safe ceiling is currently in effect.
    pub kids_mode_active: bool,
    /// The running profile has a parental rating ceiling configured.
    pub kids_mode_configured: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum HomePillTone {
    Success,
    Neutral,
}

fn home_pill(
    ui: &mut egui::Ui,
    label: &str,
    status: Option<&str>,
    tone: HomePillTone,
    colors: Palette,
) -> egui::Response {
    let fill = match tone {
        HomePillTone::Success => colors.success,
        HomePillTone::Neutral => colors.raised,
    };
    let label_color = match tone {
        HomePillTone::Neutral => colors.text,
        HomePillTone::Success => crate::theme::readable_on(fill),
    };
    let status_color = match tone {
        HomePillTone::Neutral => colors.muted,
        HomePillTone::Success => label_color,
    };
    let label_galley =
        ui.painter()
            .layout_no_wrap(label.to_owned(), FontId::proportional(13.5), label_color);
    let status_galley = status.map(|status| {
        ui.painter()
            .layout_no_wrap(status.to_owned(), FontId::proportional(11.5), status_color)
    });
    let label_width = label_galley.size().x;
    let label_height = label_galley.size().y;
    let status_width = status_galley.as_ref().map_or(0.0, |galley| galley.size().x);
    let pad_x = 15.0;
    let gap = 7.0;
    let width =
        pad_x * 2.0 + label_width + status_galley.as_ref().map_or(0.0, |_| gap + status_width);
    let (rect, response) = ui.allocate_exact_size(egui::vec2(width, 34.0), Sense::click());
    let response = response.on_hover_cursor(egui::CursorIcon::PointingHand);
    let bg = if tone == HomePillTone::Neutral && response.hovered() {
        colors.hover
    } else {
        fill
    };
    let radius = egui::CornerRadius::same(17);
    ui.painter().rect_filled(rect, radius, bg);
    if tone == HomePillTone::Neutral {
        ui.painter().rect_stroke(
            rect,
            radius,
            Stroke::new(1.0, colors.divider),
            egui::StrokeKind::Inside,
        );
    }
    if response.has_focus() {
        ui.painter().rect_stroke(
            rect.shrink(1.5),
            radius,
            Stroke::new(crate::theme::FOCUS_RING_WIDTH, colors.focus),
            egui::StrokeKind::Inside,
        );
    }
    let label_x = direction::start_box_left(rect, pad_x, label_width);
    let label_pos = egui::pos2(label_x, rect.center().y - label_height * 0.5);
    ui.painter().galley(label_pos, label_galley, label_color);
    if let Some(status_galley) = status_galley {
        let status_height = status_galley.size().y;
        let status_x = if direction::is_rtl() {
            label_x - gap - status_width
        } else {
            label_x + label_width + gap
        };
        ui.painter().galley(
            egui::pos2(status_x, rect.center().y - status_height * 0.5),
            status_galley,
            status_color,
        );
    }
    let accessible = match status {
        Some(status) => format!("{label} {status}"),
        None => label.to_owned(),
    };
    let selected = tone != HomePillTone::Neutral;
    response.widget_info(move || {
        egui::WidgetInfo::selected(egui::Role::Button, true, selected, accessible.clone())
    });
    response
}

/// Draws the hero and the three rows. Artwork requests for visible cards are appended to
/// `visible_artwork`; the caller forwards them to the shared lazy-artwork scheduler.
pub(super) struct HeroRotation {
    pub now_seconds: f64,
    pub auto_rotate: bool,
    pub interval_seconds: f64,
    pub reduce_motion: bool,
    /// Viewer height preference for the banner, 45-100% of the shipped height.
    pub height_percent: LayoutHeightPercent,
}

/// Per-frame Home view options: hero rotation plus the chrome pill status.
pub(super) struct HomeViewOptions {
    pub rotation: HeroRotation,
    pub chrome: HomeChrome,
}

enum NextUpRowEntry<'a> {
    Card(&'a HomeCard),
    Surprise {
        picked: Option<&'a HomeCard>,
        rolling: bool,
    },
}

impl RowItem for NextUpRowEntry<'_> {
    fn poster(&self) -> PosterView<'_> {
        match self {
            Self::Card(card) => card.poster(),
            Self::Surprise {
                picked: Some(card),
                rolling: false,
            } => PosterView {
                id: &card.media.id,
                title: &card.media.title,
                subtitle: Some("Surprise pick \u{00b7} Click to play"),
                progress: None,
                image: card_artwork(card),
            },
            Self::Surprise { rolling: true, .. } => PosterView {
                id: "home:surprise_dice",
                title: "Rolling…",
                subtitle: Some("Picking something to watch"),
                progress: None,
                image: None,
            },
            Self::Surprise { picked: None, .. } => PosterView {
                id: "home:surprise_dice",
                title: "Surprise Me",
                subtitle: Some("Roll the dice for a pick"),
                progress: None,
                image: None,
            },
        }
    }

    fn accessible_name(&self) -> String {
        match self {
            Self::Card(card) => card.accessible_name(),
            Self::Surprise {
                picked: Some(card),
                rolling: false,
            } => format!("Surprise pick: {}", card.media.title),
            Self::Surprise { .. } => "Surprise Me".to_owned(),
        }
    }
}

/// Paints the animated tumbling die inside the trailing Next Up Surprise Me card.
/// Returns `true` if the user clicked the small re-roll badge on an already-revealed card.
fn paint_surprise_dice_card(
    ui: &mut egui::Ui,
    rect: egui::Rect,
    colors: Palette,
    dice: &SurpriseDiceState,
    now_seconds: f64,
    reduce_motion: bool,
) -> bool {
    let rolling = dice.rolling_until.is_some_and(|until| now_seconds < until);
    let revealed = dice.picked.is_some() && !rolling;
    let painter = ui.painter_at(rect);

    if revealed {
        // Subtle re-roll die pill in the top-right corner of the revealed media card.
        let badge_size = egui::vec2(76.0, 24.0);
        let badge_rect = egui::Rect::from_min_size(
            egui::pos2(rect.right() - badge_size.x - 8.0, rect.top() + 8.0),
            badge_size,
        );
        let badge_resp = ui.interact(
            badge_rect,
            ui.scope_id().with("home_surprise_reroll"),
            egui::Sense::click(),
        );
        let bg = if badge_resp.hovered() {
            colors.accent
        } else {
            egui::Color32::from_rgba_unmultiplied(15, 17, 24, 215)
        };
        painter.rect_filled(badge_rect, 12.0, bg);
        painter.rect_stroke(
            badge_rect,
            12.0,
            egui::Stroke::new(1.0, egui::Color32::from_white_alpha(45)),
            egui::StrokeKind::Inside,
        );
        painter.text(
            badge_rect.center(),
            egui::Align2::CENTER_CENTER,
            "Roll again",
            egui::FontId::proportional(11.0),
            egui::Color32::WHITE,
        );
        return badge_resp.clicked();
    }

    // Idle or rolling card face: rich dark accent gradient + animated tumbling die.
    let radius = crate::theme::corner_radius(crate::theme::RADIUS_CARD);
    painter.rect_filled(rect, radius, colors.surface());
    painter.rect_filled(rect, radius, colors.accent.gamma_multiply(0.16));
    painter.rect_stroke(
        rect,
        radius,
        egui::Stroke::new(
            1.5,
            if rolling {
                colors.accent
            } else {
                colors.accent.gamma_multiply(0.45)
            },
        ),
        egui::StrokeKind::Inside,
    );

    let progress = if rolling {
        let remaining = dice
            .rolling_until
            .map_or(0.0, |until| (until - now_seconds).max(0.0));
        (1.0 - (remaining / 0.75)).clamp(0.0, 1.0) as f32
    } else {
        0.0
    };
    let angle = if rolling && !reduce_motion {
        progress * std::f32::consts::TAU * 2.5
    } else {
        -0.12
    };
    let bounce = if rolling && !reduce_motion {
        (progress * std::f32::consts::PI * 3.0).sin().abs() * 10.0
    } else {
        0.0
    };
    let center = rect.center() - egui::vec2(0.0, bounce);
    let die_half = (rect.height() * 0.24).clamp(20.0, 34.0);
    let cos_a = angle.cos();
    let sin_a = angle.sin();
    let rot = |dx: f32, dy: f32| -> egui::Pos2 {
        egui::pos2(
            center.x + dx * cos_a - dy * sin_a,
            center.y + dx * sin_a + dy * cos_a,
        )
    };
    // Soft glow behind the die
    painter.circle_filled(
        center,
        die_half * 1.45,
        colors
            .accent
            .gamma_multiply(if rolling { 0.30 } else { 0.16 }),
    );
    let corners = vec![
        rot(-die_half, -die_half),
        rot(die_half, -die_half),
        rot(die_half, die_half),
        rot(-die_half, die_half),
    ];
    painter.add(egui::Shape::convex_polygon(
        corners,
        egui::Color32::from_rgb(245, 247, 252),
        egui::Stroke::new(1.5, colors.accent.gamma_multiply(0.8)),
    ));

    let face: u8 = if rolling {
        (((now_seconds * 14.0) as u64 + dice.roll_seed) % 6) as u8 + 1
    } else {
        5
    };
    let p = die_half * 0.48;
    let pip_r = (die_half * 0.14).max(2.6);
    let pips: &[(f32, f32)] = match face {
        1 => &[(0.0, 0.0)],
        2 => &[(-p, -p), (p, p)],
        3 => &[(-p, -p), (0.0, 0.0), (p, p)],
        4 => &[(-p, -p), (p, -p), (-p, p), (p, p)],
        5 => &[(-p, -p), (p, -p), (0.0, 0.0), (-p, p), (p, p)],
        _ => &[(-p, -p), (p, -p), (-p, 0.0), (p, 0.0), (-p, p), (p, p)],
    };
    let pip_color = egui::Color32::from_rgb(24, 27, 38);
    for &(px, py) in pips {
        painter.circle_filled(rot(px, py), pip_r, pip_color);
    }
    false
}

pub(super) fn show(
    ui: &mut egui::Ui,
    state: &mut HomeState,
    colors: Palette,
    focus_entries: &mut Vec<CardFocus>,
    visible_artwork: &mut Vec<(String, String)>,
    resolve_hero_artwork: impl Fn(
        &str,
        &str,
    ) -> (
        Option<SizedTexture>,
        Option<egui::Color32>,
        Option<SizedTexture>,
    ),
    HomeViewOptions {
        rotation:
            HeroRotation {
                now_seconds,
                auto_rotate,
                interval_seconds,
                reduce_motion,
                height_percent,
            },
        chrome,
    }: HomeViewOptions,
) -> Option<HomeAction> {
    let mut chrome_action = None;
    // Keep Home clean when Kids Mode has never been set up: only show the quick
    // Kids Mode toggle pill once configured or active (setup lives in Settings).
    if chrome.kids_mode_configured || chrome.kids_mode_active {
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 10.0;
            let (status, tone) = if chrome.kids_mode_active {
                ("On", HomePillTone::Success)
            } else {
                ("Off", HomePillTone::Neutral)
            };
            let response = home_pill(ui, "Kids Mode", Some(status), tone, colors);
            if response.clicked() {
                chrome_action = Some(HomeAction::ToggleKidsMode);
            }
            focus_entries.push(CardFocus {
                row: 0,
                id: FocusId::new("home:kids"),
                center_x: response.rect.center().x,
                focused: response.has_focus(),
                response,
                home_poster: None,
                selection: HomeAction::ToggleKidsMode,
            });
        });
        ui.add_space(14.0);
    }
    let mut action = chrome_action;
    let hero_was_visible = state.hero_visible;
    state.hero_visible = false;
    state.hovered_backdrop_id = None;
    let window_focused = ui.input(|i| i.focused);
    let hero_rotation_active = window_focused && hero_was_visible;
    let pointer_hover = ui.input(|i| i.pointer.hover_pos());
    let hero_rotation_paused = ui.input(|i| i.pointer.any_click() || i.pointer.any_down());
    let suppression = state.suppression.clone();
    let can_hide = state.can_hide;
    let sections = state.sections;
    // Collect borrowed references to the ordered, filtered hero candidates without
    // cloning every HomeCard on every frame.
    let hero_candidates: Vec<&HomeCard> = {
        let mut candidates = Vec::new();
        let combined_slot = sections.combined_row_slot();
        for section in sections.order {
            if combined_slot == Some(section) {
                candidates.extend(combined_home_cards(
                    &state.rows[row_index(HomeRowKind::ContinueWatching)].cards,
                    &state.rows[row_index(HomeRowKind::NextUp)].cards,
                    sections.continue_watching,
                    sections.next_up,
                    &suppression,
                ));
                continue;
            }
            match section {
                HomeSection::ContinueWatching
                    if !sections.combine_continue_next_up && sections.continue_watching =>
                {
                    candidates.extend(visible_row_cards(
                        HomeRowKind::ContinueWatching,
                        &state.rows[row_index(HomeRowKind::ContinueWatching)].cards,
                        &suppression,
                    ));
                }
                HomeSection::NextUp if !sections.combine_continue_next_up && sections.next_up => {
                    candidates.extend(visible_row_cards(
                        HomeRowKind::NextUp,
                        &state.rows[row_index(HomeRowKind::NextUp)].cards,
                        &suppression,
                    ));
                }
                HomeSection::Latest if sections.latest => {
                    candidates.extend(
                        state.rows[row_index(HomeRowKind::LatestMovies)]
                            .cards
                            .iter(),
                    );
                    candidates.extend(state.rows[row_index(HomeRowKind::LatestShows)].cards.iter());
                }
                _ => {}
            }
        }
        candidates
    };
    let interval = interval_seconds.max(3.0);
    state.hero.advance_if_due(
        now_seconds,
        hero_candidates.len(),
        interval,
        reduce_motion || !auto_rotate,
        hero_rotation_paused || !hero_rotation_active,
    );
    if hero_rotation_active && let Some(delay) = state.hero.rotation_delay(now_seconds, interval) {
        ui.ctx()
            .request_repaint_after(std::time::Duration::from_secs_f64(delay));
    }
    let slide_count = hero_candidates.len();
    let slide_index = state.hero.rotation_index().unwrap_or(0);
    // Keep artwork fetched for all hero slides so rotating off slide 0 never shows a blank hero.
    for candidate in hero_candidates.iter().take(12) {
        if let Some(tag) = candidate.media.primary_image_tag.as_deref() {
            visible_artwork.push((candidate.media.artwork_id.clone(), tag.to_owned()));
        }
    }
    let hero_card = hero_candidates
        .get(slide_index)
        .copied()
        .or_else(|| hero_candidates.first().copied())
        .or_else(|| state.hero_card())
        .cloned();
    let library_tiles: Vec<_> = state
        .my_media_tiles()
        .into_iter()
        .filter(|tile| tile.target == HomeViewTarget::AllItems)
        .collect();
    let library_empty_message = state.my_media_empty_message();
    // Collect a pool of candidate HomeCards for the inline Surprise Me dice card before splitting borrows.
    let surprise_pool: Vec<HomeCard> = state
        .rows
        .iter()
        .flat_map(|row| row.cards.iter())
        .filter(|card| !suppression.contains(card))
        .cloned()
        .collect();
    let HomeState {
        rows,
        hero,
        libraries,
        surprise_dice,
        libraries_status,
        hero_visible: hero_visible_out,
        hovered_backdrop_id,
        ..
    } = state;

    if let Some(card) = hero_card.as_ref() {
        let overview = card
            .media
            .overview
            .as_deref()
            .map(str::trim)
            .filter(|text| !text.is_empty());
        let (hero_title, hero_subtitle): (&str, Option<String>) =
            if card.media.kind == crate::catalog::MediaKind::Episode {
                if let Some(sub) = card
                    .subtitle
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                {
                    if let Some((series, code)) = sub.split_once(" · ") {
                        (series, Some(format!("{code} · {}", card.media.title)))
                    } else {
                        (sub, Some(card.media.title.clone()))
                    }
                } else {
                    (card.media.title.as_str(), None)
                }
            } else {
                (card.media.title.as_str(), None)
            };
        let (hero_backdrop, bar_color, hero_logo) =
            resolve_hero_artwork(&card.media.backdrop_id, &card.media.id);
        let item = HeroItem {
            id: &card.media.id,
            playable: super::is_playable_item_type(card.media.remote_type.as_deref()),
            resumable: card.media.resume_ticks().is_some(),
            title: hero_title,
            subtitle: hero_subtitle.as_deref(),
            overview,
            // Episodes and some titles have no backdrop of their own; their primary artwork
            // (a 16:9 still for episodes) is the fallback.
            backdrop: hero_backdrop.or_else(|| card_artwork(card)),
            logo: hero_logo,
        };
        let height = hero_height(ui.ctx().content_rect().height(), height_percent);
        let hero_top = ui.cursor().top();
        let clip = ui.clip_rect();
        let hero_visible =
            (hero_top + height) > (clip.top() + 8.0) && hero_top < (clip.bottom() - 8.0);
        let options = HeroOptions {
            height,
            overview_lines: hero_overview_lines(height),
            palette: colors,
            slide_index: slide_index.min(slide_count.saturating_sub(1)),
            slide_count,
            rotation_progress: hero.rotation_progress(now_seconds, interval),
            bar_tint: Some(bar_color.unwrap_or_else(|| {
                egui::Color32::from_rgb(
                    card.media.artwork.shape[0],
                    card.media.artwork.shape[1],
                    card.media.artwork.shape[2],
                )
            })),
            ..HeroOptions::default()
        };
        let response = hero.show(ui, &item, &options);
        *hero_visible_out = hero_visible;
        ui.add_space(22.0);
        if let Some(target) = response.jump_to {
            hero.set_rotation_index(target, now_seconds);
        }
        if response.play {
            action = action.or_else(|| Some(HomeAction::Play(card.media.id.clone())));
        } else if response.start_over {
            action = action.or_else(|| Some(HomeAction::StartOver(card.media.id.clone())));
        } else if response.info {
            action = action.or_else(|| Some(HomeAction::Select(card.media.id.clone())));
        }
    }

    macro_rules! render_row {
        ($selected_kind:expr, $focus_row:expr) => {{
            for row in rows
                .iter_mut()
                .filter(|row| row.kind == $selected_kind && sections.shows_row(row.kind))
            {
                let kind = row.kind;
                let title = title_for(kind);
                let visible_cards = visible_row_cards(kind, &row.cards, &suppression);
                if home_row_is_hidden(kind, &row.cards, &suppression, &row.status) {
                    continue;
                }
                ui.add_space(26.0);

                if visible_cards.is_empty() && kind != HomeRowKind::NextUp {
                    ui.label(RichText::new(title).size(22.0).color(colors.text));
                    ui.add_space(8.0);
                    match &row.status {
                        RowStatus::Idle | RowStatus::Loading => {
                            ui.horizontal(|ui| {
                                ui.spinner();
                                ui.label(
                                    RichText::new(ui_text_args(
                                        ids::HOME_STATUS_LOADING_TITLE,
                                        &[("title", title)],
                                    ))
                                    .color(colors.muted),
                                );
                            });
                        }
                        RowStatus::Ready => {
                            ui.label(RichText::new(empty_message_for(kind)).color(colors.muted));
                        }
                        RowStatus::Failed(message) => {
                            failure_line(ui, title, message, colors);
                            if ui
                                .button(ui_text_args(
                                    ids::HOME_BUTTON_RETRY_TITLE,
                                    &[("title", title)],
                                ))
                                .clicked()
                            {
                                action = action.or(Some(HomeAction::Retry(kind)));
                            }
                        }
                    }
                    continue;
                }

                let is_latest =
                    matches!(kind, HomeRowKind::LatestMovies | HomeRowKind::LatestShows);
                let options = RowOptions {
                    card_width: if is_latest { 190.0 } else { 216.0 },
                    image_aspect: if is_latest { 1.5 } else { 2.0 / 3.0 },
                    palette: colors,
                    ..RowOptions::default()
                };
                if kind == HomeRowKind::NextUp {
                    let is_rolling = surprise_dice
                        .rolling_until
                        .is_some_and(|until| now_seconds < until);
                    if let Some(until) = surprise_dice.rolling_until
                        && now_seconds >= until
                    {
                        surprise_dice.rolling_until = None;
                    }
                    if is_rolling {
                        ui.ctx().request_repaint();
                    }
                    let mut entries: Vec<NextUpRowEntry<'_>> = visible_cards
                        .iter()
                        .copied()
                        .map(NextUpRowEntry::Card)
                        .collect();
                    let dice_index = entries.len();
                    entries.push(NextUpRowEntry::Surprise {
                        picked: surprise_dice.picked.as_ref(),
                        rolling: is_rolling,
                    });
                    let response = row.poster.show(ui, title, &entries, &options);
                    let dice_poster_rect = response
                        .visible_posters
                        .iter()
                        .find(|(idx, _)| *idx == dice_index)
                        .map(|(_, rect)| *rect);
                    let mut reroll_clicked = false;
                    if let Some(poster_rect) = dice_poster_rect {
                        reroll_clicked = paint_surprise_dice_card(
                            ui,
                            poster_rect,
                            colors,
                            surprise_dice,
                            now_seconds,
                            reduce_motion,
                        );
                    }
                    if hovered_backdrop_id.is_none() {
                        if let Some(pos) = pointer_hover
                            && let Some((index, _)) = response
                                .visible_posters
                                .iter()
                                .find(|(_, rect)| rect.contains(pos))
                        {
                            if let Some(card) = visible_cards.get(*index) {
                                *hovered_backdrop_id = Some(card.media.backdrop_id.clone());
                            } else if *index == dice_index
                                && let Some(picked) = surprise_dice.picked.as_ref()
                            {
                                *hovered_backdrop_id = Some(picked.media.backdrop_id.clone());
                            }
                        } else if response.focus_response.has_focus()
                            && let Some(index) = response.focused
                            && let Some(card) = visible_cards.get(index)
                        {
                            *hovered_backdrop_id = Some(card.media.backdrop_id.clone());
                        }
                    }
                    let overlay_handled = handle_row_card_actions(
                        ui,
                        &response,
                        visible_cards.as_slice(),
                        Some(kind),
                        can_hide,
                    );
                    let focus_row = $focus_row;
                    for (index, card) in visible_cards.iter().enumerate() {
                        let focus_response = response.focus_response.clone();
                        focus_entries.push(CardFocus {
                            row: focus_row,
                            id: FocusId::new(format!("home:row:{kind:?}:{}", card.media.id)),
                            center_x: response.card_centers[index],
                            focused: focus_response.has_focus() && response.focused == Some(index),
                            response: focus_response,
                            home_poster: Some((HomePosterGroup::Row(kind), index)),
                            selection: HomeAction::Select(card.media.id.clone()),
                        });
                    }
                    if let Some(&dice_center_x) = response.card_centers.get(dice_index) {
                        let focus_response = response.focus_response.clone();
                        let dice_selection = surprise_dice
                            .picked
                            .as_ref()
                            .filter(|_| !is_rolling)
                            .map_or(HomeAction::OpenSurpriseMe, |picked| {
                                HomeAction::Play(picked.media.id.clone())
                            });
                        focus_entries.push(CardFocus {
                            row: focus_row,
                            id: FocusId::new("home:surprise_dice"),
                            center_x: dice_center_x,
                            focused: focus_response.has_focus()
                                && response.focused == Some(dice_index),
                            response: focus_response,
                            home_poster: Some((HomePosterGroup::Row(kind), dice_index)),
                            selection: dice_selection,
                        });
                    }
                    for index in response.visible.clone() {
                        if let Some(card) = visible_cards.get(index)
                            && let Some(tag) = card.media.primary_image_tag.as_deref()
                        {
                            visible_artwork.push((card.media.artwork_id.clone(), tag.to_owned()));
                        } else if index == dice_index
                            && let Some(picked) = surprise_dice.picked.as_ref()
                            && let Some(tag) = picked.media.primary_image_tag.as_deref()
                        {
                            visible_artwork.push((picked.media.artwork_id.clone(), tag.to_owned()));
                        }
                    }
                    let trigger_roll = reroll_clicked
                        || (response.activated == Some(dice_index)
                            && (surprise_dice.picked.is_none() || is_rolling));
                    if trigger_roll {
                        if !surprise_pool.is_empty() {
                            surprise_dice.roll_seed = surprise_dice
                                .roll_seed
                                .wrapping_mul(6_364_136_223_846_793_005)
                                .wrapping_add(
                                    (now_seconds.to_bits() ^ (surprise_pool.len() as u64)) | 1,
                                );
                            let current_id =
                                surprise_dice.picked.as_ref().map(|c| c.media.id.as_str());
                            let mut pick_idx =
                                (surprise_dice.roll_seed as usize) % surprise_pool.len();
                            if surprise_pool.len() > 1
                                && Some(surprise_pool[pick_idx].media.id.as_str()) == current_id
                            {
                                pick_idx = (pick_idx + 1) % surprise_pool.len();
                            }
                            surprise_dice.picked = Some(surprise_pool[pick_idx].clone());
                            surprise_dice.rolling_until = if reduce_motion {
                                None
                            } else {
                                Some(now_seconds + 0.75)
                            };
                            ui.ctx().request_repaint();
                        } else if action.is_none() {
                            action = Some(HomeAction::OpenSurpriseMe);
                        }
                    } else if !overlay_handled && let Some(index) = response.activated {
                        if index == dice_index {
                            if let Some(picked) = surprise_dice.picked.as_ref() {
                                action = action
                                    .or_else(|| Some(HomeAction::Play(picked.media.id.clone())));
                            }
                        } else if let Some(card) = visible_cards.get(index) {
                            action =
                                action.or_else(|| Some(HomeAction::Select(card.media.id.clone())));
                        }
                    }
                } else {
                    let response = row.poster.show(ui, title, &visible_cards, &options);
                    if hovered_backdrop_id.is_none() {
                        if let Some(pos) = pointer_hover
                            && let Some((index, _)) = response
                                .visible_posters
                                .iter()
                                .find(|(_, rect)| rect.contains(pos))
                            && let Some(card) = visible_cards.get(*index)
                        {
                            *hovered_backdrop_id = Some(card.media.backdrop_id.clone());
                        } else if response.focus_response.has_focus()
                            && let Some(index) = response.focused
                            && let Some(card) = visible_cards.get(index)
                        {
                            *hovered_backdrop_id = Some(card.media.backdrop_id.clone());
                        }
                    }
                    let overlay_handled = handle_row_card_actions(
                        ui,
                        &response,
                        visible_cards.as_slice(),
                        Some(kind),
                        can_hide,
                    );
                    let focus_row = $focus_row;
                    for (index, card) in visible_cards.iter().enumerate() {
                        let focus_response = response.focus_response.clone();
                        focus_entries.push(CardFocus {
                            row: focus_row,
                            id: FocusId::new(format!("home:row:{kind:?}:{}", card.media.id)),
                            center_x: response.card_centers[index],
                            focused: focus_response.has_focus() && response.focused == Some(index),
                            response: focus_response,
                            home_poster: Some((HomePosterGroup::Row(kind), index)),
                            selection: HomeAction::Select(card.media.id.clone()),
                        });
                    }
                    for index in response.visible.clone() {
                        if let Some(card) = visible_cards.get(index)
                            && let Some(tag) = card.media.primary_image_tag.as_deref()
                        {
                            visible_artwork.push((card.media.artwork_id.clone(), tag.to_owned()));
                        }
                    }
                    if !overlay_handled
                        && let Some(index) = response.activated
                        && let Some(card) = visible_cards.get(index)
                    {
                        action = action.or_else(|| Some(HomeAction::Select(card.media.id.clone())));
                    }
                }

                match &row.status {
                    RowStatus::Loading => {
                        ui.horizontal(|ui| {
                            ui.spinner();
                            ui.label(
                                RichText::new(ui_text(ids::HOME_STATUS_REFRESHING))
                                    .size(11.0)
                                    .color(colors.muted),
                            );
                        });
                    }
                    RowStatus::Failed(message) => {
                        failure_line(ui, title, message, colors);
                        if ui
                            .button(ui_text_args(
                                ids::HOME_BUTTON_RETRY_TITLE,
                                &[("title", title)],
                            ))
                            .clicked()
                        {
                            action = action.or(Some(HomeAction::Retry(kind)));
                        }
                    }
                    RowStatus::Idle | RowStatus::Ready => {}
                }
            }
        }};
    }
    macro_rules! render_my_media {
        ($focus_row:expr) => {{
            if sections.my_media && (!library_tiles.is_empty() || libraries.is_empty()) {
                ui.add_space(crate::theme::SPACE_XL);
                ui.label(
                    RichText::new(ui_text(ids::HOME_HEADING_MY_MEDIA))
                        .size(22.0)
                        .color(colors.text),
                );
                ui.add_space(8.0);
                if !libraries.is_empty() {
                    egui::ScrollArea::horizontal()
                        .id_salt("home_my_media")
                        .auto_shrink([false, true])
                        .show(ui, |ui| {
                            ui.horizontal(|ui| {
                                for tile in &library_tiles {
                                    let response = ui.add_sized(
                                        egui::vec2(176.0, 96.0),
                                        egui::Button::new(
                                            RichText::new(&tile.name)
                                                .size(18.0)
                                                .strong()
                                                .color(colors.text),
                                        )
                                        .fill(colors.surface())
                                        .stroke(colors.rim())
                                        .corner_radius(
                                            crate::theme::corner_radius(crate::theme::RADIUS_PANEL),
                                        ),
                                    );
                                    focus_entries.push(CardFocus {
                                        row: $focus_row,
                                        id: FocusId::new(format!("home:library:{}", tile.id)),
                                        center_x: response.rect.center().x,
                                        focused: response.has_focus(),
                                        response: response.clone(),
                                        home_poster: None,
                                        selection: HomeAction::OpenLibrary(tile.clone()),
                                    });
                                    if response.clicked() && action.is_none() {
                                        action = Some(HomeAction::OpenLibrary(tile.clone()));
                                    }
                                    ui.add_space(8.0);
                                }
                            });
                        });
                }
                match libraries_status {
                    RowStatus::Idle | RowStatus::Loading if libraries.is_empty() => {
                        ui.horizontal(|ui| {
                            ui.spinner();
                            ui.label(
                                RichText::new(ui_text(ids::HOME_STATUS_LOADING_LIBRARIES))
                                    .color(colors.muted),
                            );
                        });
                    }
                    RowStatus::Idle | RowStatus::Loading => {
                        ui.horizontal(|ui| {
                            ui.spinner();
                            ui.label(
                                RichText::new(ui_text(ids::HOME_STATUS_REFRESHING_LIBRARIES))
                                    .color(colors.muted),
                            );
                        });
                    }
                    RowStatus::Ready if libraries.is_empty() => {
                        ui.label(
                            RichText::new(
                                library_empty_message
                                    .unwrap_or(ui_text(ids::HOME_EMPTY_NO_LIBRARIES)),
                            )
                            .color(colors.muted),
                        );
                    }
                    RowStatus::Ready => {}
                    RowStatus::Failed(message) => {
                        failure_line(ui, ui_text(ids::HOME_HEADING_MY_MEDIA), message, colors);
                        if ui
                            .button(ui_text(ids::HOME_BUTTON_RETRY_MY_MEDIA))
                            .clicked()
                        {
                            action = action
                                .or(Some(HomeAction::RetryCatalog(HomeCatalogKind::Libraries)));
                        }
                    }
                }
            }
        }};
    }

    macro_rules! render_continue_next_up {
        ($focus_row:expr) => {{
            if sections.shows_continue_next_up() {
                let title = combined_home_title(sections);
                let active_kinds: Vec<HomeRowKind> = [
                    (HomeRowKind::ContinueWatching, sections.continue_watching),
                    (HomeRowKind::NextUp, sections.next_up),
                ]
                .into_iter()
                .filter_map(|(kind, enabled)| enabled.then_some(kind))
                .collect();
                let active_statuses: Vec<(HomeRowKind, RowStatus)> = active_kinds
                    .iter()
                    .map(|kind| (*kind, rows[row_index(*kind)].status.clone()))
                    .collect();
                let [continue_row, next_up_row, ..] = rows;
                let combined_cards: Vec<&HomeCard> = combined_home_cards(
                    &continue_row.cards,
                    &next_up_row.cards,
                    sections.continue_watching,
                    sections.next_up,
                    &suppression,
                );

                if !combined_cards.is_empty() {
                    ui.add_space(26.0);
                    let response = continue_row.poster.show(
                        ui,
                        &title,
                        &combined_cards,
                        &RowOptions {
                            card_width: 216.0,
                            image_aspect: 2.0 / 3.0,
                            palette: colors,
                            ..RowOptions::default()
                        },
                    );
                    if hovered_backdrop_id.is_none() {
                        if let Some(pos) = pointer_hover
                            && let Some((index, _)) = response
                                .visible_posters
                                .iter()
                                .find(|(_, rect)| rect.contains(pos))
                            && let Some(card) = combined_cards.get(*index)
                        {
                            *hovered_backdrop_id = Some(card.media.backdrop_id.clone());
                        } else if response.focus_response.has_focus()
                            && let Some(index) = response.focused
                            && let Some(card) = combined_cards.get(index)
                        {
                            *hovered_backdrop_id = Some(card.media.backdrop_id.clone());
                        }
                    }
                    let overlay_handled = handle_row_card_actions(
                        ui,
                        &response,
                        combined_cards.as_slice(),
                        None,
                        can_hide,
                    );
                    for (index, card) in combined_cards.iter().enumerate() {
                        let focus_response = response.focus_response.clone();
                        focus_entries.push(CardFocus {
                            row: $focus_row,
                            id: FocusId::new(format!(
                                "home:row:continue_next_up:{}",
                                card.media.id
                            )),
                            center_x: response.card_centers[index],
                            focused: focus_response.has_focus() && response.focused == Some(index),
                            response: focus_response,
                            home_poster: Some((
                                HomePosterGroup::Row(HomeRowKind::ContinueWatching),
                                index,
                            )),
                            selection: HomeAction::Select(card.media.id.clone()),
                        });
                    }
                    for index in response.visible.clone() {
                        if let Some(card) = combined_cards.get(index)
                            && let Some(tag) = card.media.primary_image_tag.as_deref()
                        {
                            visible_artwork.push((card.media.artwork_id.clone(), tag.to_owned()));
                        }
                    }
                    if !overlay_handled
                        && let Some(index) = response.activated
                        && let Some(card) = combined_cards.get(index)
                    {
                        action = action.or_else(|| Some(HomeAction::Select(card.media.id.clone())));
                    }

                    for (kind, status) in &active_statuses {
                        render_combined_source_status(ui, *kind, status, colors, &mut action);
                    }
                } else {
                    let mut laid_out = false;
                    for (kind, status) in &active_statuses {
                        match status {
                            RowStatus::Idle | RowStatus::Loading => {
                                if !laid_out {
                                    ui.add_space(26.0);
                                }
                                ui.label(RichText::new(&title).size(22.0).color(colors.text));
                                ui.horizontal(|ui| {
                                    ui.spinner();
                                    ui.label(
                                        RichText::new(ui_text_args(
                                            ids::HOME_STATUS_LOADING_TITLE,
                                            &[("title", title.as_str())],
                                        ))
                                        .color(colors.muted),
                                    );
                                });
                                break;
                            }
                            RowStatus::Failed(message) => {
                                if !laid_out {
                                    ui.add_space(26.0);
                                    laid_out = true;
                                }
                                let source_title = title_for(*kind);
                                failure_line(ui, source_title, message, colors);
                                if ui
                                    .button(ui_text_args(
                                        ids::HOME_BUTTON_RETRY_TITLE,
                                        &[("title", source_title)],
                                    ))
                                    .clicked()
                                {
                                    action = action.or(Some(HomeAction::Retry(*kind)));
                                }
                            }
                            RowStatus::Ready => {}
                        }
                    }
                }
            }
        }};
    }
    let combined_row_slot = sections.combined_row_slot();
    for (section_index, section) in sections.order.iter().enumerate() {
        let section_index = section_index + 1;
        match section {
            HomeSection::ContinueWatching if sections.combine_continue_next_up => {
                if combined_row_slot == Some(HomeSection::ContinueWatching) {
                    render_continue_next_up!(section_index);
                }
            }
            HomeSection::NextUp if sections.combine_continue_next_up => {
                if combined_row_slot == Some(HomeSection::NextUp) {
                    render_continue_next_up!(section_index);
                }
            }
            HomeSection::ContinueWatching => {
                render_row!(HomeRowKind::ContinueWatching, section_index)
            }
            HomeSection::NextUp => render_row!(HomeRowKind::NextUp, section_index),
            HomeSection::Latest => {
                render_row!(HomeRowKind::LatestMovies, section_index);
                render_row!(HomeRowKind::LatestShows, section_index);
            }
            HomeSection::MyMedia => render_my_media!(section_index),
            HomeSection::Collections => {}
        }
    }

    action
}

fn handle_row_card_actions(
    ui: &mut egui::Ui,
    response: &super::row::RowResponse,
    cards: &[&HomeCard],
    kind: Option<HomeRowKind>,
    can_hide: bool,
) -> bool {
    // The removal entry is offered only where a card can be hidden: on Continue Watching and
    // Next Up, including the combined row (`kind` is `None` there).
    let remove_entry = [super::item_menu::ItemMenuAction::RemoveFromHome];
    let extra: &[super::item_menu::ItemMenuAction] = if can_hide
        && kind
            .is_none_or(|kind| matches!(kind, HomeRowKind::ContinueWatching | HomeRowKind::NextUp))
    {
        &remove_entry
    } else {
        &[]
    };
    if let Some(card) = response
        .menu_card
        .and_then(|index| cards.get(index).copied())
    {
        super::item_menu::attach_with_entries(&response.focus_response, &card.media, extra);
    }
    let mut handled = false;
    for &(index, poster_rect) in &response.visible_posters {
        let Some(card) = cards.get(index).copied() else {
            continue;
        };
        handled |= super::item_menu::card_rect_actions(
            ui,
            response
                .focus_response
                .id
                .with(("card", card.media.id.as_str())),
            poster_rect,
            ui.rect_contains_pointer(poster_rect),
            false,
            &card.media,
            extra,
        );
    }
    handled
}

fn failure_line(ui: &mut egui::Ui, title: &str, message: &str, colors: Palette) {
    egui::Frame::new()
        .fill(colors.surface())
        .stroke(Stroke::new(1.0, colors.danger))
        .corner_radius(crate::theme::corner_radius(crate::theme::RADIUS_OVERLAY))
        .inner_margin(egui::Margin::same(10))
        .show(ui, |ui| {
            ui.label(
                RichText::new(ui_text_args(
                    ids::HOME_ERROR_LOAD_TITLE,
                    &[("title", title), ("message", message)],
                ))
                .size(12.0)
                .color(colors.danger),
            );
        });
    ui.add_space(6.0);
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui::Shape;

    #[test]
    fn hero_height_keeps_the_shipped_layout_by_default() {
        // The shipped formula is unchanged at 100%: 60% of the viewport, clamped to 340..640.
        for viewport in [0.0_f32, 400.0, 800.0, 1080.0, 2000.0] {
            let shipped = (viewport * 0.6).clamp(HERO_HEIGHT, HERO_HEIGHT_MAX);
            assert_eq!(
                hero_height(viewport, LayoutHeightPercent::DEFAULT),
                shipped,
                "{viewport}"
            );
        }
    }

    #[test]
    fn hero_height_shrinks_to_the_floor_and_never_grows() {
        // An 800-point viewport gives the shipped 480; 45% of it is 216, lifted to the floor.
        assert_eq!(
            hero_height(800.0, LayoutHeightPercent::MIN),
            HERO_MIN_USABLE_HEIGHT
        );
        // A tall viewport still has room above the floor: 640 * 45% = 288.
        assert_eq!(hero_height(2000.0, LayoutHeightPercent::MIN), 288.0);
        // Never above the shipped height and never above 100%.
        assert_eq!(
            hero_height(800.0, LayoutHeightPercent::MAX),
            hero_height(800.0, LayoutHeightPercent::DEFAULT)
        );
    }

    #[test]
    fn a_shrunk_hero_drops_overview_lines_only_below_the_shipped_height() {
        assert_eq!(hero_overview_lines(HERO_HEIGHT), 3);
        assert_eq!(hero_overview_lines(HERO_HEIGHT_MAX), 3);
        assert_eq!(hero_overview_lines(HERO_HEIGHT - 1.0), 2);
        assert_eq!(hero_overview_lines(300.0), 2);
        assert_eq!(hero_overview_lines(299.0), 1);
        assert_eq!(hero_overview_lines(HERO_MIN_USABLE_HEIGHT), 1);
    }

    fn episode_card(id: &str, progress: Option<f32>) -> HomeCard {
        let mut dto = BaseItemDto {
            id: id.to_owned(),
            name: format!("Episode {id}"),
            item_type: Some("Episode".to_owned()),
            series_id: None,
            series_name: Some("Show".to_owned()),
            parent_index_number: Some(1),
            index_number: Some(2),
            run_time_ticks: Some(1_000_000),
            ..BaseItemDto::default()
        };
        if let Some(p) = progress {
            dto.user_data = Some(jellyfin_api::UserItemDataDto {
                played_percentage: Some(f64::from(p) * 100.0),
                playback_position_ticks: Some((f64::from(p) * 1_000_000.0) as i64),
                ..jellyfin_api::UserItemDataDto::default()
            });
        }
        card_from_item(dto)
    }

    #[test]
    fn next_up_excludes_in_progress_episodes() {
        let cards = vec![
            episode_card("in-progress", Some(0.45)),
            episode_card("unstarted", None),
            episode_card("zero-progress", Some(0.0)),
        ];
        let suppression = HomeSuppression::default();
        let visible = visible_row_cards(HomeRowKind::NextUp, &cards, &suppression);
        let ids: Vec<&str> = visible.iter().map(|c| c.media.id.as_str()).collect();
        assert_eq!(ids, vec!["unstarted", "zero-progress"]);

        let combined = combined_home_cards(&[], &cards, false, true, &suppression);
        let combined_ids: Vec<&str> = combined.iter().map(|c| c.media.id.as_str()).collect();
        assert_eq!(combined_ids, vec!["unstarted", "zero-progress"]);
    }

    #[test]
    fn item_and_series_suppressions_filter_their_cards() {
        let movie_dto = BaseItemDto {
            id: "aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa".to_owned(),
            name: "Film".to_owned(),
            item_type: Some("Movie".to_owned()),
            ..BaseItemDto::default()
        };
        let series_dto = BaseItemDto {
            id: "bbbbbbbb-bbbb-4bbb-8bbb-bbbbbbbbbbbb".to_owned(),
            name: "Pilot".to_owned(),
            item_type: Some("Episode".to_owned()),
            series_id: Some("11111111-1111-4111-8111-111111111111".to_owned()),
            ..BaseItemDto::default()
        };
        let cards = vec![card_from_item(movie_dto), card_from_item(series_dto)];

        let mut suppression = HomeSuppression::default();
        suppression
            .items
            .insert("aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa".to_owned());
        let visible = visible_row_cards(HomeRowKind::ContinueWatching, &cards, &suppression);
        assert_eq!(visible.len(), 1);
        assert_eq!(visible[0].media.id, "bbbbbbbb-bbbb-4bbb-8bbb-bbbbbbbbbbbb");

        suppression
            .series
            .insert("11111111-1111-4111-8111-111111111111".to_owned());
        assert!(visible_row_cards(HomeRowKind::ContinueWatching, &cards, &suppression).is_empty());
    }

    #[test]
    fn a_ready_row_collapses_only_when_every_card_is_filtered() {
        let cards = vec![episode_card("00000000-0000-4000-8000-000000000001", None)];
        let mut suppression = HomeSuppression::default();
        suppression
            .items
            .insert("00000000-0000-4000-8000-000000000001".to_owned());
        assert!(home_row_is_hidden(
            HomeRowKind::ContinueWatching,
            &cards,
            &suppression,
            &RowStatus::Ready,
        ));
        assert!(!home_row_is_hidden(
            HomeRowKind::ContinueWatching,
            &cards,
            &suppression,
            &RowStatus::Failed("offline".to_owned()),
        ));
        assert!(!home_row_is_hidden(
            HomeRowKind::LatestMovies,
            &cards,
            &suppression,
            &RowStatus::Ready,
        ));
        assert!(!home_row_is_hidden(
            HomeRowKind::ContinueWatching,
            &cards,
            &HomeSuppression::default(),
            &RowStatus::Ready,
        ));
    }

    #[test]
    fn latest_is_split_into_movies_and_shows_and_collections_hidden_on_home() {
        assert_eq!(title_for(HomeRowKind::LatestMovies), "Movies");
        assert_eq!(title_for(HomeRowKind::LatestShows), "Shows");
        let sections = HomeSections::default();
        assert!(sections.shows_row(HomeRowKind::LatestMovies));
        assert!(sections.shows_row(HomeRowKind::LatestShows));
        assert!(!sections.shows_catalog(HomeCatalogKind::Collections));
    }

    #[test]
    fn home_pills_render_headlessly_in_every_theme() {
        use kattri_settings::ThemePreset;

        for preset in [
            ThemePreset::JellyfinDark,
            ThemePreset::WarmDark,
            ThemePreset::Light,
        ] {
            let colors = crate::theme::palette_for(preset);
            let context = egui::Context::default();
            let mut state = HomeState::default();
            let mut output = context.run_ui(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(960.0, 540.0),
                    )),
                    ..Default::default()
                },
                |ui| {
                    let mut focus = Vec::new();
                    let _ = show(
                        ui,
                        &mut state,
                        colors,
                        &mut focus,
                        &mut Vec::new(),
                        |_, _| (None, None, None),
                        HomeViewOptions {
                            rotation: HeroRotation {
                                now_seconds: 0.0,
                                auto_rotate: false,
                                interval_seconds: 8.0,
                                reduce_motion: true,
                                height_percent: LayoutHeightPercent::DEFAULT,
                            },
                            chrome: HomeChrome {
                                kids_mode_active: true,
                                kids_mode_configured: true,
                            },
                        },
                    );
                    assert!(matches!(focus[0].selection, HomeAction::ToggleKidsMode));
                },
            );
            output.textures_delta.clear();
            assert!(text_shape(&output, "Surprise Me").is_some(), "{preset:?}");
            assert!(text_shape(&output, "Kids Mode").is_some(), "{preset:?}");
            assert!(text_shape(&output, "On").is_some(), "{preset:?}");
        }
    }

    fn text_shape<'a>(
        output: &'a egui::FullOutput,
        expected: &str,
    ) -> Option<&'a egui::epaint::TextShape> {
        fn find<'a>(shape: &'a Shape, expected: &str) -> Option<&'a egui::epaint::TextShape> {
            match shape {
                Shape::Text(text) if text.galley.job.text == expected => Some(text),
                Shape::Vec(shapes) => shapes.iter().find_map(|shape| find(shape, expected)),
                _ => None,
            }
        }
        output
            .shapes
            .iter()
            .find_map(|clipped| find(&clipped.shape, expected))
    }
}
