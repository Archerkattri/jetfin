//! Writing direction and bidirectional-text helpers.
//!
//! This crate owns the direction *data*: which locales are right-to-left, the isolate
//! wrappers that keep a mixed run (a Latin title inside an RTL shell, an Arabic title
//! inside an English one) from reordering its neighbours, and the mirror table for paired
//! punctuation. The renderer owns the layout: egui 0.37 has no bidi or shaping, so a UI
//! must explicitly mirror its layouts and align text at the start edge.
//!
//! Isolates are the Unicode bidi controls U+2066..U+2069. A renderer that implements the
//! bidi algorithm treats the wrapped run as one neutral object; one that does not simply
//! draws the controls as zero-width. They are never part of a persisted value.

use crate::locale::LocaleId;

/// Unicode LEFT-TO-RIGHT ISOLATE (LRI).
pub const LRI: char = '\u{2066}';
/// Unicode RIGHT-TO-LEFT ISOLATE (RLI).
pub const RLI: char = '\u{2067}';
/// Unicode FIRST-STRONG ISOLATE (FSI).
pub const FSI: char = '\u{2068}';
/// Unicode POP DIRECTIONAL ISOLATE (PDI).
pub const PDI: char = '\u{2069}';
/// Unicode LEFT-TO-RIGHT MARK (LRM).
pub const LRM: char = '\u{200E}';
/// Unicode RIGHT-TO-LEFT MARK (RLM).
pub const RLM: char = '\u{200F}';

/// Text and layout direction.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Direction {
    /// Left to right: the shipped default.
    #[default]
    Ltr,
    /// Right to left.
    Rtl,
}

impl Direction {
    /// Both directions, LTR first.
    pub const ALL: [Self; 2] = [Self::Ltr, Self::Rtl];

    /// Direction of a locale's likely script.
    ///
    /// `ar-XB`, the CLDR right-to-left pseudo-locale, is RTL through its `ar` language.
    pub fn of(locale: &LocaleId) -> Self {
        if is_rtl_language(locale.language()) {
            Self::Rtl
        } else {
            Self::Ltr
        }
    }

    /// True for right-to-left.
    pub const fn is_rtl(self) -> bool {
        matches!(self, Self::Rtl)
    }

    /// True for left-to-right.
    pub const fn is_ltr(self) -> bool {
        matches!(self, Self::Ltr)
    }

    /// The other direction.
    pub const fn flipped(self) -> Self {
        match self {
            Self::Ltr => Self::Rtl,
            Self::Rtl => Self::Ltr,
        }
    }

    /// True when the start edge of a line is its left edge.
    pub const fn starts_on_left(self) -> bool {
        self.is_ltr()
    }

    /// The isolate that carries this direction.
    pub const fn isolate_char(self) -> char {
        match self {
            Self::Ltr => LRI,
            Self::Rtl => RLI,
        }
    }

    /// The embedding mark for this direction (LRM or RLM).
    pub const fn mark(self) -> char {
        match self {
            Self::Ltr => LRM,
            Self::Rtl => RLM,
        }
    }
}

/// Languages whose default script is written right to left.
///
/// CLDR's likely-subtags data decides each tag's script; this list keeps only languages
/// whose likely script is RTL (Arabic, Hebrew, Syriac, Thaana, N'Ko, Hanifi Rohingya, ...).
/// Ambiguous tags such as `ku` (likely Latin) are deliberately absent: direction follows
/// the script, and [`LocaleId`] carries no script subtag. Script-only cases such as Adlam
/// (a script of Fulah, whose CLDR default is Latin) cannot be detected from a language
/// subtag at all.
pub const RTL_LANGUAGES: &[&str] = &[
    "ar", "arc", "bal", "ckb", "dv", "fa", "glk", "he", "ks", "mzn", "nqo", "prs", "ps", "rhg",
    "sd", "skr", "syr", "ug", "ur", "yi",
];

/// True when `language` (a two- or three-letter ISO 639 code, any case) is written right
/// to left by default.
pub fn is_rtl_language(language: &str) -> bool {
    let language = language.to_ascii_lowercase();
    RTL_LANGUAGES.contains(&language.as_str())
}

/// Wraps `text` in the isolate for `direction`. Empty text stays empty: an isolate pair
/// around nothing is noise in accessible names and in golden strings.
pub fn isolate(text: &str, direction: Direction) -> String {
    if text.is_empty() {
        return String::new();
    }
    let mut out = String::with_capacity(text.len() + 2);
    out.push(direction.isolate_char());
    out.push_str(text);
    out.push(PDI);
    out
}

/// Wraps an embedded `text` in the isolate opposite `ui_direction`.
///
/// This is the common case in a media app: a Latin movie title inside an Arabic shell
/// (or an Arabic title inside the English shell) must keep its own character order
/// instead of being reordered as part of the surrounding sentence.
pub fn isolate_embedded(text: &str, ui_direction: Direction) -> String {
    isolate(text, ui_direction.flipped())
}

/// Removes isolate initiators, the pop character and the two direction marks. Used when
/// text is measured or compared without its display wrappers.
pub fn strip_isolates(text: &str) -> String {
    text.chars()
        .filter(|c| !matches!(*c, LRI | RLI | FSI | PDI | LRM | RLM))
        .collect()
}

/// Mirrors one paired character, or returns it unchanged.
///
/// `{}` is deliberately absent: braces are template syntax in this crate and must survive
/// unchanged.
pub fn mirror_char(c: char) -> char {
    match c {
        '(' => ')',
        ')' => '(',
        '[' => ']',
        ']' => '[',
        '<' => '>',
        '>' => '<',
        '«' => '»',
        '»' => '«',
        '‹' => '›',
        '›' => '‹',
        '←' => '→',
        '→' => '←',
        '◀' => '▶',
        '▶' => '◀',
        '⏴' => '⏵',
        '⏵' => '⏴',
        '❮' => '❯',
        '❯' => '❮',
        other => other,
    }
}

/// Mirrors paired punctuation and arrows. See [`mirror_char`].
pub fn mirror_text(text: &str) -> String {
    text.chars().map(mirror_char).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn locale(tag: &str) -> LocaleId {
        LocaleId::parse(tag).expect("test locale parses")
    }

    #[test]
    fn direction_follows_the_language() {
        assert_eq!(Direction::of(&locale("en-US")), Direction::Ltr);
        assert_eq!(Direction::of(&locale("de-DE")), Direction::Ltr);
        assert_eq!(Direction::of(&locale("ar")), Direction::Rtl);
        assert_eq!(Direction::of(&locale("he-IL")), Direction::Rtl);
        assert_eq!(Direction::of(&locale("fa")), Direction::Rtl);
        assert_eq!(Direction::of(&locale("ur-PK")), Direction::Rtl);
        assert_eq!(Direction::of(&locale("rhg")), Direction::Rtl);
        assert_eq!(Direction::of(&locale("ar-XB")), Direction::Rtl);
        // Ambiguous tags keep the LTR default until a script subtag exists.
        assert_eq!(Direction::of(&locale("ku")), Direction::Ltr);
    }

    #[test]
    fn language_codes_are_case_insensitive_and_exact() {
        assert!(is_rtl_language("AR"));
        assert!(is_rtl_language("he"));
        assert!(!is_rtl_language("en"));
        assert!(!is_rtl_language("a"));
        assert!(!is_rtl_language(""));
    }

    #[test]
    fn flips_and_edges() {
        assert_eq!(Direction::Ltr.flipped(), Direction::Rtl);
        assert_eq!(Direction::Rtl.flipped(), Direction::Ltr);
        assert!(Direction::Ltr.starts_on_left());
        assert!(!Direction::Rtl.starts_on_left());
        assert_eq!(Direction::default(), Direction::Ltr);
        assert_eq!(Direction::ALL, [Direction::Ltr, Direction::Rtl]);
    }

    #[test]
    fn isolation_wraps_non_empty_text_only() {
        assert_eq!(isolate("", Direction::Rtl), "");
        assert_eq!(
            isolate("Settings", Direction::Rtl),
            "\u{2067}Settings\u{2069}"
        );
        assert_eq!(
            isolate_embedded("مرحبا", Direction::Ltr),
            "\u{2067}مرحبا\u{2069}"
        );
        assert_eq!(
            isolate_embedded("The Matrix", Direction::Rtl),
            "\u{2066}The Matrix\u{2069}"
        );
    }

    #[test]
    fn stripping_isolates_returns_the_plain_text() {
        let wrapped = isolate("Back", Direction::Rtl);
        assert_eq!(strip_isolates(&wrapped), "Back");
        assert_eq!(strip_isolates("plain"), "plain");
        let marked = format!("{RLM}hello{LRM}");
        assert_eq!(strip_isolates(&marked), "hello");
    }

    #[test]
    fn mirroring_swaps_pairs_and_keeps_braces() {
        assert_eq!(mirror_text("(a) [b] <c> «d»"), ")a( ]b[ >c< »d«");
        assert_eq!(mirror_text("← Back ▶"), "→ Back ◀");
        assert_eq!(mirror_text("{name} {{literal}}"), "{name} {{literal}}");
        assert_eq!(mirror_text("no pairs"), "no pairs");
    }
}
