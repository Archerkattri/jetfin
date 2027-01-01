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
    Partial(&'static str, &'static str),
    PseudoRtl,
}

impl CatalogSource {
    fn build(self) -> Result<Catalog, kattri_i18n::I18nError> {
        match self {
            Self::English => english(),
            Self::German => german_stub(),
            Self::Partial(tag, source) => Catalog::parse(LocaleId::parse(tag)?, source),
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

macro_rules! partial {
    ($tag:literal, $name:literal) => {
        LocaleChoice {
            tag: $tag,
            name: concat!($name, " (partial)"),
            testing: false,
            catalog: CatalogSource::Partial(
                $tag,
                include_str!(concat!(
                    "../../../../crates/kattri-i18n/locales/",
                    $tag,
                    "/kattri.kv"
                )),
            ),
        }
    };
}

/// Only offer locales that have real catalogs. Keep the layout test last.
pub(crate) const LOCALES: &[LocaleChoice] = &[
    LocaleChoice {
        tag: "en-US",
        name: "English",
        testing: false,
        catalog: CatalogSource::English,
    },
    LocaleChoice {
        tag: "de-DE",
        name: "Deutsch (partial)",
        testing: false,
        catalog: CatalogSource::German,
    },
    partial!("af-ZA", "Afrikaans"),
    partial!("am-ET", "አማርኛ"),
    partial!("ar-SA", "العربية"),
    partial!("as-IN", "অসমীয়া"),
    partial!("az-AZ", "Azərbaycanca"),
    partial!("be-BY", "Беларуская"),
    partial!("bg-BG", "Български"),
    partial!("bn-BD", "বাংলা"),
    partial!("bs-BA", "Bosanski"),
    partial!("ca-ES", "Català"),
    partial!("ceb-PH", "Cebuano"),
    partial!("ckb-IQ", "کوردیی ناوەندی"),
    partial!("co-FR", "Corsu"),
    partial!("cs-CZ", "Čeština"),
    partial!("cy-GB", "Cymraeg"),
    partial!("da-DK", "Dansk"),
    partial!("el-GR", "Ελληνικά"),
    partial!("en-GB", "English (UK)"),
    partial!("eo", "Esperanto"),
    partial!("es-ES", "Español"),
    partial!("es-MX", "Español (México)"),
    partial!("et-EE", "Eesti"),
    partial!("eu-ES", "Euskara"),
    partial!("fa-IR", "فارسی"),
    partial!("fi-FI", "Suomi"),
    partial!("fil-PH", "Filipino"),
    partial!("fo-FO", "Føroyskt"),
    partial!("fr-CA", "Français (Canada)"),
    partial!("fr-FR", "Français"),
    partial!("fy-NL", "Frysk"),
    partial!("ga-IE", "Gaeilge"),
    partial!("gd-GB", "Gàidhlig"),
    partial!("gl-ES", "Galego"),
    partial!("gu-IN", "ગુજરાતી"),
    partial!("ha-NG", "Hausa"),
    partial!("haw-US", "ʻŌlelo Hawaiʻi"),
    partial!("he-IL", "עברית"),
    partial!("hi-IN", "हिन्दी"),
    partial!("hr-HR", "Hrvatski"),
    partial!("ht-HT", "Kreyòl ayisyen"),
    partial!("hu-HU", "Magyar"),
    partial!("hy-AM", "Հայերեն"),
    partial!("id-ID", "Bahasa Indonesia"),
    partial!("ig-NG", "Igbo"),
    partial!("is-IS", "Íslenska"),
    partial!("it-IT", "Italiano"),
    partial!("ja-JP", "日本語"),
    partial!("jv-ID", "Basa Jawa"),
    partial!("ka-GE", "ქართული"),
    partial!("kk-KZ", "Қазақша"),
    partial!("km-KH", "ខ្មែរ"),
    partial!("kn-IN", "ಕನ್ನಡ"),
    partial!("ko-KR", "한국어"),
    partial!("ku-TR", "Kurdî"),
    partial!("ky-KG", "Кыргызча"),
    partial!("la", "Latina"),
    partial!("lb-LU", "Lëtzebuergesch"),
    partial!("lo-LA", "ລາວ"),
    partial!("lt-LT", "Lietuvių"),
    partial!("lv-LV", "Latviešu"),
    partial!("mg-MG", "Malagasy"),
    partial!("mi-NZ", "Te Reo Māori"),
    partial!("mk-MK", "Македонски"),
    partial!("ml-IN", "മലയാളം"),
    partial!("mn-MN", "Монгол"),
    partial!("mr-IN", "मराठी"),
    partial!("ms-MY", "Bahasa Melayu"),
    partial!("mt-MT", "Malti"),
    partial!("my-MM", "မြန်မာ"),
    partial!("nb-NO", "Norsk bokmål"),
    partial!("ne-NP", "नेपाली"),
    partial!("nl-NL", "Nederlands"),
    partial!("nn-NO", "Norsk nynorsk"),
    partial!("ny-MW", "Chichewa"),
    partial!("or-IN", "ଓଡ଼ିଆ"),
    partial!("pa-IN", "ਪੰਜਾਬੀ"),
    partial!("pl-PL", "Polski"),
    partial!("ps-AF", "پښتو"),
    partial!("pt-BR", "Português (Brasil)"),
    partial!("pt-PT", "Português (Portugal)"),
    partial!("ro-RO", "Română"),
    partial!("ru-RU", "Русский"),
    partial!("rw-RW", "Ikinyarwanda"),
    partial!("sd-PK", "سنڌي"),
    partial!("si-LK", "සිංහල"),
    partial!("sk-SK", "Slovenčina"),
    partial!("sl-SI", "Slovenščina"),
    partial!("sm-WS", "Gagana Sāmoa"),
    partial!("sn-ZW", "chiShona"),
    partial!("so-SO", "Soomaali"),
    partial!("sq-AL", "Shqip"),
    partial!("sr-RS", "Српски"),
    partial!("su-ID", "Basa Sunda"),
    partial!("sv-SE", "Svenska"),
    partial!("sw-KE", "Kiswahili"),
    partial!("ta-IN", "தமிழ்"),
    partial!("te-IN", "తెలుగు"),
    partial!("tg-TJ", "Тоҷикӣ"),
    partial!("th-TH", "ไทย"),
    partial!("tk-TM", "Türkmençe"),
    partial!("tr-TR", "Türkçe"),
    partial!("ug-CN", "ئۇيغۇرچە"),
    partial!("uk-UA", "Українська"),
    partial!("ur-PK", "اردو"),
    partial!("uz-UZ", "Oʻzbekcha"),
    partial!("vi-VN", "Tiếng Việt"),
    partial!("xh-ZA", "isiXhosa"),
    partial!("yi", "ייִדיש"),
    partial!("yo-NG", "Yorùbá"),
    partial!("yue-HK", "粵語 (香港)"),
    partial!("zh-CN", "简体中文"),
    partial!("zh-TW", "繁體中文"),
    partial!("zu-ZA", "isiZulu"),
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
            let expected = if matches!(
                choice.tag,
                "ar-XB"
                    | "ar-SA"
                    | "ckb-IQ"
                    | "fa-IR"
                    | "he-IL"
                    | "ps-AF"
                    | "sd-PK"
                    | "ug-CN"
                    | "ur-PK"
                    | "yi"
            ) {
                Direction::Rtl
            } else {
                Direction::Ltr
            };
            assert_eq!(direction, expected, "{}", choice.tag);
        }
    }

    #[test]
    fn partial_translations_cover_core_controls_and_use_known_ids() {
        let base = english().expect("English");
        let mut tags = std::collections::BTreeSet::new();
        for choice in LOCALES {
            assert!(tags.insert(choice.tag), "duplicate locale {}", choice.tag);
            let CatalogSource::Partial(_, _) = choice.catalog else {
                continue;
            };
            let own = choice.catalog.build().expect("parse locale");
            assert!(own.len() >= 106, "{}", choice.tag);
            for key in own.ids() {
                assert!(base.get(key).is_some(), "unknown {key} in {}", choice.tag);
                assert!(!own.get(key).unwrap().trim().is_empty());
            }
            for id in [
                ids::CONNECT_BUTTON_CHECK_SERVER,
                ids::SETTINGS_GENERAL_LANGUAGE,
                ids::SETTINGS_TAB_AUDIO,
                ids::SETTINGS_TAB_SUBTITLES,
                ids::PLAYBACK_BUTTON_PLAY,
            ] {
                assert!(own.get(id).is_some(), "{}: {id}", choice.tag);
            }
        }
        assert!(tags.len() >= 116);
    }

    #[test]
    #[ignore = "requires installed fonts for all shipped interface scripts"]
    fn installed_fonts_cover_interface_text_in_independent_windows() {
        for font in [
            egui::FontId::proportional(16.0),
            egui::FontId::monospace(16.0),
        ] {
            let ctx = egui::Context::default();
            crate::theme::install_fonts(&ctx);
            ctx.set_missing_glyph_policy(egui::MissingGlyphPolicy::Panic);
            let mut output = ctx.run_ui(egui::RawInput::default(), |_| {});
            output.textures_delta.clear();
            for choice in LOCALES.iter().filter(|choice| !choice.testing) {
                let own = choice.catalog.build().expect("locale");
                // Combining marks need to be shaped with their base character.
                // A per-character query both misses that and skips punctuation.
                ctx.fonts_mut(|fonts| {
                    for text in own.ids().filter_map(|id| own.get(id)).chain([choice.name]) {
                        let _ = fonts.layout_no_wrap(
                            text.to_owned(),
                            font.clone(),
                            egui::Color32::WHITE,
                        );
                    }
                });
                println!("{} {:?}: {} messages", choice.tag, font.family, own.len());
            }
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
