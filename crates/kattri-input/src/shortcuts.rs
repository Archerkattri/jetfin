//! Display labels and macOS-native shortcut actions.

use crate::keymap::KeyChord;

/// Platform used to decide which modifier is primary and how a shortcut is written.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ShortcutPlatform {
    MacOs,
    Windows,
    Linux,
}

impl ShortcutPlatform {
    /// Whether this platform uses the macOS modifier conventions.
    pub const fn is_macos(self) -> bool {
        matches!(self, Self::MacOs)
    }
}

/// A macOS-native shortcut handled by the player or window shell.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MacShortcutAction {
    /// `Cmd+[`
    Back,
    /// `Cmd+]`
    Forward,
    /// `Ctrl+Cmd+F`
    Fullscreen,
}

/// The macOS Command glyph, U+2318. Escaped so an editor cannot re-encode it.
const COMMAND_SYMBOL: &str = "\u{2318}";

/// Label for a shortcut on the platform-primary modifier.
///
/// macOS writes Command as `⌘` (U+2318); Windows and Linux write Control as `Ctrl+`.
/// `primary_shortcut_label(ShortcutPlatform::MacOs, "K")` is `⌘K` and
/// `primary_shortcut_label(ShortcutPlatform::Windows, "K")` is `Ctrl+K`.
pub fn primary_shortcut_label(platform: ShortcutPlatform, key: &str) -> String {
    if platform.is_macos() {
        format!("{COMMAND_SYMBOL}{key}")
    } else {
        format!("Ctrl+{key}")
    }
}

/// Map a chord to a macOS-native action.
///
/// `Cmd+[` goes back, `Cmd+]` goes forward and `Ctrl+Cmd+F` toggles
/// fullscreen. The modifier set must match exactly: `Cmd+F` is not fullscreen
/// and `Shift+Cmd+[` is not back.
pub fn mac_shortcut_action(chord: &KeyChord) -> Option<MacShortcutAction> {
    let key = chord.key.as_str();
    match (chord.ctrl, chord.shift, chord.alt, chord.meta) {
        (false, false, false, true) if key == "[" => Some(MacShortcutAction::Back),
        (false, false, false, true) if key == "]" => Some(MacShortcutAction::Forward),
        (true, false, false, true) if key.eq_ignore_ascii_case("F") => {
            Some(MacShortcutAction::Fullscreen)
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn chord(text: &str) -> KeyChord {
        KeyChord::parse(text).expect("valid test chord")
    }

    #[test]
    fn primary_shortcut_is_command_on_macos_and_control_elsewhere() {
        assert_eq!(
            primary_shortcut_label(ShortcutPlatform::MacOs, "K"),
            "\u{2318}K"
        );
        assert_eq!(
            primary_shortcut_label(ShortcutPlatform::Windows, "K"),
            "Ctrl+K"
        );
        assert_eq!(
            primary_shortcut_label(ShortcutPlatform::Linux, "K"),
            "Ctrl+K"
        );
        assert_eq!(
            primary_shortcut_label(ShortcutPlatform::MacOs, "["),
            "\u{2318}["
        );
    }

    #[test]
    fn the_macos_command_label_is_the_place_of_interest_sign() {
        let label = primary_shortcut_label(ShortcutPlatform::MacOs, "K");
        assert_eq!(label.chars().next(), Some('\u{2318}'));
        assert_eq!(label.chars().count(), 2, "one Command sign and one key");
        assert_eq!(label, "\u{2318}K");
    }

    #[test]
    fn mac_shortcut_actions_cover_back_forward_and_fullscreen() {
        assert_eq!(
            mac_shortcut_action(&chord("Meta+[")),
            Some(MacShortcutAction::Back)
        );
        assert_eq!(
            mac_shortcut_action(&chord("Meta+]")),
            Some(MacShortcutAction::Forward)
        );
        assert_eq!(
            mac_shortcut_action(&chord("Ctrl+Meta+F")),
            Some(MacShortcutAction::Fullscreen)
        );
        assert_eq!(
            mac_shortcut_action(&chord("Ctrl+Meta+f")),
            Some(MacShortcutAction::Fullscreen)
        );
    }

    #[test]
    fn mac_shortcut_actions_require_the_exact_modifier_set() {
        for text in [
            "Meta+F",
            "Ctrl+F",
            "Ctrl+Meta+[",
            "Meta+Shift+[",
            "Meta+Alt+]",
            "Ctrl+Meta+Shift+F",
        ] {
            assert_eq!(mac_shortcut_action(&chord(text)), None, "{text}");
        }
    }
}
