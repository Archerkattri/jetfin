//! The interface language: which shipped catalog the shell renders from, and its
//! direction.
//!
//! Each language is initialized on demand and retained for static UI string references.
//! Switching languages updates the active catalog between frames.

use std::collections::BTreeMap;
use std::sync::{OnceLock, RwLock};

use kattri_i18n::{Catalog, Direction, LocaleId, Translator, english, german_stub, pseudo_rtl};

/// Which shipped catalog supplies a locale's translations.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum CatalogSource {
    English,
    German,
    PseudoRtl,
}

impl CatalogSource {
    fn build(self) -> Result<Catalog, kattri_i18n::I18nError> {
        match self {
            Self::English => english(),
            Self::German => german_stub(),
            Self::PseudoRtl => pseudo_rtl(),
        }
    }
}

/// One language the picker offers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct LocaleChoice {
    /// Locale tag persisted in settings, e.g. `en-US`.
    pub(crate) tag: &'static str,
    /// The language's own name; language names are conventionally not translated.
    pub(crate) name: &'static str,
    /// A testing aid rather than a translation of the product.
    pub(crate) testing: bool,
    /// The shipped catalog for this tag. Required, so a new entry cannot silently
    /// fall back to English (and therefore LTR) by omitting it.
    pub(crate) catalog: CatalogSource,
}

/// The shipped languages, in display order. `ar-XB` is the generated RTL pseudo-locale:
/// it is listed so a tester can exercise right-to-left layout before a real Arabic
/// translation exists.
pub(crate) const LOCALES: &[LocaleChoice] = &[
    LocaleChoice {
        tag: "en-US",
        name: "English",
        testing: false,
        catalog: CatalogSource::English,
    },
    LocaleChoice {
        tag: "de-DE",
        name: "Deutsch",
        testing: false,
        catalog: CatalogSource::German,
    },
    LocaleChoice {
        tag: "ar-XB",
        name: "RTL pseudo",
        testing: true,
        catalog: CatalogSource::PseudoRtl,
    },
];

/// One locale's messages, flattened for the two lookup helpers.
struct UiCatalog {
    /// Fully rendered text for messages without arguments.
    plain: BTreeMap<String, String>,
    /// Raw templates, so arguments can be supplied later.
    templates: BTreeMap<String, String>,
    direction: Direction,
}

/// Builds one locale's flattened catalog. `None` when the tag does not parse, a shipped
/// catalog does not parse, or an entry's builder names a different locale; the caller then
/// falls back to English.
fn build(choice: &LocaleChoice) -> Option<UiCatalog> {
    let locale = LocaleId::parse(choice.tag).ok()?;
    let mut catalogs = vec![english().ok()?];
    let own = choice.catalog.build().ok()?;
    if own.locale() != &locale {
        // A builder that does not describe its own entry would silently render
        // English (and LTR). Refuse instead of falling back.
        return None;
    }
    if own.locale() != catalogs[0].locale() {
        catalogs.push(own);
    }
    let mut translator = Translator::new(&locale, &catalogs).ok()?;
    let fallback = catalogs.first()?;
    let mut plain = BTreeMap::new();
    let mut templates = BTreeMap::new();
    for id in fallback.ids() {
        plain.insert(id.to_owned(), translator.text(id, &[]));
        templates.insert(id.to_owned(), translator.template(id)?.to_owned());
    }
    Some(UiCatalog {
        plain,
        templates,
        direction: translator.direction(),
    })
}

fn catalog(tag: &str) -> Option<&'static UiCatalog> {
    static CATALOGS: [OnceLock<Option<UiCatalog>>; LOCALES.len()] =
        [const { OnceLock::new() }; LOCALES.len()];
    let index = LOCALES.iter().position(|choice| choice.tag == tag)?;
    let choice = LOCALES.get(index)?;
    CATALOGS.get(index)?.get_or_init(|| build(choice)).as_ref()
}

static ACTIVE: RwLock<Option<&'static UiCatalog>> = RwLock::new(None);

pub(crate) fn install(tag: &str) {
    let chosen = catalog(tag).or_else(|| catalog("en-US"));
    *ACTIVE
        .write()
        .unwrap_or_else(|poisoned| poisoned.into_inner()) = chosen;
}

fn active() -> &'static UiCatalog {
    let current = *ACTIVE
        .read()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    current
        .or_else(|| catalog("en-US"))
        .unwrap_or_else(empty_catalog)
}

/// Fallback when even the English catalog failed to build; never expected, but keeps the
/// lookup helpers total.
fn empty_catalog() -> &'static UiCatalog {
    static EMPTY: OnceLock<UiCatalog> = OnceLock::new();
    EMPTY.get_or_init(|| UiCatalog {
        plain: BTreeMap::new(),
        templates: BTreeMap::new(),
        direction: Direction::Ltr,
    })
}

/// Direction of the active interface language. Drives every mirrored layout.
pub(crate) fn direction() -> Direction {
    active().direction
}

/// Catalog text for a message without placeholders. A missing id shows the catalog's
/// missing marker, never the raw id.
pub(crate) fn text(id: &str) -> &'static str {
    active()
        .plain
        .get(id)
        .map_or(kattri_i18n::MISSING_TEXT, String::as_str)
}

/// Catalog text with `{name}` placeholders filled from `args`. Values are inserted
/// literally.
pub(crate) fn text_args(id: &str, args: &[(&str, &str)]) -> String {
    let Some(template) = active().templates.get(id) else {
        return kattri_i18n::MISSING_TEXT.to_owned();
    };
    kattri_i18n::render(template, args).map_or_else(
        |_| kattri_i18n::MISSING_TEXT.to_owned(),
        |rendered| rendered.text,
    )
}

/// The catalog for `tag`, for tests that inspect a language without installing it.
#[cfg(test)]
fn catalog_for(tag: &'static str) -> Option<(&'static UiCatalog, Direction)> {
    catalog(tag).map(|catalog| (catalog, catalog.direction))
}

#[cfg(test)]
mod tests {
    use super::*;
    use kattri_i18n::ids;

    #[test]
    fn every_shipped_locale_builds_with_the_expected_direction() {
        for choice in LOCALES {
            let (catalog, direction) = catalog_for(choice.tag).expect("shipped catalog builds");
            assert!(!catalog.plain.is_empty(), "{}", choice.tag);
            let expected = if choice.tag == "ar-XB" {
                Direction::Rtl
            } else {
                Direction::Ltr
            };
            assert_eq!(direction, expected, "{}", choice.tag);
        }
    }

    #[test]
    fn every_shipped_locale_names_a_catalog_for_its_own_tag() {
        for choice in LOCALES {
            let catalog = choice.catalog.build().expect("shipped catalog parses");
            let tag = LocaleId::parse(choice.tag).expect("shipped tag parses");
            assert_eq!(catalog.locale(), &tag, "{}", choice.tag);
        }
    }

    #[test]
    fn a_catalog_for_another_locale_is_refused_instead_of_falling_back() {
        let choice = LocaleChoice {
            tag: "de-DE",
            name: "test",
            testing: false,
            catalog: CatalogSource::English,
        };
        assert!(build(&choice).is_none());
    }

    #[test]
    fn german_overrides_the_stub_and_falls_back_for_the_rest() {
        let (german, _) = catalog_for("de-DE").expect("German catalog builds");
        assert_eq!(
            german
                .plain
                .get(ids::CONNECT_BUTTON_SUBMIT)
                .map(String::as_str),
            Some("Mit Jellyfin verbinden")
        );
        let english_catalog = english().expect("English parses");
        let english_text = english_catalog
            .get(ids::CONNECT_FIELD_USERNAME)
            .expect("English has the id");
        assert_eq!(
            german
                .plain
                .get(ids::CONNECT_FIELD_USERNAME)
                .map(String::as_str),
            Some(english_text)
        );
    }

    #[test]
    fn the_rtl_pseudo_catalog_is_longer_and_wrapped() {
        let (pseudo, direction) = catalog_for("ar-XB").expect("pseudo catalog builds");
        assert_eq!(direction, Direction::Rtl);
        let value = pseudo
            .plain
            .get(ids::SETTINGS_TAB_GENERAL)
            .expect("id exists");
        assert!(value.starts_with(kattri_i18n::RLI), "{value:?}");
        assert!(value.ends_with(kattri_i18n::PDI), "{value:?}");
        let english_catalog = english().expect("English parses");
        let english_text = english_catalog
            .get(ids::SETTINGS_TAB_GENERAL)
            .expect("English has the id");
        assert!(value.chars().count() > english_text.chars().count());
    }

    #[test]
    fn arguments_render_from_the_template_of_the_active_catalog() {
        let (german, _) = catalog_for("de-DE").expect("German catalog builds");
        // The stub has no entry for this id, so the English template is carried.
        let template = german
            .templates
            .get(ids::BROWSE_FILTER_UNSUPPORTED)
            .expect("template exists");
        let rendered = kattri_i18n::render(template, &[("filter", "Played")]).expect("renders");
        assert_eq!(
            rendered.text,
            "Jellyfin does not support the Played filter for this library. It has been hidden."
        );
    }
}
