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
    let width = ui.available_width();
    let (rect, _) = ui.allocate_exact_size(vec2(width, 64.0), egui::Sense::hover());
    let remove_size = 28.0;
    let remove_center = pos2(
        direction::end_x(rect, 12.0 + remove_size * 0.5),
        rect.center().y,
    );
    let remove_rect = Rect::from_center_size(remove_center, vec2(remove_size, remove_size));
    let remove_id = ui.scope_id().with(("saved_server_remove", url));
    let remove_response = ui
        .interact(remove_rect, remove_id, egui::Sense::click())
        .on_hover_text("Remove saved server");
    remove_response.widget_info(|| {
        egui::WidgetInfo::labeled(
            egui::Role::Button,
            true,
            format!("Remove saved server {name}"),
        )
    });

    let connect_rect = if direction::is_rtl() {
        Rect::from_min_max(pos2(remove_rect.right() + 6.0, rect.top()), rect.max)
    } else {
        Rect::from_min_max(rect.min, pos2(remove_rect.left() - 6.0, rect.bottom()))
    };
    let connect_id = ui.scope_id().with(("saved_server_connect", url));
    let response = ui.interact(connect_rect, connect_id, egui::Sense::click());
    response.widget_info(|| {
        egui::WidgetInfo::labeled(egui::Role::Button, true, format!("{name}  {url}"))
    });

    let painter = ui.painter_at(rect);
    let hover = response.hovered() || response.has_focus();
    painter.rect_filled(rect, 11, if hover { colors.hover } else { colors.inset() });
    painter.rect_stroke(
        rect,
        11,
        if response.has_focus() {
            Stroke::new(2.0, colors.focus)
        } else {
            colors.rim()
        },
        egui::StrokeKind::Inside,
    );
    let action = ui_text(ids::CONNECT_SAVED_ACTION);
    let font = FontId::proportional(13.5);
    let button_width = painter
        .layout_no_wrap(action.to_owned(), font.clone(), colors.text)
        .size()
        .x
        + 24.0;
    let mut text_width = width - 30.0 - remove_size - 10.0;
    if text_width > button_width + 128.0 {
        let center = pos2(
            direction::end_x(rect, 12.0 + remove_size + 8.0 + button_width * 0.5),
            rect.center().y,
        );
        let button = Rect::from_center_size(center, vec2(button_width, 30.0));
        painter.rect_filled(button, 7, colors.inset());
        painter.rect_stroke(button, 7, colors.rim(), egui::StrokeKind::Inside);
        painter.text(center, Align2::CENTER_CENTER, action, font, colors.text);
        text_width -= button_width + 12.0;
    }

    // Minimal subtle remove button at the trailing edge.
    let remove_hot = remove_response.hovered() || remove_response.has_focus();
    if remove_hot {
        painter.rect_filled(remove_rect, 7, colors.danger.gamma_multiply(0.18));
    }
    if remove_response.has_focus() {
        painter.rect_stroke(
            remove_rect,
            7,
            Stroke::new(1.5, colors.focus),
            egui::StrokeKind::Inside,
        );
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
    if remove_response.clicked() {
        SavedServerAction::Remove
    } else if response.clicked() {
        SavedServerAction::Connect
    } else {
        SavedServerAction::None
    }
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
