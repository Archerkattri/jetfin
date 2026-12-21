//! M2-13 profile model and storage. Every test passes a temp directory as the profiles path.

use std::fs;
use std::path::Path;

use kattri_settings::{
    DEFAULT_PROFILE_NAME, PROFILE_INDEX_VERSION, ProfileError, ProfileIndex, ProfileStore,
    Settings, SettingsError, parse_index, to_index_string, validate_profile_name,
};

fn open_in(root: &Path) -> ProfileStore {
    ProfileStore::open(root.join("profiles")).unwrap()
}

fn names_on_disk(profiles: &Path) -> Vec<String> {
    let mut names: Vec<String> = fs::read_dir(profiles)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    names
}

const SHIPPED_JOURNAL_FILE: &str = "rename.pending.toml";

fn write_shipped_journal(profiles: &Path, old: &str, new: &str) -> std::path::PathBuf {
    let path = profiles.join(SHIPPED_JOURNAL_FILE);
    fs::write(&path, format!("old = \"{old}\"\nnew = \"{new}\"\n")).unwrap();
    path
}

fn write_index(profiles: &Path, listed: &[&str]) {
    let index = ProfileIndex {
        schema_version: PROFILE_INDEX_VERSION,
        default: DEFAULT_PROFILE_NAME.to_owned(),
        active: DEFAULT_PROFILE_NAME.to_owned(),
        profiles: listed.iter().map(|name| (*name).to_owned()).collect(),
    };
    fs::write(
        profiles.join(kattri_settings::profile::PROFILE_INDEX_FILE),
        to_index_string(&index).unwrap(),
    )
    .unwrap();
}

fn snapshot_tree(root: &Path) -> Vec<(String, Option<Vec<u8>>)> {
    fn walk(base: &Path, dir: &Path, out: &mut Vec<(String, Option<Vec<u8>>)>) {
        let mut entries: Vec<_> = fs::read_dir(dir)
            .unwrap()
            .map(|entry| entry.unwrap())
            .collect();
        entries.sort_by_key(|entry| entry.file_name());
        for entry in entries {
            let path = entry.path();
            let relative = path
                .strip_prefix(base)
                .unwrap()
                .to_string_lossy()
                .replace('\\', "/");
            if path.is_dir() {
                out.push((relative, None));
                walk(base, &path, out);
            } else {
                out.push((relative, Some(fs::read(&path).unwrap())));
            }
        }
    }
    let mut out = Vec::new();
    walk(root, root, &mut out);
    out
}

#[test]
fn first_run_creates_default_profile_index_and_settings() {
    let root = tempfile::tempdir().unwrap();
    let store = open_in(root.path());
    assert_eq!(store.names(), [DEFAULT_PROFILE_NAME.to_owned()]);
    assert_eq!(store.default_profile(), "default");
    assert_eq!(store.active_profile(), "default");
    let profiles = root.path().join("profiles");
    assert_eq!(
        names_on_disk(&profiles),
        vec![
            "default".to_owned(),
            "index.lock".to_owned(),
            "index.toml".to_owned()
        ]
    );
    assert!(profiles.join("default").join("settings.toml").is_file());
}

#[test]
fn create_adds_profile_with_default_settings() {
    let root = tempfile::tempdir().unwrap();
    let mut store = open_in(root.path());
    store.create("kids").unwrap();
    assert_eq!(store.names(), ["default", "kids"]);
    let (settings, clamped) = store.load_settings("kids").unwrap();
    assert_eq!(settings, Settings::default());
    assert!(clamped.is_empty());
    assert!(store.settings_path("kids").unwrap().is_file());
}

#[test]
fn stale_handles_merge_profile_changes_under_the_index_lock() {
    let root = tempfile::tempdir().unwrap();
    let mut first = open_in(root.path());
    let mut second = open_in(root.path());
    first.create("kids").unwrap();
    second.create("work").unwrap();

    assert_eq!(open_in(root.path()).names(), ["default", "kids", "work"]);

    second.rename("kids", "family").unwrap();
    assert!(matches!(
        first.save_settings("kids", &Settings::default()),
        Err(ProfileError::NotFound { .. })
    ));
    assert!(!first.profiles_dir().join("kids").exists());
}

#[test]
fn reopen_recovers_a_rename_interrupted_before_index_commit() {
    let root = tempfile::tempdir().unwrap();
    let mut store = open_in(root.path());
    store.create("kids").unwrap();
    let folder = store.profiles_dir();
    let journal = folder.join("rename.pending.toml");
    fs::write(&journal, "old = \"kids\"\nnew = \"work\"\n").unwrap();
    fs::rename(folder.join("kids"), folder.join("work")).unwrap();

    let reopened = open_in(root.path());
    assert_eq!(reopened.names(), ["default", "kids"]);
    assert!(reopened.settings_path("kids").unwrap().is_file());
    assert!(!folder.join("work").exists());
    assert!(!journal.exists());
}

#[test]
fn journal_only_rename_is_discarded_without_touching_folder_or_settings() {
    let root = tempfile::tempdir().unwrap();
    let mut store = open_in(root.path());
    store.create("kids").unwrap();
    let profiles = root.path().join("profiles");
    let settings_path = profiles.join("kids/settings.toml");
    let original = "schema_version = 3\nfuture_top = { keep = \"value\" }\n[[home_hidden_series]]\nserver_id = \"aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa\"\nprofile = \"kids\"\nseries_id = \"bbbbbbbb-bbbb-4bbb-8bbb-bbbbbbbbbbbb\"\n[[home_hidden_items]]\nserver_id = \"aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa\"\nprofile = \"kids\"\nitem_id = \"cccccccc-cccc-4ccc-8ccc-cccccccccccc\"\n";
    fs::write(&settings_path, original).unwrap();
    let journal = write_shipped_journal(&profiles, "kids", "work");

    let reopened = open_in(root.path());
    assert_eq!(reopened.names(), ["default", "kids"]);
    assert!(profiles.join("kids").is_dir());
    assert!(!profiles.join("work").exists());
    assert_eq!(fs::read(&settings_path).unwrap(), original.as_bytes());
    assert!(!journal.exists());
}

#[test]
fn directory_renamed_before_index_commit_restores_folder_and_suppression_binding() {
    let root = tempfile::tempdir().unwrap();
    let mut store = open_in(root.path());
    store.create("kids").unwrap();
    let profiles = root.path().join("profiles");
    let original = "schema_version = 3\nfuture_top = { nested = { keep = \"value\" } }\n\n[[home_hidden_series]]\nserver_id = \"aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa\"\nprofile = \"kids\"\nseries_id = \"bbbbbbbb-bbbb-4bbb-8bbb-bbbbbbbbbbbb\"\nfuture_record = { keep = [1, 2, 3] }\n\n[[home_hidden_items]]\nserver_id = \"aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa\"\nprofile = \"kids\"\nitem_id = \"cccccccc-cccc-4ccc-8ccc-cccccccccccc\"\n";
    let rebound = original.replace("profile = \"kids\"", "profile = \"work\"");
    fs::write(profiles.join("kids/settings.toml"), original).unwrap();
    let journal = write_shipped_journal(&profiles, "kids", "work");
    fs::rename(profiles.join("kids"), profiles.join("work")).unwrap();
    fs::write(profiles.join("work/settings.toml"), rebound).unwrap();

    let reopened = open_in(root.path());
    assert_eq!(reopened.names(), ["default", "kids"]);
    assert!(profiles.join("kids").is_dir());
    assert!(!profiles.join("work").exists());
    assert!(!journal.exists());
    let recovered = fs::read_to_string(profiles.join("kids/settings.toml")).unwrap();
    let table: toml::Table = recovered.parse().unwrap();
    assert_eq!(
        table["future_top"]["nested"]["keep"].as_str(),
        Some("value")
    );
    let records = table["home_hidden_series"].as_array().unwrap();
    assert_eq!(records[0]["profile"].as_str(), Some("kids"));
    assert_eq!(records[0]["future_record"]["keep"][2].as_integer(), Some(3));
    let item_records = table["home_hidden_items"].as_array().unwrap();
    assert_eq!(item_records[0]["profile"].as_str(), Some("kids"));
    assert_eq!(
        item_records[0]["item_id"].as_str(),
        Some("cccccccc-cccc-4ccc-8ccc-cccccccccccc")
    );
}

#[test]
fn committed_index_with_journal_keeps_committed_profile_and_removes_journal() {
    let root = tempfile::tempdir().unwrap();
    let mut store = open_in(root.path());
    store.create("kids").unwrap();
    store.rename("kids", "family").unwrap();
    let profiles = root.path().join("profiles");
    let journal = write_shipped_journal(&profiles, "kids", "family");
    let index_before = fs::read(profiles.join("index.toml")).unwrap();
    let settings_before = fs::read(profiles.join("family/settings.toml")).unwrap();

    let reopened = open_in(root.path());
    assert_eq!(reopened.names(), ["default", "family"]);
    assert_eq!(reopened.active_profile(), "default");
    assert!(profiles.join("family").is_dir());
    assert!(!profiles.join("kids").exists());
    assert_eq!(fs::read(profiles.join("index.toml")).unwrap(), index_before);
    assert_eq!(
        fs::read(profiles.join("family/settings.toml")).unwrap(),
        settings_before
    );
    assert!(!journal.exists());
}

#[test]
fn stale_handle_mutation_recovers_directory_rename_before_writing() {
    let root = tempfile::tempdir().unwrap();
    let mut store = open_in(root.path());
    store.create("kids").unwrap();
    let profiles = root.path().join("profiles");
    let journal = write_shipped_journal(&profiles, "kids", "work");
    fs::rename(profiles.join("kids"), profiles.join("work")).unwrap();

    store.create("third").unwrap();

    assert_eq!(store.names(), ["default", "kids", "third"]);
    assert!(profiles.join("kids").is_dir());
    assert!(!profiles.join("work").exists());
    assert!(profiles.join("third").is_dir());
    assert!(!journal.exists());
}

#[test]
fn malformed_journal_is_refused_without_changes() {
    let cases: &[(&str, &[u8])] = &[
        ("unterminated toml", b"old = \"kids\"\nnew = [\n"),
        ("missing new", b"old = \"kids\"\n"),
        ("wrong field type", b"old = 1\nnew = \"work\"\n"),
        ("non utf8", &[0xff, 0xfe, 0x00]),
    ];
    for (label, bytes) in cases {
        let root = tempfile::tempdir().unwrap();
        let mut store = open_in(root.path());
        store.create("kids").unwrap();
        let profiles = root.path().join("profiles");
        fs::write(profiles.join(SHIPPED_JOURNAL_FILE), bytes).unwrap();
        let before = snapshot_tree(&profiles);

        let err = ProfileStore::open(&profiles).unwrap_err();
        assert!(matches!(err, ProfileError::Io(_)), "{label}: {err:?}");
        assert_eq!(
            snapshot_tree(&profiles),
            before,
            "{label}: open changed disk state"
        );

        let err = store.create("work").unwrap_err();
        assert!(matches!(err, ProfileError::Io(_)), "{label}: {err:?}");
        assert_eq!(
            snapshot_tree(&profiles),
            before,
            "{label}: mutation changed disk state"
        );
    }
}

#[test]
fn journal_with_invalid_profile_names_is_refused_without_changes() {
    let cases = [
        ("invalid old", "old = \"../escape\"\nnew = \"work\"\n"),
        ("invalid new", "old = \"kids\"\nnew = \"NUL\"\n"),
    ];
    for (label, text) in cases {
        let root = tempfile::tempdir().unwrap();
        let mut store = open_in(root.path());
        store.create("kids").unwrap();
        let profiles = root.path().join("profiles");
        fs::write(profiles.join(SHIPPED_JOURNAL_FILE), text).unwrap();
        let before = snapshot_tree(&profiles);

        let err = ProfileStore::open(&profiles).unwrap_err();
        assert!(
            matches!(err, ProfileError::InvalidName { .. }),
            "{label}: {err:?}"
        );
        assert_eq!(
            snapshot_tree(&profiles),
            before,
            "{label}: open changed disk state"
        );

        let err = store.create("work").unwrap_err();
        assert!(
            matches!(err, ProfileError::InvalidName { .. }),
            "{label}: {err:?}"
        );
        assert_eq!(
            snapshot_tree(&profiles),
            before,
            "{label}: mutation changed disk state"
        );
    }
}

#[test]
fn conflicting_journal_is_refused_without_changes() {
    for case in [
        "index-old-both-folders",
        "index-old-no-folders",
        "index-committed-folder-still-old",
        "index-committed-both-folders",
        "index-committed-no-folders",
        "index-lists-neither",
    ] {
        let root = tempfile::tempdir().unwrap();
        let mut store = open_in(root.path());
        store.create("kids").unwrap();
        let profiles = root.path().join("profiles");
        match case {
            "index-old-both-folders" => {
                store.create("work").unwrap();
            }
            "index-old-no-folders" => {
                fs::remove_dir_all(profiles.join("kids")).unwrap();
            }
            "index-committed-folder-still-old" => {
                write_index(&profiles, &["default", "work"]);
            }
            "index-committed-both-folders" => {
                fs::create_dir(profiles.join("work")).unwrap();
                write_index(&profiles, &["default", "work"]);
            }
            "index-committed-no-folders" => {
                fs::remove_dir_all(profiles.join("kids")).unwrap();
                write_index(&profiles, &["default", "work"]);
            }
            "index-lists-neither" => {
                write_index(&profiles, &["default"]);
            }
            _ => unreachable!(),
        }
        let journal = write_shipped_journal(&profiles, "kids", "work");
        assert!(journal.is_file());
        let before = snapshot_tree(&profiles);

        let err = ProfileStore::open(&profiles).unwrap_err();
        assert!(
            matches!(err, ProfileError::InvalidIndex { .. }),
            "{case}: {err:?}"
        );
        assert_eq!(
            snapshot_tree(&profiles),
            before,
            "{case}: open changed disk state"
        );

        let err = store.create("third").unwrap_err();
        assert!(
            matches!(err, ProfileError::InvalidIndex { .. }),
            "{case}: {err:?}"
        );
        assert_eq!(
            snapshot_tree(&profiles),
            before,
            "{case}: mutation changed disk state"
        );
        assert!(journal.is_file(), "{case}: journal was removed");
    }
}

#[test]
fn create_refuses_duplicate_and_existing_folder() {
    let root = tempfile::tempdir().unwrap();
    let mut store = open_in(root.path());
    store.create("kids").unwrap();
    assert!(matches!(
        store.create("kids").unwrap_err(),
        ProfileError::Duplicate { .. }
    ));
    // A folder with no index entry is not overwritten.
    fs::create_dir_all(root.path().join("profiles").join("work")).unwrap();
    assert!(matches!(
        store.create("work").unwrap_err(),
        ProfileError::FolderExists { .. }
    ));
    assert_eq!(store.names(), ["default", "kids"]);
}

#[test]
fn name_rules_table() {
    let long = "a".repeat(33);
    let max = "a".repeat(32);
    let rejected = [
        "",
        long.as_str(),
        "a/b",
        "a\\b",
        "..",
        "../x",
        "Kids",
        "my kid",
        "kid_1",
        "kid.one",
        "con",
        "NUL",
        "prn",
        "aux",
        "com1",
        "lpt9",
        "com0",
        "deleted",
    ];
    for name in rejected {
        assert!(
            validate_profile_name(name).is_err(),
            "{name:?} should be rejected"
        );
    }
    let accepted = [
        "default",
        "kids",
        "a",
        "kid-2",
        "com10",
        "conx",
        "lpt",
        max.as_str(),
    ];
    for name in accepted {
        assert!(
            validate_profile_name(name).is_ok(),
            "{name:?} should be accepted"
        );
    }
}

#[test]
fn path_separators_are_reported_as_such() {
    let err = validate_profile_name("a/b").unwrap_err();
    assert!(matches!(
        err,
        ProfileError::InvalidName {
            reason: "must not contain a path separator",
            ..
        }
    ));
}

#[test]
fn create_refuses_invalid_name_and_writes_nothing() {
    let root = tempfile::tempdir().unwrap();
    let mut store = open_in(root.path());
    for name in ["con", "../escape", "a\\b", "Work"] {
        assert!(matches!(
            store.create(name).unwrap_err(),
            ProfileError::InvalidName { .. }
        ));
    }
    assert_eq!(store.names(), ["default"]);
    assert_eq!(
        names_on_disk(&root.path().join("profiles")),
        vec![
            "default".to_owned(),
            "index.lock".to_owned(),
            "index.toml".to_owned(),
        ]
    );
}

#[test]
fn profile_paths_refuse_unlisted_and_traversal_names() {
    let root = tempfile::tempdir().unwrap();
    let store = open_in(root.path());
    assert!(matches!(
        store.settings_path("../default").unwrap_err(),
        ProfileError::InvalidName { .. }
    ));
    assert!(matches!(
        store.profile_dir("kids").unwrap_err(),
        ProfileError::NotFound { .. }
    ));
}

#[test]
fn rename_moves_folder_and_keeps_settings() {
    let root = tempfile::tempdir().unwrap();
    let mut store = open_in(root.path());
    store.create("kids").unwrap();
    store.rename("kids", "family").unwrap();
    assert_eq!(store.names(), ["default", "family"]);
    let profiles = root.path().join("profiles");
    assert!(profiles.join("family").join("settings.toml").is_file());
    assert!(!profiles.join("kids").exists());
}

#[test]
fn rename_rebinds_only_matching_home_suppressions_and_keeps_unknown_fields() {
    let root = tempfile::tempdir().unwrap();
    let mut store = open_in(root.path());
    store.create("kids").unwrap();
    let path = root
        .path()
        .join("profiles/kids")
        .join(kattri_settings::profile::PROFILE_SETTINGS_FILE);
    let original = r#"schema_version = 3
future_top = { nested = { keep = "value" } }

[[home_hidden_series]]
server_id = "aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa"
profile = "kids"
series_id = "bbbbbbbb-bbbb-4bbb-8bbb-bbbbbbbbbbbb"
future_record = { keep = [1, 2, 3] }

[[home_hidden_series]]
server_id = "cccccccc-cccc-4ccc-8ccc-cccccccccccc"
profile = "work"
series_id = "dddddddd-dddd-4ddd-8ddd-dddddddddddd"

[[home_hidden_items]]
server_id = "eeeeeeee-eeee-4eee-8eee-eeeeeeeeeeee"
profile = "kids"
item_id = "ffffffff-ffff-4fff-8fff-ffffffffffff"
"#;
    fs::write(&path, original).unwrap();

    store.rename("kids", "family").unwrap();

    let rewritten = fs::read_to_string(
        root.path()
            .join("profiles/family")
            .join(kattri_settings::profile::PROFILE_SETTINGS_FILE),
    )
    .unwrap();
    let value: toml::Table = rewritten.parse().unwrap();
    assert_eq!(
        value["future_top"]["nested"]["keep"].as_str(),
        Some("value")
    );
    let records = value["home_hidden_series"].as_array().unwrap();
    assert_eq!(records[0]["profile"].as_str(), Some("family"));
    assert_eq!(records[0]["future_record"]["keep"][2].as_integer(), Some(3));
    assert_eq!(records[1]["profile"].as_str(), Some("work"));
    assert_eq!(
        records[1]["server_id"].as_str(),
        Some("cccccccc-cccc-4ccc-8ccc-cccccccccccc")
    );
    let item_records = value["home_hidden_items"].as_array().unwrap();
    assert_eq!(item_records[0]["profile"].as_str(), Some("family"));
    assert_eq!(
        item_records[0]["item_id"].as_str(),
        Some("ffffffff-ffff-4fff-8fff-ffffffffffff")
    );
}

#[test]
fn rename_rebinds_item_suppressions_when_only_the_item_table_exists() {
    let root = tempfile::tempdir().unwrap();
    let mut store = open_in(root.path());
    store.create("kids").unwrap();
    let path = root
        .path()
        .join("profiles/kids")
        .join(kattri_settings::profile::PROFILE_SETTINGS_FILE);
    let original = "schema_version = 3\n[[home_hidden_items]]\nserver_id = \"aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa\"\nprofile = \"kids\"\nitem_id = \"cccccccc-cccc-4ccc-8ccc-cccccccccccc\"\n";
    fs::write(&path, original).unwrap();

    store.rename("kids", "family").unwrap();

    let rewritten = fs::read_to_string(
        root.path()
            .join("profiles/family")
            .join(kattri_settings::profile::PROFILE_SETTINGS_FILE),
    )
    .unwrap();
    let value: toml::Table = rewritten.parse().unwrap();
    let records = value["home_hidden_items"].as_array().unwrap();
    assert_eq!(records[0]["profile"].as_str(), Some("family"));
    assert_eq!(
        records[0]["server_id"].as_str(),
        Some("aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa")
    );
}

#[test]
fn rename_rebinds_series_version_preferences_for_the_matching_profile_only() {
    let root = tempfile::tempdir().unwrap();
    let mut store = open_in(root.path());
    store.create("kids").unwrap();
    let path = root
        .path()
        .join("profiles/kids")
        .join(kattri_settings::profile::PROFILE_SETTINGS_FILE);
    let original = "schema_version = 3\n[[series_version_preferences]]\nserver_id = \"aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa\"\nprofile = \"kids\"\nseries_id = \"bbbbbbbb-bbbb-4bbb-8bbb-bbbbbbbbbbbb\"\nversion_name = \"4K HDR\"\n[[series_version_preferences]]\nserver_id = \"aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa\"\nprofile = \"work\"\nseries_id = \"cccccccc-cccc-4ccc-8ccc-cccccccccccc\"\nversion_name = \"Director's Cut\"\n";
    fs::write(&path, original).unwrap();

    store.rename("kids", "family").unwrap();

    let rewritten = fs::read_to_string(
        root.path()
            .join("profiles/family")
            .join(kattri_settings::profile::PROFILE_SETTINGS_FILE),
    )
    .unwrap();
    let value: toml::Table = rewritten.parse().unwrap();
    let records = value["series_version_preferences"].as_array().unwrap();
    assert_eq!(records[0]["profile"].as_str(), Some("family"));
    assert_eq!(records[0]["version_name"].as_str(), Some("4K HDR"));
    assert_eq!(
        records[0]["series_id"].as_str(),
        Some("bbbbbbbb-bbbb-4bbb-8bbb-bbbbbbbbbbbb")
    );
    assert_eq!(records[1]["profile"].as_str(), Some("work"));
    assert_eq!(records[1]["version_name"].as_str(), Some("Director's Cut"));
}

#[test]
fn rename_rebinds_series_skip_overrides_for_the_matching_profile_only() {
    let root = tempfile::tempdir().unwrap();
    let mut store = open_in(root.path());
    store.create("kids").unwrap();
    let path = root
        .path()
        .join("profiles/kids")
        .join(kattri_settings::profile::PROFILE_SETTINGS_FILE);
    let original = "schema_version = 3\n[[series_skip_overrides]]\nserver_id = \"aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa\"\nprofile = \"kids\"\nseries_id = \"bbbbbbbb-bbbb-4bbb-8bbb-bbbbbbbbbbbb\"\nintro = \"skip\"\ncredits = \"ask\"\nintro_prompted = true\n[[series_skip_overrides]]\nserver_id = \"aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa\"\nprofile = \"work\"\nseries_id = \"cccccccc-cccc-4ccc-8ccc-cccccccccccc\"\nintro = \"ask\"\ncredits = \"never\"\n";
    fs::write(&path, original).unwrap();

    store.rename("kids", "family").unwrap();

    let rewritten = fs::read_to_string(
        root.path()
            .join("profiles/family")
            .join(kattri_settings::profile::PROFILE_SETTINGS_FILE),
    )
    .unwrap();
    let value: toml::Table = rewritten.parse().unwrap();
    let records = value["series_skip_overrides"].as_array().unwrap();
    assert_eq!(records[0]["profile"].as_str(), Some("family"));
    assert_eq!(records[0]["intro"].as_str(), Some("skip"));
    assert_eq!(records[0]["intro_prompted"].as_bool(), Some(true));
    assert_eq!(records[1]["profile"].as_str(), Some("work"));
    assert_eq!(records[1]["credits"].as_str(), Some("never"));
}

#[test]
fn rename_rebinds_play_on_devices_for_the_matching_profile_only() {
    let root = tempfile::tempdir().unwrap();
    let mut store = open_in(root.path());
    store.create("kids").unwrap();
    let path = root
        .path()
        .join("profiles/kids")
        .join(kattri_settings::profile::PROFILE_SETTINGS_FILE);
    let original = "schema_version = 3\n[[play_on_devices]]\nserver_id = \"aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa\"\nprofile = \"kids\"\ndevice_id = \"session-one\"\n[[play_on_devices]]\nserver_id = \"aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa\"\nprofile = \"work\"\ndevice_id = \"session-two\"\n";
    fs::write(&path, original).unwrap();

    store.rename("kids", "family").unwrap();

    let rewritten = fs::read_to_string(
        root.path()
            .join("profiles/family")
            .join(kattri_settings::profile::PROFILE_SETTINGS_FILE),
    )
    .unwrap();
    let value: toml::Table = rewritten.parse().unwrap();
    let records = value["play_on_devices"].as_array().unwrap();
    assert_eq!(records[0]["profile"].as_str(), Some("family"));
    assert_eq!(records[0]["device_id"].as_str(), Some("session-one"));
    assert_eq!(records[1]["profile"].as_str(), Some("work"));
    assert_eq!(records[1]["device_id"].as_str(), Some("session-two"));
}

#[test]
fn rename_ignores_a_stale_legacy_index_temp_path() {
    let root = tempfile::tempdir().unwrap();
    let mut store = open_in(root.path());
    store.create("kids").unwrap();
    let profiles = root.path().join("profiles");
    let temp_blocker = profiles.join(format!("index.tmp-{}", std::process::id()));
    fs::create_dir(&temp_blocker).unwrap();

    store.rename("kids", "family").unwrap();

    assert!(!profiles.join("kids").exists());
    assert!(profiles.join("family").is_dir());
    assert!(profiles.join("family/settings.toml").is_file());
}

#[test]
fn rename_missing_settings_does_not_create_a_file() {
    let root = tempfile::tempdir().unwrap();
    let mut store = open_in(root.path());
    store.create("kids").unwrap();
    let settings_path = root.path().join("profiles/kids/settings.toml");
    fs::remove_file(&settings_path).unwrap();

    store.rename("kids", "family").unwrap();

    assert!(!root.path().join("profiles/family/settings.toml").exists());
}

#[test]
fn rename_ignores_a_stale_legacy_settings_temp_path() {
    let root = tempfile::tempdir().unwrap();
    let mut store = open_in(root.path());
    store.create("kids").unwrap();
    let profiles = root.path().join("profiles");
    fs::create_dir(profiles.join(format!("kids/settings.tmp-{}", std::process::id()))).unwrap();

    store.rename("kids", "family").unwrap();

    assert!(!profiles.join("kids").exists());
    assert!(profiles.join("family").is_dir());
    assert!(profiles.join("family/settings.toml").is_file());
}

#[test]
fn rename_refuses_oversized_settings_without_rewriting_them() {
    let root = tempfile::tempdir().unwrap();
    let mut store = open_in(root.path());
    store.create("kids").unwrap();
    let profiles = root.path().join("profiles");
    let settings_path = profiles.join("kids/settings.toml");
    let original = vec![b'#'; kattri_settings::store::MAX_SETTINGS_BYTES + 1];
    fs::write(&settings_path, &original).unwrap();
    let index_path = profiles.join(kattri_settings::profile::PROFILE_INDEX_FILE);
    let index_before = fs::read(&index_path).unwrap();

    assert!(store.rename("kids", "family").is_err());

    assert!(profiles.join("kids").is_dir());
    assert!(!profiles.join("family").exists());
    assert_eq!(fs::read(settings_path).unwrap(), original);
    assert_eq!(fs::read(index_path).unwrap(), index_before);
}

#[test]
fn refused_rename_leaves_settings_bytes_and_layout_unchanged() {
    let root = tempfile::tempdir().unwrap();
    let mut store = open_in(root.path());
    store.create("kids").unwrap();
    store.create("work").unwrap();
    let profiles = root.path().join("profiles");
    let settings_path = profiles.join("kids/settings.toml");
    let original = "schema_version = 3\nfuture_setting = { value = \"keep\" }\n";
    fs::write(&settings_path, original).unwrap();
    let index_before =
        fs::read(profiles.join(kattri_settings::profile::PROFILE_INDEX_FILE)).unwrap();

    assert!(store.rename("kids", "work").is_err());
    assert!(store.rename("kids", "NUL").is_err());

    assert!(profiles.join("kids").is_dir());
    assert!(!profiles.join("NUL").exists());
    assert_eq!(fs::read(settings_path).unwrap(), original.as_bytes());
    assert_eq!(
        fs::read(profiles.join(kattri_settings::profile::PROFILE_INDEX_FILE)).unwrap(),
        index_before
    );
}

#[test]
fn rename_refuses_corrupt_and_future_settings_without_changing_anything() {
    for original in ["not = [valid TOML", "schema_version = 999\nfuture = true\n"] {
        let root = tempfile::tempdir().unwrap();
        let mut store = open_in(root.path());
        store.create("kids").unwrap();
        let profiles = root.path().join("profiles");
        let settings_path = profiles.join("kids/settings.toml");
        fs::write(&settings_path, original).unwrap();
        let index_path = profiles.join(kattri_settings::profile::PROFILE_INDEX_FILE);
        let index_before = fs::read(&index_path).unwrap();

        assert!(store.rename("kids", "family").is_err());

        assert!(profiles.join("kids").is_dir());
        assert!(!profiles.join("family").exists());
        assert_eq!(fs::read(settings_path).unwrap(), original.as_bytes());
        assert_eq!(fs::read(index_path).unwrap(), index_before);
    }
}

#[test]
fn rename_default_moves_the_default_pointer() {
    let root = tempfile::tempdir().unwrap();
    let mut store = open_in(root.path());
    store.rename("default", "main").unwrap();
    assert_eq!(store.default_profile(), "main");
    assert_eq!(store.active_profile(), "main");
    assert_eq!(store.names(), ["main"]);
}

#[test]
fn rename_refuses_duplicate_reserved_and_missing_names() {
    let root = tempfile::tempdir().unwrap();
    let mut store = open_in(root.path());
    store.create("kids").unwrap();
    store.create("work").unwrap();
    assert!(matches!(
        store.rename("kids", "work").unwrap_err(),
        ProfileError::Duplicate { .. }
    ));
    assert!(matches!(
        store.rename("kids", "nul").unwrap_err(),
        ProfileError::InvalidName { .. }
    ));
    assert!(matches!(
        store.rename("missing", "other").unwrap_err(),
        ProfileError::NotFound { .. }
    ));
    assert_eq!(store.names(), ["default", "kids", "work"]);
    // Renaming to the same name is a no-op.
    store.rename("kids", "kids").unwrap();
    assert_eq!(store.names(), ["default", "kids", "work"]);
}

#[test]
fn delete_last_profile_is_refused() {
    let root = tempfile::tempdir().unwrap();
    let mut store = open_in(root.path());
    assert!(matches!(
        store.delete("default").unwrap_err(),
        ProfileError::LastProfile
    ));
    assert_eq!(store.names(), ["default"]);
}

#[test]
fn delete_default_profile_is_refused_even_when_not_active() {
    let root = tempfile::tempdir().unwrap();
    let mut store = open_in(root.path());
    store.create("kids").unwrap();
    assert!(matches!(
        store.delete("default").unwrap_err(),
        ProfileError::DefaultProfile { .. }
    ));
    assert_eq!(store.names(), ["default", "kids"]);
}

#[test]
fn delete_active_profile_is_refused_until_switched() {
    let root = tempfile::tempdir().unwrap();
    let mut store = open_in(root.path());
    store.create("kids").unwrap();
    store.set_active("kids").unwrap();
    assert!(matches!(
        store.delete("kids").unwrap_err(),
        ProfileError::ActiveProfile { .. }
    ));
    store.set_active("default").unwrap();
    store.delete("kids").unwrap();
    assert_eq!(store.names(), ["default"]);
}

#[test]
fn delete_moves_folder_into_deleted_and_never_hard_deletes() {
    let root = tempfile::tempdir().unwrap();
    let mut store = open_in(root.path());
    store.create("kids").unwrap();
    store.delete("kids").unwrap();
    let profiles = root.path().join("profiles");
    assert!(!profiles.join("kids").exists());
    let kept: Vec<String> = fs::read_dir(profiles.join("deleted"))
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    assert_eq!(kept.len(), 1);
    assert!(kept[0].starts_with("kids-"), "got {kept:?}");
    assert!(
        profiles
            .join("deleted")
            .join(&kept[0])
            .join("settings.toml")
            .is_file()
    );
}

#[test]
fn deleting_a_profile_whose_folder_is_missing_only_updates_the_index() {
    let root = tempfile::tempdir().unwrap();
    let mut store = open_in(root.path());
    store.create("kids").unwrap();
    fs::remove_dir_all(root.path().join("profiles").join("kids")).unwrap();
    store.delete("kids").unwrap();
    assert_eq!(store.names(), ["default"]);
}

#[test]
fn set_active_persists_across_reopen() {
    let root = tempfile::tempdir().unwrap();
    {
        let mut store = open_in(root.path());
        store.create("kids").unwrap();
        store.set_active("kids").unwrap();
        assert_eq!(store.active_profile(), "kids");
    }
    let reopened = open_in(root.path());
    assert_eq!(reopened.active_profile(), "kids");
    assert_eq!(reopened.default_profile(), "default");
    assert_eq!(reopened.names(), ["default", "kids"]);
}

#[test]
fn set_active_refuses_unknown_profile() {
    let root = tempfile::tempdir().unwrap();
    let mut store = open_in(root.path());
    assert!(matches!(
        store.set_active("ghost").unwrap_err(),
        ProfileError::NotFound { .. }
    ));
    assert_eq!(store.active_profile(), "default");
}

#[test]
fn each_profile_keeps_its_own_settings_after_reopen() {
    let root = tempfile::tempdir().unwrap();
    {
        let mut store = open_in(root.path());
        store.create("kids").unwrap();
        let mut kids = Settings::default();
        kids.audio.max_volume_percent = 150;
        store.save_settings("kids", &kids).unwrap();
        let mut main = Settings::default();
        main.playback.default_speed = 1.25;
        store.save_settings("default", &main).unwrap();
    }
    let store = open_in(root.path());
    assert_eq!(
        store
            .load_settings("kids")
            .unwrap()
            .0
            .audio
            .max_volume_percent,
        150
    );
    assert_eq!(
        store
            .load_settings("default")
            .unwrap()
            .0
            .playback
            .default_speed,
        1.25
    );
}

#[test]
fn index_round_trips_through_toml() {
    let index = ProfileIndex {
        schema_version: PROFILE_INDEX_VERSION,
        default: "default".to_owned(),
        active: "kids".to_owned(),
        profiles: vec!["default".to_owned(), "kids".to_owned(), "work-2".to_owned()],
    };
    let text = to_index_string(&index).unwrap();
    assert_eq!(parse_index(&text).unwrap(), index);
}

#[test]
fn index_file_on_disk_is_the_versioned_format() {
    let root = tempfile::tempdir().unwrap();
    let mut store = open_in(root.path());
    store.create("kids").unwrap();
    store.set_active("kids").unwrap();
    let text = fs::read_to_string(root.path().join("profiles").join("index.toml")).unwrap();
    let index = parse_index(&text).unwrap();
    assert_eq!(index.schema_version, 1);
    assert_eq!(index.active, "kids");
    assert_eq!(index.profiles, ["default", "kids"]);
}

#[test]
fn atomic_index_write_leaves_no_temp_file() {
    let root = tempfile::tempdir().unwrap();
    let mut store = open_in(root.path());
    store.create("kids").unwrap();
    store.set_active("kids").unwrap();
    let names = names_on_disk(&root.path().join("profiles"));
    assert!(
        names.iter().all(|n| !n.contains("tmp")),
        "temp file left behind: {names:?}"
    );
}

#[test]
fn unknown_index_version_is_refused_and_file_is_not_rewritten() {
    for version in ["2", "0", "99"] {
        let root = tempfile::tempdir().unwrap();
        let profiles = root.path().join("profiles");
        fs::create_dir_all(&profiles).unwrap();
        let text = format!(
            "schema_version = {version}\ndefault = \"default\"\nactive = \"default\"\nprofiles = [\"default\"]\n"
        );
        fs::write(profiles.join("index.toml"), &text).unwrap();
        let err = ProfileStore::open(&profiles).unwrap_err();
        assert!(
            matches!(
                err,
                ProfileError::UnsupportedIndexVersion { supported: 1, .. }
            ),
            "version {version}: {err:?}"
        );
        assert_eq!(
            fs::read_to_string(profiles.join("index.toml")).unwrap(),
            text
        );
    }
}

#[test]
fn index_without_version_is_refused() {
    let text = "default = \"default\"\nactive = \"default\"\nprofiles = [\"default\"]\n";
    assert!(matches!(
        parse_index(text).unwrap_err(),
        ProfileError::InvalidIndex { .. }
    ));
}

#[test]
fn structurally_wrong_index_is_refused() {
    let cases = [
        // default not listed
        "schema_version = 1\ndefault = \"x\"\nactive = \"a\"\nprofiles = [\"a\"]\n",
        // active not listed
        "schema_version = 1\ndefault = \"a\"\nactive = \"x\"\nprofiles = [\"a\"]\n",
        // empty list
        "schema_version = 1\ndefault = \"a\"\nactive = \"a\"\nprofiles = []\n",
        // duplicate name
        "schema_version = 1\ndefault = \"a\"\nactive = \"a\"\nprofiles = [\"a\", \"a\"]\n",
        // reserved name in the index
        "schema_version = 1\ndefault = \"nul\"\nactive = \"nul\"\nprofiles = [\"nul\"]\n",
        // path separator in the index
        "schema_version = 1\ndefault = \"a\"\nactive = \"a\"\nprofiles = [\"a\", \"../b\"]\n",
    ];
    for text in cases {
        assert!(parse_index(text).is_err(), "accepted: {text}");
    }
}

#[test]
fn credential_like_key_in_profile_settings_is_refused() {
    let root = tempfile::tempdir().unwrap();
    let mut store = open_in(root.path());
    store.create("kids").unwrap();
    let path = store.settings_path("kids").unwrap();
    fs::write(&path, "[playback]\naccess_token = \"not-a-real-value\"\n").unwrap();

    assert!(matches!(
        store.load_settings("kids").unwrap_err(),
        ProfileError::Settings(SettingsError::SecretLikeKey { .. })
    ));
    // Switching into the profile is refused, and the pointer does not move.
    assert!(matches!(
        store.set_active("kids").unwrap_err(),
        ProfileError::Settings(SettingsError::SecretLikeKey { .. })
    ));
    assert_eq!(store.active_profile(), "default");
    // The refused file is left exactly as it was.
    assert_eq!(
        fs::read_to_string(&path).unwrap(),
        "[playback]\naccess_token = \"not-a-real-value\"\n"
    );
}

#[test]
fn credential_like_key_in_default_profile_settings_is_refused() {
    let root = tempfile::tempdir().unwrap();
    let store = open_in(root.path());
    fs::write(
        store.settings_path("default").unwrap(),
        "password = \"not-a-real-value\"\n",
    )
    .unwrap();
    assert!(matches!(
        store.load_settings("default").unwrap_err(),
        ProfileError::Settings(SettingsError::SecretLikeKey { .. })
    ));
}

#[test]
fn saving_profile_settings_that_fail_validation_writes_nothing() {
    let root = tempfile::tempdir().unwrap();
    let store = open_in(root.path());
    let path = store.settings_path("default").unwrap();
    let before = fs::read_to_string(&path).unwrap();
    let mut bad = Settings::default();
    bad.audio.max_volume_percent = 301;
    assert!(store.save_settings("default", &bad).is_err());
    assert_eq!(fs::read_to_string(&path).unwrap(), before);
}
