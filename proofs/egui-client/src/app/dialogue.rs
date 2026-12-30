use super::KattriApp;
use jellyfin_api::{ItemSubtitleStream, MediaSourceInfo};
use kattri_client_core::timed_text::{Story, Transcript};
use std::time::Duration;

#[derive(Default)]
pub(super) struct Dialogue {
    open: bool,
    tracks: Vec<ItemSubtitleStream>,
    selected: usize,
    request: Option<u64>,
    transcript: Transcript,
    query: String,
    story: Option<Story>,
    can_play_story: bool,
    focus: bool,
}

fn tracks(source: &MediaSourceInfo) -> Vec<ItemSubtitleStream> {
    let Some(id) = source.id.as_ref() else {
        return vec![];
    };
    source
        .media_streams
        .iter()
        .flatten()
        .filter_map(|stream| {
            if stream.stream_type.as_deref() != Some("Subtitle") {
                return None;
            }
            let codec = stream
                .codec
                .as_deref()
                .and_then(jellyfin_api::subtitle_file_format)?;
            if !stream.is_text_subtitle_stream
                && !matches!(
                    codec.as_str(),
                    "srt" | "vtt" | "ass" | "ssa" | "ttml" | "smi"
                )
            {
                return None;
            }
            Some(ItemSubtitleStream {
                media_source_id: id.clone(),
                index: stream.index.filter(|i| *i >= 0)?,
                // Ask Jellyfin to convert other text formats, including embedded ASS.
                codec: if codec == "vtt" { codec } else { "srt".into() },
                language: stream.language.clone(),
                title: stream
                    .display_title
                    .clone()
                    .or_else(|| stream.title.clone()),
                is_external: stream.is_external,
                is_text: true,
            })
        })
        .take(64)
        .collect()
}

fn label(track: &ItemSubtitleStream) -> String {
    let name = track
        .title
        .as_deref()
        .or(track.language.as_deref())
        .unwrap_or("Subtitles");
    format!(
        "{} · {}",
        track.index,
        name.chars().take(64).collect::<String>()
    )
}

impl Dialogue {
    pub(super) fn receive(&mut self, id: u64, mut transcript: Transcript) {
        if self.request != Some(id) {
            return;
        }
        self.request = None;
        transcript.filter(&self.query);
        self.can_play_story = transcript.story(Duration::MAX).is_some();
        self.transcript = transcript;
    }
}

impl KattriApp {
    pub fn dialogue_open(&self) -> bool {
        self.dialogue.open
    }
    pub fn story_active(&self) -> bool {
        self.dialogue.story.is_some()
    }

    pub fn open_dialogue(&mut self, item_id: &str) {
        if self.dialogue.tracks.is_empty()
            && let Some(active) = self.active_playback.as_ref().filter(|p| {
                p.item_id == item_id && p.start_request_id == self.playback_start_request_id
            })
            && let Some(source) = self
                .playback_info
                .as_ref()
                .and_then(|info| info.media_sources.get(active.selection.source_index))
        {
            self.dialogue.tracks = tracks(source);
            self.dialogue.selected = self
                .dialogue
                .tracks
                .iter()
                .position(|t| Some(t.index) == source.default_subtitle_stream_index)
                .unwrap_or(0);
            self.fetch_dialogue(item_id);
        }
        self.dialogue.open = true;
        self.dialogue.focus = true;
    }

    fn fetch_dialogue(&mut self, item_id: &str) {
        let Some(stream) = self.dialogue.tracks.get(self.dialogue.selected).cloned() else {
            return;
        };
        let request_id = self.allocate_request_id();
        self.dialogue.transcript = Transcript::default();
        self.dialogue.can_play_story = false;
        self.dialogue.request = self
            .worker
            .as_ref()
            .and_then(|worker| {
                worker
                    .read_transcript(request_id, self.session_epoch, item_id.to_owned(), stream)
                    .ok()
            })
            .map(|_| request_id);
    }

    pub fn show_dialogue(
        &mut self,
        ctx: &egui::Context,
        item_id: &str,
        position: Duration,
        duration: Duration,
    ) -> Option<Duration> {
        let state = &mut self.dialogue;
        if !state.open {
            return state
                .story
                .as_mut()
                .and_then(|story| story_overlay(ctx, story, position));
        }
        let colors = crate::theme::active_palette();
        let mut jump = None;
        let mut refresh = false;
        let mut close = false;
        let title = if state.can_play_story {
            "Interactive story".to_owned()
        } else if state.transcript.is_empty() {
            "Search dialogue".to_owned()
        } else {
            let n = state.transcript.result_count();
            format!(
                "Search dialogue  ·  {n} {}",
                if n == 1 { "line" } else { "lines" }
            )
        };
        let open = crate::ui::dialog::show(ctx, "player-dialogue", &title, 560.0, |ui| {
            if state.story.is_some() && ui.button("End interactive mode").clicked() {
                state.story = None;
            }
            if state.tracks.is_empty() {
                egui::Frame::new()
                                .fill(colors.raised)
                                .corner_radius(crate::theme::corner_radius(
                                    crate::theme::RADIUS_CONTROL,
                                ))
                                .inner_margin(egui::Margin::symmetric(14, 12))
                                .show(ui, |ui| {
                                    ui.set_width(ui.available_width());
                                    ui.label(
                                        egui::RichText::new(
                                            "No text subtitles for this version. Image subtitles cannot be searched.",
                                        )
                                        .size(13.0)
                                        .color(colors.muted),
                                    );
                                });
                return;
            }

            // Subtitle track selector row.
            let old = state.selected;
            ui.horizontal(|ui| {
                ui.label(egui::RichText::new("Track").size(12.5).color(colors.muted));
                egui::ComboBox::from_id_salt("dialogue-language")
                    .width((ui.available_width() - 4.0).max(160.0))
                    .show_index(ui, &mut state.selected, state.tracks.len(), |i| {
                        label(&state.tracks[i])
                    });
            });
            if old != state.selected {
                refresh = true;
                return;
            }

            if state.request.is_some() {
                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    ui.spinner();
                    ui.label(
                        egui::RichText::new("Reading subtitles…")
                            .size(13.5)
                            .color(colors.muted),
                    );
                });
                ui.add_space(6.0);
                return;
            }

            if state.transcript.is_empty() {
                egui::Frame::new()
                    .fill(colors.raised)
                    .corner_radius(crate::theme::corner_radius(crate::theme::RADIUS_CONTROL))
                    .inner_margin(egui::Margin::symmetric(14, 12))
                    .show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        ui.horizontal(|ui| {
                            ui.label(
                                egui::RichText::new("No readable lines. Try another track.")
                                    .size(13.0)
                                    .color(colors.muted),
                            );
                            ui.with_layout(
                                egui::Layout::right_to_left(egui::Align::Center),
                                |ui| {
                                    refresh = ui
                                        .add(
                                            egui::Button::new("Retry")
                                                .fill(colors.active)
                                                .corner_radius(crate::theme::corner_radius(
                                                    crate::theme::RADIUS_CONTROL,
                                                )),
                                        )
                                        .clicked();
                                },
                            );
                        });
                    });
                return;
            }

            if state.can_play_story {
                egui::Frame::new()
                                .fill(colors.raised)
                                .stroke(egui::Stroke::new(
                                    1.0,
                                    egui::Color32::from_rgba_unmultiplied(
                                        colors.accent.r(),
                                        colors.accent.g(),
                                        colors.accent.b(),
                                        110,
                                    ),
                                ))
                                .corner_radius(crate::theme::corner_radius(
                                    crate::theme::RADIUS_CARD,
                                ))
                                .inner_margin(egui::Margin::same(16))
                                .show(ui, |ui| {
                                    ui.set_width(ui.available_width());
                                    ui.label(
                                        egui::RichText::new("INTERACTIVE STORY DETECTED")
                                            .size(11.0)
                                            .strong()
                                            .color(colors.accent),
                                    );
                                    ui.label(
                                        egui::RichText::new(
                                            "Timed decisions appear over playback. The first option plays automatically if time runs out.",
                                        )
                                        .size(13.0)
                                        .color(colors.muted),
                                    );
                                    ui.add_space(4.0);
                                    let start_btn = ui.add_sized([ui.available_width(),40.0],
                                        crate::ui::dialog::primary("Start interactive story from the beginning"));
                                    if start_btn.clicked() {
                                        state.story = state.transcript.story(duration);
                                        if state.story.is_some() {
                                            jump = Some(Duration::ZERO);
                                            close = true;
                                        } else {
                                            state.can_play_story = false;
                                        }
                                    }
                                });
                return;
            }

            // Search box.
            let response = ui.add(
                egui::TextEdit::singleline(&mut state.query)
                    .char_limit(160)
                    .desired_width(f32::INFINITY)
                    .margin(egui::Margin::symmetric(12, 9))
                    .hint_text("Find a word or phrase…"),
            );
            if state.focus {
                response.request_focus();
                state.focus = false;
            }
            if response.changed() {
                state.transcript.filter(&state.query);
            }

            if state.transcript.result_count() == 0 {
                ui.add_space(4.0);
                ui.label(
                    egui::RichText::new("No matching lines found.")
                        .size(13.0)
                        .color(colors.muted),
                );
                return;
            }

            let row_height = 38.0;
            // show_rows reads the spacing before entering its closure.
            ui.spacing_mut().item_spacing.y = 4.0;
            let max_list_h = (ctx.content_rect().height() * 0.48).clamp(180.0, 420.0);
            let mut list = egui::ScrollArea::vertical()
                .id_salt(("lines", state.selected))
                .min_scrolled_height(max_list_h)
                .max_height(max_list_h);
            if response.changed() {
                list = list.vertical_scroll_offset(0.0);
            }
            list.show_rows(
                ui,
                row_height,
                state.transcript.result_count(),
                |ui, range| {
                    for i in range {
                        let Some(cue) = state.transcript.result(i) else {
                            continue;
                        };
                        let s = cue.start.as_secs();
                        let timestamp = format!("{:02}:{:02}:{:02}", s / 3600, s / 60 % 60, s % 60);
                        let line = cue.text.replace('\n', " ");

                        let (rect, resp) = ui.allocate_exact_size(
                            egui::vec2(ui.available_width(), row_height),
                            egui::Sense::click(),
                        );
                        resp.widget_info(|| {
                            egui::WidgetInfo::labeled(
                                egui::Role::Button,
                                true,
                                format!("{timestamp}    {line}"),
                            )
                        });
                        let fill = if resp.is_pointer_button_down_on() {
                            colors.active
                        } else if resp.hovered() || resp.has_focus() {
                            colors.hover
                        } else {
                            colors.raised
                        };
                        let radius = crate::theme::corner_radius(crate::theme::RADIUS_CONTROL);
                        let painter = ui.painter_at(rect);
                        painter.rect_filled(rect, radius, fill);
                        if resp.has_focus() {
                            painter.rect_stroke(
                                rect,
                                radius,
                                egui::Stroke::new(2.0, colors.focus),
                                egui::StrokeKind::Inside,
                            );
                        }
                        let pill_rect = egui::Rect::from_min_size(
                            egui::pos2(rect.left() + 8.0, rect.center().y - 11.0),
                            egui::vec2(68.0, 22.0),
                        );
                        painter.rect_filled(
                            pill_rect,
                            egui::CornerRadius::same(6),
                            egui::Color32::from_rgba_unmultiplied(
                                colors.accent.r(),
                                colors.accent.g(),
                                colors.accent.b(),
                                48,
                            ),
                        );
                        painter.text(
                            pill_rect.center(),
                            egui::Align2::CENTER_CENTER,
                            &timestamp,
                            egui::FontId::monospace(11.5),
                            colors.text,
                        );
                        let text_left = pill_rect.right() + 12.0;
                        let text_width = (rect.right() - 12.0 - text_left).max(20.0);
                        let mut job = egui::text::LayoutJob::simple(
                            line,
                            egui::FontId::proportional(13.5),
                            colors.text,
                            text_width,
                        );
                        job.wrap.max_rows = 1;
                        job.wrap.break_anywhere = true;
                        let galley = painter.layout_job(job);
                        let line_y = rect.center().y - galley.size().y * 0.5;
                        painter.galley(egui::pos2(text_left, line_y), galley, colors.text);
                        if resp.on_hover_text(&cue.text).clicked() {
                            jump = Some(cue.start);
                            close = true;
                        }
                    }
                },
            );
        });
        state.open = open && !close;
        if refresh {
            self.fetch_dialogue(item_id);
        }
        jump
    }
}

fn story_overlay(ctx: &egui::Context, story: &mut Story, position: Duration) -> Option<Duration> {
    if let Some(target) = story.advance(position) {
        return Some(target);
    }
    let step = story.current()?;
    let colors = crate::theme::active_palette();
    let total_secs = (step.end.saturating_sub(step.start))
        .as_secs_f32()
        .max(0.001);
    let remaining_secs = step.end.saturating_sub(position).as_secs_f32().max(0.0);
    let fraction = (remaining_secs / total_secs).clamp(0.0, 1.0);
    let urgent = remaining_secs <= 3.0;
    let bar_color = if urgent {
        colors.warning
    } else {
        colors.accent
    };
    ctx.request_repaint_after(Duration::from_millis(50));

    // Allow keyboard digits 1..=9 for instant remote/keyboard decisions.
    let mut choice = ctx.input(|i| {
        let keys = [
            egui::Key::Num1,
            egui::Key::Num2,
            egui::Key::Num3,
            egui::Key::Num4,
            egui::Key::Num5,
            egui::Key::Num6,
            egui::Key::Num7,
            egui::Key::Num8,
            egui::Key::Num9,
        ];
        keys.iter()
            .enumerate()
            .take(step.options.len())
            .find(|(_, key)| i.key_pressed(**key))
            .map(|(idx, _)| idx)
    });

    let width = (ctx.content_rect().width() * 0.82).clamp(160.0, 680.0);
    let glass_bg = egui::Color32::from_rgba_unmultiplied(12, 12, 16, 224);
    egui::Area::new(egui::Id::unique("story-choice"))
        .order(egui::Order::Foreground)
        .anchor(
            egui::Align2::CENTER_BOTTOM,
            egui::vec2(0.0, -(ctx.content_rect().height() * 0.14).max(72.0)),
        )
        .show(ctx, |ui| {
            egui::Frame::new()
                .fill(glass_bg)
                .stroke(egui::Stroke::new(1.0, egui::Color32::from_white_alpha(38)))
                .corner_radius(crate::theme::corner_radius(crate::theme::RADIUS_PANEL))
                .shadow(egui::epaint::Shadow {
                    offset: [0, 10],
                    blur: 32,
                    spread: 2,
                    color: egui::Color32::from_black_alpha(150),
                })
                .inner_margin(egui::Margin::symmetric(24, 18))
                .show(ui, |ui| {
                    ui.set_width(width);
                    // Sleek thin countdown bar anchored symmetrically from center.
                    let (bar_rect, _) =
                        ui.allocate_exact_size(egui::vec2(width, 4.0), egui::Sense::hover());
                    let bar_radius = egui::CornerRadius::same(2);
                    ui.painter().rect_filled(
                        bar_rect,
                        bar_radius,
                        egui::Color32::from_white_alpha(36),
                    );
                    let fill_w = (bar_rect.width() * fraction).max(0.0);
                    if fill_w > 0.0 {
                        let center_x = bar_rect.center().x;
                        let active_rect = egui::Rect::from_min_max(
                            egui::pos2(center_x - fill_w * 0.5, bar_rect.top()),
                            egui::pos2(center_x + fill_w * 0.5, bar_rect.bottom()),
                        );
                        ui.painter().rect_filled(active_rect, bar_radius, bar_color);
                    }
                    ui.add_space(12.0);
                    ui.horizontal(|ui| {
                        ui.label(
                            egui::RichText::new(&step.prompt)
                                .size(20.0)
                                .strong()
                                .color(egui::Color32::WHITE),
                        );
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            ui.label(
                                egui::RichText::new(format!("{}s", remaining_secs.ceil() as u32))
                                    .size(13.0)
                                    .monospace()
                                    .color(bar_color),
                            );
                        });
                    });
                    ui.add_space(12.0);
                    let columns = step.options.len().min(2);
                    let gap = 12.0;
                    let pill_w = ((width - gap * (columns.saturating_sub(1)) as f32)
                        / columns as f32)
                        .max(120.0);
                    ui.horizontal_wrapped(|ui| {
                        ui.spacing_mut().item_spacing = egui::vec2(gap, 10.0);
                        for (i, (label, _)) in step.options.iter().enumerate() {
                            let is_default = i == 0;
                            let pill_fill = if is_default {
                                egui::Color32::from_rgba_unmultiplied(
                                    colors.accent.r(),
                                    colors.accent.g(),
                                    colors.accent.b(),
                                    230,
                                )
                            } else {
                                egui::Color32::from_rgba_unmultiplied(36, 38, 46, 228)
                            };
                            let text_color = if is_default {
                                crate::theme::readable_on(colors.accent)
                            } else {
                                egui::Color32::WHITE
                            };
                            let response = ui.add(
                                egui::Button::new(
                                    egui::RichText::new(label)
                                        .size(15.0)
                                        .strong()
                                        .color(text_color),
                                )
                                .fill(pill_fill)
                                .stroke(egui::Stroke::new(
                                    1.0,
                                    if is_default {
                                        egui::Color32::from_white_alpha(64)
                                    } else {
                                        egui::Color32::from_white_alpha(44)
                                    },
                                ))
                                .corner_radius(crate::theme::corner_radius(
                                    crate::theme::RADIUS_CONTROL,
                                ))
                                .min_size(egui::vec2(pill_w, 46.0)),
                            );
                            if is_default && ctx.memory(|m| m.focused().is_none()) {
                                response.request_focus();
                            }
                            if response.has_focus() {
                                ui.painter().rect_stroke(
                                    response.rect.expand(2.0),
                                    crate::theme::corner_radius(crate::theme::RADIUS_CONTROL + 2.0),
                                    egui::Stroke::new(2.0, colors.focus),
                                    egui::StrokeKind::Outside,
                                );
                            }
                            if response.clicked() {
                                choice = Some(i);
                            }
                        }
                    });
                });
        });
    choice.and_then(|i| story.choose(i))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn tracks_only_use_text_on_this_version() {
        let source: MediaSourceInfo = serde_json::from_str(
            r#"{"Id":"v2","MediaStreams":[
        {"Type":"Subtitle","Codec":"pgs","Index":1},{"Type":"Subtitle","Codec":"ass","Index":2},
        {"Type":"Audio","Codec":"srt","Index":3},{"Type":"Subtitle","Codec":"webvtt","Index":4}]}"#,
        )
        .unwrap();
        let t = tracks(&source);
        assert_eq!(t.len(), 2);
        assert_eq!(
            (&*t[0].media_source_id, t[0].index, &*t[0].codec),
            ("v2", 2, "srt")
        );
        assert_eq!(t[1].codec, "vtt");
    }
    #[test]
    fn stale_track_cannot_replace_search_results() {
        let mut state = Dialogue {
            request: Some(2),
            query: "hello".into(),
            ..Default::default()
        };
        let bytes = b"00:00:01,000 --> 00:00:03,000\nHello";
        state.receive(1, Transcript::parse(bytes));
        assert!(state.transcript.is_empty());
        state.receive(2, Transcript::parse(bytes));
        assert_eq!(state.transcript.result_count(), 1);
    }
}
