//! Signed-out chrome and the controls shared by the server and account forms.
use super::{direction, row, ui_text};
use crate::theme::{self, Palette};
use egui::{Align2, Color32, FontId, Rect, Response, RichText, Stroke, Ui, pos2, vec2};
use kattri_i18n::ids;

pub(super) fn footer(root: &mut Ui, colors: Palette, app: &mut crate::app::KattriApp) {
    egui::Panel::bottom("connect-footer")
        .exact_size(64.0)
        .frame(egui::Frame::new().fill(Color32::TRANSPARENT))
        .show(root, |ui| {
            let rect = ui.max_rect();
            ui.painter()
                .line_segment([rect.left_top(), rect.right_top()], colors.rim());
            ui.horizontal_centered(|ui| {
                ui.add_space(20.0);
                if ui
                    .add(
                        egui::Button::new(ui_text(ids::CONNECT_BUTTON_QUIT))
                            .fill(colors.inset())
                            .stroke(colors.rim())
                            .min_size(vec2(62.0, 34.0)),
                    )
                    .clicked()
                {
                    ui.ctx().send_viewport_cmd(egui::ViewportCommand::Close);
                }
                // Let viewers choose their language before entering a server.
                let mut locale = app.settings.settings().general.interface_locale().clone();
                super::settings::choice(
                    ui,
                    ui_text(ids::SETTINGS_GENERAL_LANGUAGE),
                    "connect_language",
                    &mut locale,
                    &super::settings::language_options(),
                );
                if &locale != app.settings.settings().general.interface_locale() {
                    let before = app.settings.settings().clone();
                    super::install_locale(locale.as_str());
                    app.settings
                        .settings_mut()
                        .general
                        .set_interface_locale(locale);
                    app.settings.save_if_changed(&before);
                    ui.ctx().request_repaint();
                }
            });
        });
}

/// Enter each TV form at its first field once. Do not reclaim focus on
/// repaint, when the user moves to another control or opens the keyboard.
pub(super) fn focus_form_entry(response: &Response, tv_mode: bool) {
    if !tv_mode || !response.enabled() {
        return;
    }
    let key = egui::Id::unique("tv-sign-in-entry");
    let changed = response.ctx.data_mut(|data| {
        let previous = data.get_temp::<egui::Id>(key);
        data.insert_temp(key, response.id);
        previous != Some(response.id)
    });
    if changed {
        response.request_focus();
        response.scroll_to_me(None);
    }
}

/// Move focus once when a new server-check error appears. This keeps a
/// remote-only viewer on the checkbox or retry control instead of falling
/// back to the top bar after a submitted text field surrenders focus.
pub(super) fn focus_once(ctx: &egui::Context, key: &'static str, token: &str, response: &Response) {
    if !response.enabled() {
        return;
    }
    let id = egui::Id::unique(key);
    let should_focus = ctx.data_mut(|data| {
        let previous = data.get_temp::<String>(id);
        if previous.as_deref() == Some(token) {
            false
        } else {
            data.insert_temp(id, token.to_owned());
            true
        }
    });
    if should_focus {
        response.request_focus();
    }
}

pub(super) fn primary(ui: &mut Ui, colors: Palette, label: &str) -> Response {
    let fill = colors.primary_fill();
    let foreground = theme::readable_on(fill);
    let slot = ui.painter().add(egui::Shape::Noop);
    let response = ui.add(
        egui::Button::new(RichText::new(label).size(15.0).strong().color(foreground))
            .min_size(vec2(120.0, 38.0))
            .fill(fill)
            .stroke(Stroke::new(1.0, Color32::from_white_alpha(58)))
            .corner_radius(9),
    );
    let shadow = egui::epaint::Shadow {
        offset: [0, 3],
        blur: 17,
        spread: 1,
        color: Color32::from_rgba_unmultiplied(
            fill.r(),
            fill.g(),
            fill.b(),
            if response.hovered() { 110 } else { 68 },
        ),
    };
    ui.painter().set(
        slot,
        shadow.as_shape(response.rect, egui::CornerRadius::same(9)),
    );
    if response.has_focus() {
        ui.painter().rect_stroke(
            response.rect.expand(2.0),
            11,
            Stroke::new(2.0, colors.focus),
            egui::StrokeKind::Outside,
        );
    }
    response
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum SavedServerAction {
    None,
    Connect,
    Remove,
}

pub(super) fn saved_server(
    ui: &mut Ui,
    colors: Palette,
    name: &str,
    url: &str,
) -> SavedServerAction {
    let (connect, remove) = server_row(ui, colors, name, url, true, "saved_server");
    if remove {
        SavedServerAction::Remove
    } else if connect {
        SavedServerAction::Connect
    } else {
        SavedServerAction::None
    }
}

pub(super) fn discovered_server(ui: &mut Ui, colors: Palette, name: &str, url: &str) -> bool {
    server_row(ui, colors, name, url, false, "discovered_server").0
}

/// Rows paint their own focused-control ring. The TV card overlay skips this id
/// so a focused row never shows a second ring or one that crosses its delete control.
pub(super) fn focus_ring_owner(ctx: &egui::Context) -> Option<egui::Id> {
    ctx.data(|data| data.get_temp(egui::Id::unique("tv-focus-ring-owner")))
}

fn claim_focus_ring(ctx: &egui::Context, response: &Response) {
    if response.has_focus() {
        ctx.data_mut(|data| {
            data.insert_temp(egui::Id::unique("tv-focus-ring-owner"), response.id);
        });
    }
}

fn server_row(
    ui: &mut Ui,
    colors: Palette,
    name: &str,
    url: &str,
    removable: bool,
    id_prefix: &'static str,
) -> (bool, bool) {
    let width = ui.available_width();
    let (rect, _) = ui.allocate_exact_size(
        vec2(width, if removable { 64.0 } else { 56.0 }),
        egui::Sense::hover(),
    );
    let remove_size = 28.0;
    let remove_center = pos2(
        direction::end_x(rect, 12.0 + remove_size * 0.5),
        rect.center().y,
    );
    let remove_rect = Rect::from_center_size(remove_center, vec2(remove_size, remove_size));
    let connect_rect = if removable {
        if direction::is_rtl() {
            Rect::from_min_max(pos2(remove_rect.right() + 6.0, rect.top()), rect.max)
        } else {
            Rect::from_min_max(rect.min, pos2(remove_rect.left() - 6.0, rect.bottom()))
        }
    } else {
        rect
    };
    // Register Connect before Remove so D-pad Down reaches the primary action first.
    let connect_id = ui.scope_id().with((id_prefix, "connect", url));
    let response = ui.interact(connect_rect, connect_id, egui::Sense::click());
    response.widget_info(|| {
        egui::WidgetInfo::labeled(egui::Role::Button, true, format!("{name}  {url}"))
    });
    let remove_response = if removable {
        let remove_id = ui.scope_id().with((id_prefix, "remove", url));
        let response = ui
            .interact(remove_rect, remove_id, egui::Sense::click())
            .on_hover_text("Remove saved server");
        response.widget_info(|| {
            egui::WidgetInfo::labeled(
                egui::Role::Button,
                true,
                format!("Remove saved server {name}"),
            )
        });
        Some(response)
    } else {
        None
    };

    let painter = ui.painter_at(rect);
    let connect_focused = response.has_focus();
    let hover = response.hovered() || connect_focused;
    painter.rect_filled(rect, 11, if hover { colors.hover } else { colors.inset() });
    painter.rect_stroke(rect, 11, colors.rim(), egui::StrokeKind::Inside);
    if connect_focused {
        // Ring only the Connect area so the delete control stays visually separate.
        painter.rect_stroke(
            connect_rect,
            9,
            Stroke::new(2.0, colors.focus),
            egui::StrokeKind::Inside,
        );
        claim_focus_ring(ui.ctx(), &response);
    }
    let action = ui_text(ids::CONNECT_SAVED_ACTION);
    let font = FontId::proportional(13.5);
    let button_width = painter
        .layout_no_wrap(action.to_owned(), font.clone(), colors.text)
        .size()
        .x
        + 24.0;
    let trailing = if removable { remove_size + 10.0 } else { 0.0 };
    let mut text_width = width - 30.0 - trailing;
    if text_width > button_width + 128.0 {
        let right_margin = if removable { remove_size } else { 0.0 };
        let center = pos2(
            direction::end_x(rect, 12.0 + right_margin + 8.0 + button_width * 0.5),
            rect.center().y,
        );
        let button = Rect::from_center_size(center, vec2(button_width, 30.0));
        painter.rect_filled(button, 7, colors.inset());
        painter.rect_stroke(button, 7, colors.rim(), egui::StrokeKind::Inside);
        painter.text(center, Align2::CENTER_CENTER, action, font, colors.text);
        text_width -= button_width + 12.0;
    }

    // Minimal subtle remove button at the trailing edge.
    if let Some(remove_response) = remove_response.as_ref() {
        let remove_hot = remove_response.hovered() || remove_response.has_focus();
        if remove_hot {
            painter.rect_filled(remove_rect, 7, colors.danger.gamma_multiply(0.18));
        }
        if remove_response.has_focus() {
            painter.rect_stroke(
                remove_rect,
                7,
                Stroke::new(2.0, colors.focus),
                egui::StrokeKind::Inside,
            );
            claim_focus_ring(ui.ctx(), remove_response);
        }
        let cross_color = if remove_hot {
            colors.danger
        } else {
            colors.muted.gamma_multiply(0.75)
        };
        let half = 4.5;
        let cross_stroke = Stroke::new(1.6, cross_color);
        painter.line_segment(
            [
                remove_center + vec2(-half, -half),
                remove_center + vec2(half, half),
            ],
            cross_stroke,
        );
        painter.line_segment(
            [
                remove_center + vec2(-half, half),
                remove_center + vec2(half, -half),
            ],
            cross_stroke,
        );
    }

    let x = direction::start_box_left(rect, 15.0, text_width);
    for (text, size, color, offset) in [
        (name, 16.0, colors.text, -10.0),
        (url, 13.0, colors.muted, 11.0),
    ] {
        let galley = row::layout_text(
            &painter,
            text,
            FontId::proportional(size),
            color,
            text_width,
            1,
        );
        let left = if direction::is_rtl() {
            x + text_width - galley.size().x
        } else {
            x
        };
        painter.galley(
            pos2(left, rect.center().y + offset - galley.size().y * 0.5),
            galley,
            color,
        );
    }
    let remove_clicked = remove_response
        .as_ref()
        .is_some_and(egui::Response::clicked);
    (response.clicked(), remove_clicked)
}

pub(super) fn address(ui: &mut Ui, colors: Palette, address: &mut String, height: f32) -> Response {
    let width = ui.available_width();
    let scheme = address.trim().split_once("://").map(|(scheme, _)| scheme);
    let tag = if scheme.is_some_and(|s| s.eq_ignore_ascii_case("http")) {
        Some("HTTP")
    } else if scheme.is_some_and(|s| s.eq_ignore_ascii_case("https")) {
        Some("HTTPS")
    } else {
        None
    }
    .filter(|_| width >= 300.0);
    let response = ui.add_sized(
        [width, height],
        egui::TextEdit::singleline(address)
            .id(egui::Id::unique("sign-in-server-address"))
            .hint_text(ui_text(ids::CONNECT_HINT_SERVER_ADDRESS))
            .margin(egui::Margin {
                left: 38,
                right: if tag.is_some() { 67 } else { 10 },
                top: 8,
                bottom: 8,
            })
            .desired_width(f32::INFINITY),
    );
    let rect = response.rect;
    let painter = ui.painter_at(rect);
    let center = pos2(rect.left() + 20.0, rect.center().y);
    let stroke = Stroke::new(1.3, colors.muted);
    painter.circle_stroke(center, 8.0, stroke);
    painter.line_segment([center - vec2(8.0, 0.0), center + vec2(8.0, 0.0)], stroke);
    for side in [-1.0, 1.0] {
        painter.add(egui::Shape::line(
            (-4..=4)
                .map(|i| {
                    let y = i as f32 / 4.0;
                    center + vec2(side * 3.6 * (1.0 - y * y), 8.0 * y)
                })
                .collect(),
            stroke,
        ));
    }
    if let Some(tag) = tag {
        let center = pos2(rect.right() - 34.0, rect.center().y);
        let badge = Rect::from_center_size(center, vec2(48.0, 21.0));
        painter.rect_filled(badge, 6, colors.inset());
        painter.rect_stroke(badge, 6, colors.rim(), egui::StrokeKind::Inside);
        painter.text(
            center,
            Align2::CENTER_CENTER,
            tag,
            FontId::proportional(11.5),
            colors.muted,
        );
    }
    response
}

#[cfg(test)]
mod tv_focus_tests {
    use super::*;

    #[test]
    fn focus_once_only_moves_focus_for_a_new_error_token() {
        let ctx = egui::Context::default();
        let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
            let target = ui.button("Retry");
            focus_once(ui.ctx(), "tv-test-error-focus", "first", &target);
            assert!(target.has_focus());
            target.surrender_focus();
            focus_once(ui.ctx(), "tv-test-error-focus", "first", &target);
            assert!(!target.has_focus(), "same error must not reclaim focus");
            focus_once(ui.ctx(), "tv-test-error-focus", "second", &target);
            assert!(target.has_focus(), "a new error moves focus once");
        });
        output.textures_delta.clear();
    }

    #[test]
    fn focused_server_row_owns_its_ring_so_tv_overlay_skips_it() {
        let ctx = egui::Context::default();
        let colors = crate::theme::palette();
        let mut connect_id = None;
        let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
            ui.scope(|ui| {
                let (connect, remove) =
                    server_row(ui, colors, "Home", "http://home.test", true, "focus_test");
                assert!(!connect && !remove);
                connect_id = Some(ui.scope_id().with((
                    "focus_test",
                    "connect",
                    "http://home.test",
                )));
            });
        });
        output.textures_delta.clear();
        let connect_id = connect_id.expect("connect id");
        assert_eq!(focus_ring_owner(&ctx), None);

        ctx.memory_mut(|memory| memory.request_focus(connect_id));
        let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
            ui.scope(|ui| {
                let (connect, remove) =
                    server_row(ui, colors, "Home", "http://home.test", true, "focus_test");
                assert!(!connect && !remove);
            });
        });
        output.textures_delta.clear();
        assert_eq!(focus_ring_owner(&ctx), Some(connect_id));
    }

    #[test]
    fn tv_enters_each_form_once_and_keeps_manual_focus_on_repaint() {
        let ctx = egui::Context::default();
        for (stage, move_focus, expected) in [
            ("address", false, "address"),
            ("address", true, "next"),
            ("address", false, "next"),
            ("username", false, "username"),
        ] {
            let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
                let entry = ui.add(
                    egui::TextEdit::singleline(&mut String::new()).id(egui::Id::unique(stage)),
                );
                focus_form_entry(&entry, true);
                let next = ui.button("Next");
                if move_focus {
                    next.request_focus();
                }
                let wanted = if expected == "next" {
                    next.id
                } else {
                    entry.id
                };
                assert_eq!(ui.memory(|m| m.focused()), Some(wanted));
            });
            output.textures_delta.clear();
        }
    }
}
