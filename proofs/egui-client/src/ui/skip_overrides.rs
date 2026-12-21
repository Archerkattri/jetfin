//! Per-show skip overrides: the pure precedence between the global playback switches and the
//! remembered choice for one series. No egui here, so the precedence table is unit-tested
//! directly.
//!
//! A per-show choice of `skip` or `never` beats the global default for that segment kind;
//! `ask` (or no record) defers to the global switches. The extra skip buttons and the outro
//! delay stay global.

use kattri_client_core::segments::SegmentKind;
use kattri_settings::PlaybackSettings;
use kattri_settings::schema::{
    SKIP_CHOICE_ASK, SKIP_CHOICE_NEVER, SKIP_CHOICE_SKIP, SeriesSkipOverrideSetting,
};

/// The interpreted per-show choice for one segment kind.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum SkipChoice {
    /// No per-show decision: the global switches apply.
    #[default]
    Ask,
    /// Always offer and auto-skip this kind for the show.
    Skip,
    /// Never offer or auto-skip this kind for the show.
    Never,
}

impl SkipChoice {
    /// Every choice, in display order for the settings editor.
    pub(crate) const ALL: [Self; 3] = [Self::Ask, Self::Skip, Self::Never];

    /// The word persisted for this choice.
    pub(crate) fn as_setting(self) -> &'static str {
        match self {
            Self::Ask => SKIP_CHOICE_ASK,
            Self::Skip => SKIP_CHOICE_SKIP,
            Self::Never => SKIP_CHOICE_NEVER,
        }
    }

    /// Short user-facing label.
    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::Ask => "Use global",
            Self::Skip => "Always skip",
            Self::Never => "Never",
        }
    }
}

/// The two independent choices for one show.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct SeriesSkipRules {
    pub intro: SkipChoice,
    pub credits: SkipChoice,
}

/// Read one stored choice. Unknown future words read as [`SkipChoice::Ask`].
pub(crate) fn choice_from_setting(raw: &str) -> SkipChoice {
    match raw {
        SKIP_CHOICE_SKIP => SkipChoice::Skip,
        SKIP_CHOICE_NEVER => SkipChoice::Never,
        _ => SkipChoice::Ask,
    }
}

/// The choices carried by one persisted record.
pub(crate) fn rules_from_setting(record: &SeriesSkipOverrideSetting) -> SeriesSkipRules {
    SeriesSkipRules {
        intro: choice_from_setting(&record.intro),
        credits: choice_from_setting(&record.credits),
    }
}

/// The choice that applies to a segment kind. Recap, preview and commercial have no per-show
/// choice; they report `Ask` and stay governed by the global extra-buttons switch.
pub(crate) fn choice_for_kind(rules: &SeriesSkipRules, kind: SegmentKind) -> SkipChoice {
    match kind {
        SegmentKind::Intro => rules.intro,
        SegmentKind::Outro => rules.credits,
        SegmentKind::Recap | SegmentKind::Preview | SegmentKind::Commercial => SkipChoice::Ask,
    }
}

/// What the player should offer for the current item after the per-show choice is applied.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct EffectiveSkip {
    pub intro_button: bool,
    pub intro_auto: bool,
    pub credits_button: bool,
    pub credits_auto: bool,
}

/// One kind's button and automatic switches. The automatic switch needs the button switch, the
/// same rule as `SkipSettings::auto_skips`.
fn one(choice: SkipChoice, global_button: bool, global_auto: bool) -> (bool, bool) {
    match choice {
        SkipChoice::Skip => (true, true),
        SkipChoice::Never => (false, false),
        SkipChoice::Ask => (global_button, global_auto && global_button),
    }
}

/// Apply the per-show rules to the global switches. No rules behave exactly like the globals.
pub(crate) fn effective_skip(
    playback: &PlaybackSettings,
    rules: Option<&SeriesSkipRules>,
) -> EffectiveSkip {
    let rules = rules.copied().unwrap_or_default();
    let (intro_button, intro_auto) =
        one(rules.intro, playback.skip_intro, playback.auto_skip_intro);
    let (credits_button, credits_auto) =
        one(rules.credits, playback.skip_outro, playback.auto_skip_outro);
    EffectiveSkip {
        intro_button,
        intro_auto,
        credits_button,
        credits_auto,
    }
}

#[cfg(test)]
mod tests {
    use super::{
        EffectiveSkip, SeriesSkipRules, SkipChoice, choice_for_kind, choice_from_setting,
        effective_skip, rules_from_setting,
    };
    use kattri_client_core::segments::SegmentKind;
    use kattri_settings::PlaybackSettings;
    use kattri_settings::schema::SeriesSkipOverrideSetting;

    fn playback(button: bool, auto: bool) -> PlaybackSettings {
        PlaybackSettings {
            skip_intro: button,
            skip_outro: button,
            auto_skip_intro: auto,
            auto_skip_outro: auto,
            ..PlaybackSettings::default()
        }
    }

    /// The button and automatic switch the precedence table promises for one choice.
    fn expected(choice: SkipChoice, global_button: bool, global_auto: bool) -> (bool, bool) {
        match choice {
            SkipChoice::Skip => (true, true),
            SkipChoice::Never => (false, false),
            SkipChoice::Ask => (global_button, global_auto && global_button),
        }
    }

    #[test]
    fn the_full_precedence_table_holds_for_intro_and_credits() {
        for choice in SkipChoice::ALL {
            for global_button in [false, true] {
                for global_auto in [false, true] {
                    let rules = SeriesSkipRules {
                        intro: choice,
                        credits: choice,
                    };
                    let effective =
                        effective_skip(&playback(global_button, global_auto), Some(&rules));
                    let (button, auto) = expected(choice, global_button, global_auto);
                    assert_eq!(
                        (effective.intro_button, effective.intro_auto),
                        (button, auto),
                        "intro {choice:?} global {global_button}/{global_auto}"
                    );
                    assert_eq!(
                        (effective.credits_button, effective.credits_auto),
                        (button, auto),
                        "credits {choice:?} global {global_button}/{global_auto}"
                    );
                }
            }
        }
    }

    #[test]
    fn intro_and_credits_choices_are_independent() {
        let rules = SeriesSkipRules {
            intro: SkipChoice::Skip,
            credits: SkipChoice::Never,
        };
        let effective = effective_skip(&playback(false, false), Some(&rules));
        assert_eq!(
            effective,
            EffectiveSkip {
                intro_button: true,
                intro_auto: true,
                credits_button: false,
                credits_auto: false,
            }
        );
    }

    #[test]
    fn no_record_defers_to_the_global_switches() {
        assert_eq!(
            effective_skip(&playback(true, true), None),
            effective_skip(&playback(true, true), Some(&SeriesSkipRules::default()))
        );
        let effective = effective_skip(&playback(true, false), None);
        assert!(effective.intro_button);
        assert!(!effective.intro_auto);
    }

    #[test]
    fn unknown_stored_choices_read_as_ask() {
        assert_eq!(choice_from_setting("skip"), SkipChoice::Skip);
        assert_eq!(choice_from_setting("never"), SkipChoice::Never);
        assert_eq!(choice_from_setting("ask"), SkipChoice::Ask);
        assert_eq!(choice_from_setting("futureword"), SkipChoice::Ask);
        assert_eq!(choice_from_setting(""), SkipChoice::Ask);
    }

    #[test]
    fn a_record_maps_to_its_two_choices() {
        let record = SeriesSkipOverrideSetting {
            intro: "never".to_owned(),
            credits: "skip".to_owned(),
            ..SeriesSkipOverrideSetting::default()
        };
        let rules = rules_from_setting(&record);
        assert_eq!(rules.intro, SkipChoice::Never);
        assert_eq!(rules.credits, SkipChoice::Skip);
        assert_eq!(
            choice_for_kind(&rules, SegmentKind::Intro),
            SkipChoice::Never
        );
        assert_eq!(
            choice_for_kind(&rules, SegmentKind::Outro),
            SkipChoice::Skip
        );
        assert_eq!(choice_for_kind(&rules, SegmentKind::Recap), SkipChoice::Ask);
    }
}
