//! Remembered series languages (M2-10). The Playback page links here. The list shows each
//! series that has a remembered audio or subtitle language, with a delete button per series
//! and one clear-all.
//!
//! The memory stores no series name, so a series is shown by its Jellyfin ID. Rows are built
//! by a pure function so their text and order are tested without egui.

use super::{ui_text, ui_text_args};
use egui::{RichText, Ui};
use kattri_client_core::language_memory::{SeriesLanguageMemory, SeriesLanguageRecord};
use kattri_client_core::segments::SegmentKind;
use kattri_i18n::ids;
use kattri_settings::schema::SeriesSkipOverrideSetting;
use kattri_settings::schema::SeriesVersionPreferenceSetting;

use crate::app::KattriApp;
use crate::theme::Palette;
use crate::ui::settings::{finish_page, muted};
use crate::ui::skip_overrides::{SkipChoice, choice_from_setting};

/// One line of the list.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct SeriesRow {
    pub(crate) series_id: String,
    pub(crate) summary: String,
}

/// Rows for the list, most recently recorded first. `records` is oldest first, as
/// `SeriesLanguageMemory::to_records` returns it.
pub(crate) fn series_rows(records: &[SeriesLanguageRecord]) -> Vec<SeriesRow> {
    records
        .iter()
        .rev()
        .map(|record| SeriesRow {
            series_id: record.series_id.clone(),
            summary: summary(record),
        })
        .collect()
}

fn summary(record: &SeriesLanguageRecord) -> String {
    let name = |tag: Option<&str>| {
        tag.and_then(kattri_client_core::LanguageCode::parse)
            .map_or_else(
                || ui_text(ids::MEMORY_LANGUAGE_DEFAULT).to_owned(),
                |code| code.display_name(),
            )
    };
    let audio = name(record.audio_language.as_deref());
    let subtitles = if record.subtitle_disabled {
        ui_text(ids::MEMORY_LANGUAGE_OFF).to_owned()
    } else {
        name(record.subtitle_language.as_deref())
    };
    ui_text_args(
        ids::MEMORY_SUMMARY,
        &[("audio", &audio), ("subtitles", &subtitles)],
    )
}

/// One line of the remembered-episode-versions list.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct VersionRow {
    pub(crate) server_id: String,
    pub(crate) profile: String,
    pub(crate) series_id: String,
    pub(crate) summary: String,
}

/// Rows for the remembered-version list, most recently recorded first. `records` is oldest
/// first, as the settings vector is kept.
pub(crate) fn version_rows(records: &[SeriesVersionPreferenceSetting]) -> Vec<VersionRow> {
    records
        .iter()
        .rev()
        .map(|record| VersionRow {
            server_id: record.server_id.clone(),
            profile: record.profile.clone(),
            series_id: record.series_id.clone(),
            summary: record.version_name.clone(),
        })
        .collect()
}

/// Removes one listed version record. Returns whether anything was removed.
pub(crate) fn remove_version_record(
    records: &mut Vec<SeriesVersionPreferenceSetting>,
    row: &VersionRow,
) -> bool {
    let before = records.len();
    records.retain(|record| {
        !(record.server_id == row.server_id
            && record.profile == row.profile
            && record.series_id == row.series_id)
    });
    records.len() != before
}

/// One line of the per-show skip rules list.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct SkipRow {
    pub(crate) server_id: String,
    pub(crate) profile: String,
    pub(crate) series_id: String,
    pub(crate) intro: SkipChoice,
    pub(crate) credits: SkipChoice,
    pub(crate) summary: String,
}

fn same_skip_scope(record: &SeriesSkipOverrideSetting, row: &SkipRow) -> bool {
    record.server_id == row.server_id
        && record.profile == row.profile
        && record.series_id == row.series_id
}

/// Rows for the skip-rules list, most recently recorded first. `records` is oldest first, as
/// the settings vector is kept.
pub(crate) fn skip_rows(records: &[SeriesSkipOverrideSetting]) -> Vec<SkipRow> {
    records
        .iter()
        .rev()
        .map(|record| {
            let intro = choice_from_setting(&record.intro);
            let credits = choice_from_setting(&record.credits);
            SkipRow {
                server_id: record.server_id.clone(),
                profile: record.profile.clone(),
                series_id: record.series_id.clone(),
                intro,
                credits,
                summary: format!("Intro: {} · Credits: {}", intro.label(), credits.label()),
            }
        })
        .collect()
}

/// Sets one kind's choice on the row's record. Returns whether the record changed.
pub(crate) fn set_skip_choice(
    records: &mut [SeriesSkipOverrideSetting],
    row: &SkipRow,
    kind: SegmentKind,
    choice: SkipChoice,
) -> bool {
    let Some(record) = records
        .iter_mut()
        .find(|record| same_skip_scope(record, row))
    else {
        return false;
    };
    let slot = match kind {
        SegmentKind::Intro => &mut record.intro,
        SegmentKind::Outro => &mut record.credits,
        _ => return false,
    };
    if *slot == choice.as_setting() {
        return false;
    }
    *slot = choice.as_setting().to_owned();
    true
}

/// Removes one listed skip record. Returns whether anything was removed.
pub(crate) fn remove_skip_record(
    records: &mut Vec<SeriesSkipOverrideSetting>,
    row: &SkipRow,
) -> bool {
    let before = records.len();
    records.retain(|record| !same_skip_scope(record, row));
    records.len() != before
}

/// Drops records that carry no decision and no prompt history, as the write path requires.
pub(crate) fn normalize_skip_records(records: &mut Vec<SeriesSkipOverrideSetting>) {
    records.retain(|record| {
        record.intro != kattri_settings::schema::SKIP_CHOICE_ASK
            || record.credits != kattri_settings::schema::SKIP_CHOICE_ASK
            || record.intro_prompted
            || record.credits_prompted
    });
}

pub(crate) fn series_memory_page(ui: &mut Ui, app: &mut KattriApp, colors: Palette) {
    let before = app.settings.settings().clone();
    let mut memory = SeriesLanguageMemory::from_settings_records(
        app.settings.settings().series_languages.clone(),
    );
    let rows = series_rows(&memory.to_records());
    if rows.is_empty() {
        muted(ui, colors, ui_text(ids::MEMORY_EMPTY), 14.0);
    } else {
        muted(ui, colors, ui_text(ids::MEMORY_HELP), 12.0);
        ui.add_space(10.0);
        for row in &rows {
            ui.push_id(&row.series_id, |ui| {
                ui.horizontal(|ui| {
                    ui.vertical(|ui| {
                        ui.label(RichText::new(&row.summary).color(colors.text));
                        muted(
                            ui,
                            colors,
                            &ui_text_args(
                                ids::MEMORY_SERIES,
                                &[("series_id", &row.series_id.to_string())],
                            ),
                            12.0,
                        );
                    });
                    if ui.button(ui_text(ids::MEMORY_BUTTON_DELETE)).clicked() {
                        memory.remove(&row.series_id);
                    }
                });
            });
            ui.add_space(8.0);
        }
        ui.add_space(4.0);
        if ui.button(ui_text(ids::MEMORY_BUTTON_CLEAR_ALL)).clicked() {
            memory.clear();
        }
    }

    let updated = memory.to_settings_records();
    if updated != app.settings.settings().series_languages {
        app.settings.settings_mut().series_languages = updated;
    }

    ui.add_space(14.0);
    muted(ui, colors, "Episode versions", 12.0);
    let mut versions = app.settings.settings().series_version_preferences.clone();
    let version_rows = version_rows(&versions);
    if version_rows.is_empty() {
        muted(ui, colors, "No remembered episode versions.", 12.0);
    } else {
        ui.add_space(10.0);
        for row in &version_rows {
            ui.push_id((&row.server_id, &row.profile, &row.series_id), |ui| {
                ui.horizontal(|ui| {
                    ui.vertical(|ui| {
                        ui.label(RichText::new(&row.summary).color(colors.text));
                        muted(
                            ui,
                            colors,
                            &format!("Series {} · {}", row.series_id, row.profile),
                            12.0,
                        );
                    });
                    if ui.button(ui_text(ids::MEMORY_BUTTON_DELETE)).clicked() {
                        remove_version_record(&mut versions, row);
                    }
                });
            });
            ui.add_space(8.0);
        }
        ui.add_space(4.0);
        if ui.button(ui_text(ids::MEMORY_BUTTON_CLEAR_ALL)).clicked() {
            versions.clear();
        }
    }
    if versions != app.settings.settings().series_version_preferences {
        app.settings.settings_mut().series_version_preferences = versions;
    }

    ui.add_space(14.0);
    muted(ui, colors, "Skip rules", 12.0);
    muted(
        ui,
        colors,
        "A show's choice beats the global skip switches for that show.",
        12.0,
    );
    let mut skip_records = app.settings.settings().series_skip_overrides.clone();
    let rule_rows = skip_rows(&skip_records);
    if rule_rows.is_empty() {
        muted(ui, colors, "No per-show skip rules.", 12.0);
    } else {
        ui.add_space(10.0);
        for row in &rule_rows {
            ui.push_id((&row.server_id, &row.profile, &row.series_id), |ui| {
                ui.horizontal(|ui| {
                    ui.vertical(|ui| {
                        ui.label(RichText::new(&row.summary).color(colors.text));
                        muted(
                            ui,
                            colors,
                            &format!("Series {} · {}", row.series_id, row.profile),
                            12.0,
                        );
                    });
                    for (label, kind, current) in [
                        ("Intro", SegmentKind::Intro, row.intro),
                        ("Credits", SegmentKind::Outro, row.credits),
                    ] {
                        let mut picked = current;
                        egui::ComboBox::from_id_salt((
                            "skip_rule",
                            label,
                            &row.server_id,
                            &row.profile,
                            &row.series_id,
                        ))
                        .selected_text(format!("{label}: {}", picked.label()))
                        .show_ui(ui, |ui| {
                            for choice in SkipChoice::ALL {
                                ui.selectable_value(&mut picked, choice, choice.label());
                            }
                        });
                        if picked != current {
                            set_skip_choice(&mut skip_records, row, kind, picked);
                        }
                    }
                    if ui.button(ui_text(ids::MEMORY_BUTTON_DELETE)).clicked() {
                        remove_skip_record(&mut skip_records, row);
                    }
                });
            });
            ui.add_space(8.0);
        }
        ui.add_space(4.0);
        if ui.button(ui_text(ids::MEMORY_BUTTON_CLEAR_ALL)).clicked() {
            skip_records.clear();
        }
    }
    normalize_skip_records(&mut skip_records);
    if skip_records != app.settings.settings().series_skip_overrides {
        app.settings.settings_mut().series_skip_overrides = skip_records;
    }

    finish_page(ui, app, colors, &before);
}

#[cfg(test)]
mod tests {
    use super::{
        SeriesRow, normalize_skip_records, remove_skip_record, remove_version_record, series_rows,
        set_skip_choice, skip_rows, summary, version_rows,
    };
    use crate::settings_state::SettingsState;
    use crate::ui::skip_overrides::SkipChoice;
    use kattri_client_core::language_memory::{
        AudioChoice, RecordOutcome, SeriesLanguageMemory, SeriesLanguageRecord, TrackLanguage,
    };
    use kattri_client_core::segments::SegmentKind;
    use kattri_settings::SeriesLanguageSetting;
    use kattri_settings::schema::{SeriesSkipOverrideSetting, SeriesVersionPreferenceSetting};

    const SERIES_A: &str = "0123456789abcdef0123456789abcdef";
    const SERIES_B: &str = "fedcba9876543210fedcba9876543210";
    const SERVER_A: &str = "aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa";
    const SERVER_B: &str = "bbbbbbbb-bbbb-4bbb-8bbb-bbbbbbbbbbbb";

    fn version(
        server_id: &str,
        profile: &str,
        series_id: &str,
        version_name: &str,
    ) -> SeriesVersionPreferenceSetting {
        SeriesVersionPreferenceSetting {
            server_id: server_id.to_owned(),
            profile: profile.to_owned(),
            series_id: series_id.to_owned(),
            version_name: version_name.to_owned(),
        }
    }

    #[test]
    fn version_rows_list_the_most_recent_first() {
        let records = vec![
            version(SERVER_A, "default", SERIES_A, "1080p"),
            version(SERVER_A, "default", SERIES_B, "4K HDR"),
        ];
        let summaries: Vec<String> = version_rows(&records)
            .into_iter()
            .map(|row| row.summary)
            .collect();
        assert_eq!(summaries, ["4K HDR", "1080p"]);
    }

    #[test]
    fn removing_one_version_keeps_the_other_scopes() {
        let mut records = vec![
            version(SERVER_A, "default", SERIES_A, "1080p"),
            version(SERVER_A, "default", SERIES_B, "4K HDR"),
            version(SERVER_B, "default", SERIES_A, "1080p"),
        ];
        let rows = version_rows(&records);
        assert!(remove_version_record(&mut records, &rows[0]));
        assert!(
            !remove_version_record(&mut records, &rows[0]),
            "a second remove finds nothing"
        );
        assert_eq!(records.len(), 2);
        assert_eq!(records[0].series_id, SERIES_A);
        assert_eq!(records[0].server_id, SERVER_A);
        assert_eq!(records[1].series_id, SERIES_B);
    }

    #[test]
    fn clearing_versions_empties_the_list() {
        let mut records = vec![version(SERVER_A, "default", SERIES_A, "1080p")];
        records.clear();
        assert!(version_rows(&records).is_empty());
    }

    fn skip_record(
        server_id: &str,
        profile: &str,
        series_id: &str,
        intro: &str,
        credits: &str,
    ) -> SeriesSkipOverrideSetting {
        SeriesSkipOverrideSetting {
            server_id: server_id.to_owned(),
            profile: profile.to_owned(),
            series_id: series_id.to_owned(),
            intro: intro.to_owned(),
            credits: credits.to_owned(),
            intro_prompted: false,
            credits_prompted: false,
        }
    }

    #[test]
    fn skip_rows_list_the_most_recent_first_with_both_choices() {
        let records = vec![
            skip_record(SERVER_A, "default", SERIES_A, "ask", "never"),
            skip_record(SERVER_A, "default", SERIES_B, "skip", "ask"),
        ];
        let rows = skip_rows(&records);
        assert_eq!(rows[0].series_id, SERIES_B);
        assert_eq!(rows[0].intro, SkipChoice::Skip);
        assert_eq!(rows[0].credits, SkipChoice::Ask);
        assert_eq!(rows[0].summary, "Intro: Always skip · Credits: Use global");
        assert_eq!(rows[1].series_id, SERIES_A);
        assert_eq!(rows[1].summary, "Intro: Use global · Credits: Never");
    }

    #[test]
    fn a_skip_choice_edit_touches_only_its_scope() {
        let mut records = vec![
            skip_record(SERVER_A, "default", SERIES_A, "ask", "ask"),
            skip_record(SERVER_A, "default", SERIES_B, "ask", "ask"),
        ];
        let row = skip_rows(&records)[0].clone();
        assert_eq!(row.series_id, SERIES_B);
        assert!(set_skip_choice(
            &mut records,
            &row,
            SegmentKind::Intro,
            SkipChoice::Skip
        ));
        assert_eq!(records[0].intro, "ask");
        assert_eq!(records[1].intro, "skip");
        assert!(
            !set_skip_choice(&mut records, &row, SegmentKind::Intro, SkipChoice::Skip),
            "the same choice is not a change"
        );
        assert!(!set_skip_choice(
            &mut records,
            &row,
            SegmentKind::Recap,
            SkipChoice::Never
        ));
    }

    #[test]
    fn removing_one_skip_record_keeps_the_other_scopes() {
        let mut records = vec![
            skip_record(SERVER_A, "default", SERIES_A, "skip", "ask"),
            skip_record(SERVER_A, "kids", SERIES_A, "ask", "never"),
        ];
        let row = skip_rows(&records)[0].clone();
        assert!(remove_skip_record(&mut records, &row));
        assert!(!remove_skip_record(&mut records, &row));
        assert_eq!(records.len(), 1);
        assert_eq!(records[0].profile, "default");
    }

    #[test]
    fn normalizing_drops_only_records_without_a_decision() {
        let mut records = vec![
            skip_record(SERVER_A, "default", SERIES_A, "ask", "ask"),
            skip_record(SERVER_A, "default", SERIES_B, "skip", "ask"),
            SeriesSkipOverrideSetting {
                intro_prompted: true,
                ..skip_record(SERVER_A, "default", SERIES_A, "ask", "ask")
            },
            skip_record(SERVER_A, "default", SERIES_A, "futureword", "ask"),
        ];
        normalize_skip_records(&mut records);
        let kept: Vec<&str> = records
            .iter()
            .map(|record| record.series_id.as_str())
            .collect();
        assert_eq!(kept, [SERIES_B, SERIES_A, SERIES_A]);
        assert_eq!(records[2].intro, "futureword");
    }

    fn record(
        series_id: &str,
        audio: Option<&str>,
        subtitle: Option<&str>,
        off: bool,
    ) -> SeriesLanguageRecord {
        SeriesLanguageRecord {
            series_id: series_id.to_owned(),
            audio_language: audio.map(str::to_owned),
            audio_title: None,
            subtitle_language: subtitle.map(str::to_owned),
            subtitle_title: None,
            subtitle_disabled: off,
            ..Default::default()
        }
    }

    fn memory_with_two_series() -> SeriesLanguageMemory {
        let mut memory = SeriesLanguageMemory::default();
        let japanese = TrackLanguage::from_raw(Some("jpn"), None);
        memory.record_audio(Some(SERIES_A), &japanese);
        memory.record_subtitles_off(Some(SERIES_B));
        memory
    }

    #[test]
    fn rows_list_the_most_recent_series_first() {
        let memory = memory_with_two_series();
        let rows = series_rows(&memory.to_records());
        let ids: Vec<&str> = rows.iter().map(|row| row.series_id.as_str()).collect();
        assert_eq!(ids, [SERIES_B, SERIES_A]);
    }

    #[test]
    fn summary_names_each_choice_and_its_defaults() {
        let off = record(SERIES_A, Some("ja"), None, true);
        assert_eq!(summary(&off), "Audio: 日本語 / Japanese   Subtitles: off");

        let subtitles = record(SERIES_A, None, Some("en"), false);
        assert_eq!(summary(&subtitles), "Audio: default   Subtitles: English");

        let nothing_set = record(SERIES_A, None, None, false);
        assert_eq!(summary(&nothing_set), "Audio: default   Subtitles: default");
    }

    #[test]
    fn deleting_one_series_keeps_the_others_in_settings() {
        let stored = memory_with_two_series().to_settings_records();
        let mut restored = SeriesLanguageMemory::from_settings_records(stored);
        assert!(restored.remove(SERIES_A));
        assert!(!restored.remove(SERIES_A), "a second delete finds nothing");
        let remaining: Vec<SeriesLanguageSetting> = restored.to_settings_records();
        assert_eq!(remaining.len(), 1);
        assert_eq!(remaining[0].series_id, SERIES_B);
    }

    #[test]
    fn clear_all_empties_the_settings_records() {
        let mut restored = SeriesLanguageMemory::from_settings_records(
            memory_with_two_series().to_settings_records(),
        );
        restored.clear();
        assert!(restored.to_settings_records().is_empty());
    }

    /// Record one Japanese pick the way the player does, through the settings store.
    fn record_japanese_pick(state: &mut SettingsState) {
        let before = state.settings().clone();
        let mut memory =
            SeriesLanguageMemory::from_settings_records(state.settings().series_languages.clone());
        let japanese = TrackLanguage::from_raw(Some("jpn"), Some("Japanese"));
        assert_eq!(
            memory.record_audio(Some(SERIES_A), &japanese),
            RecordOutcome::Stored
        );
        state.settings_mut().series_languages = memory.to_settings_records();
        state.save_if_changed(&before);
    }

    fn listed_rows(state: &SettingsState) -> Vec<SeriesRow> {
        let restored =
            SeriesLanguageMemory::from_settings_records(state.settings().series_languages.clone());
        series_rows(&restored.to_records())
    }

    fn assert_japanese_listed(state: &SettingsState) {
        let rows = listed_rows(state);
        assert_eq!(rows.len(), 1, "the recorded series is listed once");
        assert_eq!(rows[0].series_id, SERIES_A);
        assert_eq!(
            rows[0].summary,
            "Audio: 日本語 / Japanese   Subtitles: default"
        );
        assert_eq!(
            state.settings().series_languages[0]
                .audio_language
                .as_deref(),
            Some("jpn")
        );
    }

    #[test]
    fn a_recorded_choice_is_listed_after_a_settings_reload() {
        let dir =
            std::env::temp_dir().join(format!("kattri-series-memory-{}", uuid::Uuid::new_v4()));
        let mut state = SettingsState::open(Some(&dir), None);
        record_japanese_pick(&mut state);
        state.wait_for_pending_save();

        state.reload();
        assert_japanese_listed(&state);

        // The next episode of the series gets the same language, not the first track.
        let restored =
            SeriesLanguageMemory::from_settings_records(state.settings().series_languages.clone());
        let episode = [
            TrackLanguage::from_raw(Some("eng"), Some("English")),
            TrackLanguage::from_raw(Some("jpn"), Some("Japanese")),
        ];
        assert_eq!(
            restored.choose_audio(SERIES_A, &episode),
            AudioChoice::Track(1)
        );
        drop(state);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_reload_before_the_save_lands_keeps_the_recorded_choice() {
        let dir = std::env::temp_dir().join(format!(
            "kattri-series-memory-race-{}",
            uuid::Uuid::new_v4()
        ));
        let mut state = SettingsState::open(Some(&dir), None);
        record_japanese_pick(&mut state);

        // The settings page reloads when a category opens, which can happen before the writer
        // thread has flushed the pick. The pick must survive that reload.
        state.reload();
        assert_japanese_listed(&state);

        state.wait_for_pending_save();
        state.reload();
        assert_japanese_listed(&state);
        drop(state);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
