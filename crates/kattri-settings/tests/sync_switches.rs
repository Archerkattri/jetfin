//! Regression tests for the per-profile watched/favorite sync switches (FM-03).
//!
//! These cover the persistence contract of `kattri_settings::SyncSettings`: the linked-server
//! default rule, explicit on/off independence, version 3 round-trip and unknown keys, an older
//! writer's preservation, and profile switch/rename survival.

use std::fs;

use kattri_settings::{ProfileStore, Settings, SyncSettings, load_from_str, to_toml_string};

#[test]
fn the_default_rule_follows_the_explicitly_linked_server_count() {
    let sync = SyncSettings::default();
    for linked in 0..=1 {
        assert!(!sync.watched_effective(linked), "{linked} linked servers");
        assert!(!sync.favorites_effective(linked), "{linked} linked servers");
    }
    for linked in [2, 3, 32] {
        assert!(sync.watched_effective(linked), "{linked} linked servers");
        assert!(sync.favorites_effective(linked), "{linked} linked servers");
    }
}

#[test]
fn explicit_watched_and_favorite_choices_are_independent_and_win() {
    let mut sync = SyncSettings::default();
    sync.set_watched(false);
    sync.set_favorites(true);
    assert_eq!(sync.watched(), Some(false));
    assert_eq!(sync.favorites(), Some(true));
    assert!(!sync.watched_effective(2), "an explicit off wins");
    assert!(sync.favorites_effective(0), "an explicit on wins");

    sync.clear_watched();
    assert_eq!(sync.watched(), None);
    assert!(sync.watched_effective(2), "the default rule applies again");
    assert_eq!(sync.favorites(), Some(true), "favorites are untouched");
}

#[test]
fn explicit_choices_survive_save_and_reload() {
    for (watched, favorites) in [(false, true), (true, false), (false, false), (true, true)] {
        let mut settings = Settings::default();
        settings.sync.set_watched(watched);
        settings.sync.set_favorites(favorites);
        let text = to_toml_string(&settings).expect("save");
        assert!(text.contains(&format!("watched = {watched}")), "{text}");
        assert!(text.contains(&format!("favorites = {favorites}")), "{text}");

        let reloaded = load_from_str(&text).expect("reload");
        assert_eq!(reloaded.sync.watched(), Some(watched), "{text}");
        assert_eq!(reloaded.sync.favorites(), Some(favorites), "{text}");
        assert_eq!(reloaded, settings);
    }
}

#[test]
fn unset_switches_are_absent_and_keep_the_version_three_shape() {
    let text = to_toml_string(&Settings::default()).expect("save");
    assert!(text.contains("schema_version = 3"), "{text}");
    assert!(!text.contains("[sync]"), "{text}");
}

#[test]
fn unknown_sync_keys_round_trip_in_the_sync_unknown_table() {
    let loaded =
        load_from_str("schema_version = 3\n[sync]\nwatched = false\nfuture_switch = true\n")
            .expect("load a sync table with an unknown key");
    assert_eq!(loaded.sync.watched(), Some(false));
    assert_eq!(loaded.schema_version, 3);

    let saved = to_toml_string(&loaded).expect("save");
    let document: toml::Table = saved.parse().expect("the saved document is TOML");
    assert_eq!(document["sync"]["watched"].as_bool(), Some(false));
    assert_eq!(
        document["sync"]["_unknown"]["future_switch"].as_bool(),
        Some(true),
        "{saved}"
    );
    assert_eq!(load_from_str(&saved).expect("reload"), loaded);
}

#[test]
fn an_older_writer_keeps_the_raw_switches_but_stops_applying_them() {
    let mut settings = Settings::default();
    settings.sync.set_watched(false);
    settings.sync.set_favorites(true);
    let text = to_toml_string(&settings).expect("save");
    let mut table: toml::Table = text.parse().expect("parse");

    // What a version 3 build without `[sync]` does: move the whole table into `_unknown`
    // before deserializing, then save `_unknown` unchanged.
    let sync = table.remove("sync").expect("sync table");
    let unknown = table
        .entry("_unknown")
        .or_insert_with(|| toml::Value::Table(toml::Table::new()))
        .as_table_mut()
        .expect("_unknown table");
    unknown.insert("sync".to_owned(), sync);
    let older_text = toml::to_string(&table).expect("the older build writes");

    let reloaded = load_from_str(&older_text).expect("the new build reads the older file");
    assert_eq!(
        reloaded.sync.watched(),
        None,
        "the explicit false is not applied"
    );
    assert_eq!(
        reloaded.sync.favorites(),
        None,
        "the explicit true is not applied"
    );
    assert!(
        reloaded.sync.watched_effective(2),
        "the unset default rule applies again"
    );
    let raw_sync = reloaded
        .unknown
        .get("sync")
        .and_then(toml::Value::as_table)
        .expect("the raw sync table survives in [_unknown]");
    assert_eq!(raw_sync["watched"].as_bool(), Some(false));
    assert_eq!(raw_sync["favorites"].as_bool(), Some(true));

    let resaved = to_toml_string(&reloaded).expect("the new build writes");
    assert!(resaved.contains("[_unknown.sync]"), "{resaved}");
}

#[test]
fn a_profile_switch_keeps_each_profiles_explicit_switches() {
    let root = tempfile::tempdir().expect("temp root");
    {
        let mut store = ProfileStore::open(root.path().join("profiles")).expect("open");
        store.create("kids").expect("create kids");
        let mut kids = Settings::default();
        kids.sync.set_watched(false);
        kids.sync.set_favorites(true);
        store.save_settings("kids", &kids).expect("save kids");
        let mut main = Settings::default();
        main.sync.set_watched(true);
        main.sync.set_favorites(false);
        store.save_settings("default", &main).expect("save default");
        store.set_active("kids").expect("switch to kids");
    }

    let store = ProfileStore::open(root.path().join("profiles")).expect("reopen");
    assert_eq!(store.active_profile(), "kids");
    let (kids, _) = store.load_settings("kids").expect("load kids");
    assert_eq!(kids.sync.watched(), Some(false));
    assert_eq!(kids.sync.favorites(), Some(true));
    let (main, _) = store.load_settings("default").expect("load default");
    assert_eq!(main.sync.watched(), Some(true));
    assert_eq!(main.sync.favorites(), Some(false));
}

#[test]
fn a_profile_rename_keeps_explicit_switches_through_the_rebind() {
    let root = tempfile::tempdir().expect("temp root");
    let mut store = ProfileStore::open(root.path().join("profiles")).expect("open");
    store.create("kids").expect("create kids");
    let settings_path = store.settings_path("kids").expect("settings path");
    fs::write(
        &settings_path,
        r#"schema_version = 3
[sync]
watched = false
favorites = true

[[home_hidden_series]]
server_id = "aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa"
profile = "kids"
series_id = "bbbbbbbb-bbbb-4bbb-8bbb-bbbbbbbbbbbb"
"#,
    )
    .expect("seed settings");

    store.rename("kids", "family").expect("rename");

    let (settings, _) = store.load_settings("family").expect("load renamed");
    assert_eq!(settings.schema_version, 3);
    assert_eq!(settings.sync.watched(), Some(false));
    assert_eq!(settings.sync.favorites(), Some(true));
    let rewritten = fs::read_to_string(store.settings_path("family").expect("renamed path"))
        .expect("read rewritten settings");
    assert!(rewritten.contains("watched = false"), "{rewritten}");
    assert!(rewritten.contains("favorites = true"), "{rewritten}");
}
