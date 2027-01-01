//! Typed settings schema and defaults.
//!
//! Each field documents its legacy Neo key (`section.key` in
//! `legacy/qt-neo/resources/settings/settings_description.json`) so the M2 parity
//! work can cross-check. Defaults match the legacy defaults unless noted.
//!
//! Serialized names are snake_case TOML keys. Enum variants that carry a legacy
//! string value use explicit `serde(rename)` so the on-disk spelling is stable.

use std::collections::BTreeSet;
use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use crate::error::SettingsError;

/// Schema version written by this build. Bump together with a migration step in
/// [`crate::migrate::MIGRATIONS`].
pub const CURRENT_SCHEMA_VERSION: u32 = 3;

/// Root settings document.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub schema_version: u32,
    /// Future schema version that caused this read-only default snapshot, if any.
    #[serde(skip)]
    pub read_only_schema_version: Option<u32>,
    /// Unknown top-level fields preserved for forward compatibility.
    #[serde(rename = "_unknown", skip_serializing_if = "toml::Table::is_empty")]
    pub unknown: toml::Table,
    pub general: GeneralSettings,
    pub playback: PlaybackSettings,
    pub audio: AudioSettings,
    pub video: VideoSettings,
    pub subtitles: SubtitleSettings,
    pub window: WindowSettings,
    pub input: InputSettings,
    pub plugins: PluginSettings,
    pub updates: UpdateSettings,
    pub diagnostics: DiagnosticsSettings,
    pub parental: ParentalSettings,
    pub admin: AdminSettings,
    /// Non-secret base URLs of the companion request services. Omitted while every URL
    /// is unset and no unknown keys were preserved, so a version 3 document keeps its shape.
    #[serde(default, skip_serializing_if = "ServiceUrlSettings::is_unset")]
    pub service_urls: ServiceUrlSettings,
    /// Per-profile watched/favorite sync switches. Omitted while both are unset and no
    /// unknown keys were preserved, so a version 3 document keeps its shape.
    #[serde(default, skip_serializing_if = "SyncSettings::is_unset")]
    pub sync: SyncSettings,
    /// Per-series language choices (M2-10), never track IDs or paths.
    pub series_languages: Vec<SeriesLanguageSetting>,
    /// Local Home suppressions, scoped to one server, profile, and series GUID.
    pub home_hidden_series: Vec<HomeSeriesSuppressionSetting>,
    /// Local Home suppressions for non-episode cards, scoped to one server, profile, and item.
    pub home_hidden_items: Vec<HomeItemSuppressionSetting>,
    /// Remembered episode versions per series, scoped to one server and profile.
    pub series_version_preferences: Vec<SeriesVersionPreferenceSetting>,
    /// Per-show intro/credits skip choices, scoped to one server, profile, and series.
    pub series_skip_overrides: Vec<SeriesSkipOverrideSetting>,
    /// Last device chosen for "Play on...", scoped to one server and profile. It stores the
    /// remote session identifier only, never an address, token, or display name.
    pub play_on_devices: Vec<PlayOnDeviceSetting>,
}

/// Track tags can carry a script and a region, e.g. zh-Hant-TW or es-419.
/// Do not accept arbitrary text, private extensions or filenames in the store.
pub fn is_track_language_tag(tag: &str) -> bool {
    if !(2..=12).contains(&tag.len()) {
        return false;
    }
    let mut parts = tag.split(['-', '_']);
    let letters = |s: &str| s.bytes().all(|b| b.is_ascii_alphabetic());
    if !parts
        .next()
        .is_some_and(|s| (2..=3).contains(&s.len()) && letters(s))
    {
        return false;
    }
    let mut region = parts.next();
    if region.is_some_and(|s| s.len() == 4 && letters(s)) {
        region = parts.next();
    }
    region.is_none_or(|s| {
        (s.len() == 2 && letters(s)) || (s.len() == 3 && s.bytes().all(|b| b.is_ascii_digit()))
    }) && parts.next().is_none()
}

/// Accessibility flags from the chosen track. Older profiles have no flags.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct TrackAccessibility {
    pub forced: bool,
    pub hearing_impaired: bool,
    pub visual_impaired: bool,
}

impl TrackAccessibility {
    fn is_empty(&self) -> bool {
        *self == Self::default()
    }
}

/// One validated persisted per-series language preference (M2-10).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct SeriesLanguageSetting {
    pub series_id: String,
    pub audio_language: Option<String>,
    pub audio_title: Option<String>,
    pub subtitle_language: Option<String>,
    pub subtitle_title: Option<String>,
    pub subtitle_disabled: bool,
    #[serde(skip_serializing_if = "TrackAccessibility::is_empty")]
    pub audio_roles: TrackAccessibility,
    #[serde(skip_serializing_if = "TrackAccessibility::is_empty")]
    pub subtitle_roles: TrackAccessibility,
}

/// A locally hidden Home series. This stores identifiers only; titles and server URLs are not
/// persisted here.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct HomeSeriesSuppressionSetting {
    pub server_id: String,
    pub profile: String,
    pub series_id: String,
}

/// A locally hidden Home item that is not hidden through its series. Identifiers only.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct HomeItemSuppressionSetting {
    pub server_id: String,
    pub profile: String,
    pub item_id: String,
}

/// A remembered episode version for one series, scoped to one server and profile. The version
/// is the server's source name; this stores identifiers and that name, never URLs or paths.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct SeriesVersionPreferenceSetting {
    pub server_id: String,
    pub profile: String,
    pub series_id: String,
    pub version_name: String,
}

/// The stored skip choice meaning "no per-show decision": the global switches apply.
pub const SKIP_CHOICE_ASK: &str = "ask";
/// The stored skip choice meaning "always skip this kind for the show".
pub const SKIP_CHOICE_SKIP: &str = "skip";
/// The stored skip choice meaning "never offer or auto-skip this kind for the show".
pub const SKIP_CHOICE_NEVER: &str = "never";
/// Longest accepted stored skip choice, in ASCII characters.
pub const MAX_SKIP_CHOICE_CHARS: usize = 16;

/// One per-show skip choice for intro and credits, scoped to one server and profile. Unknown
/// choice words are preserved and read as [`SKIP_CHOICE_ASK`], so a newer build can add one.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct SeriesSkipOverrideSetting {
    pub server_id: String,
    pub profile: String,
    pub series_id: String,
    pub intro: String,
    pub credits: String,
    pub intro_prompted: bool,
    pub credits_prompted: bool,
}

impl Default for SeriesSkipOverrideSetting {
    fn default() -> Self {
        Self {
            server_id: String::new(),
            profile: String::new(),
            series_id: String::new(),
            intro: SKIP_CHOICE_ASK.to_owned(),
            credits: SKIP_CHOICE_ASK.to_owned(),
            intro_prompted: false,
            credits_prompted: false,
        }
    }
}

/// The last device a remote command targeted, scoped to one server and profile. Only the remote
/// session identifier is stored; device names, addresses, and credentials never are.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct PlayOnDeviceSetting {
    pub server_id: String,
    pub profile: String,
    pub device_id: String,
}

/// Maximum series-language records kept by the settings schema, matching client-core.
pub const MAX_SERIES_LANGUAGE_ENTRIES: usize = 500;
/// Maximum server/profile/series suppression records retained in one settings document.
pub const MAX_HOME_SERIES_SUPPRESSIONS: usize = 500;
/// Maximum server/profile/item suppression records retained in one settings document.
pub const MAX_HOME_ITEM_SUPPRESSIONS: usize = 500;
/// Maximum server/profile/series remembered-version records retained in one settings document.
pub const MAX_SERIES_VERSION_PREFERENCES: usize = 500;
/// Maximum server/profile/series skip-override records retained in one settings document.
pub const MAX_SERIES_SKIP_OVERRIDES: usize = 500;
/// Maximum server/profile records for the last "Play on" device in one settings document.
pub const MAX_PLAY_ON_DEVICES: usize = 100;
/// Longest accepted remote device/session identifier for "Play on".
pub const MAX_PLAY_ON_DEVICE_ID_CHARS: usize = 128;
/// Maximum per-item subtitle style overrides retained in one settings document.
pub const MAX_TITLE_STYLE_ENTRIES: usize = 500;
/// Longest accepted `item_id` in a per-item subtitle style override, in characters.
pub const MAX_TITLE_STYLE_ITEM_ID_CHARS: usize = 64;
/// Largest allowed idle time before the in-app screensaver starts, in seconds. Zero disables it.
pub const SCREENSAVER_IDLE_SECONDS_MAX: u32 = 3600;
/// Largest auto-rotation interval the settings schema accepts.
pub const HOME_HERO_ROTATION_SECONDS_MAX: u32 = 60;
/// Smallest auto-rotation interval the settings schema accepts.
pub const HOME_HERO_ROTATION_SECONDS_MIN: u32 = 3;
/// Smallest Home hero or details backdrop height, as a percentage of the responsive layout.
pub const LAYOUT_HEIGHT_PCT_MIN: u8 = 45;
/// Largest Home hero or details backdrop height percentage.
pub const LAYOUT_HEIGHT_PCT_MAX: u8 = 100;
/// Default height percentage: exactly the shipped layout.
pub const LAYOUT_HEIGHT_PCT_DEFAULT: u8 = 100;

/// Default remembered PiP size, in physical pixels.
///
/// Mirrors `kattri_client_core::pip`; this crate does not depend on client-core, so the
/// numbers are kept in step by hand. Changing one means changing the other.
pub const PIP_DEFAULT_WIDTH: u32 = 480;
pub const PIP_DEFAULT_HEIGHT: u32 = 270;
/// Smallest remembered PiP size, in physical pixels.
pub const PIP_WIDTH_MIN: u32 = 160;
pub const PIP_HEIGHT_MIN: u32 = 90;
/// Largest remembered PiP size, in physical pixels.
pub const PIP_WIDTH_MAX: u32 = 3840;
pub const PIP_HEIGHT_MAX: u32 = 2160;

/// Smallest allowed playback cache, in MiB (M2-06).
///
/// Mirrors `kattri_client_core::cache`. This crate does not depend on client-core, so the
/// numbers are kept in step by hand. Changing one means changing the other.
pub const CACHE_MB_MIN: u32 = 16;
/// Largest allowed playback cache, in MiB (M2-06).
pub const CACHE_MB_MAX: u32 = 4096;
/// Largest allowed demuxer back-buffer, in MiB (M2-06).
pub const BACKBUFFER_MB_MAX: u32 = 1024;
/// Largest allowed read-ahead, in seconds (M2-06).
pub const READAHEAD_SECS_MAX: u32 = 600;
/// Largest allowed outro skip delay, in milliseconds (M2-08).
///
/// Mirrors `kattri_client_core::segments::MAX_OUTRO_DELAY_MS`; keep the two in step by hand.
pub const OUTRO_DELAY_MS_MAX: u32 = 60_000;
/// Allowed values for `audio.max_volume_percent` (M2-16). Mirrors
/// `kattri_client_core::volume::MAX_VOLUME_PERCENT_CHOICES`; keep the two in step by hand.
pub const MAX_VOLUME_PERCENT_CHOICES: [u32; 4] = [100, 150, 200, 300];

/// Stable identifiers for the configurable Home sections.
pub const HOME_SECTION_CONTINUE_WATCHING: &str = "continue_watching";
pub const HOME_SECTION_NEXT_UP: &str = "next_up";
pub const HOME_SECTION_LATEST: &str = "latest";
pub const HOME_SECTION_MY_MEDIA: &str = "my_media";
pub const HOME_SECTION_COLLECTIONS: &str = "collections";
/// Default display order for Home sections.
pub const DEFAULT_HOME_SECTION_ORDER: [&str; 5] = [
    HOME_SECTION_CONTINUE_WATCHING,
    HOME_SECTION_NEXT_UP,
    HOME_SECTION_LATEST,
    HOME_SECTION_MY_MEDIA,
    HOME_SECTION_COLLECTIONS,
];

impl PlaybackSettings {
    /// Clamp the buffer fields into their M2-06 ranges. Returns the dotted names of the fields
    /// that changed, so the caller can log one warning per field.
    pub fn clamp_buffers(&mut self) -> Vec<&'static str> {
        let mut changed = Vec::new();
        clamp_into(
            &mut self.cache_mb,
            CACHE_MB_MIN,
            CACHE_MB_MAX,
            "playback.cache_mb",
            &mut changed,
        );
        clamp_into(
            &mut self.demuxer_backbuffer_mb,
            0,
            BACKBUFFER_MB_MAX,
            "playback.demuxer_backbuffer_mb",
            &mut changed,
        );
        clamp_into(
            &mut self.demuxer_readahead_secs,
            0,
            READAHEAD_SECS_MAX,
            "playback.demuxer_readahead_secs",
            &mut changed,
        );
        changed
    }
}

fn clamp_into(
    value: &mut u32,
    min: u32,
    max: u32,
    field: &'static str,
    changed: &mut Vec<&'static str>,
) {
    let clamped = (*value).clamp(min, max);
    if clamped != *value {
        *value = clamped;
        changed.push(field);
    }
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            schema_version: CURRENT_SCHEMA_VERSION,
            read_only_schema_version: None,
            unknown: toml::Table::new(),
            general: GeneralSettings::default(),
            playback: PlaybackSettings::default(),
            audio: AudioSettings::default(),
            video: VideoSettings::default(),
            subtitles: SubtitleSettings::default(),
            window: WindowSettings::default(),
            input: InputSettings::default(),
            plugins: PluginSettings::default(),
            updates: UpdateSettings::default(),
            diagnostics: DiagnosticsSettings::default(),
            parental: ParentalSettings::default(),
            admin: AdminSettings::default(),
            service_urls: ServiceUrlSettings::default(),
            sync: SyncSettings::default(),
            series_languages: Vec::new(),
            home_hidden_series: Vec::new(),
            home_hidden_items: Vec::new(),
            series_version_preferences: Vec::new(),
            series_skip_overrides: Vec::new(),
            play_on_devices: Vec::new(),
        }
    }
}

/// General presentation and accessibility preferences shown in the Settings screen.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct GeneralSettings {
    pub reduce_motion: bool,
    /// Display brand in the window title and top bar (`jetfin` by default; `jellyfin` optional).
    pub brand_display: BrandDisplay,
    /// UI color scheme. Missing keys in older settings documents use Jellyfin Dark.
    pub theme_preset: ThemePreset,
    /// Apply the optional RGB overrides below to this profile's theme.
    pub custom_theme_enabled: bool,
    /// Opaque sRGB channels, serialized as exactly three integers from 0 through 255.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub custom_accent: Option<[u8; 3]>,
    /// Optional page background override for this profile.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub custom_background: Option<[u8; 3]>,
    /// Optional panel/surface override for this profile.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub custom_surface: Option<[u8; 3]>,
    /// Optional contrast boost over the selected theme, from 0 to 1. Omitted from the
    /// document when unset, so a version 3 file is unchanged and an older build keeps the key
    /// in `[general._unknown]` when it saves.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub contrast: Option<ContrastLevel>,
    /// Preferred layout for library catalogs.
    pub library_layout: LibraryLayout,
    /// Preferred poster size for library artwork.
    pub library_artwork_size: LibraryArtworkSize,
    pub backdrop: BackdropPreference,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub custom_backdrop_path: Option<PathBuf>,
    /// Extra root certificates (PEM) for a private CA.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub custom_ca_path: Option<PathBuf>,
    /// Client certificate and key (PEM) for mutual TLS. Both are required together.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub client_cert_path: Option<PathBuf>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub client_key_path: Option<PathBuf>,
    /// How large the interface is drawn (M6-17). This preset is the only interface size an
    /// older build understands, so the continuous value below never replaces it.
    pub interface_size: InterfaceSize,
    /// Optional continuous override of [`Self::interface_size`], from 0.8 to 1.6. Omitted from
    /// the document when unset, so a file written here stays readable by an older build.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub interface_scale: Option<InterfaceScale>,
    /// Interface language and, through it, the text direction. The default (`en-US`) is
    /// omitted from the document; an older build keeps the key in `[general._unknown]`.
    #[serde(default, skip_serializing_if = "InterfaceLocale::is_default")]
    pub interface_locale: InterfaceLocale,
    /// Home screen sections. Each is shown, and loaded, only when on.
    pub home_continue_watching: bool,
    pub home_next_up: bool,
    /// Combine Continue Watching and Next Up into one row. Off by default for compatibility.
    pub home_combine_continue_next_up: bool,
    pub home_latest: bool,
    pub home_my_media: bool,
    pub home_collections: bool,
    /// Stable section IDs in display order. Unknown IDs are retained for forward compatibility.
    pub home_section_order: Vec<String>,
    /// Seconds without input before the in-app screensaver starts. Zero turns it off.
    /// Clamped to 0..=[`SCREENSAVER_IDLE_SECONDS_MAX`] on load.
    pub screensaver_idle_seconds: u32,
    /// Whether the Home hero automatically rotates through its featured items.
    pub home_hero_auto_rotate: bool,
    /// Seconds between Home hero rotations. Clamped to
    /// 3..=[`HOME_HERO_ROTATION_SECONDS_MAX`] on load.
    pub home_hero_rotation_seconds: u32,
    /// Optional Home hero height, as a percentage of the responsive shipped height. Omitted
    /// from the document when the viewer kept the default, so a version 3 file is unchanged
    /// and an older build keeps the key in `[general._unknown]` when it saves.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub home_hero_height_pct: Option<LayoutHeightPercent>,
    /// Independent Home card scale. Omit the default to preserve older documents.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub home_card_scale: Option<InterfaceScale>,
    /// Optional details backdrop height, as a percentage of the responsive shipped height.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub details_backdrop_height_pct: Option<LayoutHeightPercent>,
    /// Hide plot summaries on unwatched episodes until watched or revealed. Omitted while off so
    /// version 3 documents stay unchanged.
    #[serde(default, skip_serializing_if = "is_false")]
    pub hide_unwatched_episode_spoilers: bool,
    /// Opt-in personal discovery insights (explainable recommendations + watch summary) scoped
    /// strictly to the active user and parental rating ceiling. Omitted while off.
    #[serde(default, skip_serializing_if = "is_false")]
    pub personal_discovery_insights: bool,
    #[serde(rename = "_unknown", skip_serializing_if = "toml::Table::is_empty")]
    pub unknown: toml::Table,
}

fn is_false(value: &bool) -> bool {
    !*value
}

impl Default for GeneralSettings {
    fn default() -> Self {
        Self {
            reduce_motion: false,
            brand_display: BrandDisplay::default(),
            theme_preset: ThemePreset::default(),
            custom_theme_enabled: false,
            custom_accent: None,
            custom_background: None,
            custom_surface: None,
            contrast: None,
            library_layout: LibraryLayout::default(),
            library_artwork_size: LibraryArtworkSize::default(),
            backdrop: BackdropPreference::Server,
            custom_backdrop_path: None,
            custom_ca_path: None,
            client_cert_path: None,
            client_key_path: None,
            interface_size: InterfaceSize::Standard,
            interface_scale: None,
            interface_locale: InterfaceLocale::default(),
            home_continue_watching: true,
            home_next_up: true,
            home_combine_continue_next_up: false,
            home_latest: true,
            home_my_media: true,
            home_collections: true,
            home_section_order: DEFAULT_HOME_SECTION_ORDER
                .iter()
                .map(|section| (*section).to_owned())
                .collect(),
            screensaver_idle_seconds: 0,
            home_hero_auto_rotate: true,
            home_hero_rotation_seconds: 8,
            home_hero_height_pct: None,
            home_card_scale: None,
            details_backdrop_height_pct: None,
            hide_unwatched_episode_spoilers: false,
            personal_discovery_insights: false,
            unknown: toml::Table::new(),
        }
    }
}

impl GeneralSettings {
    /// The interface scale in effect: the continuous override when one is saved, otherwise the
    /// shipped preset. A document from an older build has only the preset.
    pub fn effective_interface_scale(&self) -> InterfaceScale {
        self.interface_scale
            .unwrap_or_else(|| InterfaceScale::from(self.interface_size))
    }

    /// Store a continuous scale. The legacy preset is kept in step for older builds: an exact
    /// preset is written there alone, so the document stays shaped like version 3.
    pub fn set_interface_scale(&mut self, scale: InterfaceScale) {
        let preset = scale.nearest_preset();
        self.interface_size = preset;
        self.interface_scale = if preset.zoom_factor() == scale.get() {
            None
        } else {
            Some(scale)
        };
    }

    /// Choose one of the shipped presets and drop any continuous override.
    pub fn set_interface_size(&mut self, size: InterfaceSize) {
        self.interface_size = size;
        self.interface_scale = None;
    }

    /// The interface language in effect.
    pub fn interface_locale(&self) -> &InterfaceLocale {
        &self.interface_locale
    }

    /// Store the interface language. The default is written as an absent key.
    pub fn set_interface_locale(&mut self, locale: InterfaceLocale) {
        self.interface_locale = locale;
    }

    /// The combined Continue Watching + Next Up row switch.
    ///
    /// This is the same stored value as the `home_combine_continue_next_up` key, exposed
    /// under the feature's name. There is exactly one key, so the two names can never
    /// disagree.
    pub const fn combine_continue_and_next_up(&self) -> bool {
        self.home_combine_continue_next_up
    }

    /// Store the combined-row switch; see [`Self::combine_continue_and_next_up`].
    pub fn set_combine_continue_and_next_up(&mut self, on: bool) {
        self.home_combine_continue_next_up = on;
    }

    /// Home hero height percentage in effect. A version 3 document has no key and keeps the
    /// shipped height.
    pub fn home_hero_height_percent(&self) -> LayoutHeightPercent {
        self.home_hero_height_pct
            .unwrap_or(LayoutHeightPercent::DEFAULT)
    }

    /// Store the Home hero height. The default is written as an absent key, so a default
    /// document stays shaped like version 3.
    pub fn set_home_hero_height_percent(&mut self, percent: LayoutHeightPercent) {
        self.home_hero_height_pct = (!percent.is_default()).then_some(percent);
    }

    /// Details backdrop height percentage in effect, with the same version 3 fallback.
    pub fn details_backdrop_height_percent(&self) -> LayoutHeightPercent {
        self.details_backdrop_height_pct
            .unwrap_or(LayoutHeightPercent::DEFAULT)
    }

    /// Store the details backdrop height; the default clears the key.
    pub fn set_details_backdrop_height_percent(&mut self, percent: LayoutHeightPercent) {
        self.details_backdrop_height_pct = (!percent.is_default()).then_some(percent);
    }

    /// Contrast boost in effect. A version 3 document has no key and keeps the shipped
    /// palette.
    pub fn contrast_level(&self) -> ContrastLevel {
        self.contrast.unwrap_or(ContrastLevel::DEFAULT)
    }

    /// Store the contrast boost. The default is written as an absent key, so a default
    /// document stays shaped like version 3.
    pub fn set_contrast_level(&mut self, level: ContrastLevel) {
        self.contrast = (!level.is_default()).then_some(level);
    }

    /// Clamp the numeric fields into their ranges. Returns the dotted names of the fields that
    /// changed, so the caller can log one warning per field.
    pub fn clamp_ranges(&mut self) -> Vec<&'static str> {
        let mut changed = Vec::new();
        clamp_into(
            &mut self.screensaver_idle_seconds,
            0,
            SCREENSAVER_IDLE_SECONDS_MAX,
            "general.screensaver_idle_seconds",
            &mut changed,
        );
        clamp_into(
            &mut self.home_hero_rotation_seconds,
            HOME_HERO_ROTATION_SECONDS_MIN,
            HOME_HERO_ROTATION_SECONDS_MAX,
            "general.home_hero_rotation_seconds",
            &mut changed,
        );
        changed
    }
}

/// Display brand shown in the window title and shell header.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum BrandDisplay {
    #[default]
    Jetfin,
    Jellyfin,
}

/// Persisted color scheme for the client interface.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ThemePreset {
    /// The existing dark interface, preserving its established palette.
    #[default]
    JellyfinDark,
    /// A dark brown and amber color scheme.
    WarmDark,
    /// Light interface, individually selectable in Settings and preserved as saved.
    Light,
    /// Legacy follow-the-OS value from older settings files. Kept loadable so existing
    /// files still parse; it resolves to [`Self::JellyfinDark`] at runtime and is not
    /// offered as a separate Settings choice.
    System,
}

/// Preferred catalog arrangement.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum LibraryLayout {
    #[default]
    Grid,
    List,
}

/// Preferred artwork size in library catalogs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum LibraryArtworkSize {
    Small,
    #[default]
    Medium,
    Large,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum BackdropPreference {
    #[default]
    Server,
    Custom,
    Off,
}

/// Overall size of the interface. `TenFoot` is the couch-distance layout: everything is drawn
/// 1.6 times larger so rows, focus rings and text read from a TV across the room.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum InterfaceSize {
    #[default]
    Standard,
    Large,
    TenFoot,
}

impl InterfaceSize {
    /// Every size, in display order.
    pub const ALL: [Self; 3] = [Self::Standard, Self::Large, Self::TenFoot];

    /// The factor the whole interface is scaled by.
    pub const fn zoom_factor(self) -> f32 {
        match self {
            Self::Standard => 1.0,
            Self::Large => 1.25,
            Self::TenFoot => 1.6,
        }
    }
}

/// Lowest interface scale. Everything is drawn at 80% of the DPI-scaled size.
pub const INTERFACE_SCALE_MIN: f32 = 0.8;
/// Highest interface scale. The couch-distance ("10-foot") size is at this end.
pub const INTERFACE_SCALE_MAX: f32 = 1.6;

/// Continuous interface scale, persisted as a number and applied on top of the display's DPI
/// scale (egui composes `pixels_per_point = native_dpi * zoom`). It is an additive option next
/// to [`InterfaceSize`], never a replacement: an older build still reads the preset, and a
/// document without this key loads at exactly the preset's factor.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct InterfaceScale(f32);

impl InterfaceScale {
    pub const MIN: Self = Self(INTERFACE_SCALE_MIN);
    pub const MAX: Self = Self(INTERFACE_SCALE_MAX);
    pub const DEFAULT: Self = Self(1.0);
    /// Slider bounds as whole percentages.
    pub const MIN_PERCENT: u32 = 80;
    pub const MAX_PERCENT: u32 = 160;
    /// The three former enum steps, kept as shortcuts in Settings.
    pub const PRESETS: [Self; 3] = [Self::STANDARD, Self::LARGE, Self::TEN_FOOT];
    pub const STANDARD: Self = Self(1.0);
    pub const LARGE: Self = Self(1.25);
    pub const TEN_FOOT: Self = Self(INTERFACE_SCALE_MAX);

    /// Clamp a raw factor into [`Self::MIN`]..=[`Self::MAX`]. NaN and infinities become
    /// [`Self::DEFAULT`], so a hand-edited or corrupt value can never poison layout math.
    pub fn new(value: f32) -> Self {
        if value.is_finite() {
            Self(value.clamp(INTERFACE_SCALE_MIN, INTERFACE_SCALE_MAX))
        } else {
            Self::DEFAULT
        }
    }

    /// Clamp a percentage (80-160) into the supported range.
    pub fn from_percent(percent: u32) -> Self {
        Self::new(percent as f32 / 100.0)
    }

    pub const fn get(self) -> f32 {
        self.0
    }

    /// Rounded percentage, for the Settings slider and its label.
    pub fn percent(self) -> u32 {
        (self.0 * 100.0).round() as u32
    }

    /// The shipped preset closest to this scale, for the legacy field an older build reads.
    /// A tie keeps the smaller preset.
    pub fn nearest_preset(self) -> InterfaceSize {
        let mut nearest = InterfaceSize::Standard;
        let mut best = f32::INFINITY;
        for size in InterfaceSize::ALL {
            let distance = (size.zoom_factor() - self.0).abs();
            if distance < best {
                nearest = size;
                best = distance;
            }
        }
        nearest
    }

    /// The effective pixels-per-point for a host whose native DPI scale is `native`.
    ///
    /// egui already multiplies the native scale by the zoom factor, so the interface scale
    /// must compose with DPI instead of replacing it: a 150% display at 160% interface is
    /// 2.4 px per point, and a 200% display at 80% is 1.6.
    pub fn effective_pixels_per_point(self, native: f32) -> f32 {
        let native = if native.is_finite() && native > 0.0 {
            native
        } else {
            1.0
        };
        native * self.0
    }

    /// The value rounded to four decimals. TOML stores f64, so widening an f32 directly
    /// would write binary noise (`1.6` becomes `1.600000023841858`); four decimals keep the
    /// file readable and a reload exact.
    pub(crate) fn stable_f64(self) -> f64 {
        (f64::from(self.0) * 10_000.0).round() / 10_000.0
    }
}

impl Default for InterfaceScale {
    fn default() -> Self {
        Self::DEFAULT
    }
}

impl From<InterfaceSize> for InterfaceScale {
    fn from(size: InterfaceSize) -> Self {
        Self(size.zoom_factor())
    }
}

impl Serialize for InterfaceScale {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_f64(self.stable_f64())
    }
}

impl<'de> Deserialize<'de> for InterfaceScale {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct ScaleVisitor;

        impl serde::de::Visitor<'_> for ScaleVisitor {
            type Value = InterfaceScale;

            fn expecting(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                formatter
                    .write_str("a scale between 0.8 and 1.6, or one of standard, large, ten-foot")
            }

            fn visit_f64<E: serde::de::Error>(self, value: f64) -> Result<Self::Value, E> {
                Ok(InterfaceScale::new(value as f32))
            }

            fn visit_i64<E: serde::de::Error>(self, value: i64) -> Result<Self::Value, E> {
                Ok(InterfaceScale::new(value as f32))
            }

            fn visit_u64<E: serde::de::Error>(self, value: u64) -> Result<Self::Value, E> {
                Ok(InterfaceScale::new(value as f32))
            }

            fn visit_str<E: serde::de::Error>(self, value: &str) -> Result<Self::Value, E> {
                match value {
                    "standard" => Ok(InterfaceScale::STANDARD),
                    "large" => Ok(InterfaceScale::LARGE),
                    "ten-foot" => Ok(InterfaceScale::TEN_FOOT),
                    other => Err(E::invalid_value(serde::de::Unexpected::Str(other), &self)),
                }
            }
        }

        deserializer.deserialize_any(ScaleVisitor)
    }
}

/// A user-chosen interface language tag: `language` or `language-REGION`.
///
/// The tag is normalized when it is built: the language is lowercased and the region
/// uppercased. It is only a tag; the catalogs and the text direction live in
/// `kattri-i18n`, which parses the same grammar. An unknown but valid tag is kept, so a
/// file written by a build with more languages still loads and falls back to English at
/// runtime instead of failing the whole settings load.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct InterfaceLocale(String);

impl InterfaceLocale {
    /// The shipped default: English (United States).
    pub const DEFAULT_TAG: &'static str = "en-US";
    /// The only other shipped catalog today.
    pub const GERMAN_TAG: &'static str = "de-DE";
    /// The RTL pseudo-locale, listed in Settings for layout testing.
    pub const PSEUDO_RTL_TAG: &'static str = "ar-XB";

    /// Parses and normalizes a tag. Accepts `-` or `_` as the separator and rejects a
    /// script or variant subtag, like `kattri_i18n::LocaleId`.
    pub fn parse(tag: &str) -> Result<Self, SettingsError> {
        match Self::normalize(tag) {
            Some(tag) => Ok(Self(tag)),
            None => Err(SettingsError::Invalid {
                field: "general.interface_locale",
                reason: "expected a language or language-REGION tag such as en-US".to_owned(),
            }),
        }
    }

    fn normalize(tag: &str) -> Option<String> {
        let mut parts = tag.split(['-', '_']);
        let language = parts.next()?;
        if !(2..=3).contains(&language.len()) || !language.chars().all(|c| c.is_ascii_alphabetic())
        {
            return None;
        }
        let mut normalized = language.to_ascii_lowercase();
        match parts.next() {
            None => {}
            Some(region)
                if region.len() == 2 && region.chars().all(|c| c.is_ascii_alphabetic()) =>
            {
                normalized.push('-');
                normalized.push_str(&region.to_ascii_uppercase());
            }
            Some(_) => return None,
        }
        parts.next().is_none().then_some(normalized)
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// True for the shipped default, which is omitted from the document.
    pub fn is_default(&self) -> bool {
        self.0 == Self::DEFAULT_TAG
    }
}

impl Default for InterfaceLocale {
    fn default() -> Self {
        Self(Self::DEFAULT_TAG.to_owned())
    }
}

impl std::fmt::Display for InterfaceLocale {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl Serialize for InterfaceLocale {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&self.0)
    }
}

impl<'de> Deserialize<'de> for InterfaceLocale {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let raw = String::deserialize(deserializer)?;
        Self::normalize(&raw).map(Self).ok_or_else(|| {
            serde::de::Error::custom("expected a language or language-REGION tag such as en-US")
        })
    }
}

/// A user-adjustable region height, as a percentage of the height this build computes by
/// default. 100 is the shipped layout and 45 is the smallest allowed value. It is an additive
/// option next to the existing layout defaults: a version 3 document without it looks exactly
/// as before, and an older build keeps the key in `[general._unknown]` when it saves.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LayoutHeightPercent(u8);

impl LayoutHeightPercent {
    pub const MIN: Self = Self(LAYOUT_HEIGHT_PCT_MIN);
    pub const MAX: Self = Self(LAYOUT_HEIGHT_PCT_MAX);
    pub const DEFAULT: Self = Self(LAYOUT_HEIGHT_PCT_DEFAULT);

    /// Clamp into [`Self::MIN`]..=[`Self::MAX`]. An invalid value is corrected, never refused.
    pub const fn new(percent: u8) -> Self {
        Self(if percent < LAYOUT_HEIGHT_PCT_MIN {
            LAYOUT_HEIGHT_PCT_MIN
        } else if percent > LAYOUT_HEIGHT_PCT_MAX {
            LAYOUT_HEIGHT_PCT_MAX
        } else {
            percent
        })
    }

    pub const fn get(self) -> u8 {
        self.0
    }

    pub const fn is_default(self) -> bool {
        self.0 == LAYOUT_HEIGHT_PCT_DEFAULT
    }

    /// Scale a responsive base height. At 100% the base is returned unchanged, so the shipped
    /// layout is preserved exactly. Lower percentages shrink it, but never below `min_usable`,
    /// and never above the base itself (a base smaller than the minimum stays as it is instead
    /// of growing).
    pub fn scale(self, base: f32, min_usable: f32) -> f32 {
        if !base.is_finite() {
            return 0.0;
        }
        let base = base.max(0.0);
        let floor = if min_usable.is_finite() {
            min_usable.max(0.0).min(base)
        } else {
            0.0
        };
        (base * f32::from(Self::new(self.0).0) / 100.0).max(floor)
    }
}

impl Default for LayoutHeightPercent {
    fn default() -> Self {
        Self::DEFAULT
    }
}

impl Serialize for LayoutHeightPercent {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_u8(self.0)
    }
}

impl<'de> Deserialize<'de> for LayoutHeightPercent {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct PercentVisitor;

        impl serde::de::Visitor<'_> for PercentVisitor {
            type Value = LayoutHeightPercent;

            fn expecting(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                formatter.write_str("a height percentage between 45 and 100")
            }

            fn visit_i64<E: serde::de::Error>(self, value: i64) -> Result<Self::Value, E> {
                Ok(LayoutHeightPercent::new(value.clamp(0, 255) as u8))
            }

            fn visit_u64<E: serde::de::Error>(self, value: u64) -> Result<Self::Value, E> {
                Ok(LayoutHeightPercent::new(value.min(255) as u8))
            }

            fn visit_f64<E: serde::de::Error>(self, value: f64) -> Result<Self::Value, E> {
                Ok(LayoutHeightPercent::new(value.clamp(0.0, 255.0) as u8))
            }
        }

        deserializer.deserialize_any(PercentVisitor)
    }
}

/// Lowest contrast boost: the shipped palette.
pub const CONTRAST_MIN: f32 = 0.0;
/// Highest contrast boost: the high-contrast preset.
pub const CONTRAST_MAX: f32 = 1.0;

/// Contrast boost over the selected theme, persisted as a number from 0 to 1.
///
/// It is an additive option next to the existing theme preset: a version 3 document without
/// the key looks exactly as before, and an older build keeps it in `[general._unknown]` when
/// it saves. Zero is the shipped palette and one is the high-contrast preset.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ContrastLevel(f32);

impl ContrastLevel {
    pub const MIN: Self = Self(CONTRAST_MIN);
    pub const MAX: Self = Self(CONTRAST_MAX);
    pub const DEFAULT: Self = Self(CONTRAST_MIN);
    /// Slider bounds as whole percentages.
    pub const MIN_PERCENT: u32 = 0;
    pub const MAX_PERCENT: u32 = 100;
    pub const DEFAULT_PERCENT: u32 = 0;

    /// Clamp into [`Self::MIN`]..=[`Self::MAX`]. NaN and infinities become
    /// [`Self::DEFAULT`], so a hand-edited or corrupt value can never poison the palette.
    pub fn new(value: f32) -> Self {
        if value.is_finite() {
            Self(value.clamp(CONTRAST_MIN, CONTRAST_MAX))
        } else {
            Self::DEFAULT
        }
    }

    /// Clamp a percentage (0-100) into the supported range.
    pub fn from_percent(percent: u32) -> Self {
        Self::new(percent as f32 / 100.0)
    }

    pub const fn get(self) -> f32 {
        self.0
    }

    /// Rounded percentage, for the Settings slider and its label.
    pub fn percent(self) -> u32 {
        (self.0 * 100.0).round() as u32
    }

    pub fn is_default(self) -> bool {
        self.0 == CONTRAST_MIN
    }

    /// The value rounded to four decimals. TOML stores f64, so widening an f32 directly
    /// would write binary noise (`0.6` becomes `0.6000000238418579`); four decimals keep the
    /// file readable and a reload exact.
    pub(crate) fn stable_f64(self) -> f64 {
        (f64::from(self.0) * 10_000.0).round() / 10_000.0
    }
}

impl Default for ContrastLevel {
    fn default() -> Self {
        Self::DEFAULT
    }
}

impl Serialize for ContrastLevel {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_f64(self.stable_f64())
    }
}

impl<'de> Deserialize<'de> for ContrastLevel {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct LevelVisitor;

        impl serde::de::Visitor<'_> for LevelVisitor {
            type Value = ContrastLevel;

            fn expecting(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                formatter.write_str("a contrast between 0 and 1")
            }

            fn visit_f64<E: serde::de::Error>(self, value: f64) -> Result<Self::Value, E> {
                Ok(ContrastLevel::new(value as f32))
            }

            fn visit_i64<E: serde::de::Error>(self, value: i64) -> Result<Self::Value, E> {
                Ok(ContrastLevel::new(value as f32))
            }

            fn visit_u64<E: serde::de::Error>(self, value: u64) -> Result<Self::Value, E> {
                Ok(ContrastLevel::new(value as f32))
            }
        }

        deserializer.deserialize_any(LevelVisitor)
    }
}

/// Named contrast shortcuts in Settings. Only the level is persisted; a preset is a button
/// that sets it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ContrastPreset {
    /// The shipped palette.
    #[default]
    Standard,
    /// Maximum boost: the high-contrast preset.
    High,
}

impl ContrastPreset {
    pub const ALL: [Self; 2] = [Self::Standard, Self::High];

    pub const fn level(self) -> ContrastLevel {
        match self {
            Self::Standard => ContrastLevel::DEFAULT,
            Self::High => ContrastLevel::MAX,
        }
    }
}

impl Settings {
    /// Check value ranges. Returns the first violation, naming the dotted field path.
    ///
    /// Enum-typed fields are already constrained by deserialization, so this covers
    /// numeric ranges and cross-field rules only.
    pub fn validate(&self) -> Result<(), SettingsError> {
        let invalid = |field: &'static str, reason: &str| SettingsError::Invalid {
            field,
            reason: reason.to_owned(),
        };

        self.service_urls.validate()?;

        let record = &self.parental.pin_record;
        if !record.is_empty()
            && (record.len() > MAX_PIN_RECORD_LEN
                || !record.bytes().all(|byte| byte.is_ascii_graphic()))
        {
            return Err(invalid(
                "parental.pin_record",
                "must be one Argon2id record without spaces",
            ));
        }

        if self.series_languages.len() > MAX_SERIES_LANGUAGE_ENTRIES {
            return Err(invalid(
                "series_languages",
                "must contain at most 500 entries",
            ));
        }
        let mut series_ids = BTreeSet::new();
        for record in &self.series_languages {
            if !valid_series_guid(&record.series_id) || !series_ids.insert(&record.series_id) {
                return Err(invalid(
                    "series_languages.series_id",
                    "must be a unique, non-zero Jellyfin GUID",
                ));
            }
            for (field, language) in [
                (
                    "series_languages.audio_language",
                    record.audio_language.as_deref(),
                ),
                (
                    "series_languages.subtitle_language",
                    record.subtitle_language.as_deref(),
                ),
            ] {
                if language.is_some_and(|value| !is_track_language_tag(value)) {
                    return Err(invalid(
                        field,
                        "expected an ISO 639 code with optional script and region",
                    ));
                }
            }
            for (field, title) in [
                (
                    "series_languages.audio_title",
                    record.audio_title.as_deref(),
                ),
                (
                    "series_languages.subtitle_title",
                    record.subtitle_title.as_deref(),
                ),
            ] {
                if title.is_some_and(|value| {
                    value.trim().is_empty()
                        || value.chars().count() > 128
                        || value.chars().any(char::is_control)
                }) {
                    return Err(invalid(
                        field,
                        "must be printable text of at most 128 characters",
                    ));
                }
            }
            if record.audio_language.is_none() && !record.audio_roles.is_empty() {
                return Err(invalid(
                    "series_languages.audio_roles",
                    "requires an audio language",
                ));
            }
            if record.subtitle_language.is_none() && !record.subtitle_roles.is_empty() {
                return Err(invalid(
                    "series_languages.subtitle_roles",
                    "requires a subtitle language",
                ));
            }
            if record.audio_language.is_none() && record.audio_title.is_some() {
                return Err(invalid(
                    "series_languages.audio_title",
                    "requires an audio language",
                ));
            }
            if record.subtitle_disabled
                && (record.subtitle_language.is_some() || record.subtitle_title.is_some())
            {
                return Err(invalid(
                    "series_languages.subtitle_disabled",
                    "cannot be combined with a remembered subtitle track",
                ));
            }
            if record.subtitle_language.is_none() && record.subtitle_title.is_some() {
                return Err(invalid(
                    "series_languages.subtitle_title",
                    "requires a subtitle language",
                ));
            }
        }

        validate_home_suppressions(
            "home_hidden_series",
            "home_hidden_series.server_id",
            "home_hidden_series.profile",
            "home_hidden_series.series_id",
            MAX_HOME_SERIES_SUPPRESSIONS,
            self.home_hidden_series.len(),
            self.home_hidden_series.iter().map(|record| {
                (
                    record.server_id.as_str(),
                    record.profile.as_str(),
                    record.series_id.as_str(),
                )
            }),
        )?;
        validate_home_suppressions(
            "home_hidden_items",
            "home_hidden_items.server_id",
            "home_hidden_items.profile",
            "home_hidden_items.item_id",
            MAX_HOME_ITEM_SUPPRESSIONS,
            self.home_hidden_items.len(),
            self.home_hidden_items.iter().map(|record| {
                (
                    record.server_id.as_str(),
                    record.profile.as_str(),
                    record.item_id.as_str(),
                )
            }),
        )?;
        validate_series_version_preferences(
            MAX_SERIES_VERSION_PREFERENCES,
            self.series_version_preferences.len(),
            self.series_version_preferences.iter().map(|record| {
                (
                    record.server_id.as_str(),
                    record.profile.as_str(),
                    record.series_id.as_str(),
                    record.version_name.as_str(),
                )
            }),
        )?;
        validate_series_skip_overrides(
            MAX_SERIES_SKIP_OVERRIDES,
            self.series_skip_overrides.len(),
            self.series_skip_overrides.iter().map(|record| {
                (
                    record.server_id.as_str(),
                    record.profile.as_str(),
                    record.series_id.as_str(),
                    record.intro.as_str(),
                    record.credits.as_str(),
                )
            }),
        )?;
        validate_play_on_devices(
            self.play_on_devices.len(),
            self.play_on_devices.iter().map(|record| {
                (
                    record.server_id.as_str(),
                    record.profile.as_str(),
                    record.device_id.as_str(),
                )
            }),
        )?;

        let speed = self.playback.default_speed;
        if !speed.is_finite() || !(0.25..=4.0).contains(&speed) {
            return Err(invalid(
                "playback.default_speed",
                "must be between 0.25 and 4.0",
            ));
        }
        if !(1..=120).contains(&self.playback.seek_step_seconds) {
            return Err(invalid(
                "playback.seek_step_seconds",
                "must be between 1 and 120",
            ));
        }
        if !(CACHE_MB_MIN..=CACHE_MB_MAX).contains(&self.playback.cache_mb) {
            return Err(invalid("playback.cache_mb", "must be between 16 and 4096"));
        }
        if self.playback.demuxer_backbuffer_mb > BACKBUFFER_MB_MAX {
            return Err(invalid(
                "playback.demuxer_backbuffer_mb",
                "must be at most 1024",
            ));
        }
        if self.playback.demuxer_readahead_secs > READAHEAD_SECS_MAX {
            return Err(invalid(
                "playback.demuxer_readahead_secs",
                "must be at most 600",
            ));
        }
        if self.playback.outro_delay_ms > OUTRO_DELAY_MS_MAX {
            return Err(invalid(
                "playback.outro_delay_ms",
                "must be between 0 and 60000",
            ));
        }
        if !MAX_VOLUME_PERCENT_CHOICES.contains(&self.audio.max_volume_percent) {
            return Err(invalid(
                "audio.max_volume_percent",
                "must be 100, 150, 200 or 300",
            ));
        }
        let gains = &self.audio.equalizer_gains_db;
        if !gains.is_empty()
            && (gains.len() != EQUALIZER_BANDS
                || gains
                    .iter()
                    .any(|gain| !gain.is_finite() || gain.abs() > EQUALIZER_GAIN_LIMIT_DB))
        {
            return Err(invalid(
                "audio.equalizer_gains_db",
                "must be empty or ten values from -12 to 12",
            ));
        }
        if !LOUDNESS_TARGET_LUFS_RANGE.contains(&self.audio.loudness_target_lufs) {
            return Err(invalid(
                "audio.loudness_target_lufs",
                "must be between -30 and -10",
            ));
        }
        if self.subtitles.secondary_position_percent > 100 {
            return Err(invalid(
                "subtitles.secondary_position_percent",
                "must be at most 100",
            ));
        }
        if self.general.screensaver_idle_seconds > SCREENSAVER_IDLE_SECONDS_MAX {
            return Err(invalid(
                "general.screensaver_idle_seconds",
                "must be at most 3600",
            ));
        }
        if self.general.home_hero_rotation_seconds < HOME_HERO_ROTATION_SECONDS_MIN
            || self.general.home_hero_rotation_seconds > HOME_HERO_ROTATION_SECONDS_MAX
        {
            return Err(invalid(
                "general.home_hero_rotation_seconds",
                "must be between 3 and 60",
            ));
        }
        if self.subtitles.title_styles.len() > MAX_TITLE_STYLE_ENTRIES {
            return Err(invalid(
                "subtitles.title_styles",
                "must contain at most 500 entries",
            ));
        }
        for style in &self.subtitles.title_styles {
            if !valid_title_style_item_id(&style.item_id) {
                return Err(invalid(
                    "subtitles.title_styles.item_id",
                    "must be 1 to 64 characters",
                ));
            }
        }
        if self.video.screenshot.template.trim().is_empty() {
            return Err(invalid("video.screenshot.template", "must not be empty"));
        }
        if let Some(geometry) = &self.window.geometry
            && (geometry.width == 0 || geometry.height == 0)
        {
            return Err(invalid(
                "window.geometry",
                "width and height must be non-zero",
            ));
        }
        if let Some(pip) = &self.window.pip_placement
            && (!(PIP_WIDTH_MIN..=PIP_WIDTH_MAX).contains(&pip.width)
                || !(PIP_HEIGHT_MIN..=PIP_HEIGHT_MAX).contains(&pip.height))
        {
            return Err(invalid(
                "window.pip_placement",
                "width must be 160 to 3840 and height 90 to 2160",
            ));
        }
        Ok(())
    }
}

fn valid_title_style_item_id(item_id: &str) -> bool {
    !item_id.is_empty() && item_id.chars().count() <= MAX_TITLE_STYLE_ITEM_ID_CHARS
}

fn valid_series_guid(raw: &str) -> bool {
    let compact: String = match raw.len() {
        32 => raw.to_owned(),
        36 => {
            let bytes = raw.as_bytes();
            if ![8, 13, 18, 23]
                .iter()
                .all(|&index| bytes.get(index) == Some(&b'-'))
            {
                return false;
            }
            raw.chars().filter(|character| *character != '-').collect()
        }
        _ => return false,
    };
    compact.len() == 32
        && compact.bytes().all(|byte| byte.is_ascii_hexdigit())
        && compact.bytes().any(|byte| byte != b'0')
}

fn canonical_guid_key(raw: &str) -> Option<String> {
    if !valid_series_guid(raw) {
        return None;
    }
    Some(
        raw.bytes()
            .filter(|byte| *byte != b'-')
            .map(|byte| byte.to_ascii_lowercase() as char)
            .collect(),
    )
}

/// Checks one Home suppression table: bounded size, canonical non-zero GUIDs, a valid profile
/// name, and unique server/profile/target scopes. `table` and the `*_field` names are the dotted
/// paths reported in [`SettingsError::Invalid`].
fn validate_home_suppressions<'a>(
    table: &'static str,
    server_field: &'static str,
    profile_field: &'static str,
    target_field: &'static str,
    max: usize,
    count: usize,
    records: impl Iterator<Item = (&'a str, &'a str, &'a str)>,
) -> Result<(), SettingsError> {
    if count > max {
        return Err(SettingsError::Invalid {
            field: table,
            reason: format!("must contain at most {max} entries"),
        });
    }
    let mut scopes = BTreeSet::new();
    for (server_id, profile, target_id) in records {
        let Some(server_id) = canonical_guid_key(server_id) else {
            return Err(SettingsError::Invalid {
                field: server_field,
                reason: "must be a non-zero Jellyfin GUID".to_owned(),
            });
        };
        let Some(target_id) = canonical_guid_key(target_id) else {
            return Err(SettingsError::Invalid {
                field: target_field,
                reason: "must be a non-zero Jellyfin GUID".to_owned(),
            });
        };
        if !valid_profile_key(profile) {
            return Err(SettingsError::Invalid {
                field: profile_field,
                reason: "must be a profile identifier of at most 32 lowercase ASCII letters, digits, or hyphens".to_owned(),
            });
        }
        if !scopes.insert((server_id, profile.to_owned(), target_id)) {
            return Err(SettingsError::Invalid {
                field: table,
                reason: "server, profile, and target scopes must be unique".to_owned(),
            });
        }
    }
    Ok(())
}

/// Whether `profile` is one of the stored profile identifiers: 1..=32 lowercase ASCII
/// letters, digits or hyphens.
fn valid_profile_key(profile: &str) -> bool {
    !profile.is_empty()
        && profile.len() <= 32
        && profile
            .bytes()
            .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-')
}

/// Checks the remembered-version table: bounded size, canonical non-zero GUIDs, a valid
/// profile name, a trimmed printable version name, and unique server/profile/series scopes.
fn validate_series_version_preferences<'a>(
    max: usize,
    count: usize,
    records: impl Iterator<Item = (&'a str, &'a str, &'a str, &'a str)>,
) -> Result<(), SettingsError> {
    if count > max {
        return Err(SettingsError::Invalid {
            field: "series_version_preferences",
            reason: format!("must contain at most {max} entries"),
        });
    }
    let mut scopes = BTreeSet::new();
    for (server_id, profile, series_id, version_name) in records {
        let Some(server_id) = canonical_guid_key(server_id) else {
            return Err(SettingsError::Invalid {
                field: "series_version_preferences.server_id",
                reason: "must be a non-zero Jellyfin GUID".to_owned(),
            });
        };
        let Some(series_id) = canonical_guid_key(series_id) else {
            return Err(SettingsError::Invalid {
                field: "series_version_preferences.series_id",
                reason: "must be a non-zero Jellyfin GUID".to_owned(),
            });
        };
        if !valid_profile_key(profile) {
            return Err(SettingsError::Invalid {
                field: "series_version_preferences.profile",
                reason: "must be a profile identifier of at most 32 lowercase ASCII letters, digits, or hyphens".to_owned(),
            });
        }
        if version_name.trim() != version_name
            || version_name.is_empty()
            || version_name.chars().count() > 128
            || version_name.chars().any(char::is_control)
        {
            return Err(SettingsError::Invalid {
                field: "series_version_preferences.version_name",
                reason: "must be trimmed printable text of 1 to 128 characters".to_owned(),
            });
        }
        if !scopes.insert((server_id, profile.to_owned(), series_id)) {
            return Err(SettingsError::Invalid {
                field: "series_version_preferences",
                reason: "server, profile, and series scopes must be unique".to_owned(),
            });
        }
    }
    Ok(())
}

/// Whether `choice` is a stored skip choice: 1 to 16 lowercase ASCII letters. Unknown words are
/// accepted for forward compatibility and read as [`SKIP_CHOICE_ASK`].
fn valid_skip_choice(choice: &str) -> bool {
    !choice.is_empty()
        && choice.len() <= MAX_SKIP_CHOICE_CHARS
        && choice.bytes().all(|byte| byte.is_ascii_lowercase())
}

/// Checks the skip-override table: bounded size, canonical non-zero GUIDs, a valid profile name,
/// valid choice words, and unique server/profile/series scopes.
fn validate_series_skip_overrides<'a>(
    max: usize,
    count: usize,
    records: impl Iterator<Item = (&'a str, &'a str, &'a str, &'a str, &'a str)>,
) -> Result<(), SettingsError> {
    if count > max {
        return Err(SettingsError::Invalid {
            field: "series_skip_overrides",
            reason: format!("must contain at most {max} entries"),
        });
    }
    let mut scopes = BTreeSet::new();
    for (server_id, profile, series_id, intro, credits) in records {
        let Some(server_id) = canonical_guid_key(server_id) else {
            return Err(SettingsError::Invalid {
                field: "series_skip_overrides.server_id",
                reason: "must be a non-zero Jellyfin GUID".to_owned(),
            });
        };
        let Some(series_id) = canonical_guid_key(series_id) else {
            return Err(SettingsError::Invalid {
                field: "series_skip_overrides.series_id",
                reason: "must be a non-zero Jellyfin GUID".to_owned(),
            });
        };
        if !valid_profile_key(profile) {
            return Err(SettingsError::Invalid {
                field: "series_skip_overrides.profile",
                reason: "must be a profile identifier of at most 32 lowercase ASCII letters, digits, or hyphens".to_owned(),
            });
        }
        for (field, choice) in [
            ("series_skip_overrides.intro", intro),
            ("series_skip_overrides.credits", credits),
        ] {
            if !valid_skip_choice(choice) {
                return Err(SettingsError::Invalid {
                    field,
                    reason: "must be 1 to 16 lowercase ASCII letters".to_owned(),
                });
            }
        }
        if !scopes.insert((server_id, profile.to_owned(), series_id)) {
            return Err(SettingsError::Invalid {
                field: "series_skip_overrides",
                reason: "server, profile, and series scopes must be unique".to_owned(),
            });
        }
    }
    Ok(())
}

/// Checks the last-device table: bounded size, canonical non-zero server GUIDs, a valid profile
/// name, a bounded printable device identifier, and one record per server/profile scope.
fn validate_play_on_devices<'a>(
    count: usize,
    records: impl Iterator<Item = (&'a str, &'a str, &'a str)>,
) -> Result<(), SettingsError> {
    if count > MAX_PLAY_ON_DEVICES {
        return Err(SettingsError::Invalid {
            field: "play_on_devices",
            reason: format!("must contain at most {MAX_PLAY_ON_DEVICES} entries"),
        });
    }
    let mut scopes = BTreeSet::new();
    for (server_id, profile, device_id) in records {
        let Some(server_id) = canonical_guid_key(server_id) else {
            return Err(SettingsError::Invalid {
                field: "play_on_devices.server_id",
                reason: "must be a non-zero Jellyfin GUID".to_owned(),
            });
        };
        if !valid_profile_key(profile) {
            return Err(SettingsError::Invalid {
                field: "play_on_devices.profile",
                reason: "must be a profile identifier of at most 32 lowercase ASCII letters, digits, or hyphens".to_owned(),
            });
        }
        if device_id.is_empty()
            || device_id.len() > MAX_PLAY_ON_DEVICE_ID_CHARS
            || !device_id.bytes().all(|byte| byte.is_ascii_graphic())
        {
            return Err(SettingsError::Invalid {
                field: "play_on_devices.device_id",
                reason: format!(
                    "must be 1 to {MAX_PLAY_ON_DEVICE_ID_CHARS} printable ASCII characters"
                ),
            });
        }
        if !scopes.insert((server_id, profile.to_owned())) {
            return Err(SettingsError::Invalid {
                field: "play_on_devices",
                reason: "server and profile scopes must be unique".to_owned(),
            });
        }
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Playback
// ---------------------------------------------------------------------------

/// Which desktop program the external-player handoff starts.
///
/// `Custom` uses [`PlaybackSettings::external_player_path`] and never falls
/// back to another player.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ExternalPlayerKind {
    #[default]
    Mpv,
    Vlc,
    MpcHc,
    MpcBe,
    PotPlayer,
    MpvNet,
    Iina,
    Celluloid,
    Haruna,
    SmPlayer,
    Custom,
}

/// Playback behaviour that is not specific to audio or video output.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct PlaybackSettings {
    /// Legacy `video.sync_mode`. Default `display-resample` (`audio` stutters on some panels).
    pub sync_mode: SyncMode,
    /// Drop late video frames to keep audio and video aligned, instead of stalling.
    /// Maps to mpv `framedrop`. Default on.
    pub frame_drop: bool,
    /// Legacy `video.default_playback_speed`. Validated to 0.25..=4.0.
    pub default_speed: f32,
    /// Jump interval for the on-screen transport controls, in seconds.
    pub seek_step_seconds: u32,
    /// Legacy `video.cache`, in MiB (enum 10 / 75 / 150 / 500). Maps to `demuxer-max-bytes`.
    /// Range 16..=4096 (M2-06). Out-of-range values are clamped on load.
    pub cache_mb: u32,
    /// Legacy `video.demuxer_backbuffer`, in MiB (enum 10 / 25 / 50 / 100). Maps to
    /// `demuxer-max-back-bytes`. Range 0..=1024 (M2-06).
    pub demuxer_backbuffer_mb: u32,
    /// Legacy `video.demuxer_readahead` in seconds (enum 1 / 5 / 10 / 20). Maps to
    /// `demuxer-readahead-secs`. Range 0..=600 (M2-06).
    pub demuxer_readahead_secs: u32,
    /// Legacy `video.skip_intro`. Shows a skip button for server intro segments (M2-08).
    /// Segments are requested only when this or `skip_outro` is on.
    pub skip_intro: bool,
    /// Legacy `video.skip_outro`. Shows a skip button for server outro segments (M2-08).
    pub skip_outro: bool,
    /// Offer manual skip actions for server-marked recaps, previews, and ads.
    pub show_extra_skip_buttons: bool,
    /// Seek past an intro without a press. Applies only when `skip_intro` is also on (M2-08).
    pub auto_skip_intro: bool,
    /// Seek past an outro without a press. Applies only when `skip_outro` is also on (M2-08).
    pub auto_skip_outro: bool,
    /// Milliseconds into an outro before its skip is offered. Range 0..=60000 (M2-08).
    /// Replaces the seconds key `skip_outro_delay_secs`; see `migrate::MIGRATIONS` (version 3).
    pub outro_delay_ms: u32,
    /// Seconds to rewind from a saved resume point, so playback restarts slightly earlier.
    /// Zero keeps the exact position.
    pub resume_rewind_seconds: u32,
    /// When an episode ends, start the next episode of the series.
    pub auto_play_next_episode: bool,
    /// Skip explicitly tagged filler in series navigation, leaving manual playback available.
    pub anime_canon_mode: bool,
    /// Legacy `video.external_player`: hand video off to an external player.
    pub external_player: bool,
    /// Which external program to start. `Custom` requires a path.
    pub external_player_kind: ExternalPlayerKind,
    /// Absolute executable path for `Custom`; ignored for mpv and VLC.
    pub external_player_path: Option<PathBuf>,
    /// Let a `Custom` executable receive mpv-style options for resume and IPC progress sync.
    #[serde(default)]
    pub external_player_takes_mpv_options: bool,
    /// Legacy `video.max_streaming_bitrate` in bits per second. 0 means no cap.
    pub max_streaming_bitrate: u64,
    /// Play a server theme intro/theme video/theme song when an item detail page opens, when
    /// the server has one.
    pub theme_media: bool,
    #[serde(rename = "_unknown", skip_serializing_if = "toml::Table::is_empty")]
    pub unknown: toml::Table,
}

impl Default for PlaybackSettings {
    fn default() -> Self {
        Self {
            sync_mode: SyncMode::DisplayResample,
            frame_drop: true,
            default_speed: 1.0,
            seek_step_seconds: 10,
            cache_mb: 32,
            demuxer_backbuffer_mb: 32,
            demuxer_readahead_secs: 5,
            skip_intro: true,
            skip_outro: true,
            show_extra_skip_buttons: true,
            auto_skip_intro: false,
            auto_skip_outro: false,
            outro_delay_ms: 0,
            resume_rewind_seconds: 0,
            auto_play_next_episode: true,
            anime_canon_mode: false,
            external_player: false,
            external_player_kind: ExternalPlayerKind::Mpv,
            external_player_path: None,
            external_player_takes_mpv_options: false,
            max_streaming_bitrate: 0,
            theme_media: true,
            unknown: toml::Table::new(),
        }
    }
}

/// Legacy `video.sync_mode`. The on-disk spellings are the mpv `video-sync` values accepted by
/// the player: `audio`, `display-resample` and `display-adrop`. Any other spelling is refused
/// on load.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum SyncMode {
    Audio,
    DisplayResample,
    DisplayAdrop,
}

// ---------------------------------------------------------------------------
// Audio and passthrough
// ---------------------------------------------------------------------------

/// Audio output settings, including bitstream passthrough.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct AudioSettings {
    /// Legacy `audio.devicetype`.
    pub output: AudioOutput,
    /// Legacy `audio.channels`.
    pub channels: ChannelLayout,
    /// Legacy `audio.device`. `"auto"` lets the backend choose.
    pub device: String,
    /// Legacy `audio.normalize`.
    pub normalize: bool,
    /// Legacy `audio.gapless` (maps to mpv `gapless-audio`).
    pub gapless: bool,
    /// Legacy `audio.max_volume` (enum 100 / 125 / 150 / 200). M2-16 allows only
    /// 100, 150, 200 or 300 (see [`MAX_VOLUME_PERCENT_CHOICES`]); the legacy 125 is dropped.
    /// The 300 choice was approved by the owner on 2026-10-15.
    /// Maps to mpv `volume-max`.
    pub max_volume_percent: u32,
    /// Legacy `audio.exclusive` (osx and windows only).
    pub exclusive: bool,
    /// Legacy `audio.passthrough.*`.
    pub passthrough: Passthrough,
    /// Ten-band equalizer gains in dB, from the 31 Hz band to the 16 kHz band. Empty means flat
    /// (no filter); otherwise exactly ten values from -12 to 12 (M6-08).
    pub equalizer_gains_db: Vec<f32>,
    /// Even out loudness between titles with mpv's `loudnorm` filter (M6-09).
    pub loudness_normalization: bool,
    /// Loudness target for `loudness_normalization`, in LUFS. Range -30..=-10 (M6-09).
    pub loudness_target_lufs: i32,
    /// Reduce the gap between quiet and loud passages (mpv `acompressor`, M6-09).
    pub dynamic_range_compression: bool,
    /// Keep the pitch when the playback speed changes (mpv `audio-pitch-correction`, M6-09).
    pub pitch_correction: bool,
    #[serde(rename = "_unknown", skip_serializing_if = "toml::Table::is_empty")]
    pub unknown: toml::Table,
}

/// Number of equalizer bands in `audio.equalizer_gains_db`.
pub const EQUALIZER_BANDS: usize = 10;

/// Largest equalizer gain, up or down, in dB.
pub const EQUALIZER_GAIN_LIMIT_DB: f32 = 12.0;

/// Loudness target range for `audio.loudness_target_lufs`, in LUFS.
pub const LOUDNESS_TARGET_LUFS_RANGE: std::ops::RangeInclusive<i32> = -30..=-10;

impl Default for AudioSettings {
    fn default() -> Self {
        Self {
            output: AudioOutput::Basic,
            channels: ChannelLayout::Stereo,
            device: "auto".to_owned(),
            normalize: true,
            gapless: true,
            max_volume_percent: 100,
            exclusive: false,
            passthrough: Passthrough::default(),
            equalizer_gains_db: Vec::new(),
            loudness_normalization: false,
            loudness_target_lufs: -16,
            dynamic_range_compression: false,
            pitch_correction: true,
            unknown: toml::Table::new(),
        }
    }
}

/// Legacy `audio.devicetype`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AudioOutput {
    Basic,
    Spdif,
    Hdmi,
}

/// Legacy `audio.channels`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ChannelLayout {
    #[serde(rename = "auto")]
    Auto,
    #[serde(rename = "2.0")]
    Stereo,
    #[serde(rename = "5.1")]
    Surround51,
    #[serde(rename = "7.1")]
    Surround71,
}

/// Per-codec bitstream passthrough toggles (legacy `audio.passthrough.*`).
/// All default to off. Passthrough falls back to PCM when the device cannot accept the codec.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Passthrough {
    pub ac3: bool,
    pub eac3: bool,
    pub dts: bool,
    pub dts_hd: bool,
    pub truehd: bool,
}

// ---------------------------------------------------------------------------
// Video, zoom and screenshot
// ---------------------------------------------------------------------------

/// Video output, decoding, transcode preferences, zoom and screenshots.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct VideoSettings {
    /// Hardware decode backend (mpv `hwdec`). `auto` lets the player choose, `off` decodes in
    /// software, and the named values pin one backend. Unknown names are refused on load.
    pub decode_mode: DecodeMode,
    /// Legacy `video.deinterlace`.
    pub deinterlace: bool,
    /// Legacy `video.refreshrate.auto_switch`. Not supported on every platform.
    pub refresh_rate_auto_switch: bool,
    /// Legacy `video.refreshrate.avoid_25hz_30hz`.
    pub refresh_rate_avoid_25_30_hz: bool,
    /// Legacy `video.hdr_preference`.
    pub hdr_preference: HdrPreference,
    /// Legacy `video.hdr_passthrough`. HDR output is M6; this is only the setting.
    pub hdr_passthrough: bool,
    /// How HDR video is mapped to an SDR display (M6-03).
    pub tone_mapping: ToneMapping,
    /// Legacy `video.aspect`.
    pub aspect: AspectMode,
    /// Legacy `video.allow_zoom`: Ctrl+wheel and pinch video zoom (0.5x to 4x).
    pub allow_zoom: bool,
    /// Transcode preferences (legacy `video.prefer_transcode_to_h265`,
    /// `video.force_transcode_*`, `video.always_force_transcode`, ...).
    pub transcode: TranscodePreferences,
    /// Screenshot output (legacy `video.screenshot.*`).
    pub screenshot: ScreenshotSettings,
    #[serde(rename = "_unknown", skip_serializing_if = "toml::Table::is_empty")]
    pub unknown: toml::Table,
}

impl Default for VideoSettings {
    fn default() -> Self {
        Self {
            decode_mode: DecodeMode::Auto,
            deinterlace: false,
            refresh_rate_auto_switch: false,
            refresh_rate_avoid_25_30_hz: true,
            hdr_preference: HdrPreference::Auto,
            hdr_passthrough: false,
            tone_mapping: ToneMapping::Auto,
            aspect: AspectMode::Normal,
            allow_zoom: true,
            transcode: TranscodePreferences::default(),
            screenshot: ScreenshotSettings::default(),
            unknown: toml::Table::new(),
        }
    }
}

/// Hardware decode backend selection. `Auto` and `Off` are general modes; the other variants
/// name one platform backend. Spellings are lowercase, so `d3d11va` is written as `"d3d11va"`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum DecodeMode {
    Auto,
    Off,
    D3d11va,
    Nvdec,
    Vaapi,
    Videotoolbox,
    Vulkan,
}

/// Legacy `video.hdr_preference`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HdrPreference {
    Auto,
    Dovi,
    Hdr10,
}

/// The curve that squeezes HDR brightness into an SDR display's range (mpv `tone-mapping`).
/// `Auto` lets the player choose its current default (BT.2390 in recent libplacebo); it has no
/// effect on SDR video or on a display that shows HDR itself.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ToneMapping {
    #[default]
    Auto,
    #[serde(rename = "bt-2390")]
    Bt2390,
    Mobius,
    Hable,
    Reinhard,
    Clip,
}

impl ToneMapping {
    /// Every curve, in display order.
    pub const ALL: [Self; 6] = [
        Self::Auto,
        Self::Bt2390,
        Self::Mobius,
        Self::Hable,
        Self::Reinhard,
        Self::Clip,
    ];

    /// The value written to mpv's `tone-mapping` option.
    pub const fn mpv_value(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::Bt2390 => "bt.2390",
            Self::Mobius => "mobius",
            Self::Hable => "hable",
            Self::Reinhard => "reinhard",
            Self::Clip => "clip",
        }
    }
}

/// Legacy `video.aspect`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum AspectMode {
    #[serde(rename = "custom")]
    Custom,
    #[serde(rename = "normal")]
    Normal,
    #[serde(rename = "zoom")]
    Zoom,
    #[serde(rename = "force_4_3")]
    Force4x3,
    #[serde(rename = "force_16_9")]
    Force16x9,
    #[serde(rename = "force_16_9_if_4_3")]
    Force16x9IfFourByThree,
    #[serde(rename = "stretch")]
    Stretch,
    #[serde(rename = "noscaling")]
    NoScaling,
}

impl AspectMode {
    /// The next mode in the quick playback cycle: Normal, 16:9, 4:3, Zoom, Stretch, then back to
    /// Normal. Modes outside that ring (Custom, the conditional 16:9, NoScaling) enter it at 16:9
    /// so a cycle always lands on a distinct, predictable picture shape.
    pub fn cycle(self) -> Self {
        match self {
            Self::Normal => Self::Force16x9,
            Self::Force16x9 => Self::Force4x3,
            Self::Force4x3 => Self::Zoom,
            Self::Zoom => Self::Stretch,
            Self::Stretch => Self::Normal,
            Self::Custom | Self::Force16x9IfFourByThree | Self::NoScaling => Self::Force16x9,
        }
    }

    /// Short English label for the player chrome, which is not localized.
    pub fn label(self) -> &'static str {
        match self {
            Self::Custom => "Custom",
            Self::Normal => "Normal",
            Self::Zoom => "Zoom",
            Self::Force4x3 => "4:3",
            Self::Force16x9 => "16:9",
            Self::Force16x9IfFourByThree => "16:9 if 4:3",
            Self::Stretch => "Stretch",
            Self::NoScaling => "No scaling",
        }
    }
}

/// Transcode preferences: which client-side conditions make the device profile
/// ask the server to transcode. Defaults follow the legacy defaults.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct TranscodePreferences {
    pub prefer_h265: bool,
    pub allow_hevc: bool,
    pub force_hevc: bool,
    pub force_4k: bool,
    pub force_av1: bool,
    pub force_hdr: bool,
    pub force_hi10p: bool,
    pub force_dovi: bool,
    pub always_force: bool,
}

impl Default for TranscodePreferences {
    fn default() -> Self {
        Self {
            prefer_h265: false,
            allow_hevc: false,
            force_hevc: false,
            force_4k: false,
            force_av1: false,
            force_hdr: false,
            force_hi10p: false,
            force_dovi: true,
            always_force: false,
        }
    }
}

/// Screenshot output (legacy `video.screenshot.*`). The key itself is an input binding (`host:screenshot`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ScreenshotSettings {
    /// Empty means the platform pictures folder chosen by the platform crate.
    pub directory: String,
    /// Legacy `screenshot.template`. `%n` is replaced by a counter.
    pub template: String,
    /// Legacy `screenshot.format`.
    pub format: ImageFormat,
}

impl Default for ScreenshotSettings {
    fn default() -> Self {
        Self {
            directory: String::new(),
            template: "jellyfin-shot%n".to_owned(),
            format: ImageFormat::Png,
        }
    }
}

/// Screenshot image format.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ImageFormat {
    Png,
    Jpg,
    Webp,
}

// ---------------------------------------------------------------------------
// Subtitles
// ---------------------------------------------------------------------------

/// Subtitle rendering (legacy `subtitles.*`).
///
/// Colour and style fields are `Option` because the legacy UI uses an empty string
/// to mean "player default". `None` is omitted from the file.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct SubtitleSettings {
    /// Legacy `subtitles.font`.
    pub font: String,
    /// Render subtitles in bold (`sub-bold`). Off by default.
    pub bold: bool,
    /// Legacy `subtitles.size`. -1 means player default.
    pub size: i32,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub color: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub border_color: Option<String>,
    /// Legacy `subtitles.border_size`. -1 means player default.
    pub border_size: i32,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub background_color: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub background_transparency: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub placement: Option<String>,
    /// Legacy `subtitles.ass_style_override`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ass_style_override: Option<String>,
    /// Legacy `subtitles.ass_scale_border_and_shadow`.
    pub ass_scale_border_and_shadow: bool,
    /// Legacy `subtitles.secondary_pos`, in percent of screen height (enum 5 / 10 / 25 / 50).
    pub secondary_position_percent: u32,
    /// Legacy `subtitles.resync_on_start`.
    pub resync_on_start: bool,
    /// Burn the selected subtitle into a server transcode instead of rendering it in the player.
    /// Only applies when the source is transcoded.
    pub burn_in: bool,
    /// Per-item (movie or series) subtitle style overrides, so one show can keep its own style.
    /// Invalid entries are dropped and duplicates keep the last occurrence on load.
    pub title_styles: Vec<TitleSubtitleStyleSetting>,
    #[serde(rename = "_unknown", skip_serializing_if = "toml::Table::is_empty")]
    pub unknown: toml::Table,
}

impl Default for SubtitleSettings {
    fn default() -> Self {
        Self {
            font: "sans-serif".to_owned(),
            bold: false,
            size: -1,
            color: None,
            border_color: None,
            border_size: -1,
            background_color: None,
            background_transparency: None,
            placement: None,
            ass_style_override: None,
            ass_scale_border_and_shadow: true,
            secondary_position_percent: 10,
            resync_on_start: true,
            burn_in: false,
            title_styles: Vec::new(),
            unknown: toml::Table::new(),
        }
    }
}

impl SubtitleSettings {
    /// Drop malformed per-item overrides, keep the last override per item, and cap the list to
    /// [`MAX_TITLE_STYLE_ENTRIES`]. Returns the number of entries removed, so a caller can count
    /// them without logging item IDs.
    pub fn normalize_title_styles(&mut self) -> usize {
        let original_len = self.title_styles.len();
        let styles = std::mem::take(&mut self.title_styles);
        let mut seen = BTreeSet::new();
        let mut kept = Vec::with_capacity(styles.len().min(MAX_TITLE_STYLE_ENTRIES));
        // Walk backwards so a later record wins; the reverse restores the file order.
        for style in styles.into_iter().rev() {
            if !valid_title_style_item_id(&style.item_id) || !seen.insert(style.item_id.clone()) {
                continue;
            }
            kept.push(style);
        }
        kept.reverse();
        kept.truncate(MAX_TITLE_STYLE_ENTRIES);
        let kept_len = kept.len();
        self.title_styles = kept;
        original_len.saturating_sub(kept_len)
    }
}

/// One per-item (movie or series) subtitle style override. Every style field is optional so an
/// override changes only what it needs. Unknown fields are preserved in `_unknown`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct TitleSubtitleStyleSetting {
    /// Jellyfin item ID this override applies to. Unique within the settings file.
    pub item_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub font: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub bold: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub size: Option<i32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub color: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub border_color: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub border_size: Option<i32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub background_color: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub placement: Option<String>,
    #[serde(rename = "_unknown", skip_serializing_if = "toml::Table::is_empty")]
    pub unknown: toml::Table,
}

// ---------------------------------------------------------------------------
// Window
// ---------------------------------------------------------------------------

/// Window state and behaviour (legacy `main.fullscreen`, `main.alwaysOnTop`,
/// `main.minimizeOnDefocus`, and the hidden `state.geometry`).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct WindowSettings {
    pub fullscreen: bool,
    /// Also used for picture-in-picture (M2).
    pub always_on_top: bool,
    /// Legacy `main.minimizeOnDefocus` (Windows only).
    pub minimize_on_defocus: bool,
    /// Last known window placement. `None` on first run.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub geometry: Option<WindowGeometry>,
    /// Remembered picture-in-picture geometry and pin. `None` until PiP has been used.
    /// Sizes are clamped into range on load.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pip_placement: Option<PipPlacementSetting>,
    #[serde(rename = "_unknown", skip_serializing_if = "toml::Table::is_empty")]
    pub unknown: toml::Table,
}

/// Remembered window placement, including the monitor it was on.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WindowGeometry {
    pub x: i32,
    pub y: i32,
    pub width: u32,
    pub height: u32,
    /// Monitor identifier as reported by the platform crate. Restores to the primary if absent.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub monitor: Option<String>,
}

impl WindowSettings {
    /// Clamp the remembered PiP size into its supported range. Returns the dotted names of
    /// the fields that changed, so the caller can log one warning per field.
    pub fn clamp_ranges(&mut self) -> Vec<&'static str> {
        let mut changed = Vec::new();
        if let Some(pip) = &mut self.pip_placement {
            clamp_into(
                &mut pip.width,
                PIP_WIDTH_MIN,
                PIP_WIDTH_MAX,
                "window.pip_placement.width",
                &mut changed,
            );
            clamp_into(
                &mut pip.height,
                PIP_HEIGHT_MIN,
                PIP_HEIGHT_MAX,
                "window.pip_placement.height",
                &mut changed,
            );
        }
        changed
    }
}

/// Remembered picture-in-picture geometry and pin (M2-12 / 1.0.13).
///
/// This mirrors `kattri_client_core::pip::PipPlacement` as plain data, because this crate
/// does not depend on client-core. `x`/`y` are signed screen coordinates; the host pulls the
/// window back onscreen with the monitors it actually sees. Width and height are clamped
/// into [`PIP_WIDTH_MIN`]..=[`PIP_WIDTH_MAX`] and
/// [`PIP_HEIGHT_MIN`]..=[`PIP_HEIGHT_MAX`] on load.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct PipPlacementSetting {
    pub x: i32,
    pub y: i32,
    pub width: u32,
    pub height: u32,
    /// Pin the PiP window above other windows. Separate from the normal-window
    /// [`WindowSettings::always_on_top`].
    pub always_on_top: bool,
    #[serde(rename = "_unknown", skip_serializing_if = "toml::Table::is_empty")]
    pub unknown: toml::Table,
}

impl Default for PipPlacementSetting {
    fn default() -> Self {
        Self {
            x: 0,
            y: 0,
            width: PIP_DEFAULT_WIDTH,
            height: PIP_DEFAULT_HEIGHT,
            always_on_top: true,
            unknown: toml::Table::new(),
        }
    }
}

// ---------------------------------------------------------------------------
// Input
// ---------------------------------------------------------------------------

/// Input device settings. Bindings themselves live in the keymap files owned by `kattri-input`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct InputSettings {
    /// Legacy `main.sdlEnabled`.
    pub sdl_gamepad_enabled: bool,
    /// Legacy `main.enableWebGamepad`.
    pub web_gamepad_enabled: bool,
    /// Register system-wide playback shortcuts. Off by default.
    pub global_shortcuts: bool,
    /// Legacy `main.enableInputRepeat`.
    pub key_repeat: bool,
    /// Optional user keymap file that overrides the bundled defaults.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub keymap_path: Option<PathBuf>,
    #[serde(rename = "_unknown", skip_serializing_if = "toml::Table::is_empty")]
    pub unknown: toml::Table,
}

impl Default for InputSettings {
    fn default() -> Self {
        Self {
            sdl_gamepad_enabled: true,
            web_gamepad_enabled: true,
            global_shortcuts: false,
            key_repeat: true,
            keymap_path: None,
            unknown: toml::Table::new(),
        }
    }
}

// ---------------------------------------------------------------------------
// Plugins and updates
// ---------------------------------------------------------------------------

/// Plugin host switch (legacy `plugins.enabled`). Off by default; the runtime is M4.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct PluginSettings {
    pub enabled: bool,
    /// Discord Rich Presence (M4-09). Off until the user turns it on, because it shows what
    /// is playing to other people.
    pub discord_presence: bool,
    #[serde(rename = "_unknown", skip_serializing_if = "toml::Table::is_empty")]
    pub unknown: toml::Table,
}

/// Update checks (legacy `main.checkForUpdates`). The updater itself is M4.
/// Release channel queried by the GitHub Releases update checker.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UpdateChannel {
    /// Tested stable releases only (GitHub `/releases/latest`, non-prerelease).
    #[default]
    Stable,
    /// Includes dev and nightly pre-releases alongside newer stable releases.
    #[serde(alias = "dev", alias = "beta")]
    Nightly,
}

impl UpdateChannel {
    fn is_stable(&self) -> bool {
        matches!(self, Self::Stable)
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct UpdateSettings {
    pub check_for_updates: bool,
    /// Release channel for update checks. Omitted when `Stable` so version 3 files keep their shape.
    #[serde(default, skip_serializing_if = "UpdateChannel::is_stable")]
    pub channel: UpdateChannel,
    #[serde(rename = "_unknown", skip_serializing_if = "toml::Table::is_empty")]
    pub unknown: toml::Table,
}

impl Default for UpdateSettings {
    fn default() -> Self {
        Self {
            check_for_updates: true,
            channel: UpdateChannel::Stable,
            unknown: toml::Table::new(),
        }
    }
}

/// Longest accepted PIN record. A record from `kattri-parental` is about 150 bytes.
pub const MAX_PIN_RECORD_LEN: usize = 256;

/// Local crash reports (M4-21). Off by default. Nothing is uploaded either way.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct DiagnosticsSettings {
    pub crash_reporting: bool,
    /// How much `kattri.log` records. Applied while the app runs. The `KATTRI_LOG` environment
    /// variable, when set to a level, takes precedence.
    pub log_level: LogDetail,
    #[serde(rename = "_unknown", skip_serializing_if = "toml::Table::is_empty")]
    pub unknown: toml::Table,
}

/// Log detail choices offered in Settings. `Trace` and `Off` are left to `KATTRI_LOG`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum LogDetail {
    Error,
    Warn,
    #[default]
    Info,
    Debug,
}

/// Admin-lite read-only dashboard (M4-22). The dashboard is shown to admin accounts; the server
/// still decides who may read each call.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct AdminSettings {
    #[serde(rename = "_unknown", skip_serializing_if = "toml::Table::is_empty")]
    pub unknown: toml::Table,
}

/// Parental controls (M4-20). The PIN is kept only as a salted Argon2id record, written by
/// `kattri-parental`. A plain PIN is never stored here.
#[derive(Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct ParentalSettings {
    /// Empty when no PIN is set.
    pub pin_record: String,
    /// Highest server rating shown. `None` means no limit.
    pub max_rating: Option<u32>,
    #[serde(rename = "_unknown", skip_serializing_if = "toml::Table::is_empty")]
    pub unknown: toml::Table,
}

impl std::fmt::Debug for ParentalSettings {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // The record is a hash, but it is still credential material: keep it out of logs.
        f.debug_struct("ParentalSettings")
            .field(
                "pin_record",
                &if self.pin_record.is_empty() {
                    "<unset>"
                } else {
                    "<redacted>"
                },
            )
            .field("max_rating", &self.max_rating)
            .finish_non_exhaustive()
    }
}

/// Per-profile watched/favorite sync switches.
///
/// Each switch is tri-state. `None` means the user has not chosen, so the default rule
/// applies: on only when more than one server is explicitly linked to the profile. A stored
/// `Some` always wins, and watched and favorites are independent of each other.
///
/// The document omits an unset switch, so an older version 3 build keeps `[sync]` in
/// `[_unknown]` when it saves instead of losing it.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct SyncSettings {
    /// Sync watched state to the other linked servers. `None` uses the default rule.
    #[serde(skip_serializing_if = "Option::is_none")]
    watched: Option<bool>,
    /// Sync favorite state to the other linked servers. `None` uses the default rule.
    #[serde(skip_serializing_if = "Option::is_none")]
    favorites: Option<bool>,
    #[serde(rename = "_unknown", skip_serializing_if = "toml::Table::is_empty")]
    unknown: toml::Table,
}

impl SyncSettings {
    pub fn new() -> Self {
        Self::default()
    }

    /// The stored watched choice, or `None` while the default rule applies.
    pub const fn watched(&self) -> Option<bool> {
        self.watched
    }

    /// The stored favorite choice, or `None` while the default rule applies.
    pub const fn favorites(&self) -> Option<bool> {
        self.favorites
    }

    /// The watched switch the sync planner should use.
    ///
    /// `linked_servers` must be the number of servers explicitly linked to this profile
    /// (not saved servers, and not open sessions). With one or zero targets there is
    /// nothing to fan out to, so the unset default is off.
    pub fn watched_effective(&self, linked_servers: usize) -> bool {
        self.watched.unwrap_or(linked_servers > 1)
    }

    /// The favorite switch the sync planner should use; same rule as [`Self::watched_effective`].
    pub fn favorites_effective(&self, linked_servers: usize) -> bool {
        self.favorites.unwrap_or(linked_servers > 1)
    }

    /// Store an explicit watched choice, overriding the default rule.
    pub fn set_watched(&mut self, enabled: bool) {
        self.watched = Some(enabled);
    }

    /// Store an explicit favorite choice, overriding the default rule.
    pub fn set_favorites(&mut self, enabled: bool) {
        self.favorites = Some(enabled);
    }

    /// Return the watched switch to the default rule.
    pub fn clear_watched(&mut self) {
        self.watched = None;
    }

    /// Return the favorite switch to the default rule.
    pub fn clear_favorites(&mut self) {
        self.favorites = None;
    }

    /// Whether this section can be left out of the saved document.
    pub fn is_unset(&self) -> bool {
        self.watched.is_none() && self.favorites.is_none() && self.unknown.is_empty()
    }
}

/// Longest accepted service base URL, in characters.
pub const MAX_SERVICE_URL_CHARS: usize = 2048;

/// Substrings that must never appear in a persisted service URL. They are the credential
/// markers of [`crate::guard`] without its URL schemes, because these fields are URLs by
/// design; the scheme is checked separately.
const SERVICE_URL_SECRET_MARKERS: &[&str] = &[
    "api_key=",
    "apikey=",
    "token=",
    "password=",
    "passwd=",
    "secret=",
    "auth=",
    "authorization:",
    "bearer ",
];

/// Non-secret base URLs for the companion media request services.
///
/// Only the service address belongs here. API keys are credentials and stay in the OS
/// credential store; a URL that embeds one is refused on load and save. The section is
/// omitted while every field is unset, so a version 3 document keeps its shape.
#[derive(Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ServiceUrlSettings {
    /// Base URL of the Seerr request service, for example `https://seerr.example`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub seerr_url: Option<String>,
    /// Base URL of the Radarr movie manager.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub radarr_url: Option<String>,
    /// Base URL of the Sonarr series manager.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sonarr_url: Option<String>,
    #[serde(rename = "_unknown", skip_serializing_if = "toml::Table::is_empty")]
    pub unknown: toml::Table,
}

impl ServiceUrlSettings {
    /// Every configured URL with its dotted field path, in document order.
    pub fn entries(&self) -> [(&'static str, Option<&str>); 3] {
        [
            ("service_urls.seerr_url", self.seerr_url.as_deref()),
            ("service_urls.radarr_url", self.radarr_url.as_deref()),
            ("service_urls.sonarr_url", self.sonarr_url.as_deref()),
        ]
    }

    /// Refuse a base URL that is not absolute `http`/`https` or that embeds credentials.
    pub fn validate(&self) -> Result<(), SettingsError> {
        for (field, url) in self.entries() {
            if let Some(url) = url {
                validate_service_base_url(field, url)?;
            }
        }
        Ok(())
    }

    /// Whether this section can be left out of the saved document.
    pub fn is_unset(&self) -> bool {
        self.seerr_url.is_none()
            && self.radarr_url.is_none()
            && self.sonarr_url.is_none()
            && self.unknown.is_empty()
    }
}

impl std::fmt::Debug for ServiceUrlSettings {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // A URL can carry credentials in userinfo or query text, so only its presence is shown.
        formatter
            .debug_struct("ServiceUrlSettings")
            .field("seerr_url", &self.seerr_url.as_ref().map(|_| "<redacted>"))
            .field(
                "radarr_url",
                &self.radarr_url.as_ref().map(|_| "<redacted>"),
            )
            .field(
                "sonarr_url",
                &self.sonarr_url.as_ref().map(|_| "<redacted>"),
            )
            .finish_non_exhaustive()
    }
}

/// Checks one service base URL: absolute `http`/`https`, a host, no userinfo, no query or
/// fragment, and no credential text. The value is never echoed in the error.
fn validate_service_base_url(field: &'static str, url: &str) -> Result<(), SettingsError> {
    let invalid = |reason: &str| SettingsError::Invalid {
        field,
        reason: reason.to_owned(),
    };
    if url.is_empty() || url.chars().count() > MAX_SERVICE_URL_CHARS {
        return Err(invalid("must be a base URL of at most 2048 characters"));
    }
    if url
        .chars()
        .any(|character| character.is_whitespace() || character.is_control())
    {
        return Err(invalid("must not contain whitespace or control characters"));
    }
    let lower = url.to_ascii_lowercase();
    let rest = if let Some(rest) = lower.strip_prefix("https://") {
        rest
    } else if let Some(rest) = lower.strip_prefix("http://") {
        rest
    } else {
        return Err(invalid("must start with http:// or https://"));
    };
    let authority_end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let authority = &rest[..authority_end];
    if authority.is_empty() || authority.starts_with(':') {
        return Err(invalid("must include a host"));
    }
    if authority.contains('@') {
        return Err(invalid("must not embed a user name or password"));
    }
    if rest.contains('?') || rest.contains('#') {
        return Err(invalid("must be a base URL without a query or fragment"));
    }
    if SERVICE_URL_SECRET_MARKERS
        .iter()
        .any(|marker| lower.contains(marker))
    {
        return Err(invalid("must not embed an API key or token"));
    }
    Ok(())
}

#[cfg(test)]
mod aspect_tests {
    use super::AspectMode;

    #[test]
    fn the_quick_cycle_visits_each_shape_and_wraps() {
        let ring = [
            AspectMode::Normal,
            AspectMode::Force16x9,
            AspectMode::Force4x3,
            AspectMode::Zoom,
            AspectMode::Stretch,
        ];
        for (index, mode) in ring.iter().enumerate() {
            let next = ring[(index + 1) % ring.len()];
            assert_eq!(mode.cycle(), next, "{mode:?} should cycle to {next:?}");
        }
    }

    #[test]
    fn modes_outside_the_ring_enter_it_predictably() {
        for mode in [
            AspectMode::Custom,
            AspectMode::Force16x9IfFourByThree,
            AspectMode::NoScaling,
        ] {
            assert_eq!(mode.cycle(), AspectMode::Force16x9);
        }
    }

    #[test]
    fn every_mode_has_a_non_empty_label() {
        for mode in [
            AspectMode::Custom,
            AspectMode::Normal,
            AspectMode::Zoom,
            AspectMode::Force4x3,
            AspectMode::Force16x9,
            AspectMode::Force16x9IfFourByThree,
            AspectMode::Stretch,
            AspectMode::NoScaling,
        ] {
            assert!(!mode.label().is_empty(), "{mode:?} has no label");
        }
    }
}

#[cfg(test)]
mod theme_preset_tests {
    use super::{GeneralSettings, ThemePreset};

    #[test]
    fn explicit_light_preset_parses_and_serializes_faithfully() {
        let parsed: GeneralSettings =
            toml::from_str("theme_preset = \"light\"\n").expect("light preset parses");
        assert_eq!(parsed.theme_preset, ThemePreset::Light);
        let text = toml::to_string(&parsed).expect("light preset serializes");
        assert!(
            text.contains("theme_preset = \"light\""),
            "explicit Light must round-trip, got: {text}"
        );
        let reparsed: GeneralSettings = toml::from_str(&text).expect("serialized Light reparses");
        assert_eq!(reparsed.theme_preset, ThemePreset::Light);
    }

    #[test]
    fn new_profiles_and_missing_keys_default_to_jellyfin_dark() {
        assert_eq!(
            GeneralSettings::default().theme_preset,
            ThemePreset::JellyfinDark
        );
        let parsed: GeneralSettings =
            toml::from_str("reduce_motion = false\n").expect("partial general parses");
        assert_eq!(parsed.theme_preset, ThemePreset::JellyfinDark);
    }

    #[test]
    fn new_profiles_keep_interface_motion_enabled_unless_requested() {
        let default = GeneralSettings::default();
        assert!(!default.reduce_motion);
        assert!(default.home_hero_auto_rotate);
        let reduced: GeneralSettings =
            toml::from_str("reduce_motion = true\n").expect("explicit reduce motion parses");
        assert!(reduced.reduce_motion);
    }
}

#[cfg(test)]
mod interface_scale_tests {
    use super::{GeneralSettings, InterfaceScale, InterfaceSize};

    #[test]
    fn interface_scale_clamps_and_rejects_non_finite_values() {
        assert_eq!(InterfaceScale::new(0.1), InterfaceScale::MIN);
        assert_eq!(InterfaceScale::new(9.0), InterfaceScale::MAX);
        assert_eq!(InterfaceScale::new(f32::NAN), InterfaceScale::DEFAULT);
        assert_eq!(InterfaceScale::new(f32::INFINITY), InterfaceScale::DEFAULT);
        assert_eq!(InterfaceScale::new(1.25), InterfaceScale::LARGE);
    }

    #[test]
    fn interface_scale_percent_round_trips_across_the_slider_range() {
        for percent in 80..=160 {
            assert_eq!(InterfaceScale::from_percent(percent).percent(), percent);
        }
        assert_eq!(InterfaceScale::from_percent(10), InterfaceScale::MIN);
        assert_eq!(InterfaceScale::from_percent(500), InterfaceScale::MAX);
    }

    #[test]
    fn interface_scale_composes_with_dpi_instead_of_replacing_it() {
        // 150% display at the 160% preset is 2.4 px per point; 200% at 80% is 1.6.
        assert!((InterfaceScale::TEN_FOOT.effective_pixels_per_point(1.5) - 2.4).abs() < 1e-6);
        assert!((InterfaceScale::MIN.effective_pixels_per_point(2.0) - 1.6).abs() < 1e-6);
        // A nonsense native scale falls back to 1.0 instead of poisoning the product.
        assert_eq!(
            InterfaceScale::LARGE.effective_pixels_per_point(f32::NAN),
            InterfaceScale::LARGE.get()
        );
        assert_eq!(
            InterfaceScale::LARGE.effective_pixels_per_point(0.0),
            InterfaceScale::LARGE.get()
        );
    }

    #[test]
    fn every_preset_keeps_its_shipped_factor() {
        assert_eq!(InterfaceScale::STANDARD.get(), 1.0);
        assert_eq!(InterfaceScale::LARGE.get(), 1.25);
        assert_eq!(InterfaceScale::TEN_FOOT.get(), 1.6);
        assert_eq!(InterfaceSize::Large.zoom_factor(), 1.25);
        assert_eq!(InterfaceSize::TenFoot.zoom_factor(), 1.6);
    }

    #[test]
    fn a_scale_maps_to_its_nearest_preset_and_a_tie_keeps_the_smaller() {
        assert_eq!(
            InterfaceScale::MIN.nearest_preset(),
            InterfaceSize::Standard
        );
        assert_eq!(
            InterfaceScale::new(1.31).nearest_preset(),
            InterfaceSize::Large
        );
        assert_eq!(InterfaceScale::MAX.nearest_preset(), InterfaceSize::TenFoot);
        // 1.125 is halfway between 1.0 and 1.25.
        assert_eq!(
            InterfaceScale::new(1.125).nearest_preset(),
            InterfaceSize::Standard
        );
    }

    #[test]
    fn the_preset_is_the_fallback_and_an_exact_preset_needs_no_override() {
        let mut general = GeneralSettings::default();
        assert_eq!(
            general.effective_interface_scale(),
            InterfaceScale::STANDARD
        );
        general.set_interface_size(InterfaceSize::TenFoot);
        assert_eq!(general.interface_scale, None);
        assert_eq!(
            general.effective_interface_scale(),
            InterfaceScale::TEN_FOOT
        );

        general.set_interface_scale(InterfaceScale::new(1.31));
        assert_eq!(general.interface_size, InterfaceSize::Large);
        assert_eq!(
            general.effective_interface_scale(),
            InterfaceScale::new(1.31)
        );

        general.set_interface_scale(InterfaceScale::LARGE);
        assert_eq!(general.interface_scale, None, "a preset is written alone");
        assert_eq!(general.effective_interface_scale(), InterfaceScale::LARGE);
    }

    #[derive(serde::Deserialize, serde::Serialize)]
    struct ScaleDocument {
        scale: InterfaceScale,
    }

    #[test]
    fn interface_scale_reads_numbers_and_legacy_spellings() {
        let numeric: ScaleDocument = toml::from_str("scale = 1.25").expect("numeric scale");
        assert_eq!(numeric.scale, InterfaceScale::LARGE);
        let legacy: ScaleDocument =
            toml::from_str("scale = \"ten-foot\"").expect("legacy spelling");
        assert_eq!(legacy.scale, InterfaceScale::TEN_FOOT);
        assert!(toml::from_str::<ScaleDocument>("scale = \"huge\"").is_err());
    }

    #[test]
    fn interface_scale_serializes_as_a_number() {
        let text = toml::to_string(&ScaleDocument {
            scale: InterfaceScale::new(0.9),
        })
        .expect("scale serializes");
        assert!(text.contains("scale = 0.9"), "{text}");
    }
}

#[cfg(test)]
mod interface_locale_tests {
    use super::{GeneralSettings, InterfaceLocale};

    #[derive(serde::Deserialize, serde::Serialize)]
    struct LocaleDocument {
        locale: InterfaceLocale,
    }

    #[test]
    fn the_default_is_english_and_is_omitted() {
        let default = InterfaceLocale::default();
        assert_eq!(default.as_str(), "en-US");
        assert!(default.is_default());
        assert!(!InterfaceLocale::parse("de-DE").expect("valid").is_default());

        let general = GeneralSettings::default();
        let text = toml::to_string(&general).expect("general serializes");
        assert!(!text.contains("interface_locale"), "{text}");
    }

    #[test]
    fn tags_are_normalized_and_bad_tags_are_refused() {
        for (input, expected) in [
            ("en-US", "en-US"),
            ("DE_de", "de-DE"),
            ("ar-xb", "ar-XB"),
            ("he", "he"),
            ("ckb-IR", "ckb-IR"),
        ] {
            assert_eq!(
                InterfaceLocale::parse(input).expect("valid").as_str(),
                expected,
                "{input}"
            );
        }
        for bad in [
            "", "e", "english", "de-AT-x", "de-1", "en.UTF-8", "-en", "de-",
        ] {
            assert!(InterfaceLocale::parse(bad).is_err(), "{bad:?} should fail");
        }
    }

    #[test]
    fn locale_reads_and_writes_as_a_string() {
        let document: LocaleDocument = toml::from_str("locale = \"de-de\"").expect("locale parses");
        assert_eq!(document.locale.as_str(), "de-DE");
        let text = toml::to_string(&LocaleDocument {
            locale: InterfaceLocale::parse("ar-XB").expect("valid"),
        })
        .expect("locale serializes");
        assert!(text.contains("locale = \"ar-XB\""), "{text}");
        assert!(toml::from_str::<LocaleDocument>("locale = \"not a tag\"").is_err());
        assert!(toml::from_str::<LocaleDocument>("locale = 3").is_err());
    }

    #[test]
    fn a_saved_locale_survives_a_general_settings_round_trip() {
        let mut general = GeneralSettings::default();
        general.set_interface_locale(InterfaceLocale::parse("de-DE").expect("valid"));
        let text = toml::to_string(&general).expect("general serializes");
        assert!(text.contains("interface_locale = \"de-DE\""), "{text}");
        let reparsed: GeneralSettings = toml::from_str(&text).expect("general reparses");
        assert_eq!(reparsed.interface_locale().as_str(), "de-DE");

        let mut cleared = reparsed;
        cleared.set_interface_locale(InterfaceLocale::default());
        let text = toml::to_string(&cleared).expect("general serializes");
        assert!(!text.contains("interface_locale"), "{text}");
    }

    #[test]
    fn a_version_three_document_without_the_key_keeps_english() {
        let general: GeneralSettings =
            toml::from_str("interface_size = \"large\"\n").expect("v3 general parses");
        assert_eq!(general.interface_locale().as_str(), "en-US");
        assert!(general.interface_locale().is_default());
    }
}

#[cfg(test)]
mod layout_height_tests {
    use super::{GeneralSettings, LayoutHeightPercent};

    #[test]
    fn height_percent_clamps_to_45_through_100() {
        assert_eq!(LayoutHeightPercent::new(0), LayoutHeightPercent::MIN);
        assert_eq!(LayoutHeightPercent::new(44), LayoutHeightPercent::MIN);
        assert_eq!(LayoutHeightPercent::new(45).get(), 45);
        assert_eq!(LayoutHeightPercent::new(100), LayoutHeightPercent::DEFAULT);
        assert_eq!(LayoutHeightPercent::new(101), LayoutHeightPercent::MAX);
        assert_eq!(LayoutHeightPercent::new(u8::MAX), LayoutHeightPercent::MAX);
    }

    #[test]
    fn height_percent_scales_to_the_shipped_layout_and_stops_at_a_usable_floor() {
        // 100% is exactly today's responsive height.
        assert_eq!(LayoutHeightPercent::DEFAULT.scale(340.0, 280.0), 340.0);
        assert_eq!(LayoutHeightPercent::DEFAULT.scale(460.0, 240.0), 460.0);
        // 45% shrinks, but never under the floor...
        assert_eq!(LayoutHeightPercent::MIN.scale(340.0, 280.0), 280.0);
        assert_eq!(LayoutHeightPercent::MIN.scale(640.0, 280.0), 288.0);
        assert_eq!(LayoutHeightPercent::MIN.scale(320.0, 240.0), 240.0);
        // ...and never grows a base that is already smaller than the floor.
        assert_eq!(LayoutHeightPercent::MIN.scale(200.0, 280.0), 200.0);
        // A nonsense base cannot poison layout math.
        assert_eq!(LayoutHeightPercent::DEFAULT.scale(f32::NAN, 280.0), 0.0);
        assert_eq!(LayoutHeightPercent::DEFAULT.scale(-5.0, 280.0), 0.0);
    }

    #[test]
    fn the_two_height_percentages_are_independent_and_clear_at_default() {
        let mut general = GeneralSettings::default();
        assert_eq!(
            general.home_hero_height_percent(),
            LayoutHeightPercent::DEFAULT
        );
        assert_eq!(
            general.details_backdrop_height_percent(),
            LayoutHeightPercent::DEFAULT
        );
        general.set_home_hero_height_percent(LayoutHeightPercent::new(80));
        assert_eq!(
            general.home_hero_height_pct,
            Some(LayoutHeightPercent::new(80))
        );
        assert_eq!(general.details_backdrop_height_pct, None);
        general.set_details_backdrop_height_percent(LayoutHeightPercent::new(45));
        assert_eq!(
            general.details_backdrop_height_percent(),
            LayoutHeightPercent::MIN
        );
        general.set_home_hero_height_percent(LayoutHeightPercent::DEFAULT);
        assert_eq!(general.home_hero_height_pct, None);
        assert_eq!(
            general.details_backdrop_height_percent(),
            LayoutHeightPercent::MIN
        );
    }
}

#[cfg(test)]
mod contrast_tests {
    use super::{ContrastLevel, ContrastPreset, GeneralSettings};

    #[test]
    fn contrast_clamps_and_rejects_non_finite_values() {
        assert_eq!(ContrastLevel::new(-1.0), ContrastLevel::MIN);
        assert_eq!(ContrastLevel::new(0.0), ContrastLevel::DEFAULT);
        assert_eq!(ContrastLevel::new(9.0), ContrastLevel::MAX);
        assert_eq!(ContrastLevel::new(f32::NAN), ContrastLevel::DEFAULT);
        assert_eq!(ContrastLevel::new(f32::INFINITY), ContrastLevel::DEFAULT);
        assert_eq!(
            ContrastLevel::new(f32::NEG_INFINITY),
            ContrastLevel::DEFAULT
        );
    }

    #[test]
    fn contrast_percent_round_trips_across_the_slider_range() {
        for percent in 0..=100 {
            assert_eq!(ContrastLevel::from_percent(percent).percent(), percent);
        }
        assert_eq!(ContrastLevel::from_percent(500), ContrastLevel::MAX);
    }

    #[test]
    fn the_presets_are_the_ends_of_the_range() {
        assert_eq!(ContrastPreset::ALL.len(), 2);
        assert_eq!(ContrastPreset::Standard.level(), ContrastLevel::DEFAULT);
        assert_eq!(ContrastPreset::High.level(), ContrastLevel::MAX);
        assert_eq!(ContrastPreset::default(), ContrastPreset::Standard);
    }

    #[test]
    fn contrast_reads_numbers_and_serializes_stably() {
        let parsed: GeneralSettings =
            toml::from_str("contrast = 0.35\n").expect("a contrast number parses");
        assert!((parsed.contrast_level().get() - 0.35).abs() < 1e-6);
        // Out of range documents are corrected, never refused.
        let parsed: GeneralSettings =
            toml::from_str("contrast = 7\n").expect("an out-of-range contrast parses");
        assert_eq!(parsed.contrast_level(), ContrastLevel::MAX);
        // TOML stores f64; the writer must not emit binary noise.
        let mut general = GeneralSettings::default();
        general.set_contrast_level(ContrastLevel::new(0.6));
        let text = toml::to_string(&general).expect("contrast serializes");
        assert!(text.contains("contrast = 0.6"), "{text}");
        let reparsed: GeneralSettings = toml::from_str(&text).expect("stable text reparses");
        assert_eq!(reparsed.contrast_level().percent(), 60);
    }

    #[test]
    fn the_contrast_level_falls_back_and_clears_at_default() {
        let mut general = GeneralSettings::default();
        assert_eq!(general.contrast, None);
        assert_eq!(general.contrast_level(), ContrastLevel::DEFAULT);
        general.set_contrast_level(ContrastLevel::from_percent(80));
        assert_eq!(general.contrast, Some(ContrastLevel::from_percent(80)));
        general.set_contrast_level(ContrastLevel::DEFAULT);
        assert_eq!(general.contrast, None, "the default is an absent key");
    }
}

#[cfg(test)]
mod service_url_tests {
    use super::{ServiceUrlSettings, Settings};
    use crate::error::SettingsError;
    use crate::store::{load_from_str, to_toml_string};

    fn invalid_field(result: Result<impl std::fmt::Debug, SettingsError>) -> String {
        match result {
            Err(SettingsError::Invalid { field, .. }) => field.to_owned(),
            other => panic!("expected an Invalid error, got {other:?}"),
        }
    }

    #[test]
    fn a_document_without_the_section_defaults_every_url_to_none() {
        let settings =
            load_from_str("schema_version = 3\n[general]\nreduce_motion = false\n").expect("load");
        assert_eq!(settings.service_urls, ServiceUrlSettings::default());
        assert_eq!(settings.service_urls.seerr_url, None);
        assert_eq!(settings.service_urls.radarr_url, None);
        assert_eq!(settings.service_urls.sonarr_url, None);
        assert!(settings.service_urls.is_unset());
    }

    #[test]
    fn an_unset_section_is_omitted_so_a_default_document_keeps_its_shape() {
        let text = to_toml_string(&Settings::default()).expect("default settings save");
        assert!(!text.contains("service_urls"), "{text}");
    }

    #[test]
    fn service_urls_round_trip_through_the_settings_store() {
        let mut settings = Settings::default();
        settings.service_urls.seerr_url = Some("https://seerr.example:5055".to_owned());
        settings.service_urls.radarr_url = Some("http://127.0.0.1:7878".to_owned());
        settings.service_urls.sonarr_url = Some("https://sonarr.example/tv".to_owned());

        let text = to_toml_string(&settings).expect("service urls save");
        assert!(text.contains("[service_urls]"), "{text}");
        let loaded = load_from_str(&text).expect("service urls reload");
        assert_eq!(loaded.service_urls, settings.service_urls);
    }

    #[test]
    fn urls_with_embedded_credentials_are_refused_on_load_and_save() {
        for bad in [
            "https://user:pass@seerr.example",
            "https://seerr.example/?api_key=abc",
            "https://seerr.example/?apikey=abc",
            "https://seerr.example/?token=abc",
            "https://seerr.example/?auth=abc",
        ] {
            let text = format!("[service_urls]\nseerr_url = \"{bad}\"\n");
            assert_eq!(
                invalid_field(load_from_str(&text)),
                "service_urls.seerr_url",
                "{bad}"
            );

            let mut settings = Settings::default();
            settings.service_urls.seerr_url = Some(bad.to_owned());
            assert_eq!(
                invalid_field(to_toml_string(&settings)),
                "service_urls.seerr_url",
                "{bad}"
            );
        }
    }

    #[test]
    fn only_absolute_http_and_https_base_urls_are_accepted() {
        for good in [
            "http://127.0.0.1:5055",
            "https://seerr.example",
            "https://seerr.example/jellyfin",
            "HTTPS://Seerr.Example",
        ] {
            let mut settings = Settings::default();
            settings.service_urls.seerr_url = Some(good.to_owned());
            assert!(settings.service_urls.validate().is_ok(), "{good}");
        }
        for bad in [
            "",
            "seerr.example",
            "ftp://seerr.example",
            "https://",
            "https://:5055",
            "https://seerr.example/?page=2",
            "https://seerr.example/#fragment",
            "https://seerr example",
        ] {
            let mut settings = Settings::default();
            settings.service_urls.seerr_url = Some(bad.to_owned());
            assert_eq!(
                invalid_field(settings.service_urls.validate()),
                "service_urls.seerr_url",
                "{bad:?}"
            );
        }
    }

    #[test]
    fn debug_never_prints_a_service_url() {
        let settings = ServiceUrlSettings {
            seerr_url: Some("https://seerr.example/?api_key=sentinel-value".to_owned()),
            radarr_url: Some("http://radarr.internal:7878".to_owned()),
            sonarr_url: None,
            unknown: toml::Table::new(),
        };
        let debug = format!("{settings:?}");
        assert!(debug.contains("<redacted>"), "{debug}");
        for needle in [
            "seerr.example",
            "radarr.internal",
            "sentinel-value",
            "http://",
        ] {
            assert!(!debug.contains(needle), "{debug} leaked {needle}");
        }
    }

    #[test]
    fn unknown_keys_inside_the_section_survive_a_round_trip() {
        let loaded = load_from_str(
            "[service_urls]\nseerr_url = \"https://seerr.example\"\nfuture_flag = true\n",
        )
        .expect("unknown service key loads");
        assert_eq!(
            loaded.service_urls.unknown.get("future_flag"),
            Some(&toml::Value::Boolean(true))
        );

        let saved = to_toml_string(&loaded).expect("save with unknown service key");
        assert!(saved.contains("future_flag = true"), "{saved}");
        let reloaded = load_from_str(&saved).expect("reload with unknown service key");
        assert_eq!(reloaded.service_urls, loaded.service_urls);
    }
}

#[cfg(test)]
mod external_player_tests {
    use super::{ExternalPlayerKind, PlaybackSettings};

    #[test]
    fn external_player_takes_mpv_options_defaults_off_for_existing_profiles() {
        assert!(!PlaybackSettings::default().external_player_takes_mpv_options);
        let legacy: PlaybackSettings = toml::from_str(
            "external_player = true\nexternal_player_kind = \"custom\"\nexternal_player_path = \"/opt/play.sh\"\n",
        )
        .expect("legacy playback settings parse");
        assert_eq!(legacy.external_player_kind, ExternalPlayerKind::Custom);
        assert!(!legacy.external_player_takes_mpv_options);
    }

    #[test]
    fn external_player_takes_mpv_options_round_trips_when_enabled() {
        let parsed: PlaybackSettings = toml::from_str("external_player_takes_mpv_options = true\n")
            .expect("mpv options flag parses");
        assert!(parsed.external_player_takes_mpv_options);
        let text = toml::to_string(&parsed).expect("playback settings serialize");
        assert!(
            text.contains("external_player_takes_mpv_options = true"),
            "{text}"
        );
        let reparsed: PlaybackSettings = toml::from_str(&text).expect("playback settings reparse");
        assert!(reparsed.external_player_takes_mpv_options);
    }

    #[test]
    fn discovery_privacy_flags_default_off_and_omit_when_false() {
        let defaults = super::GeneralSettings::default();
        assert!(!defaults.hide_unwatched_episode_spoilers);
        assert!(!defaults.personal_discovery_insights);
        let serialized = toml::to_string(&defaults).expect("default general settings serialize");
        assert!(
            !serialized.contains("hide_unwatched_episode_spoilers"),
            "default false should be omitted: {serialized}"
        );
        assert!(
            !serialized.contains("personal_discovery_insights"),
            "default false should be omitted: {serialized}"
        );

        let mut enabled = defaults;
        enabled.hide_unwatched_episode_spoilers = true;
        enabled.personal_discovery_insights = true;
        let saved = toml::to_string(&enabled).expect("enabled general settings serialize");
        assert!(saved.contains("hide_unwatched_episode_spoilers = true"));
        assert!(saved.contains("personal_discovery_insights = true"));
        let reparsed: super::GeneralSettings =
            toml::from_str(&saved).expect("enabled general settings reparse");
        assert!(reparsed.hide_unwatched_episode_spoilers);
        assert!(reparsed.personal_discovery_insights);
    }

    #[test]
    fn update_channel_defaults_to_stable_omits_default_and_accepts_aliases() {
        let defaults = super::UpdateSettings::default();
        assert_eq!(defaults.channel, super::UpdateChannel::Stable);
        let serialized = toml::to_string(&defaults).expect("default updates serialize");
        assert!(
            !serialized.contains("channel"),
            "default stable channel should be omitted: {serialized}"
        );

        let nightly = super::UpdateSettings {
            channel: super::UpdateChannel::Nightly,
            ..defaults
        };
        let saved = toml::to_string(&nightly).expect("nightly updates serialize");
        assert!(saved.contains("channel = \"nightly\""), "{saved}");
        let reparsed: super::UpdateSettings =
            toml::from_str(&saved).expect("nightly updates reparse");
        assert_eq!(reparsed.channel, super::UpdateChannel::Nightly);

        for alias in ["dev", "beta", "nightly"] {
            let parsed: super::UpdateSettings =
                toml::from_str(&format!("channel = \"{alias}\"\n")).expect("alias parses");
            assert_eq!(parsed.channel, super::UpdateChannel::Nightly);
        }
    }
}
