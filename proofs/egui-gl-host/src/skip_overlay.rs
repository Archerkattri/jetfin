//! The skip action stays put when the pointer wakes the other controls.
use super::{
    KattriApp, MpvHost,
    player_controls::{duration_to_ticks, labeled_button, skip_label, ticks_to_duration},
};
use kattri_client_core::segments::{SegmentKind, SkipSettings};
use std::time::Duration;

fn normalize_chapter_title(raw: &str) -> &str {
    let mut s = raw.trim();
    // Strip optional leading "Chapter 12:" / "Ch. 12 -" prefix.
    for prefix in ["chapter ", "ch. ", "ch "] {
        if let Some(rest) = s.get(prefix.len()..)
            && s[..prefix.len()].eq_ignore_ascii_case(prefix)
        {
            let trimmed = rest.trim_start_matches(|c: char| {
                c.is_ascii_digit() || matches!(c, ' ' | '.' | ':' | '-' | '\u{2013}' | '\u{2014}')
            });
            if !trimmed.is_empty() {
                s = trimmed;
                break;
            }
        }
    }
    // Strip leading track/chapter numbers like "14. " or "03 - ".
    let after_digits = s.trim_start_matches(|c: char| c.is_ascii_digit());
    if after_digits.len() < s.len() {
        let stripped = after_digits
            .trim_start_matches([' ', '.', ':', '-', '/', ')', '\u{2013}', '\u{2014}']);
        if !stripped.is_empty() {
            s = stripped;
        }
    }
    // Drop trailing parenthetical annotations like "(1)" or "(Extended)".
    if let Some((head, _)) = s.split_once('(') {
        let head = head.trim();
        if !head.is_empty() {
            s = head;
        }
    }
    s.trim()
}

pub(super) fn chapter<'a>(
    chapters: impl Iterator<Item = (Duration, &'a str)>,
    position: Duration,
    duration: Duration,
) -> Option<(SegmentKind, Duration)> {
    let mut active = None;
    let mut end = duration.saturating_sub(Duration::from_millis(500));
    for (index, (time, title)) in chapters.enumerate() {
        // A truncated list does not establish that credits run to the end.
        if index == 512 {
            return None;
        }
        if time > position {
            end = end.min(time);
            break;
        }
        active = Some(title);
    }
    if end <= position.saturating_add(Duration::from_secs(1)) {
        return None;
    }
    let title = normalize_chapter_title(active?);
    let kind = match title {
        t if ["Intro", "Opening", "OP", "Opening credits", "Opening titles"]
            .iter()
            .any(|s| t.eq_ignore_ascii_case(s)) =>
        {
            SegmentKind::Intro
        }
        t if [
            "Outro",
            "Ending",
            "ED",
            "Credits",
            "End credits",
            "Closing credits",
            "End titles",
            "Closing",
            "Credits roll",
            "Rolling credits",
            "End sequence",
            "Credits & cast",
            "Credits and cast",
            "Cast and crew",
        ]
        .iter()
        .any(|s| t.eq_ignore_ascii_case(s)) =>
        {
            SegmentKind::Outro
        }
        t if t.eq_ignore_ascii_case("Recap") || t.eq_ignore_ascii_case("Previously on") => {
            SegmentKind::Recap
        }
        t if t.eq_ignore_ascii_case("Preview")
            || t.eq_ignore_ascii_case("Next episode preview") =>
        {
            SegmentKind::Preview
        }
        t if t.eq_ignore_ascii_case("Commercial") || t.eq_ignore_ascii_case("Ad break") => {
            SegmentKind::Commercial
        }
        _ => return None,
    };
    // A lone opening marker without a following chapter must never jump to EOF.
    if kind != SegmentKind::Outro && end == duration.saturating_sub(Duration::from_millis(500)) {
        return None;
    }
    Some((kind, end))
}

pub(super) fn show(
    ctx: &egui::Context,
    mpv: &mut MpvHost<'_>,
    app: &mut KattriApp,
    settings: SkipSettings,
    position: Duration,
    duration: Duration,
    chapter: Option<(SegmentKind, Duration)>,
) {
    if app.story_active() || app.dialogue_open() {
        return;
    }
    let skipper = mpv.segment_skipper_mut();
    let marked = skipper.button(
        duration_to_ticks(position),
        Some(duration_to_ticks(duration)),
        &settings,
    );
    let (kind, target) = if let Some(decision) = &marked {
        if settings.auto_skips(decision.kind) {
            return;
        }
        (decision.kind, ticks_to_duration(decision.seek_to_ticks))
    } else if let Some((kind, target)) = chapter
        && settings.shows_button(kind)
        && !skipper.has_kind(kind)
    {
        (kind, target)
    } else {
        return;
    };
    let clicked = egui::Area::new(egui::Id::unique("segment-skip"))
        .order(egui::Order::Foreground)
        .anchor(egui::Align2::RIGHT_BOTTOM, egui::vec2(-28.0, -104.0))
        .show(ctx, |ui| {
            let label = skip_label(kind);
            labeled_button(ui, label, label, true, 1.0, |_| {})
        })
        .inner;
    if clicked {
        if let Some(decision) = marked {
            skipper.mark_skipped(&decision.segment_id);
            if let Some(id) = mpv.playing_item_id() {
                app.on_manual_segment_skip(id, kind, ctx.input(|i| i.time));
            }
        }
        mpv.seek_absolute(target);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn normalized_chapter_titles_match_numbered_and_annotated_credits() {
        let t = Duration::from_secs;
        let cases = [
            "Credits",
            "14. Credits",
            "Chapter 12: End Credits",
            "End credits (Extended)",
            "Ch. 09 - Closing credits",
            "Rolling credits",
            "Credits & cast",
        ];
        for title in cases {
            let chapters = [(t(0), "Movie"), (t(600), title)];
            let got = chapter(chapters.into_iter(), t(610), t(900));
            assert_eq!(got, Some((SegmentKind::Outro, t(899) + Duration::from_millis(500))), "failed for {title}");
        }
        assert_eq!(chapter([(t(0), "Scene 1")].into_iter(), t(10), t(900)), None);
    }

    #[test]
    fn bounded_scan_never_skips_an_unread_postcredits_chapter() {
        let t = Duration::from_secs;
        for preceding in 508..=514 {
            let chapters = (0..preceding)
                .map(|i| (t(i), "Scene"))
                .chain([(t(600), "Credits"), (t(650), "Stinger")]);
            for position in 600..=652 {
                if let Some((_, target)) = chapter(chapters.clone(), t(position), t(900)) {
                    assert!(target > t(position) && target <= t(650));
                }
            }
        }
    }

    #[test]
    fn exact_chapter_names_preserve_cold_opens_and_postcredits() {
        let t = Duration::from_secs;
        let chapters = [
            (t(0), "Cold open"),
            (t(30), "OP"),
            (t(120), "Story"),
            (t(900), "End credits"),
            (t(950), "After"),
        ];
        let at = |s| chapter(chapters.into_iter(), t(s), t(980));
        assert_eq!(at(0), None);
        assert_eq!(at(30), Some((SegmentKind::Intro, t(120))));
        assert_eq!(at(120), None);
        assert_eq!(at(910), Some((SegmentKind::Outro, t(950))));
        assert_eq!(at(950), None);
        assert_eq!(chapter([(t(0), "Intro")].into_iter(), t(1), t(800)), None);
    }
}
