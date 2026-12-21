//! The one-time card after a manual skip press: remembers an intro or credits choice for the
//! show. The app owns the prompt state and the persistence; this module only draws it.

use egui::RichText;
use jellyfin_egui_client::{KattriApp, SkipPromptAnswer, active_palette};
use kattri_client_core::segments::SegmentKind;

use crate::blur;
use crate::player_controls::overlay_button;

/// Draw the prompt for its ten seconds. `visible` follows the OSD, so a faded player does not
/// leave a stranded card; the expiry still runs while it is hidden.
pub(crate) fn show(
    ctx: &egui::Context,
    app: &mut KattriApp,
    visible: bool,
    backdrop: Option<blur::BackdropBlur>,
) {
    app.expire_skip_prompt(ctx.input(|input| input.time));
    let Some(prompt) = app.skip_prompt_view() else {
        return;
    };
    // Wake up so the ten-second expiry runs even without input or video frames.
    ctx.request_repaint_after(std::time::Duration::from_millis(250));
    if !visible {
        return;
    }
    let noun = match prompt.kind {
        SegmentKind::Intro => "intros",
        SegmentKind::Outro => "credits",
        _ => return,
    };
    let question = match prompt.series_title.as_deref() {
        Some(title) => format!("Always skip {noun} for {title}?"),
        None => format!("Always skip {noun} for this show?"),
    };
    let palette = active_palette();
    let mut answer = None;
    egui::Area::new(egui::Id::unique("skip_prompt_card"))
        .order(egui::Order::Foreground)
        .anchor(egui::Align2::CENTER_BOTTOM, egui::vec2(0.0, -168.0))
        .show(ctx, |ui| {
            blur::show_frosted_glass_frame(ui, backdrop, 1.0, blur::overlay_margin(), |ui| {
                ui.set_max_width(340.0);
                ui.label(RichText::new(&question).size(15.0).color(palette.text));
                ui.add_space(4.0);
                ui.horizontal(|ui| {
                    if overlay_button(ui, "Always skip", true).clicked() {
                        answer = Some(SkipPromptAnswer::AlwaysSkip);
                    }
                    if overlay_button(ui, "Never skip", false).clicked() {
                        answer = Some(SkipPromptAnswer::NeverSkip);
                    }
                    if overlay_button(ui, "Not now", false).clicked() {
                        answer = Some(SkipPromptAnswer::NotNow);
                    }
                });
            });
        });
    if let Some(answer) = answer {
        app.answer_skip_prompt(answer);
    }
}
