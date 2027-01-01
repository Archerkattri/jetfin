//! On-screen text entry for an Android TV remote.

const KEYS: [[&str; 10]; 5] = [
    ["1", "2", "3", "4", "5", "6", "7", "8", "9", "0"],
    ["q", "w", "e", "r", "t", "y", "u", "i", "o", "p"],
    ["a", "s", "d", "f", "g", "h", "j", "k", "l", "@"],
    ["z", "x", "c", "v", "b", "n", "m", ".", "_", "-"],
    [
        "Shift", "Space", ":", "/", "?", "&", "=", "!", "Delete", "Done",
    ],
];

const SHIFTED_KEYS: [[&str; 10]; 5] = [
    ["~", "`", "#", "$", "%", "^", "*", "(", ")", "+"],
    ["Q", "W", "E", "R", "T", "Y", "U", "I", "O", "P"],
    ["A", "S", "D", "F", "G", "H", "J", "K", "L", "\""],
    ["Z", "X", "C", "V", "B", "N", "M", "'", ",", ";"],
    [
        "Shift", "Space", "<", ">", "[", "]", "{", "}", "Delete", "Done",
    ],
];

const EXTRA_KEYS: [&str; 10] = ["\\", "|", "€", "£", "¥", "©", "é", "ñ", "ä", "ß"];

const KEY_ROW_GAP: f32 = 4.0;
const FRAME_MARGIN_X: i8 = 8;
const FRAME_MARGIN_Y: i8 = 6;
/// Keep the floating keyboard clear of the TV edge so overscan does not clip keys.
const KEYBOARD_SIDE_MARGIN: f32 = 16.0;
/// Gap between the keyboard strip and the form on the other side.
const KEYBOARD_CONTENT_GAP: f32 = 24.0;

/// Keep the newest typed characters visible in the TV keyboard's preview row.
#[cfg(any(target_os = "android", test))]
fn preview_tail(value: &str) -> String {
    const MAX_CHARS: usize = 32;
    const ELLIPSIS: &str = "...";
    let count = value.chars().count();
    if count <= MAX_CHARS {
        value.to_owned()
    } else {
        let keep = MAX_CHARS - ELLIPSIS.len();
        format!(
            "{ELLIPSIS}{}",
            value.chars().skip(count - keep).collect::<String>()
        )
    }
}

/// NativeActivity does not provide an InputConnection for IME text commits.
/// Keep the egui editor focused and feed it text from the TV remote.
#[derive(Default)]
pub struct TvKeyboard {
    open: bool,
    shifted: bool,
    row: usize,
    column: usize,
    key_rects: Vec<(egui::Rect, usize, usize)>,
    pressed_key: Option<(usize, usize)>,
}

impl TvKeyboard {
    #[cfg(any(target_os = "android", test))]
    fn key_height(screen_height: f32) -> f32 {
        if screen_height < 520.0 { 22.0 } else { 28.0 }
    }

    #[cfg(any(target_os = "android", test))]
    fn keyboard_width(screen_width: f32) -> f32 {
        (screen_width * 0.42)
            .clamp(300.0, 560.0)
            .min(screen_width * 0.46)
    }

    #[cfg(any(target_os = "android", test))]
    fn reserved_width(screen_width: f32) -> f32 {
        Self::keyboard_width(screen_width) + KEYBOARD_SIDE_MARGIN + KEYBOARD_CONTENT_GAP
    }

    #[cfg(any(target_os = "android", test))]
    pub fn reserve_space(&self, root: &mut egui::Ui) {
        let reserved = if self.open {
            Self::reserved_width(root.ctx().content_rect().width())
        } else {
            0.0
        };
        root.ctx().data_mut(|data| {
            data.remove::<(String, String, Option<usize>)>(egui::Id::unique(
                "tv_active_text_preview",
            ));
            data.insert_temp(
                egui::Id::unique("tv-keyboard-reserved-width"),
                reserved,
            );
        });
    }

    fn row(&self, index: usize) -> &[&'static str; 10] {
        if index == KEYS.len() {
            &EXTRA_KEYS
        } else if self.shifted {
            &SHIFTED_KEYS[index]
        } else {
            &KEYS[index]
        }
    }

    #[cfg(test)]
    fn input(&mut self, input: &mut egui::RawInput, editing: bool, focused: bool) {
        self.input_with_form_mode(input, editing, focused, false);
    }

    /// Follow form order on Connect and Sign-in even when a top-bar button has focus.
    /// Profile pickers pass false so native arrow navigation reaches their grid.
    pub fn input_with_form_mode(
        &mut self,
        input: &mut egui::RawInput,
        editing: bool,
        focused: bool,
        vertical_form: bool,
    ) {
        self.open &= editing;
        if !self.open {
            self.pressed_key = None;
            self.key_rects.clear();
        }
        let mut output = Vec::with_capacity(input.events.len());
        for mut event in std::mem::take(&mut input.events) {
            // Consume dock taps before egui moves focus away from the editor.
            if self.open
                && let egui::Event::PointerButton {
                    pos,
                    button: egui::PointerButton::Primary,
                    pressed,
                    ..
                } = &event
            {
                let hit = self
                    .key_rects
                    .iter()
                    .find(|(rect, _, _)| rect.contains(*pos))
                    .map(|&(_, row, column)| (row, column));
                if *pressed {
                    self.pressed_key = hit;
                    if hit.is_some() {
                        continue;
                    }
                } else if let Some(start) = self.pressed_key.take() {
                    if hit != Some(start) {
                        continue;
                    }
                    (self.row, self.column) = start;
                    event = key_event(egui::Key::Enter);
                }
            }
            let egui::Event::Key {
                key,
                pressed: true,
                repeat,
                ..
            } = event
            else {
                output.push(event);
                continue;
            };
            if !self.open {
                if editing && key == egui::Key::Enter && !repeat {
                    self.open = true;
                } else if (editing || !focused || vertical_form)
                    && matches!(key, egui::Key::ArrowUp | egui::Key::ArrowDown)
                {
                    let mut tab = key_event(egui::Key::Tab);
                    if let egui::Event::Key { modifiers, .. } = &mut tab {
                        modifiers.shift = key == egui::Key::ArrowUp;
                    }
                    output.push(tab);
                } else {
                    output.push(event);
                }
                continue;
            }
            match key {
                egui::Key::ArrowUp => self.row = self.row.saturating_sub(1),
                egui::Key::ArrowDown => self.row = (self.row + 1).min(KEYS.len()),
                egui::Key::ArrowLeft => self.column = self.column.saturating_sub(1),
                egui::Key::ArrowRight => self.column = (self.column + 1).min(KEYS[0].len() - 1),
                egui::Key::Escape => self.open = false,
                egui::Key::Enter if !repeat => match self.row(self.row)[self.column] {
                    "Shift" => self.shifted = !self.shifted,
                    "Space" => output.push(egui::Event::Text(" ".to_owned())),
                    "Delete" => output.push(key_event(egui::Key::Backspace)),
                    "Done" => self.open = false,
                    text => output.push(egui::Event::Text(text.to_owned())),
                },
                egui::Key::Enter => {}
                _ => output.push(event),
            }
        }
        input.events = output;
    }

    #[cfg(any(target_os = "android", test))]
    pub fn show(&mut self, ctx: &egui::Context) -> egui::Rect {
        self.key_rects.clear();
        if !self.open {
            return egui::Rect::NOTHING;
        }
        let colors = jellyfin_egui_client::active_palette();
        let rect = ctx.content_rect();
        let compact = rect.height() < 520.0;
        let width = Self::keyboard_width(rect.width());
        let content_width = (width - 2.0 * f32::from(FRAME_MARGIN_X)).max(120.0);
        let key_width = ((content_width - (KEYS[0].len() - 1) as f32 * KEY_ROW_GAP)
            / KEYS[0].len() as f32)
            .max(18.0);
        let key_height = Self::key_height(rect.height());
        let font_size = if compact { 11.5 } else { 13.0 };
        let preview = ctx.data(|d| {
            d.get_temp::<(String, String, Option<usize>)>(egui::Id::unique(
                "tv_active_text_preview",
            ))
        });
        egui::Area::new(egui::Id::unique("android-tv-keyboard"))
            .order(egui::Order::Foreground)
            .interactable(false)
            .anchor(
                egui::Align2::RIGHT_CENTER,
                egui::vec2(-KEYBOARD_SIDE_MARGIN, 0.0),
            )
            .show(ctx, |ui| {
                let frame_response = egui::Frame::popup(ui.style())
                    .fill(colors.overlay_fill())
                    .stroke(colors.rim())
                    .corner_radius(egui::CornerRadius::same(16))
                    .shadow(egui::epaint::Shadow {
                        offset: [0, 12],
                        blur: 32,
                        spread: 1,
                        color: egui::Color32::from_black_alpha(if colors.panel.r() > 128 {
                            44
                        } else {
                            112
                        }),
                    })
                    .inner_margin(egui::Margin::symmetric(FRAME_MARGIN_X, FRAME_MARGIN_Y))
                    .show(ui, |ui| {
                        // TV mode spacing raises interact_size.y to 36, which made every
                        // horizontal row taller than its keys. Pin rows to the key height.
                        ui.spacing_mut().interact_size.y = key_height;
                        ui.spacing_mut().item_spacing = egui::vec2(KEY_ROW_GAP, KEY_ROW_GAP);
                        ui.set_width(content_width);
                        ui.horizontal(|ui| {
                            let (label, shown) = match &preview {
                                Some((label, _, Some(count))) => (
                                    label.as_str(),
                                    if *count == 0 {
                                        "(empty)".to_owned()
                                    } else {
                                        format!("{} ({count})", "•".repeat((*count).min(32)))
                                    },
                                ),
                                Some((label, value, None)) => (
                                    label.as_str(),
                                    if value.is_empty() {
                                        "(empty)".to_owned()
                                    } else {
                                        preview_tail(value)
                                    },
                                ),
                                // Fields without explicit preview opt-in may be passwords or PINs.
                                None => ("Input", "(hidden)".to_owned()),
                            };
                            ui.label(
                                egui::RichText::new(format!("{label}:"))
                                    .size(11.5)
                                    .strong()
                                    .color(colors.muted),
                            );
                            ui.add(
                                egui::Label::new(
                                    egui::RichText::new(shown)
                                        .size(12.5)
                                        .strong()
                                        .color(colors.text),
                                )
                                .truncate(),
                            );
                        });
                        let selected_fg = jellyfin_egui_client::readable_on(colors.accent);
                        for i in 0..=KEYS.len() {
                            ui.horizontal(|ui| {
                                for (j, label) in (*self.row(i)).into_iter().enumerate() {
                                    let (key_rect, _) = ui.allocate_exact_size(
                                        egui::vec2(key_width, key_height),
                                        egui::Sense::hover(),
                                    );
                                    self.key_rects.push((key_rect, i, j));
                                    let selected = (self.row, self.column) == (i, j);
                                    ui.painter().rect_filled(
                                        key_rect,
                                        4,
                                        if selected {
                                            colors.accent
                                        } else {
                                            colors.raised
                                        },
                                    );
                                    ui.painter().text(
                                        key_rect.center(),
                                        egui::Align2::CENTER_CENTER,
                                        label,
                                        egui::FontId::proportional(font_size),
                                        if selected { selected_fg } else { colors.text },
                                    );
                                }
                            });
                        }
                    });
                frame_response.response.rect
            })
            .inner
    }
}

fn key_event(key: egui::Key) -> egui::Event {
    egui::Event::Key {
        key,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers: egui::Modifiers::NONE,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui::{Event, Key, RawInput};

    #[test]
    fn open_keyboard_renders_with_reserved_space() {
        let ctx = egui::Context::default();
        let mut keyboard = TvKeyboard {
            open: true,
            row: 2,
            column: 3,
            ..Default::default()
        };
        let mut output = ctx.run_ui(
            RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(1280.0, 720.0),
                )),
                ..Default::default()
            },
            |root| {
                keyboard.reserve_space(root);
                egui::CentralPanel::default().show(root, |ui| {
                    ui.label("Body");
                });
                keyboard.show(root.ctx());
            },
        );
        output.textures_delta.clear();
        let pos = keyboard.key_rects[0].0.center();
        let mut input = RawInput::default();
        for pressed in [true, false] {
            input.events.push(Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed,
                modifiers: Default::default(),
            });
        }
        keyboard.input(&mut input, true, true);
        assert_eq!(input.events, vec![Event::Text("1".into())]);
    }

    #[test]
    fn contrast_text_handles_bright_surfaces_without_overflow() {
        assert_eq!(
            jellyfin_egui_client::readable_on(egui::Color32::WHITE),
            egui::Color32::BLACK
        );
        assert_eq!(
            jellyfin_egui_client::readable_on(egui::Color32::from_rgb(0xF5, 0xF7, 0xFA)),
            egui::Color32::BLACK
        );
        assert_eq!(
            jellyfin_egui_client::readable_on(egui::Color32::from_rgb(0x9A, 0x12, 0x18)),
            egui::Color32::WHITE
        );
    }

    #[test]
    fn rendered_keyboard_fits_inside_reserved_side_strip() {
        let ctx = egui::Context::default();
        // TV mode spacing raises interact_size.y above the key height.
        ctx.all_styles_mut(|style| {
            style.spacing.interact_size.y = 36.0;
            style.spacing.item_spacing = egui::vec2(12.0, 10.0);
        });
        let mut keyboard = TvKeyboard {
            open: true,
            ..Default::default()
        };
        for (width, height) in [(1137.0, 640.0), (1280.0, 720.0), (960.0, 360.0)] {
            let mut keyboard_rect = egui::Rect::NOTHING;
            // An anchored Area needs one pass to measure before it settles on the edge.
            for _ in 0..2 {
                let mut output = ctx.run_ui(
                    RawInput {
                        screen_rect: Some(egui::Rect::from_min_size(
                            egui::Pos2::ZERO,
                            egui::vec2(width, height),
                        )),
                        ..Default::default()
                    },
                    |root| {
                        keyboard.reserve_space(root);
                        keyboard_rect = keyboard.show(root.ctx());
                    },
                );
                output.textures_delta.clear();
            }
            let reserved = TvKeyboard::reserved_width(width);
            assert!(
                keyboard_rect.width() <= reserved,
                "keyboard {} wider than reserved {reserved} at {width}x{height}",
                keyboard_rect.width()
            );
            assert!(
                keyboard_rect.left() >= width - reserved - 0.5,
                "keyboard left {} enters the form area at {width}x{height}",
                keyboard_rect.left()
            );
            assert!(
                keyboard_rect.right() <= width,
                "keyboard right {} leaves the screen at {width}x{height}",
                keyboard_rect.right()
            );
            assert!(
                keyboard_rect.top() >= 0.0 && keyboard_rect.bottom() <= height,
                "keyboard leaves the screen vertically at {width}x{height}"
            );
            assert!(width - reserved >= 240.0);
        }
    }

    #[test]
    fn compact_tv_reserves_width_for_keyboard_and_form() {
        let ctx = egui::Context::default();
        let keyboard = TvKeyboard {
            open: true,
            ..Default::default()
        };
        for (screen_width, screen_height) in [(1137.0, 640.0), (640.0, 360.0), (1280.0, 720.0)] {
            let input = RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(screen_width, screen_height),
                )),
                ..Default::default()
            };
            let mut output = ctx.run_ui(input, |root| {
                keyboard.reserve_space(root);
                let reserved = root
                    .ctx()
                    .data(|data| {
                        data.get_temp::<f32>(egui::Id::unique(
                            "tv-keyboard-reserved-width",
                        ))
                    })
                    .unwrap_or(0.0);
                assert_eq!(reserved, TvKeyboard::reserved_width(screen_width));
                assert!(
                    screen_width - reserved >= 240.0,
                    "form needs room beside the keyboard at {screen_width}x{screen_height}"
                );
            });
            output.textures_delta.clear();
        }
    }

    #[test]
    fn select_opens_only_for_a_focused_editor() {
        let ctx = egui::Context::default();
        let mut keyboard = TvKeyboard::default();
        let mut password = String::new();
        for editor in [true, false] {
            let mut output = ctx.run_ui(RawInput::default(), |ui| {
                let field = ui.add(egui::TextEdit::singleline(&mut password).password(true));
                let button = ui.button("Sign in");
                if editor {
                    field.request_focus();
                } else {
                    button.request_focus();
                }
            });
            output.textures_delta.clear();
            assert!(ctx.egui_wants_keyboard_input());
            let mut input = RawInput {
                events: vec![key_event(Key::Enter)],
                ..Default::default()
            };
            keyboard.input(
                &mut input,
                ctx.text_edit_focused(),
                ctx.egui_wants_keyboard_input(),
            );
            assert_eq!(keyboard.open, editor);
            assert_eq!(input.events.is_empty(), editor);
        }
    }

    #[test]
    fn remote_types_into_the_focused_editor() {
        let mut keyboard = TvKeyboard::default();
        let mut input = RawInput {
            events: [Key::Enter, Key::ArrowDown, Key::Enter, Key::Escape]
                .into_iter()
                .map(key_event)
                .collect(),
            ..Default::default()
        };
        keyboard.input(&mut input, true, true);
        assert_eq!(input.events, [Event::Text("q".to_owned())]);
        assert!(!keyboard.open);
    }

    #[test]
    fn remote_select_keeps_a_scrolled_password_editor_focused() {
        let ctx = egui::Context::default();
        let mut keyboard = TvKeyboard::default();
        let mut password = String::new();

        for (frame, key) in [None, Some(Key::Enter), Some(Key::Enter)]
            .into_iter()
            .enumerate()
        {
            let mut input = RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(640.0, 432.0),
                )),
                events: key.into_iter().map(key_event).collect(),
                ..Default::default()
            };
            keyboard.input(
                &mut input,
                ctx.text_edit_focused(),
                ctx.egui_wants_keyboard_input(),
            );
            let mut output = ctx.run_ui(input, |root| {
                keyboard.reserve_space(root);
                egui::CentralPanel::default().show(root, |ui| {
                    egui::ScrollArea::vertical().show(ui, |ui| {
                        ui.add_space(230.0);
                        let field = ui.add(
                            egui::TextEdit::singleline(&mut password)
                                .id(egui::Id::unique("test-tv-password"))
                                .password(true),
                        );
                        if frame == 0 {
                            field.request_focus();
                        }
                        if field.has_focus() {
                            field.scroll_to_me(None);
                        }
                    });
                });
                keyboard.show(root.ctx());
            });
            output.textures_delta.clear();
            assert!(
                ctx.text_edit_focused(),
                "lost editor focus on frame {frame}"
            );
        }
        assert_eq!(password, "1");
    }

    #[test]
    fn long_preview_keeps_the_newest_characters() {
        let long = "x".repeat(40) + "é";
        let shown = preview_tail(&long);
        assert!(shown.starts_with("..."), "{shown}");
        assert!(shown.ends_with("é"), "{shown}");
        assert_eq!(shown.chars().count(), 32);
        assert_eq!(preview_tail("short"), "short");
    }

    #[test]
    fn done_closes_the_keyboard_and_keeps_editor_focused() {
        let ctx = egui::Context::default();
        let mut keyboard = TvKeyboard::default();
        let mut value = String::new();
        let mut output = ctx.run_ui(RawInput::default(), |ui| {
            ui.add(egui::TextEdit::singleline(&mut value))
                .request_focus();
        });
        output.textures_delta.clear();
        assert!(ctx.text_edit_focused());

        // Open the keyboard, move to Done, and activate it.
        let mut events = vec![key_event(Key::Enter)];
        events.extend(std::iter::repeat_n(key_event(Key::ArrowDown), 4));
        events.extend(std::iter::repeat_n(key_event(Key::ArrowRight), 9));
        events.push(key_event(Key::Enter));
        let mut input = RawInput {
            events,
            ..Default::default()
        };
        keyboard.input(
            &mut input,
            ctx.text_edit_focused(),
            ctx.egui_wants_keyboard_input(),
        );
        assert!(!keyboard.open);
        assert!(input.events.is_empty());

        let mut output = ctx.run_ui(input, |ui| {
            ui.add(egui::TextEdit::singleline(&mut value));
        });
        output.textures_delta.clear();
        assert!(
            ctx.text_edit_focused(),
            "Done dismisses the keyboard without dropping the field"
        );
    }

    #[test]
    fn remote_down_enters_the_focus_chain_when_no_widget_has_focus() {
        let ctx = egui::Context::default();
        let mut keyboard = TvKeyboard::default();
        let mut input = RawInput {
            events: vec![key_event(Key::ArrowDown)],
            ..Default::default()
        };
        keyboard.input(&mut input, false, ctx.egui_wants_keyboard_input());
        let mut output = ctx.run_ui(input, |ui| {
            assert!(ui.button("Check server").has_focus());
        });
        output.textures_delta.clear();
    }

    #[test]
    fn closed_keyboard_preserves_back_and_moves_focus_from_editor() {
        let mut keyboard = TvKeyboard::default();
        let mut input = RawInput {
            events: vec![key_event(Key::ArrowUp), key_event(Key::Escape)],
            ..Default::default()
        };
        keyboard.input(&mut input, true, true);
        assert!(matches!(
            &input.events[0],
            Event::Key { key: Key::Tab, modifiers, .. } if modifiers.shift
        ));
        assert_eq!(input.events[1], key_event(Key::Escape));
    }

    #[test]
    fn saved_server_connect_layout_traverses_top_bar_form_and_checkbox_in_order() {
        let ctx = egui::Context::default();
        let mut keyboard = TvKeyboard::default();
        let mut server_url = "http://127.0.0.1:8096".to_owned();
        let mut allow_http = false;
        let mut focused_label;

        let run_layout = |ctx: &egui::Context,
                          input: RawInput,
                          server_url: &mut String,
                          allow_http: &mut bool,
                          focus_downloads: bool| {
            let mut active = "";
            let mut output = ctx.run_ui(input, |root| {
                egui::Panel::top("topbar")
                    .exact_size(64.0)
                    .show(root, |ui| {
                        let dl = ui.button("Downloads");
                        if focus_downloads {
                            dl.request_focus();
                        }
                        if dl.has_focus() {
                            active = "Downloads";
                        }
                    });
                egui::CentralPanel::default().show(root, |ui| {
                    let saved = ui.button("Home Server");
                    if saved.has_focus() {
                        active = "Home Server";
                    }
                    let addr = ui.add(
                        egui::TextEdit::singleline(server_url)
                            .id(egui::Id::unique("test-saved-server-address")),
                    );
                    if addr.has_focus() {
                        active = "Server URL";
                    }
                    let http = ui.checkbox(allow_http, "Allow plain HTTP");
                    if http.has_focus() {
                        active = "Allow HTTP";
                    }
                    ui.horizontal(|ui| {
                        let check = ui.button("Check server");
                        if check.has_focus() {
                            active = "Check server";
                        }
                    });
                    let quit = ui.button("Quit");
                    if quit.has_focus() {
                        active = "Quit";
                    }
                });
            });
            output.textures_delta.clear();
            active
        };

        // Frame 0: focus begins on the top-bar Downloads button.
        let screen = Some(egui::Rect::from_min_size(
            egui::Pos2::ZERO,
            egui::vec2(1280.0, 720.0),
        ));
        focused_label = run_layout(
            &ctx,
            RawInput {
                screen_rect: screen,
                ..Default::default()
            },
            &mut server_url,
            &mut allow_http,
            true,
        );
        assert_eq!(focused_label, "Downloads");

        // Stepping Down in vertical-form mode must visit every control in exact order.
        let expected_down = [
            "Home Server",
            "Server URL",
            "Allow HTTP",
            "Check server",
            "Quit",
        ];
        for expected in expected_down {
            let mut input = RawInput {
                screen_rect: screen,
                events: vec![key_event(Key::ArrowDown)],
                ..Default::default()
            };
            keyboard.input_with_form_mode(
                &mut input,
                ctx.text_edit_focused(),
                ctx.egui_wants_keyboard_input(),
                true,
            );
            focused_label = run_layout(&ctx, input, &mut server_url, &mut allow_http, false);
            assert_eq!(focused_label, expected);
        }

        // Stepping Up returns to Check server -> Allow HTTP -> Server URL.
        for expected in ["Check server", "Allow HTTP", "Server URL"] {
            let mut input = RawInput {
                screen_rect: screen,
                events: vec![key_event(Key::ArrowUp)],
                ..Default::default()
            };
            keyboard.input_with_form_mode(
                &mut input,
                ctx.text_edit_focused(),
                ctx.egui_wants_keyboard_input(),
                true,
            );
            run_layout(&ctx, input, &mut server_url, &mut allow_http, false);
            // Shift+Tab targets a widget already rendered this pass. egui applies
            // that focus on the next frame without another remote key press.
            focused_label = run_layout(
                &ctx,
                RawInput {
                    screen_rect: screen,
                    ..Default::default()
                },
                &mut server_url,
                &mut allow_http,
                false,
            );
            assert_eq!(focused_label, expected);
        }

        // Pressing Select on the focused URL editor opens the on-screen TV keyboard.
        let mut select = RawInput {
            screen_rect: screen,
            events: vec![key_event(Key::Enter)],
            ..Default::default()
        };
        keyboard.input_with_form_mode(
            &mut select,
            ctx.text_edit_focused(),
            ctx.egui_wants_keyboard_input(),
            true,
        );
        assert!(
            keyboard.open,
            "Select on focused editor must open TV keyboard"
        );
    }
}
