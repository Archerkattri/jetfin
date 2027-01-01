//! A dialog owns input until dismissed. Keep its close control reachable at TV scale.
use super::ui_text;
use crate::theme;
use egui::{Button, Context, RichText};
use kattri_i18n::ids;

pub(crate) fn primary(text: &str) -> Button<'static> {
    let fill = theme::active_palette().primary_fill();
    Button::new(RichText::new(text).strong().color(theme::readable_on(fill)))
        .fill(fill)
        .stroke(egui::Stroke::NONE)
        .corner_radius(theme::corner_radius(theme::RADIUS_CONTROL))
        .min_size(egui::vec2(84.0, 34.0))
}

/// Returns whether the dialog remains open. The modal checks popup ownership
/// before consuming Escape, so a combo box always gets the first dismissal.
pub(crate) fn show(
    ctx: &Context,
    key: &'static str,
    title: &str,
    width: f32,
    body: impl FnOnce(&mut egui::Ui),
) -> bool {
    let colors = theme::active_palette();
    let size = ctx.content_rect().size();
    let width = width.min((size.x - 72.0).max(140.0));
    let id = egui::Id::unique(key);
    let opener = id.with("opener");
    let mut close = false;
    let modal = egui::Modal::new(id)
        .area(egui::Modal::default_area(id).default_size(size))
        .frame(
            colors
                .dialog_frame()
                .fill(egui::Color32::from_rgba_unmultiplied(
                    colors.panel.r(),
                    colors.panel.g(),
                    colors.panel.b(),
                    if colors.panel.r() > 128 { 244 } else { 232 },
                ))
                .stroke(egui::Stroke::new(
                    1.0,
                    egui::Color32::from_white_alpha(if colors.panel.r() > 128 { 120 } else { 78 }),
                )),
        )
        .backdrop_color(egui::Color32::from_rgba_unmultiplied(8, 10, 20, 148))
        .show(ctx, |ui| {
            let opening = !ui.memory(|m| m.areas().visible_last_frame(&ui.layer_id()));
            if opening {
                let previous = ui.memory(|m| m.focused());
                ui.data_mut(|data| data.insert_temp(opener, previous));
            }
            ui.set_width(width);
            ui.spacing_mut().item_spacing = egui::vec2(10.0, 10.0);
            ui.horizontal(|ui| {
                ui.with_layout(super::direction::trailing(egui::Align::Center), |ui| {
                    let button = ui.add(
                        Button::new(
                            RichText::new(ui_text(ids::SUBTITLE_SEARCH_CLOSE))
                                .size(13.0)
                                .color(colors.text),
                        )
                        .min_size(egui::vec2(62.0, 32.0))
                        .fill(colors.inset())
                        .stroke(colors.rim())
                        .corner_radius(theme::corner_radius(theme::RADIUS_CONTROL)),
                    );
                    if opening {
                        button.request_focus();
                    }
                    close = button.clicked();
                    ui.with_layout(super::direction::horizontal(egui::Align::Center), |ui| {
                        ui.add(
                            egui::Label::new(
                                RichText::new(title).size(20.0).strong().color(colors.text),
                            )
                            .truncate(),
                        )
                        .on_hover_text(title);
                    });
                });
            });
            ui.separator();
            // Area remembers its last measured size. A loading spinner must
            // not cap the viewport when the worker delivers a full result list.
            let height = (size.y - 142.0).max(64.0);
            egui::ScrollArea::vertical()
                .id_salt(key)
                .min_scrolled_height(height)
                .max_height(height)
                .auto_shrink([false, true])
                .show(ui, body);
        });
    let open = !modal.should_close() && !close;
    if !open
        && let Some(previous) = ctx
            .data_mut(|data| data.remove_temp::<Option<egui::Id>>(opener))
            .flatten()
    {
        ctx.memory_mut(|m| m.request_focus(previous));
    }
    open
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keyboard_opens_on_close_and_returns_to_the_opener() {
        let ctx = Context::default();
        let mut opener = None;
        for frame in 0..4 {
            let mut input = egui::RawInput::default();
            if frame == 3 {
                input.events.push(egui::Event::Key {
                    key: egui::Key::Escape,
                    physical_key: None,
                    pressed: true,
                    repeat: false,
                    modifiers: egui::Modifiers::NONE,
                });
            }
            let mut output = ctx.run_ui(input, |ui| {
                let button = ui.button("Open");
                if frame == 0 {
                    opener = Some(button.id);
                    button.request_focus();
                } else {
                    let open = show(ui.ctx(), "focus-test", "Dialog", 320.0, |ui| {
                        let _ = ui.button("Another action");
                    });
                    assert_eq!(open, frame != 3);
                }
            });
            output.textures_delta.clear();
            let focus = ctx.memory(|m| m.focused());
            assert!(focus.is_some());
            assert_eq!(focus == opener, frame == 0 || frame == 3);
        }
    }

    #[test]
    fn asynchronous_body_can_grow_after_the_loading_frame() {
        let ctx = Context::default();
        for height in [480.0, 720.0, 1080.0] {
            let mut visible = 0.0;
            for lines in [1, 1, 10, 10] {
                let mut output = ctx.run_ui(
                    egui::RawInput {
                        screen_rect: Some(egui::Rect::from_min_size(
                            egui::Pos2::ZERO,
                            egui::vec2(800.0, height),
                        )),
                        ..Default::default()
                    },
                    |ui| {
                        show(ui.ctx(), "loading-test", "Search", 420.0, |ui| {
                            let (rect, _) = ui.allocate_exact_size(
                                egui::vec2(280.0, lines as f32 * 30.0),
                                egui::Sense::hover(),
                            );
                            visible = rect.intersect(ui.clip_rect()).height();
                        });
                    },
                );
                output.textures_delta.clear();
            }
            assert!(visible >= 299.0, "height={height}, visible={visible}");
        }
    }
}
