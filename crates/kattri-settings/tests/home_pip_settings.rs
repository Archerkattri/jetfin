//! The combined Continue Watching + Next Up switch and the remembered
//! picture-in-picture placement. Everything here goes through the public
//! load/save API, so it exercises the real default, clamp and unknown-key paths.

use kattri_settings::{
    LoadWarning, PIP_DEFAULT_HEIGHT, PIP_DEFAULT_WIDTH, PIP_HEIGHT_MAX, PIP_HEIGHT_MIN,
    PIP_WIDTH_MAX, PIP_WIDTH_MIN, PipPlacementSetting, Settings, load_from_str,
    load_from_str_with_report, to_toml_string,
};

#[test]
fn missing_keys_keep_the_combined_row_off_and_pip_unset() {
    let settings = load_from_str("").expect("an empty document loads defaults");
    assert!(!settings.general.home_combine_continue_next_up);
    assert!(!settings.general.combine_continue_and_next_up());
    assert_eq!(settings.window.pip_placement, None);

    let text = to_toml_string(&settings).expect("default settings serialize");
    assert!(
        !text.contains("pip_placement"),
        "a default document keeps its version 3 shape: {text}"
    );
}

#[test]
fn combined_row_and_pip_placement_round_trip() {
    let mut settings = Settings::default();
    settings.general.set_combine_continue_and_next_up(true);
    settings.window.pip_placement = Some(PipPlacementSetting {
        x: -1280,
        y: 48,
        width: 640,
        height: 360,
        always_on_top: false,
        ..PipPlacementSetting::default()
    });

    let text = to_toml_string(&settings).expect("settings serialize");
    assert!(
        text.contains("home_combine_continue_next_up = true"),
        "{text}"
    );
    assert!(
        !text.contains("combine_continue_and_next_up"),
        "there is one stored combine key, not two: {text}"
    );
    assert!(text.contains("[window.pip_placement]"), "{text}");

    let reloaded = load_from_str(&text).expect("settings reload");
    assert_eq!(reloaded, settings);
    assert!(reloaded.general.combine_continue_and_next_up());
    assert_eq!(reloaded.window.pip_placement, settings.window.pip_placement);
}

#[test]
fn a_partial_pip_table_uses_the_remembered_defaults() {
    let (settings, warnings) = load_from_str_with_report("[window.pip_placement]\nx = 30\n")
        .expect("a partial pip table loads");
    let pip = settings.window.pip_placement.expect("pip placement parsed");
    assert_eq!(pip.x, 30);
    assert_eq!(pip.y, 0);
    assert_eq!(pip.width, PIP_DEFAULT_WIDTH);
    assert_eq!(pip.height, PIP_DEFAULT_HEIGHT);
    assert!(pip.always_on_top, "PiP starts pinned");
    assert!(
        !warnings
            .iter()
            .any(|warning| matches!(warning, LoadWarning::ClampedField(_))),
        "defaults are in range: {warnings:?}"
    );
}

#[test]
fn out_of_range_pip_sizes_clamp_on_load_and_are_reported() {
    for (width, height, expected_width, expected_height) in [
        ("0", "0", PIP_WIDTH_MIN, PIP_HEIGHT_MIN),
        ("1", "1", PIP_WIDTH_MIN, PIP_HEIGHT_MIN),
        ("4294967295", "4294967295", PIP_WIDTH_MAX, PIP_HEIGHT_MAX),
        ("480", "270", PIP_DEFAULT_WIDTH, PIP_DEFAULT_HEIGHT),
    ] {
        let text = format!(
            "[window.pip_placement]\nx = -40\ny = 12\nwidth = {width}\nheight = {height}\nalways_on_top = false\n"
        );
        let (settings, warnings) = load_from_str_with_report(&text).expect("pip placement loads");
        let pip = settings
            .window
            .pip_placement
            .expect("the pip placement is present");
        assert_eq!(
            (pip.width, pip.height),
            (expected_width, expected_height),
            "input {width}x{height}"
        );
        assert_eq!((pip.x, pip.y), (-40, 12), "the position is kept");
        assert!(!pip.always_on_top);

        let clamped: Vec<&str> = warnings
            .iter()
            .filter_map(|warning| match warning {
                LoadWarning::ClampedField(field) => Some(*field),
                _ => None,
            })
            .collect();
        let mut expected = Vec::new();
        if width != expected_width.to_string().as_str() {
            expected.push("window.pip_placement.width");
        }
        if height != expected_height.to_string().as_str() {
            expected.push("window.pip_placement.height");
        }
        assert_eq!(clamped, expected, "input {width}x{height}: {warnings:?}");
    }
}

#[test]
fn an_out_of_range_pip_size_cannot_be_saved() {
    let mut settings = Settings::default();
    settings.window.pip_placement = Some(PipPlacementSetting {
        width: 0,
        ..PipPlacementSetting::default()
    });
    assert!(
        to_toml_string(&settings).is_err(),
        "an unclamped zero width must never reach the file"
    );
}

#[test]
fn unknown_keys_survive_next_to_the_new_settings() {
    let text = "\
schema_version = 3
[general]
home_combine_continue_next_up = true
future_home_key = \"keep\"
[window]
future_window_key = 7
[window.pip_placement]
width = 480
height = 270
future_pip_key = true
";
    let settings = load_from_str(text).expect("document loads");
    assert!(settings.general.combine_continue_and_next_up());
    let pip = settings
        .window
        .pip_placement
        .as_ref()
        .expect("pip placement parsed");
    assert_eq!(
        pip.unknown.get("future_pip_key"),
        Some(&toml::Value::Boolean(true))
    );

    let saved = to_toml_string(&settings).expect("settings save");
    assert!(saved.contains("future_home_key = \"keep\""), "{saved}");
    assert!(saved.contains("future_window_key = 7"), "{saved}");
    assert!(saved.contains("future_pip_key = true"), "{saved}");

    let reloaded = load_from_str(&saved).expect("saved settings reload");
    assert_eq!(reloaded, settings);
}
