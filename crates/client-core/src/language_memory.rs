//! Per-series audio and subtitle language memory (M2-10).
//!
//! Pure data and rules, no I/O. The memory stores ISO 639 language codes, the track title as a
//! tie-breaker, and the subtitle-off flag, keyed by the Jellyfin series GUID. It never stores track
//! indexes, paths, URLs, or tokens.
//!
//! Persistence: [`SeriesLanguageMemory::to_records`] produces plain records, oldest first, and
//! [`SeriesLanguageMemory::from_records`] rebuilds the memory from records that may come from an
//! edited file. Invalid records are dropped. `to_settings_records` and
//! `from_settings_records` map through the validated TOML schema owned by `kattri-settings`.
//!
//! [UNCONFIRMED: the stream `Language` and `Title` field names; check
//! `crates/jellyfin-api/src/playback.rs`.]

use std::collections::BTreeMap;

use kattri_settings::SeriesLanguageSetting;
use kattri_settings::schema::TrackAccessibility;

/// Most series entries kept. The least recently recorded entry is evicted first.
pub const MAX_SERIES_ENTRIES: usize = 500;

/// Longest track title kept, in characters. Longer titles are truncated.
pub const MAX_TITLE_CHARS: usize = 128;

/// A Jellyfin series GUID in canonical lowercase 32-digit form.
#[derive(Clone, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub struct SeriesId(String);

impl SeriesId {
    /// Accept 32 hex digits or the hyphenated 8-4-4-4-12 form, in any letter case.
    /// The all-zero GUID is rejected because it does not identify a series.
    pub fn parse(raw: &str) -> Option<Self> {
        let simple: String = match raw.len() {
            32 => raw.to_owned(),
            36 => {
                let bytes = raw.as_bytes();
                let hyphens_in_place = [8, 13, 18, 23]
                    .iter()
                    .all(|&index| bytes.get(index) == Some(&b'-'));
                if !hyphens_in_place {
                    return None;
                }
                raw.chars().filter(|&c| c != '-').collect()
            }
            _ => return None,
        };
        let well_formed = simple.len() == 32
            && simple.chars().all(|c| c.is_ascii_hexdigit())
            && simple.bytes().any(|b| b != b'0');
        well_formed.then(|| Self(simple.to_ascii_lowercase()))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// Original quick choices, retained for callers that present a short list.
/// Track recognition and display use the full ISO registry independently.
pub const SUPPORTED_TRACK_LANGUAGES: &[(&str, &str)] = &[
    ("eng", "English"),
    ("ukr", "Ukrainian"),
    ("nld", "Dutch"),
    ("deu", "German"),
    ("fra", "French"),
    ("spa", "Spanish"),
    ("ita", "Italian"),
    ("por", "Portuguese"),
    ("pol", "Polish"),
    ("tur", "Turkish"),
    ("swe", "Swedish"),
    ("ces", "Czech"),
    ("jpn", "Japanese"),
    ("kor", "Korean"),
    ("zho", "Chinese"),
    ("rus", "Russian"),
    ("ara", "Arabic"),
    ("hin", "Hindi"),
    ("tha", "Thai"),
    ("vie", "Vietnamese"),
    ("ind", "Indonesian"),
    ("ron", "Romanian"),
    ("hun", "Hungarian"),
    ("ell", "Greek"),
    ("fin", "Finnish"),
    ("dan", "Danish"),
    ("nor", "Norwegian"),
    ("heb", "Hebrew"),
    ("bul", "Bulgarian"),
    ("hrv", "Croatian"),
    ("slk", "Slovak"),
    ("srp", "Serbian"),
    ("cat", "Catalan"),
    ("msa", "Malay"),
    ("tam", "Tamil"),
    ("tel", "Telugu"),
    ("ben", "Bengali"),
    ("fas", "Persian"),
];

/// Compatibility cases for existing series preferences.
#[cfg(test)]
const ISO639_EQUIVALENCES: &[(&str, &[&str])] = &[
    ("eng", &["en", "eng"]),
    ("ukr", &["uk", "ukr"]),
    ("nld", &["nl", "nld", "dut"]),
    ("deu", &["de", "deu", "ger"]),
    ("fra", &["fr", "fra", "fre"]),
    ("spa", &["es", "spa"]),
    ("ita", &["it", "ita"]),
    ("por", &["pt", "por"]),
    ("pol", &["pl", "pol"]),
    ("tur", &["tr", "tur"]),
    ("swe", &["sv", "swe"]),
    ("ces", &["cs", "ces", "cze"]),
    ("jpn", &["ja", "jpn"]),
    ("kor", &["ko", "kor"]),
    ("zho", &["zh", "zho", "chi"]),
    ("rus", &["ru", "rus"]),
    ("ara", &["ar", "ara"]),
    ("hin", &["hi", "hin"]),
    ("tha", &["th", "tha"]),
    ("vie", &["vi", "vie"]),
    ("ind", &["id", "ind"]),
    ("ron", &["ro", "ron", "rum"]),
    ("hun", &["hu", "hun"]),
    ("ell", &["el", "ell", "gre"]),
    ("fin", &["fi", "fin"]),
    ("dan", &["da", "dan"]),
    ("nor", &["no", "nor", "nob", "nno"]),
    ("heb", &["he", "heb"]),
    ("bul", &["bg", "bul"]),
    ("hrv", &["hr", "hrv"]),
    ("slk", &["sk", "slk", "slo"]),
    ("srp", &["sr", "srp"]),
    ("cat", &["ca", "cat"]),
    ("msa", &["ms", "msa", "may"]),
    ("tam", &["ta", "tam"]),
    ("tel", &["te", "tel"]),
    ("ben", &["bn", "ben"]),
    ("fas", &["fa", "fas", "per"]),
];

/// An ISO 639 track language with optional script and region, stored in lowercase.
#[derive(Clone, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub struct LanguageCode(String);

impl LanguageCode {
    /// Indeterminate and non-linguistic tracks must never select unrelated tracks.
    pub fn parse(raw: &str) -> Option<Self> {
        let trimmed = raw.trim();
        if !kattri_settings::schema::is_track_language_tag(trimmed) {
            return None;
        }
        let code = Self(trimmed.replace('_', "-").to_ascii_lowercase());
        (!matches!(code.parts().0, "und" | "zxx")).then_some(code)
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }

    fn parts(&self) -> (&str, &str) {
        self.0.split_once('-').unwrap_or((&self.0, ""))
    }

    fn language(&self) -> Option<isolang::Language> {
        // The bibliographic spellings still occur in Matroska and Jellyfin metadata.
        let code = match self.parts().0 {
            "alb" => "sqi",
            "arm" => "hye",
            "baq" => "eus",
            "bur" => "mya",
            "chi" => "zho",
            "cze" => "ces",
            "dut" => "nld",
            "fre" => "fra",
            "geo" => "kat",
            "ger" => "deu",
            "gre" => "ell",
            "ice" => "isl",
            "mac" => "mkd",
            "mao" => "mri",
            "may" => "msa",
            "per" => "fas",
            "rum" => "ron",
            "slo" => "slk",
            "tib" => "bod",
            "wel" => "cym",
            code => code,
        };
        isolang::Language::from_639_1(code).or_else(|| isolang::Language::from_639_3(code))
    }

    /// Native and English names when available. Keep regional variants distinguishable.
    pub fn display_name(&self) -> String {
        let Some(language) = self.language() else {
            return self.0.clone();
        };
        let english = language.to_name();
        let mut name = match language.to_autonym().map(str::trim) {
            Some(local) if !local.is_empty() && !local.eq_ignore_ascii_case(english) => {
                format!("{local} / {english}")
            }
            _ => english.to_owned(),
        };
        let (_, suffix) = self.parts();
        if !suffix.is_empty() {
            name.push_str(" (");
            name.push_str(&suffix.to_ascii_uppercase());
            name.push(')');
        }
        name
    }

    /// Base code for language matching, preserving historical Norwegian grouping.
    pub fn canonical_iso639_2(&self) -> &str {
        match self.language().map(|lang| lang.to_639_3()) {
            Some("nob" | "nno") => "nor",
            Some(code) => code,
            None => self.parts().0,
        }
    }

    /// True when both codes name the same language according to ISO 639-1/2 equivalence.
    pub fn matches(&self, other: &Self) -> bool {
        self.canonical_iso639_2() == other.canonical_iso639_2()
    }

    /// An unqualified preference accepts any variant of the same language.
    pub fn matches_exact_variant(&self, offered: &Self) -> bool {
        self.preference(offered) == Some(0)
    }

    // Prefer exact variants over an unqualified fallback, then other regions.
    // An explicitly different writing system is not an acceptable subtitle fallback.
    fn preference(&self, candidate: &Self) -> Option<u8> {
        if !self.matches(candidate) {
            return None;
        }
        let wanted = self.parts().1;
        let offered = candidate.parts().1;
        let script = |suffix: &str| suffix.split('-').next().is_some_and(|s| s.len() == 4);
        if wanted.is_empty() || wanted == offered {
            Some(0)
        } else if script(wanted) && script(offered) {
            (wanted[..4] == offered[..4]).then_some(1)
        } else if offered.is_empty() {
            Some(2)
        } else {
            Some(3)
        }
    }
}

/// Keep a title only if it has text and no control characters. Long titles are truncated.
fn sanitize_title(raw: Option<&str>) -> Option<String> {
    let text = raw?.trim();
    if text.is_empty() || text.chars().any(char::is_control) {
        return None;
    }
    Some(text.chars().take(MAX_TITLE_CHARS).collect())
}

/// One track from the media item, in server order.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct TrackLanguage {
    language: Option<LanguageCode>,
    title: Option<String>,
    accessibility: TrackAccessibility,
}

impl TrackLanguage {
    /// Build a track description from raw server strings. An unusable language becomes `None`,
    /// and an unusable title is dropped.
    pub fn from_raw(language: Option<&str>, title: Option<&str>) -> Self {
        Self {
            language: language.and_then(LanguageCode::parse),
            title: sanitize_title(title),
            accessibility: TrackAccessibility::default(),
        }
    }

    pub fn with_accessibility(
        mut self,
        forced: bool,
        hearing_impaired: bool,
        visual_impaired: bool,
    ) -> Self {
        self.accessibility = TrackAccessibility {
            forced,
            hearing_impaired,
            visual_impaired,
        };
        self
    }

    pub fn language(&self) -> Option<&LanguageCode> {
        self.language.as_ref()
    }

    pub fn title(&self) -> Option<&str> {
        self.title.as_deref()
    }
}

/// True when a title contains a commentary keyword as a whole ASCII word, case-insensitively.
pub fn title_indicates_commentary(title: Option<&str>) -> bool {
    const KEYWORDS: &[&str] = &["commentary", "commentaries"];
    contains_title_keyword(title, KEYWORDS)
}

/// True when a title contains a dub keyword as a whole ASCII word, case-insensitively.
pub fn title_indicates_dub(title: Option<&str>) -> bool {
    const KEYWORDS: &[&str] = &["dub", "dubs", "dubbed", "dubbing"];
    contains_title_keyword(title, KEYWORDS)
}

fn contains_title_keyword(title: Option<&str>, keywords: &[&str]) -> bool {
    let Some(title) = title else {
        return false;
    };
    title
        .split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|token| !token.is_empty())
        .any(|token| {
            keywords
                .iter()
                .any(|keyword| token.eq_ignore_ascii_case(keyword))
        })
}

/// A pure audio-track description used to choose a sensible default when the viewer has no
/// remembered language for the item.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct AudioTrackCandidate {
    pub language: Option<LanguageCode>,
    pub title: Option<String>,
    pub is_default: bool,
    pub is_commentary: bool,
    pub is_dub: bool,
}

impl AudioTrackCandidate {
    /// Build a candidate from raw server strings. An unusable language becomes `None`, an unusable
    /// title is dropped, and commentary or dub flags are detected from title keywords.
    pub fn from_raw(language: Option<&str>, title: Option<&str>, is_default: bool) -> Self {
        let title = sanitize_title(title);
        Self {
            language: language.and_then(LanguageCode::parse),
            is_commentary: title_indicates_commentary(title.as_deref()),
            is_dub: title_indicates_dub(title.as_deref()),
            title,
            is_default,
        }
    }
}

fn is_clean_audio(track: &AudioTrackCandidate) -> bool {
    !track.is_commentary && !track.is_dub
}

/// Pick the first track matching `language`, preferring a non-commentary and non-dub track.
fn pick_matching_language(
    tracks: &[AudioTrackCandidate],
    language: &LanguageCode,
) -> Option<usize> {
    tracks
        .iter()
        .enumerate()
        .filter_map(|(index, track)| {
            let rank = language.preference(track.language.as_ref()?)?;
            Some((!is_clean_audio(track), rank, index))
        })
        .min()
        .map(|(_, _, index)| index)
}

/// Choose the default audio track for an item that has no remembered series language.
///
/// Order: the preferred language, then the original language, then the file's default track
/// (skipping commentary and dub tracks when another clean default or clean track exists). It never
/// assumes English when the file does not mark an English track as preferred by these rules.
/// Returns `None` only when `tracks` is empty.
pub fn choose_default_audio_fallback(
    tracks: &[AudioTrackCandidate],
    preferred: Option<&LanguageCode>,
    original: Option<&LanguageCode>,
) -> Option<usize> {
    if tracks.is_empty() {
        return None;
    }
    if let Some(index) = preferred.and_then(|preferred| pick_matching_language(tracks, preferred)) {
        return Some(index);
    }
    if let Some(index) = original.and_then(|original| pick_matching_language(tracks, original)) {
        return Some(index);
    }
    if let Some(index) = tracks
        .iter()
        .position(|track| track.is_default && is_clean_audio(track))
    {
        return Some(index);
    }
    if let Some(index) = tracks.iter().position(is_clean_audio) {
        return Some(index);
    }
    if let Some(index) = tracks.iter().position(|track| track.is_default) {
        return Some(index);
    }
    Some(0)
}

#[derive(Clone, Debug, Eq, PartialEq)]
struct StoredTrack {
    language: LanguageCode,
    title: Option<String>,
    accessibility: TrackAccessibility,
}

/// What is remembered for one series.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct SeriesLanguageEntry {
    audio: Option<StoredTrack>,
    subtitle: Option<StoredTrack>,
    subtitle_disabled: bool,
}

impl SeriesLanguageEntry {
    pub fn audio_language(&self) -> Option<&LanguageCode> {
        self.audio.as_ref().map(|track| &track.language)
    }

    pub fn subtitle_language(&self) -> Option<&LanguageCode> {
        self.subtitle.as_ref().map(|track| &track.language)
    }

    pub const fn subtitle_disabled(&self) -> bool {
        self.subtitle_disabled
    }

    fn is_empty(&self) -> bool {
        self.audio.is_none() && self.subtitle.is_none() && !self.subtitle_disabled
    }
}

/// The audio track to use for a new item of a remembered series.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum AudioChoice {
    /// Use the track at this index in the item's server-ordered track list.
    Track(usize),
    /// No remembered match: use the server default, and keep the entry unchanged.
    KeepDefault,
}

/// The subtitle track to use for a new item of a remembered series.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SubtitleChoice {
    Track(usize),
    /// The viewer last turned subtitles off for this series.
    Off,
    /// No remembered match: use the server default, and keep the entry unchanged.
    KeepDefault,
}

/// Why a write was skipped.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SkipReason {
    /// The item is not an episode of a series (for example, a movie).
    NoSeries,
    /// The series ID is not a valid GUID.
    InvalidSeriesId,
    /// The chosen track has no usable language code, so there is nothing to remember.
    NoLanguage,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum RecordOutcome {
    Stored,
    Skipped(SkipReason),
}

/// Plain persisted form of one entry. Strings are untrusted until [`SeriesLanguageMemory::from_records`]
/// validates them.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct SeriesLanguageRecord {
    pub series_id: String,
    pub audio_language: Option<String>,
    pub audio_title: Option<String>,
    pub subtitle_language: Option<String>,
    pub subtitle_title: Option<String>,
    pub subtitle_disabled: bool,
    pub audio_roles: TrackAccessibility,
    pub subtitle_roles: TrackAccessibility,
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
struct Slot {
    entry: SeriesLanguageEntry,
    last_recorded: u64,
}

/// Per-series language choices, bounded to [`MAX_SERIES_ENTRIES`].
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct SeriesLanguageMemory {
    entries: BTreeMap<SeriesId, Slot>,
    clock: u64,
}

/// Roles survive renamed and reordered tracks. Language alone cannot turn a
/// forced-signs choice into full subtitles, or dialogue into commentary.
fn pick_index(stored: &StoredTrack, tracks: &[TrackLanguage], audio: bool) -> Option<usize> {
    let commentary = title_indicates_commentary(stored.title.as_deref());
    let dubbed = title_indicates_dub(stored.title.as_deref());
    tracks
        .iter()
        .enumerate()
        .filter_map(|(index, track)| {
            if track.accessibility != stored.accessibility
                || (audio && title_indicates_commentary(track.title()) != commentary)
            {
                return None;
            }
            let rank = stored.language.preference(track.language.as_ref()?)?;
            let title_match = stored.title.is_some() && track.title == stored.title;
            let dub_mismatch = audio && title_indicates_dub(track.title()) != dubbed;
            Some((rank, !title_match, dub_mismatch, index))
        })
        .min()
        .map(|(_, _, _, index)| index)
}

impl SeriesLanguageMemory {
    /// Record the audio language the viewer chose for an episode.
    pub fn record_audio(&mut self, series: Option<&str>, track: &TrackLanguage) -> RecordOutcome {
        let id = match self.writable_series(series) {
            Ok(id) => id,
            Err(reason) => return RecordOutcome::Skipped(reason),
        };
        let Some(language) = track.language.clone() else {
            return RecordOutcome::Skipped(SkipReason::NoLanguage);
        };
        let stored = StoredTrack {
            language,
            title: track.title.clone(),
            accessibility: track.accessibility,
        };
        self.upsert(id, |entry| entry.audio = Some(stored));
        RecordOutcome::Stored
    }

    /// Record a subtitle track the viewer chose for an episode.
    pub fn record_subtitle(
        &mut self,
        series: Option<&str>,
        track: &TrackLanguage,
    ) -> RecordOutcome {
        let id = match self.writable_series(series) {
            Ok(id) => id,
            Err(reason) => return RecordOutcome::Skipped(reason),
        };
        let Some(language) = track.language.clone() else {
            return RecordOutcome::Skipped(SkipReason::NoLanguage);
        };
        let stored = StoredTrack {
            language,
            title: track.title.clone(),
            accessibility: track.accessibility,
        };
        self.upsert(id, |entry| {
            entry.subtitle = Some(stored);
            entry.subtitle_disabled = false;
        });
        RecordOutcome::Stored
    }

    /// Record that the viewer turned subtitles off for an episode.
    pub fn record_subtitles_off(&mut self, series: Option<&str>) -> RecordOutcome {
        let id = match self.writable_series(series) {
            Ok(id) => id,
            Err(reason) => return RecordOutcome::Skipped(reason),
        };
        self.upsert(id, |entry| {
            entry.subtitle = None;
            entry.subtitle_disabled = true;
        });
        RecordOutcome::Stored
    }

    /// Choose the audio track for a new item of `series`. Does not change the memory.
    pub fn choose_audio(&self, series: &str, tracks: &[TrackLanguage]) -> AudioChoice {
        self.entry_for(series)
            .and_then(|entry| entry.audio.as_ref())
            .and_then(|stored| pick_index(stored, tracks, true))
            .map_or(AudioChoice::KeepDefault, AudioChoice::Track)
    }

    /// Choose the subtitle track for a new item of `series`. Does not change the memory.
    pub fn choose_subtitle(&self, series: &str, tracks: &[TrackLanguage]) -> SubtitleChoice {
        let Some(entry) = self.entry_for(series) else {
            return SubtitleChoice::KeepDefault;
        };
        if entry.subtitle_disabled {
            return SubtitleChoice::Off;
        }
        entry
            .subtitle
            .as_ref()
            .and_then(|stored| pick_index(stored, tracks, false))
            .map_or(SubtitleChoice::KeepDefault, SubtitleChoice::Track)
    }

    pub fn entry_for(&self, series: &str) -> Option<&SeriesLanguageEntry> {
        let id = SeriesId::parse(series)?;
        self.entries.get(&id).map(|slot| &slot.entry)
    }

    /// Remove one series. Returns true if an entry was removed.
    pub fn remove(&mut self, series: &str) -> bool {
        SeriesId::parse(series).is_some_and(|id| self.entries.remove(&id).is_some())
    }

    /// Remove every entry (the settings action "clear all").
    pub fn clear(&mut self) {
        self.entries.clear();
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Persisted form, oldest recording first, so [`Self::from_records`] keeps the same eviction order.
    pub fn to_records(&self) -> Vec<SeriesLanguageRecord> {
        let mut slots: Vec<(&SeriesId, &Slot)> = self.entries.iter().collect();
        slots.sort_by_key(|(_, slot)| slot.last_recorded);
        slots
            .into_iter()
            .map(|(id, slot)| SeriesLanguageRecord {
                series_id: id.as_str().to_owned(),
                audio_language: slot.entry.audio_language().map(|c| c.as_str().to_owned()),
                audio_title: slot.entry.audio.as_ref().and_then(|t| t.title.clone()),
                subtitle_language: slot
                    .entry
                    .subtitle_language()
                    .map(|c| c.as_str().to_owned()),
                subtitle_title: slot.entry.subtitle.as_ref().and_then(|t| t.title.clone()),
                subtitle_disabled: slot.entry.subtitle_disabled,
                audio_roles: slot
                    .entry
                    .audio
                    .as_ref()
                    .map(|t| t.accessibility)
                    .unwrap_or_default(),
                subtitle_roles: slot
                    .entry
                    .subtitle
                    .as_ref()
                    .map(|t| t.accessibility)
                    .unwrap_or_default(),
            })
            .collect()
    }

    /// Convert to the Rust-owned settings model for profile persistence.
    pub fn to_settings_records(&self) -> Vec<SeriesLanguageSetting> {
        self.to_records()
            .into_iter()
            .map(|record| SeriesLanguageSetting {
                series_id: record.series_id,
                audio_language: record.audio_language,
                audio_title: record.audio_title,
                subtitle_language: record.subtitle_language,
                subtitle_title: record.subtitle_title,
                subtitle_disabled: record.subtitle_disabled,
                audio_roles: record.audio_roles,
                subtitle_roles: record.subtitle_roles,
            })
            .collect()
    }

    /// Restore from settings records, dropping invalid values through the same validation path
    /// used for imported records.
    pub fn from_settings_records<I>(records: I) -> Self
    where
        I: IntoIterator<Item = SeriesLanguageSetting>,
    {
        Self::from_records(records.into_iter().map(|record| SeriesLanguageRecord {
            series_id: record.series_id,
            audio_language: record.audio_language,
            audio_title: record.audio_title,
            subtitle_language: record.subtitle_language,
            subtitle_title: record.subtitle_title,
            subtitle_disabled: record.subtitle_disabled,
            audio_roles: record.audio_roles,
            subtitle_roles: record.subtitle_roles,
        }))
    }

    /// Rebuild the memory from records. Invalid records are dropped: bad series IDs, bad
    /// language codes, and entries with nothing to remember. If there are more than
    /// [`MAX_SERIES_ENTRIES`] valid records, the most recent ones are kept.
    pub fn from_records<I>(records: I) -> Self
    where
        I: IntoIterator<Item = SeriesLanguageRecord>,
    {
        let valid: Vec<(SeriesId, SeriesLanguageEntry)> = records
            .into_iter()
            .filter_map(|record| {
                let id = SeriesId::parse(&record.series_id)?;
                let audio = record
                    .audio_language
                    .as_deref()
                    .and_then(LanguageCode::parse)
                    .map(|language| StoredTrack {
                        language,
                        title: sanitize_title(record.audio_title.as_deref()),
                        accessibility: record.audio_roles,
                    });
                let subtitle_disabled = record.subtitle_disabled;
                let subtitle = if subtitle_disabled {
                    None
                } else {
                    record
                        .subtitle_language
                        .as_deref()
                        .and_then(LanguageCode::parse)
                        .map(|language| StoredTrack {
                            language,
                            title: sanitize_title(record.subtitle_title.as_deref()),
                            accessibility: record.subtitle_roles,
                        })
                };
                let entry = SeriesLanguageEntry {
                    audio,
                    subtitle,
                    subtitle_disabled,
                };
                (!entry.is_empty()).then_some((id, entry))
            })
            .collect();

        let skip = valid.len().saturating_sub(MAX_SERIES_ENTRIES);
        let mut memory = Self::default();
        for (id, entry) in valid.into_iter().skip(skip) {
            memory.clock = memory.clock.saturating_add(1);
            let last_recorded = memory.clock;
            memory.entries.insert(
                id,
                Slot {
                    entry,
                    last_recorded,
                },
            );
        }
        memory
    }

    fn writable_series(&self, series: Option<&str>) -> Result<SeriesId, SkipReason> {
        let raw = series.ok_or(SkipReason::NoSeries)?;
        SeriesId::parse(raw).ok_or(SkipReason::InvalidSeriesId)
    }

    fn upsert(&mut self, id: SeriesId, update: impl FnOnce(&mut SeriesLanguageEntry)) {
        self.clock = self.clock.saturating_add(1);
        let clock = self.clock;
        if !self.entries.contains_key(&id) && self.entries.len() >= MAX_SERIES_ENTRIES {
            let oldest = self
                .entries
                .iter()
                .min_by_key(|(_, slot)| slot.last_recorded)
                .map(|(key, _)| key.clone());
            if let Some(oldest) = oldest {
                self.entries.remove(&oldest);
            }
        }
        let slot = self.entries.entry(id).or_default();
        update(&mut slot.entry);
        slot.last_recorded = clock;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const EPISODE_1: &str = "0123456789abcdef0123456789abcdef";
    const EPISODE_2_HYPHENATED: &str = "01234567-89AB-CDEF-0123-456789ABCDEF";

    fn track(language: &str) -> TrackLanguage {
        TrackLanguage::from_raw(Some(language), None)
    }

    fn titled(language: &str, title: &str) -> TrackLanguage {
        TrackLanguage::from_raw(Some(language), Some(title))
    }

    #[test]
    fn series_id_accepts_plain_and_hyphenated_guids_in_any_case() {
        let plain = SeriesId::parse(EPISODE_1).expect("test entry must parse");
        let hyphen = SeriesId::parse(EPISODE_2_HYPHENATED).expect("test entry must parse");
        assert_eq!(plain, hyphen);
        assert_eq!(hyphen.as_str(), "0123456789abcdef0123456789abcdef");
    }

    #[test]
    fn series_id_rejects_names_paths_and_zero_guid() {
        assert!(SeriesId::parse("").is_none());
        assert!(SeriesId::parse("Breaking Bad").is_none());
        assert!(SeriesId::parse("../../etc/passwd").is_none());
        assert!(SeriesId::parse("0123456789abcdef0123456789abcdeg").is_none());
        assert!(SeriesId::parse("0123456789abcdef0123456789abcdef0").is_none());
        assert!(SeriesId::parse("00000000000000000000000000000000").is_none());
        assert!(SeriesId::parse("01234567_89ab-cdef-0123-456789abcdef").is_none());
    }

    #[test]
    fn registry_names_and_equivalences_cover_media_languages() {
        let mut total = 0;
        let mut native = 0;
        for language in isolang::languages() {
            let raw = language.to_639_3();
            if matches!(raw, "und" | "zxx") {
                continue;
            }
            let parsed = code(raw);
            let label = parsed.display_name();
            assert!(!label.trim().is_empty(), "{raw}");
            assert!(!label.chars().any(char::is_control), "{raw}");
            if let Some(short) = language.to_639_1() {
                assert!(parsed.matches(&code(short)), "{raw} and {short}");
            }
            if let Some(name) = language.to_autonym().filter(|s| !s.trim().is_empty()) {
                assert!(
                    label.to_lowercase().contains(&name.trim().to_lowercase()),
                    "{raw}"
                );
                native += 1;
            }
            total += 1;
        }
        println!("Named languages {total}, with autonyms {native}");
        assert!(total > 7000 && native > 100);
        assert!(code("wel").matches(&code("cy")));
        assert!(code("tib").matches(&code("bo")));
        assert!(code("pa").matches(&code("pan")));
        assert!(code("ja").display_name().contains("日本語"));
        assert_eq!(code("qzz").display_name(), "qzz");
    }

    #[test]
    fn script_and_region_survive_series_settings_and_rank_before_generic_tracks() {
        let mut memory = SeriesLanguageMemory::default();
        memory.record_audio(Some(EPISODE_1), &track("pt_BR"));
        memory.record_subtitle(Some(EPISODE_1), &track("zh-Hant-TW"));
        let settings = kattri_settings::Settings {
            series_languages: memory.to_settings_records(),
            ..Default::default()
        };
        let text = kattri_settings::to_toml_string(&settings).expect("valid track tags");
        let settings = kattri_settings::load_from_str(&text).expect("read track tags");
        let memory = SeriesLanguageMemory::from_settings_records(settings.series_languages);
        assert_eq!(
            memory.choose_audio(EPISODE_1, &[track("pt-PT"), track("por"), track("por-BR")]),
            AudioChoice::Track(2)
        );
        assert_eq!(
            memory.choose_subtitle(
                EPISODE_1,
                &[track("zh-Hans"), track("chi"), track("zho-Hant")]
            ),
            SubtitleChoice::Track(2)
        );
        assert_eq!(
            memory.choose_subtitle(EPISODE_1, &[track("zh-Hans")]),
            SubtitleChoice::KeepDefault
        );
        assert!(code("es-419").display_name().contains("419"));
        for invalid in [
            "und-US",
            "zxx",
            "en-",
            "ja--JP",
            "zh-1234",
            "en-US-GB",
            "en/US",
            "es-4190",
            "pa-\u{202e}",
        ] {
            assert!(LanguageCode::parse(invalid).is_none(), "{invalid:?}");
        }
    }

    #[test]
    fn language_codes_are_two_or_three_letters_in_lowercase() {
        assert_eq!(
            LanguageCode::parse("JPN").map(|c| c.as_str().to_owned()),
            Some("jpn".to_owned())
        );
        assert_eq!(
            LanguageCode::parse("en").map(|c| c.as_str().to_owned()),
            Some("en".to_owned())
        );
        assert!(LanguageCode::parse("japanese").is_none());
        assert!(LanguageCode::parse("j1").is_none());
        assert!(LanguageCode::parse("").is_none());
        assert!(LanguageCode::parse("  ").is_none());
    }

    #[test]
    fn titles_are_dropped_when_empty_or_control_characters_and_truncated() {
        assert_eq!(
            sanitize_title(Some("  Commentary ")),
            Some("Commentary".to_owned())
        );
        assert_eq!(sanitize_title(Some("   ")), None);
        assert_eq!(sanitize_title(Some("bad\u{0007}title")), None);
        assert_eq!(sanitize_title(None), None);
        let long = "x".repeat(MAX_TITLE_CHARS + 50);
        assert_eq!(
            sanitize_title(Some(&long)).map(|t| t.chars().count()),
            Some(MAX_TITLE_CHARS)
        );
    }

    #[test]
    fn episode_one_japanese_audio_is_used_for_episode_two() {
        let mut memory = SeriesLanguageMemory::default();
        let episode_one = [track("eng"), track("jpn")];
        assert_eq!(
            memory.record_audio(Some(EPISODE_1), &episode_one[1]),
            RecordOutcome::Stored
        );

        let episode_two = [track("eng"), track("jpn")];
        assert_eq!(
            memory.choose_audio(EPISODE_2_HYPHENATED, &episode_two),
            AudioChoice::Track(1)
        );
    }

    #[test]
    fn no_match_keeps_the_default_and_leaves_the_entry_unchanged() {
        let mut memory = SeriesLanguageMemory::default();
        memory.record_audio(Some(EPISODE_1), &track("jpn"));
        let before = memory.clone();

        let tracks = [track("eng"), track("fre")];
        assert_eq!(
            memory.choose_audio(EPISODE_1, &tracks),
            AudioChoice::KeepDefault
        );
        assert_eq!(
            memory.choose_subtitle(EPISODE_1, &tracks),
            SubtitleChoice::KeepDefault
        );
        assert_eq!(memory, before);
    }

    #[test]
    fn subtitles_off_is_remembered_and_applied() {
        let mut memory = SeriesLanguageMemory::default();
        assert_eq!(
            memory.record_subtitles_off(Some(EPISODE_1)),
            RecordOutcome::Stored
        );
        let entry = memory.entry_for(EPISODE_1).expect("test entry must parse");
        assert!(entry.subtitle_disabled());
        assert!(entry.subtitle_language().is_none());

        let tracks = [track("eng")];
        assert_eq!(
            memory.choose_subtitle(EPISODE_2_HYPHENATED, &tracks),
            SubtitleChoice::Off
        );
    }

    #[test]
    fn choosing_a_subtitle_again_re_enables_subtitles() {
        let mut memory = SeriesLanguageMemory::default();
        memory.record_subtitles_off(Some(EPISODE_1));
        memory.record_subtitle(Some(EPISODE_1), &track("eng"));

        let tracks = [track("eng")];
        assert_eq!(
            memory.choose_subtitle(EPISODE_1, &tracks),
            SubtitleChoice::Track(0)
        );
        assert!(
            !memory
                .entry_for(EPISODE_1)
                .expect("test entry must parse")
                .subtitle_disabled()
        );
    }

    #[test]
    fn remembered_roles_survive_restart_reordering_and_renaming() {
        let mut memory = SeriesLanguageMemory::default();
        let audio = titled("eng", "Narrated").with_accessibility(false, false, true);
        let signs = titled("eng", "Signs").with_accessibility(true, false, false);
        memory.record_audio(Some(EPISODE_1), &audio);
        memory.record_subtitle(Some(EPISODE_1), &signs);
        let mut restored =
            SeriesLanguageMemory::from_settings_records(memory.to_settings_records());
        let plain = track("en");
        let sdh = track("en").with_accessibility(false, true, false);
        assert_eq!(
            restored.choose_subtitle(EPISODE_1, &[plain.clone(), sdh.clone()]),
            SubtitleChoice::KeepDefault
        );
        assert_eq!(
            restored.choose_subtitle(EPISODE_1, &[plain.clone(), sdh.clone(), signs]),
            SubtitleChoice::Track(2)
        );
        assert_eq!(
            restored.choose_audio(
                EPISODE_1,
                &[
                    plain.clone(),
                    track("en").with_accessibility(false, false, true)
                ]
            ),
            AudioChoice::Track(1)
        );
        restored.record_audio(Some(EPISODE_1), &plain);
        restored.record_subtitle(Some(EPISODE_1), &sdh);
        let restored = SeriesLanguageMemory::from_settings_records(restored.to_settings_records());
        assert_eq!(
            restored.choose_audio(EPISODE_1, &[titled("en", "Commentary"), plain.clone()]),
            AudioChoice::Track(1)
        );
        assert_eq!(
            restored.choose_subtitle(EPISODE_1, &[plain, sdh]),
            SubtitleChoice::Track(1)
        );
    }

    #[test]
    fn same_language_tie_breaks_on_the_stored_title() {
        let mut memory = SeriesLanguageMemory::default();
        let commentary = titled("eng", "Director Commentary");
        memory.record_audio(Some(EPISODE_1), &commentary);

        let tracks = [
            titled("eng", "Full Cast"),
            titled("eng", "Director Commentary"),
        ];
        assert_eq!(
            memory.choose_audio(EPISODE_1, &tracks),
            AudioChoice::Track(1)
        );
    }

    #[test]
    fn same_language_without_a_title_match_uses_server_order() {
        let mut memory = SeriesLanguageMemory::default();
        memory.record_audio(Some(EPISODE_1), &titled("eng", "Old Title"));

        let tracks = [
            track("jpn"),
            titled("eng", "New Title"),
            titled("eng", "Other"),
        ];
        assert_eq!(
            memory.choose_audio(EPISODE_1, &tracks),
            AudioChoice::Track(1)
        );
    }

    #[test]
    fn movies_and_invalid_series_ids_do_not_write() {
        let mut memory = SeriesLanguageMemory::default();
        assert_eq!(
            memory.record_audio(None, &track("jpn")),
            RecordOutcome::Skipped(SkipReason::NoSeries)
        );
        assert_eq!(
            memory.record_subtitles_off(None),
            RecordOutcome::Skipped(SkipReason::NoSeries)
        );
        assert_eq!(
            memory.record_subtitle(Some("not-a-guid"), &track("eng")),
            RecordOutcome::Skipped(SkipReason::InvalidSeriesId)
        );
        assert!(memory.is_empty());
    }

    #[test]
    fn missing_language_writes_nothing_for_that_track_type() {
        let mut memory = SeriesLanguageMemory::default();
        let unknown = TrackLanguage::from_raw(None, Some("Unlabelled"));
        assert_eq!(
            memory.record_audio(Some(EPISODE_1), &unknown),
            RecordOutcome::Skipped(SkipReason::NoLanguage)
        );
        assert_eq!(
            memory.record_subtitle(Some(EPISODE_1), &unknown),
            RecordOutcome::Skipped(SkipReason::NoLanguage)
        );
        assert!(memory.is_empty());
    }

    #[test]
    fn audio_and_subtitle_memories_are_independent() {
        let mut memory = SeriesLanguageMemory::default();
        memory.record_audio(Some(EPISODE_1), &track("jpn"));
        let entry = memory.entry_for(EPISODE_1).expect("test entry must parse");
        assert_eq!(
            entry.audio_language().map(LanguageCode::as_str),
            Some("jpn")
        );
        assert!(entry.subtitle_language().is_none());
        assert!(!entry.subtitle_disabled());
        assert_eq!(
            memory.choose_subtitle(EPISODE_1, &[track("eng")]),
            SubtitleChoice::KeepDefault
        );
    }

    #[test]
    fn remove_and_clear_work() {
        let mut memory = SeriesLanguageMemory::default();
        memory.record_audio(Some(EPISODE_1), &track("jpn"));
        memory.record_audio(Some(EPISODE_2_HYPHENATED), &track("eng"));
        assert_eq!(memory.len(), 1);
        assert!(memory.remove(EPISODE_1));
        assert!(!memory.remove(EPISODE_1));
        memory.record_audio(Some(EPISODE_1), &track("jpn"));
        memory.clear();
        assert!(memory.is_empty());
    }

    #[test]
    fn size_is_bounded_and_the_least_recent_series_is_evicted() {
        let mut memory = SeriesLanguageMemory::default();
        let ids: Vec<String> = (0..MAX_SERIES_ENTRIES + 10)
            .map(|index| format!("{:032x}", index + 1))
            .collect();
        for id in &ids {
            memory.record_audio(Some(id), &track("eng"));
        }
        assert_eq!(memory.len(), MAX_SERIES_ENTRIES);
        assert!(memory.entry_for(&ids[0]).is_none());
        assert!(memory.entry_for(&ids[9]).is_none());
        assert!(memory.entry_for(&ids[10]).is_some());
        assert!(
            memory
                .entry_for(ids.last().map_or("", String::as_str))
                .is_some()
        );
    }

    #[test]
    fn records_round_trip_exactly() {
        let mut memory = SeriesLanguageMemory::default();
        memory.record_audio(Some(EPISODE_1), &titled("jpn", "Original"));
        memory.record_subtitle(Some(EPISODE_1), &track("eng"));
        memory.record_subtitles_off(Some(EPISODE_2_HYPHENATED));

        let records = memory.to_records();
        let restored = SeriesLanguageMemory::from_records(records.clone());
        assert_eq!(restored.to_records(), records);
        assert_eq!(
            restored.choose_audio(EPISODE_1, &[track("eng"), titled("jpn", "Original")]),
            AudioChoice::Track(1)
        );
        assert_eq!(
            restored.choose_subtitle(EPISODE_2_HYPHENATED, &[track("eng")]),
            SubtitleChoice::Off
        );
    }

    #[test]
    fn settings_records_round_trip_audio_subtitle_and_disabled_choice() {
        let mut memory = SeriesLanguageMemory::default();
        memory.record_audio(Some(EPISODE_1), &titled("jpn", "Original"));
        memory.record_subtitle(Some(EPISODE_1), &titled("eng", "English"));
        memory.record_subtitles_off(Some(EPISODE_2_HYPHENATED));

        let settings = kattri_settings::Settings {
            series_languages: memory.to_settings_records(),
            ..kattri_settings::Settings::default()
        };
        let text = kattri_settings::to_toml_string(&settings).expect("settings memory serializes");
        let loaded = kattri_settings::load_from_str(&text).expect("settings memory loads");
        let restored = SeriesLanguageMemory::from_settings_records(loaded.series_languages);

        assert_eq!(restored.to_records(), memory.to_records());
    }

    #[test]
    fn invalid_persisted_records_are_dropped() {
        let records = vec![
            SeriesLanguageRecord {
                series_id: "not-a-guid".to_owned(),
                audio_language: Some("jpn".to_owned()),
                ..Default::default()
            },
            SeriesLanguageRecord {
                series_id: EPISODE_1.to_owned(),
                audio_language: Some("japanese".to_owned()),
                ..Default::default()
            },
            SeriesLanguageRecord {
                series_id: EPISODE_2_HYPHENATED.to_owned(),
                audio_language: Some("eng".to_owned()),
                audio_title: Some("bad\u{0001}".to_owned()),
                ..Default::default()
            },
        ];
        let memory = SeriesLanguageMemory::from_records(records);
        assert_eq!(memory.len(), 1);
        let entry = memory
            .entry_for(EPISODE_2_HYPHENATED)
            .expect("test entry must parse");
        assert_eq!(
            entry.audio_language().map(LanguageCode::as_str),
            Some("eng")
        );
    }

    #[test]
    fn loading_more_records_than_the_bound_keeps_the_most_recent() {
        let records: Vec<SeriesLanguageRecord> = (0..MAX_SERIES_ENTRIES + 5)
            .map(|index| SeriesLanguageRecord {
                series_id: format!("{:032x}", index + 1),
                audio_language: Some("eng".to_owned()),
                ..Default::default()
            })
            .collect();
        let memory = SeriesLanguageMemory::from_records(records);
        assert_eq!(memory.len(), MAX_SERIES_ENTRIES);
        assert!(memory.entry_for(&format!("{:032x}", 1)).is_none());
        assert!(
            memory
                .entry_for(&format!("{:032x}", MAX_SERIES_ENTRIES + 5))
                .is_some()
        );
    }

    #[test]
    fn disabled_record_ignores_a_stored_subtitle_language() {
        let memory = SeriesLanguageMemory::from_records(vec![SeriesLanguageRecord {
            series_id: EPISODE_1.to_owned(),
            subtitle_language: Some("eng".to_owned()),
            subtitle_disabled: true,
            ..Default::default()
        }]);
        let entry = memory.entry_for(EPISODE_1).expect("test entry must parse");
        assert!(entry.subtitle_disabled());
        assert!(entry.subtitle_language().is_none());
    }

    fn code(raw: &str) -> LanguageCode {
        LanguageCode::parse(raw).expect("test language code must parse")
    }

    fn candidate(
        language: Option<&str>,
        title: Option<&str>,
        is_default: bool,
        is_commentary: bool,
        is_dub: bool,
    ) -> AudioTrackCandidate {
        AudioTrackCandidate {
            language: language.map(code),
            title: title.map(str::to_owned),
            is_default,
            is_commentary,
            is_dub,
        }
    }

    #[test]
    fn iso639_codes_canonicalize_and_match_across_forms() {
        let pairs: &[(&str, &[&str])] = &[
            ("eng", &["en", "eng"]),
            ("ukr", &["uk", "ukr"]),
            ("nld", &["nl", "nld", "dut"]),
            ("deu", &["de", "deu", "ger"]),
            ("fra", &["fr", "fra", "fre"]),
            ("spa", &["es", "spa"]),
            ("ita", &["it", "ita"]),
            ("por", &["pt", "por"]),
            ("pol", &["pl", "pol"]),
            ("tur", &["tr", "tur"]),
            ("swe", &["sv", "swe"]),
            ("ces", &["cs", "ces", "cze"]),
            ("jpn", &["ja", "jpn"]),
            ("kor", &["ko", "kor"]),
            ("zho", &["zh", "zho", "chi"]),
            ("rus", &["ru", "rus"]),
            ("ara", &["ar", "ara"]),
            ("hin", &["hi", "hin"]),
            ("tha", &["th", "tha"]),
            ("vie", &["vi", "vie"]),
            ("ind", &["id", "ind"]),
            ("ron", &["ro", "ron", "rum"]),
            ("hun", &["hu", "hun"]),
            ("ell", &["el", "ell", "gre"]),
            ("fin", &["fi", "fin"]),
            ("dan", &["da", "dan"]),
            ("nor", &["no", "nor", "nob", "nno"]),
            ("heb", &["he", "heb"]),
            ("bul", &["bg", "bul"]),
            ("hrv", &["hr", "hrv"]),
            ("slk", &["sk", "slk", "slo"]),
            ("srp", &["sr", "srp"]),
            ("cat", &["ca", "cat"]),
            ("msa", &["ms", "msa", "may"]),
            ("tam", &["ta", "tam"]),
            ("tel", &["te", "tel"]),
            ("ben", &["bn", "ben"]),
            ("fas", &["fa", "fas", "per"]),
        ];

        for &(canonical, codes) in pairs {
            let expected = code(canonical);
            assert_eq!(expected.canonical_iso639_2(), canonical);
            for &raw in codes {
                let parsed = code(raw);
                assert_eq!(
                    parsed.canonical_iso639_2(),
                    canonical,
                    "{raw} should canonicalize to {canonical}"
                );
                assert!(parsed.matches(&expected), "{raw} should match {canonical}");
            }
            assert!(code(codes[0]).matches(&code(canonical)));
        }

        let unknown = code("xyz");
        assert_eq!(unknown.canonical_iso639_2(), "xyz");
        assert!(unknown.matches(&code("xyz")));
        assert!(!unknown.matches(&code("abc")));
        assert!(!unknown.matches(&code("en")));
        assert!(!code("en").matches(&code("de")));
    }

    #[test]
    fn supported_languages_have_unique_valid_entries_and_cover_the_table() {
        assert!(SUPPORTED_TRACK_LANGUAGES.len() >= 33);
        let mut canonical_codes: Vec<&str> = SUPPORTED_TRACK_LANGUAGES
            .iter()
            .map(|&(canonical, _)| canonical)
            .collect();
        for &(canonical, name) in SUPPORTED_TRACK_LANGUAGES {
            assert_eq!(canonical.len(), 3);
            assert!(canonical.bytes().all(|byte| byte.is_ascii_lowercase()));
            assert!(!name.trim().is_empty());
            assert!(!name.chars().any(char::is_control));
            let parsed = code(canonical);
            assert_eq!(parsed.as_str(), canonical);
            assert_eq!(parsed.canonical_iso639_2(), canonical);
        }
        let total = canonical_codes.len();
        canonical_codes.sort_unstable();
        canonical_codes.dedup();
        assert_eq!(canonical_codes.len(), total);

        let mut table_codes: Vec<&str> = ISO639_EQUIVALENCES
            .iter()
            .map(|&(canonical, _)| canonical)
            .collect();
        table_codes.sort_unstable();
        assert_eq!(table_codes, canonical_codes);

        for &(canonical, aliases) in ISO639_EQUIVALENCES {
            assert!(aliases.contains(&canonical));
            for &alias in aliases {
                let parsed = code(alias);
                assert_eq!(parsed.canonical_iso639_2(), canonical);
                assert!(parsed.matches(&code(canonical)));
            }
        }
    }

    #[test]
    fn pick_index_matches_equivalent_iso639_codes_and_keeps_stored_form() {
        let mut memory = SeriesLanguageMemory::default();
        memory.record_audio(Some(EPISODE_1), &track("uk"));
        assert_eq!(
            memory
                .entry_for(EPISODE_1)
                .and_then(|entry| entry.audio_language())
                .map(LanguageCode::as_str),
            Some("uk")
        );
        assert_eq!(
            memory.choose_audio(EPISODE_2_HYPHENATED, &[track("eng"), track("ukr")]),
            AudioChoice::Track(1)
        );

        memory.record_audio(Some(EPISODE_1), &track("dut"));
        assert_eq!(
            memory.choose_audio(EPISODE_1, &[track("eng"), track("nld")]),
            AudioChoice::Track(1)
        );
        assert_eq!(
            memory.choose_audio(EPISODE_1, &[track("eng"), track("nl")]),
            AudioChoice::Track(1)
        );

        memory.record_audio(Some(EPISODE_1), &track("ger"));
        assert_eq!(
            memory.choose_audio(EPISODE_1, &[track("deu")]),
            AudioChoice::Track(0)
        );
        assert_eq!(
            memory.choose_audio(EPISODE_1, &[track("de")]),
            AudioChoice::Track(0)
        );

        memory.record_subtitle(Some(EPISODE_1), &titled("fre", "VF"));
        assert_eq!(
            memory.choose_subtitle(
                EPISODE_2_HYPHENATED,
                &[titled("fra", "Other"), titled("fra", "VF")]
            ),
            SubtitleChoice::Track(1)
        );
    }

    #[test]
    fn persisted_records_with_iso639_aliases_match_equivalent_track_codes() {
        let memory = SeriesLanguageMemory::from_records(vec![SeriesLanguageRecord {
            series_id: EPISODE_1.to_owned(),
            audio_language: Some("dut".to_owned()),
            audio_title: Some("Original".to_owned()),
            subtitle_language: Some("uk".to_owned()),
            ..Default::default()
        }]);

        assert_eq!(
            memory.choose_audio(
                EPISODE_2_HYPHENATED,
                &[track("eng"), titled("nl", "Original")]
            ),
            AudioChoice::Track(1)
        );
        assert_eq!(
            memory.choose_subtitle(EPISODE_2_HYPHENATED, &[track("eng"), track("ukr")]),
            SubtitleChoice::Track(1)
        );
        assert_eq!(
            memory.to_records()[0].audio_language.as_deref(),
            Some("dut")
        );
    }

    #[test]
    fn default_audio_fallback_prefers_preferred_language_then_original() {
        let tracks = [
            candidate(Some("eng"), None, true, false, false),
            candidate(Some("jpn"), None, false, false, false),
            candidate(Some("fre"), None, false, false, false),
        ];

        assert_eq!(
            choose_default_audio_fallback(&tracks, Some(&code("jpn")), Some(&code("eng"))),
            Some(1)
        );
        assert_eq!(
            choose_default_audio_fallback(&tracks, Some(&code("ja")), Some(&code("eng"))),
            Some(1)
        );
        assert_eq!(
            choose_default_audio_fallback(&tracks, Some(&code("de")), Some(&code("fr"))),
            Some(2)
        );
        assert_eq!(
            choose_default_audio_fallback(&tracks, Some(&code("de")), None),
            Some(0)
        );
        assert_eq!(choose_default_audio_fallback(&[], None, None), None);
    }

    #[test]
    fn default_audio_fallback_matches_preferred_and_original_across_iso639_codes() {
        let tracks = [
            candidate(Some("eng"), None, true, false, false),
            candidate(Some("nl"), None, false, false, false),
            candidate(Some("ukr"), None, false, false, false),
        ];
        assert_eq!(
            choose_default_audio_fallback(&tracks, Some(&code("dut")), None),
            Some(1)
        );
        assert_eq!(
            choose_default_audio_fallback(&tracks, None, Some(&code("uk"))),
            Some(2)
        );
        assert_eq!(
            choose_default_audio_fallback(&tracks, Some(&code("ger")), Some(&code("uk"))),
            Some(2)
        );
    }

    #[test]
    fn default_audio_fallback_prefers_clean_tracks_within_a_matching_language() {
        let preferred_flagged = [
            candidate(Some("eng"), Some("Director Commentary"), false, true, false),
            candidate(Some("eng"), Some("Main"), false, false, false),
            candidate(Some("jpn"), None, true, false, false),
        ];
        assert_eq!(
            choose_default_audio_fallback(&preferred_flagged, Some(&code("en")), None),
            Some(1)
        );

        let dub_first = [
            candidate(Some("fre"), Some("French Dub"), false, false, true),
            candidate(Some("fra"), Some("Original"), false, false, false),
        ];
        assert_eq!(
            choose_default_audio_fallback(&dub_first, Some(&code("fr")), None),
            Some(1)
        );

        let original_flagged = [
            candidate(Some("jpn"), Some("Japanese Dub"), false, false, true),
            candidate(Some("jpn"), None, false, false, false),
        ];
        assert_eq!(
            choose_default_audio_fallback(&original_flagged, Some(&code("de")), Some(&code("ja"))),
            Some(1)
        );

        let only_flagged_match = [
            candidate(Some("eng"), Some("Director Commentary"), false, true, false),
            candidate(Some("jpn"), None, false, false, false),
        ];
        assert_eq!(
            choose_default_audio_fallback(&only_flagged_match, Some(&code("en")), None),
            Some(0)
        );
    }

    #[test]
    fn default_audio_fallback_respects_file_default_instead_of_assuming_english() {
        let tracks = [
            candidate(Some("eng"), None, false, false, false),
            candidate(Some("fre"), None, true, false, false),
        ];
        assert_eq!(choose_default_audio_fallback(&tracks, None, None), Some(1));

        let tracks = [
            candidate(Some("eng"), None, true, false, false),
            candidate(Some("fre"), None, false, false, false),
        ];
        assert_eq!(choose_default_audio_fallback(&tracks, None, None), Some(0));
    }

    #[test]
    fn default_audio_fallback_skips_flagged_defaults_when_a_clean_track_exists() {
        let commentary_default = [
            candidate(Some("eng"), Some("Director Commentary"), true, true, false),
            candidate(Some("jpn"), None, false, false, false),
        ];
        assert_eq!(
            choose_default_audio_fallback(&commentary_default, None, None),
            Some(1)
        );

        let dub_default = [
            candidate(Some("eng"), Some("English Dub"), true, false, true),
            candidate(Some("fre"), None, false, false, false),
        ];
        assert_eq!(
            choose_default_audio_fallback(&dub_default, None, None),
            Some(1)
        );

        let clean_default = [
            candidate(Some("eng"), Some("Commentary"), true, true, false),
            candidate(Some("fre"), None, true, false, false),
        ];
        assert_eq!(
            choose_default_audio_fallback(&clean_default, None, None),
            Some(1)
        );

        let no_default_flags = [
            candidate(Some("eng"), Some("English Dub"), false, false, true),
            candidate(Some("jpn"), None, false, false, false),
        ];
        assert_eq!(
            choose_default_audio_fallback(&no_default_flags, None, None),
            Some(1)
        );

        let all_flagged = [
            candidate(Some("eng"), Some("Commentary"), true, true, false),
            candidate(Some("jpn"), Some("Japanese Dub"), false, false, true),
        ];
        assert_eq!(
            choose_default_audio_fallback(&all_flagged, None, None),
            Some(0)
        );
    }

    #[test]
    fn audio_track_candidates_detect_commentary_and_dub_keywords_safely() {
        let commentary =
            AudioTrackCandidate::from_raw(Some("EN"), Some("  Director's Commentary  "), true);
        assert_eq!(
            commentary.language.as_ref().map(LanguageCode::as_str),
            Some("en")
        );
        assert_eq!(commentary.title.as_deref(), Some("Director's Commentary"));
        assert!(commentary.is_default);
        assert!(commentary.is_commentary);
        assert!(!commentary.is_dub);

        for title in ["English Dub", "DUB", "Dubbed (Spanish)", "Audio dubbing"] {
            assert!(
                AudioTrackCandidate::from_raw(Some("eng"), Some(title), false).is_dub,
                "{title}"
            );
        }
        for title in ["Dublin", "Documentary", "Main Audio", "Dubln"] {
            let parsed = AudioTrackCandidate::from_raw(Some("eng"), Some(title), false);
            assert!(!parsed.is_dub, "{title}");
        }
        for title in ["Commentary", "Audio commentaries", "Commentary Track"] {
            assert!(title_indicates_commentary(Some(title)), "{title}");
        }
        assert!(title_indicates_commentary(Some("Dublin Commentary Club")));
        assert!(!title_indicates_commentary(None));
        assert!(!title_indicates_dub(None));
        assert!(!title_indicates_dub(Some("")));

        let unusable =
            AudioTrackCandidate::from_raw(Some("japanese"), Some("bad\u{0007}title"), false);
        assert!(unusable.language.is_none());
        assert!(unusable.title.is_none());
        assert!(!unusable.is_commentary);
        assert!(!unusable.is_dub);
        assert!(!unusable.is_default);
    }
}
