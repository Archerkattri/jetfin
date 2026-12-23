//! Extended player hotkeys (Jetfin 1.0.13 quick win 3).
//!
//! Pure mapping from a [`KeyChord`] to a [`PlayerHotkey`] intent. Applying the
//! intent (seeking, stepping, changing speed) belongs to the player adapter;
//! nothing here touches mpv, egui or the network.
//!
//! Only Shift may accompany a player hotkey. Ctrl, Alt and Meta chords belong
//! to the application shell, so they never reach playback.

use crate::keymap::KeyChord;

/// Seek distance for `J` and `L`, in seconds.
pub const SEEK_STEP_SECONDS: i64 = 10;

/// Seek distance for `Shift+J` and `Shift+L`, in seconds.
pub const SEEK_COARSE_SECONDS: i64 = 30;

/// An intent produced by an extended player hotkey.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PlayerHotkey {
    /// Seek by this many seconds; negative moves backward.
    SeekSeconds(i64),
    /// Jump to this percentage of the duration, 0 to 90.
    JumpToPercent(u8),
    /// Step this many frames; negative moves backward.
    StepFrames(i32),
    /// Move this many rungs on the playback-speed ladder; negative slows down.
    StepSpeed(i32),
    /// Show or hide subtitles.
    ToggleSubtitles,
}

/// Map a chord to an extended player hotkey.
///
/// `J`/`L` seek 10 seconds, `Shift+J`/`Shift+L` seek 30, digits `0`-`9` jump
/// to 0-90 percent, `,`/`.` step one frame, `<`/`>` change speed by 0.25x and
/// `V` toggles subtitles. `Shift+,` and `Shift+.` are accepted as `<` and `>`.
/// Any chord with Ctrl, Alt or Meta is not a player hotkey.
pub fn player_hotkey(chord: &KeyChord) -> Option<PlayerHotkey> {
    if chord.ctrl || chord.alt || chord.meta {
        return None;
    }
    let pressed = single_key(chord.key.as_str())?;
    let shift = chord.shift;
    match pressed {
        'J' => Some(PlayerHotkey::SeekSeconds(if shift {
            -SEEK_COARSE_SECONDS
        } else {
            -SEEK_STEP_SECONDS
        })),
        'L' => Some(PlayerHotkey::SeekSeconds(if shift {
            SEEK_COARSE_SECONDS
        } else {
            SEEK_STEP_SECONDS
        })),
        '0'..='9' if !shift => pressed
            .to_digit(10)
            .and_then(|digit| u8::try_from(digit).ok())
            .map(|digit| PlayerHotkey::JumpToPercent(digit * 10)),
        ',' if !shift => Some(PlayerHotkey::StepFrames(-1)),
        '.' if !shift => Some(PlayerHotkey::StepFrames(1)),
        ',' | '<' if shift || pressed == '<' => Some(PlayerHotkey::StepSpeed(-1)),
        '.' | '>' if shift || pressed == '>' => Some(PlayerHotkey::StepSpeed(1)),
        'V' if !shift => Some(PlayerHotkey::ToggleSubtitles),
        _ => None,
    }
}

/// The key as one uppercase character, or `None` for names such as `Media Play`.
fn single_key(key: &str) -> Option<char> {
    let mut chars = key.chars();
    let first = chars.next()?;
    if chars.next().is_some() {
        return None;
    }
    Some(first.to_ascii_uppercase())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn chord(text: &str) -> KeyChord {
        KeyChord::parse(text).expect("valid test chord")
    }

    #[test]
    fn j_and_l_seek_ten_seconds() {
        for (text, expected) in [
            ("J", -SEEK_STEP_SECONDS),
            ("L", SEEK_STEP_SECONDS),
            ("j", -SEEK_STEP_SECONDS),
            ("l", SEEK_STEP_SECONDS),
        ] {
            assert_eq!(
                player_hotkey(&chord(text)),
                Some(PlayerHotkey::SeekSeconds(expected)),
                "{text}"
            );
        }
    }

    #[test]
    fn shift_j_and_l_seek_thirty_seconds() {
        assert_eq!(
            player_hotkey(&chord("Shift+J")),
            Some(PlayerHotkey::SeekSeconds(-SEEK_COARSE_SECONDS))
        );
        assert_eq!(
            player_hotkey(&chord("Shift+L")),
            Some(PlayerHotkey::SeekSeconds(SEEK_COARSE_SECONDS))
        );
    }

    #[test]
    fn digits_jump_to_ten_percent_steps() {
        for digit in 0..=9u8 {
            let text = digit.to_string();
            assert_eq!(
                player_hotkey(&chord(&text)),
                Some(PlayerHotkey::JumpToPercent(digit * 10)),
                "{text}"
            );
        }
    }

    #[test]
    fn comma_and_period_step_one_frame() {
        assert_eq!(
            player_hotkey(&chord(",")),
            Some(PlayerHotkey::StepFrames(-1))
        );
        assert_eq!(
            player_hotkey(&chord(".")),
            Some(PlayerHotkey::StepFrames(1))
        );
    }

    #[test]
    fn angle_brackets_step_speed_and_shifted_comma_period_are_accepted() {
        assert_eq!(
            player_hotkey(&chord("<")),
            Some(PlayerHotkey::StepSpeed(-1))
        );
        assert_eq!(player_hotkey(&chord(">")), Some(PlayerHotkey::StepSpeed(1)));
        assert_eq!(
            player_hotkey(&chord("Shift+,")),
            Some(PlayerHotkey::StepSpeed(-1))
        );
        assert_eq!(
            player_hotkey(&chord("Shift+.")),
            Some(PlayerHotkey::StepSpeed(1))
        );
    }

    #[test]
    fn v_toggles_subtitles_without_shift() {
        assert_eq!(
            player_hotkey(&chord("V")),
            Some(PlayerHotkey::ToggleSubtitles)
        );
        assert_eq!(
            player_hotkey(&chord("v")),
            Some(PlayerHotkey::ToggleSubtitles)
        );
        assert_eq!(player_hotkey(&chord("Shift+V")), None);
    }

    #[test]
    fn app_modifiers_are_never_player_hotkeys() {
        for text in ["Ctrl+J", "Alt+L", "Meta+K", "Ctrl+Shift+J"] {
            assert_eq!(player_hotkey(&chord(text)), None, "{text}");
        }
    }

    #[test]
    fn shifted_digits_and_unknown_keys_are_ignored() {
        for text in ["Shift+1", "Q", "Media Play"] {
            assert_eq!(player_hotkey(&chord(text)), None, "{text}");
        }
    }
}
