//! The right-to-left pseudo-locale used by layout, bidi and long-text tests.
//!
//! `ar-XB` is the CLDR name for the bidi pseudo-locale. It is generated from a source
//! catalog instead of shipped as a file, so it always has exactly the source's ids and
//! can never drift from `en-US`.
//!
//! Each value is transformed, never translated:
//! - `{placeholders}` and the literal `{{` / `}}` pairs are kept exactly, so templates
//!   still render;
//! - paired punctuation and arrows are mirrored;
//! - ASCII letters are accented, so a string that bypasses the catalog is obvious;
//! - each word grows by about a third with a middle dot, to exercise wrapping, elision
//!   and focus reachability with long text;
//! - the result is wrapped in RLI...PDI so an RTL renderer treats it as one run.
//!
//! It is a testing aid, not a translation: no user should read it as a language.

use crate::I18nError;
use crate::catalog::Catalog;
use crate::direction::{PDI, RLI};
use crate::locale::LocaleId;

/// Locale tag of the RTL pseudo-locale.
pub const PSEUDO_RTL_TAG: &str = "ar-XB";

/// Filler appended to each word to lengthen it: one character per three characters of
/// the word. The middle dot exists in every shipped font.
const LENGTH_FILLER: char = '·';

/// Accented stand-in for an ASCII letter. Only Latin-1 Supplement and Latin Extended-A
/// characters are used, which the bundled fonts cover. Non-letters are unchanged.
fn accent(c: char) -> char {
    match c {
        'a' => 'ä',
        'b' => 'ƀ',
        'c' => 'ç',
        'd' => 'ð',
        'e' => 'ë',
        'f' => 'ƒ',
        'g' => 'ĝ',
        'h' => 'ħ',
        'i' => 'ï',
        'j' => 'ĵ',
        'k' => 'ķ',
        'l' => 'ļ',
        'm' => 'ɱ',
        'n' => 'ñ',
        'o' => 'ö',
        'p' => 'þ',
        'r' => 'ř',
        's' => 'š',
        't' => 'ţ',
        'u' => 'ü',
        'v' => 'ṽ',
        'w' => 'ŵ',
        'x' => 'ẋ',
        'y' => 'ÿ',
        'z' => 'ž',
        'A' => 'Ä',
        'B' => 'Ɓ',
        'C' => 'Ç',
        'D' => 'Ð',
        'E' => 'Ë',
        'F' => 'Ƒ',
        'G' => 'Ĝ',
        'H' => 'Ħ',
        'I' => 'Ï',
        'J' => 'Ĵ',
        'K' => 'Ķ',
        'L' => 'Ļ',
        'M' => 'Ṁ',
        'N' => 'Ñ',
        'O' => 'Ö',
        'P' => 'Þ',
        'R' => 'Ř',
        'S' => 'Š',
        'T' => 'Ţ',
        'U' => 'Ü',
        'V' => 'Ṽ',
        'W' => 'Ŵ',
        'X' => 'Ẋ',
        'Y' => 'Ÿ',
        'Z' => 'Ž',
        other => other,
    }
}

/// Transforms one catalog value into its RTL pseudo form. See the module documentation.
pub fn pseudo_rtl_text(value: &str) -> String {
    if value.is_empty() {
        return String::new();
    }
    let mut out = String::with_capacity(value.len() + value.len() / 3 + 2);
    out.push(RLI);
    let mut text_start = 0;
    let mut index = 0;
    let bytes = value.as_bytes();
    while index < bytes.len() {
        if bytes[index] != b'{' {
            index += 1;
            continue;
        }
        // `{{` is a literal brace, kept for the text pass.
        if bytes.get(index + 1) == Some(&b'{') {
            index += 2;
            continue;
        }
        let Some(close) = value[index + 1..].find('}') else {
            break;
        };
        let end = index + 1 + close;
        let name = &value[index + 1..end];
        let valid = !name.is_empty() && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_');
        if valid {
            transform_text(&value[text_start..index], &mut out);
            out.push_str(&value[index..=end]);
            index = end + 1;
            text_start = index;
        } else {
            index += 1;
        }
    }
    transform_text(&value[text_start..], &mut out);
    out.push(PDI);
    out
}

/// Mirrors, accents and lengthens a chunk of plain text, keeping every non-letter as is.
fn transform_text(chunk: &str, out: &mut String) {
    let mut word_len = 0usize;
    for c in chunk.chars() {
        if c.is_ascii_alphanumeric() {
            word_len += 1;
            out.push(accent(c));
            continue;
        }
        for _ in 0..word_len / 3 {
            out.push(LENGTH_FILLER);
        }
        word_len = 0;
        out.push(crate::direction::mirror_char(c));
    }
    for _ in 0..word_len / 3 {
        out.push(LENGTH_FILLER);
    }
}

/// The pseudo catalog for `source`: same ids, transformed values, `ar-XB` locale.
pub fn pseudo_rtl_catalog(source: &Catalog) -> Result<Catalog, I18nError> {
    let mut catalog = Catalog::new(LocaleId::pseudo_rtl());
    for id in source.ids() {
        let value = source.get(id).unwrap_or_default();
        catalog.insert(id, &pseudo_rtl_text(value))?;
    }
    Ok(catalog)
}

/// The RTL pseudo catalog generated from the shipped English catalog.
pub fn pseudo_rtl() -> Result<Catalog, I18nError> {
    pseudo_rtl_catalog(&crate::english()?)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::direction::Direction;

    #[test]
    fn pseudo_locale_is_rtl() {
        assert_eq!(LocaleId::pseudo_rtl().to_string(), PSEUDO_RTL_TAG);
        assert_eq!(LocaleId::pseudo_rtl().direction(), Direction::Rtl);
    }

    #[test]
    fn values_are_wrapped_and_lengthened() {
        let short = pseudo_rtl_text("Back");
        assert!(short.starts_with(RLI), "{short:?}");
        assert!(short.ends_with(PDI), "{short:?}");
        assert!(short.chars().count() > "Back".chars().count());
        let long = pseudo_rtl_text("Continue watching");
        assert!(
            long.chars().count() >= "Continue watching".chars().count() + 4,
            "{long:?}"
        );
        assert_eq!(pseudo_rtl_text(""), "");
    }

    #[test]
    fn placeholders_and_literal_braces_survive() {
        let text = pseudo_rtl_text("Hello {name}, you have {count} items");
        assert!(text.contains("{name}"), "{text}");
        assert!(text.contains("{count}"), "{text}");
        let literal = pseudo_rtl_text("Use {{x}} for {v}");
        assert!(literal.contains("{{"), "{literal}");
        assert!(literal.contains("}}"), "{literal}");
        assert!(literal.contains("{v}"), "{literal}");
    }

    #[test]
    fn punctuation_is_mirrored() {
        let text = pseudo_rtl_text("(a) [b] →");
        assert!(text.contains(")ä("), "{text}");
        assert!(text.contains("]ƀ["), "{text}");
        assert!(text.contains("←"), "{text}");
    }

    #[test]
    fn letters_are_accented() {
        let text = pseudo_rtl_text("Settings");
        assert!(text.contains('Š'), "{text}");
        assert!(text.contains('ë'), "{text}");
    }

    #[test]
    fn catalog_keeps_ids_and_parses() {
        let source = crate::english().expect("en-US parses");
        let pseudo = pseudo_rtl().expect("pseudo catalog builds");
        assert_eq!(pseudo.locale(), &LocaleId::pseudo_rtl());
        assert_eq!(pseudo.len(), source.len());
        for id in source.ids() {
            let value = pseudo.get(id).expect("every source id is present");
            assert!(value.starts_with(RLI), "{id}: {value:?}");
            assert!(value.ends_with(PDI), "{id}: {value:?}");
        }
    }
}
