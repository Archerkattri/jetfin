//! In Scene X-Ray overlay for the native player host.
//!
//! The panel stays out of the way unless the X-Ray plugin is present, the active timeline has
//! people on screen at the current position, and playback is paused or the viewer toggled it.

use egui::RichText;
use jellyfin_api::{XRayPerson, XRayTimeline};
use jellyfin_egui_client::{Palette, active_palette};

use crate::blur;

/// Widest the panel may grow, in logical points.
const PANEL_MAX_WIDTH: f32 = 296.0;
/// Gap from the right and top edges of the player stage.
const PANEL_MARGIN: f32 = 24.0;
const PANEL_TOP: f32 = 88.0;
/// People shown before a "+N more" line keeps the panel bounded.
const MAX_SCENE_PEOPLE: usize = 8;
/// Bound server-provided names and roles before laying out text.
const MAX_NAME_CHARS: usize = 64;
const MAX_ROLE_CHARS: usize = 64;

/// UI state for the X-Ray overlay. The host fills the timeline from worker replies and feeds
/// the current playback position and pause state each frame.
#[derive(Debug, Default)]
pub(crate) struct XRayOverlayState {
    supported: bool,
    timeline: Option<XRayTimeline>,
    /// Disjoint scene intervals for the per-frame visibility check, including after a seek.
    cast_intervals: Vec<std::ops::Range<f64>>,
    /// Viewer explicitly turned the panel on while playing (or pinned it while paused).
    toggled: bool,
    /// Viewer dismissed the automatic paused panel until the next resume.
    dismissed_while_paused: bool,
}

impl XRayOverlayState {
    pub(crate) fn reset(&mut self) {
        self.supported = false;
        self.clear_timeline();
    }

    pub(crate) fn is_supported(&self) -> bool {
        self.supported
    }

    pub(crate) fn set_supported(&mut self, supported: bool) {
        self.supported = supported;
        if !supported {
            self.clear_timeline();
        }
    }

    pub(crate) fn timeline(&self) -> Option<&XRayTimeline> {
        self.timeline.as_ref()
    }

    pub(crate) fn set_timeline(&mut self, timeline: Option<XRayTimeline>) {
        let Some(timeline) = timeline else {
            self.clear_timeline();
            return;
        };
        // Plugin scenes can overlap or arrive out of order. Merge only the visibility
        // intervals so the cast panel keeps the original ordering of people.
        let mut intervals: Vec<_> = timeline
            .scenes
            .iter()
            .filter(|scene| {
                scene.start < scene.end && scene.people.iter().any(|&i| i < timeline.people.len())
            })
            .map(|scene| scene.start..scene.end)
            .collect();
        intervals.sort_unstable_by(|a, b| a.start.total_cmp(&b.start));
        self.cast_intervals = Vec::new();
        for interval in intervals {
            if let Some(last) = self.cast_intervals.last_mut()
                && interval.start <= last.end
            {
                last.end = last.end.max(interval.end);
            } else {
                self.cast_intervals.push(interval);
            }
        }
        self.timeline = Some(timeline);
    }

    pub(crate) fn clear_timeline(&mut self) {
        self.timeline = None;
        self.cast_intervals = Vec::new();
        self.toggled = false;
        self.dismissed_while_paused = false;
    }

    pub(crate) fn is_toggled(&self) -> bool {
        self.toggled
    }

    /// Whether the plugin is present and someone is on screen right now.
    pub(crate) fn pill_available(&self, position_secs: f64) -> bool {
        if !self.supported || !position_secs.is_finite() || position_secs < 0.0 {
            return false;
        }
        let index = self
            .cast_intervals
            .partition_point(|range| range.end <= position_secs);
        self.cast_intervals
            .get(index)
            .is_some_and(|range| range.start <= position_secs)
    }

    /// The automatic panel appears paused; the toggle keeps it visible during playback.
    pub(crate) fn visible(&self, position_secs: f64, paused: Option<bool>) -> bool {
        (self.toggled || (paused == Some(true) && !self.dismissed_while_paused))
            && self.pill_available(position_secs)
    }

    /// Forget a paused dismissal once playback resumes, so the next pause shows the panel
    /// again automatically.
    pub(crate) fn observe_paused(&mut self, paused: Option<bool>) {
        if paused != Some(true) {
            self.dismissed_while_paused = false;
        }
    }

    /// Toggle the panel from the pill or X shortcut. Does nothing when there is nothing to show.
    pub(crate) fn toggle(&mut self, paused: Option<bool>, position_secs: f64) {
        if !self.pill_available(position_secs) {
            return;
        }
        if self.visible(position_secs, paused) {
            self.toggled = false;
            if paused == Some(true) {
                self.dismissed_while_paused = true;
            }
        } else {
            self.toggled = true;
            self.dismissed_while_paused = false;
        }
    }
}

/// Whether an unmodified, non-repeat `X` key press arrived this frame.
pub(crate) fn xray_shortcut_pressed(events: &[egui::Event]) -> bool {
    events.iter().any(|event| {
        matches!(
            event,
            egui::Event::Key {
                key: egui::Key::X,
                pressed: true,
                repeat: false,
                modifiers,
                ..
            } if *modifiers == egui::Modifiers::NONE
        )
    })
}

/// One or two uppercase initials for the circular actor badge.
pub(crate) fn badge_initials(name: &str) -> String {
    let mut words = name.split_whitespace();
    let Some(first) = words.next() else {
        return "?".to_owned();
    };
    let mut initials = String::with_capacity(8);
    if let Some(initial) = first
        .chars()
        .next()
        .and_then(|character| character.to_uppercase().next())
    {
        initials.push(initial);
    }
    if let Some(second) = words.next() {
        let last = words.last().unwrap_or(second);
        if let Some(initial) = last
            .chars()
            .next()
            .and_then(|character| character.to_uppercase().next())
        {
            initials.push(initial);
        }
    }
    if initials.is_empty() {
        "?".to_owned()
    } else {
        initials
    }
}

fn faded(color: egui::Color32, opacity: f32) -> egui::Color32 {
    color.gamma_multiply(opacity.clamp(0.0, 1.0))
}

fn bounded_text(text: &str, max_chars: usize) -> String {
    let trimmed = text.trim();
    if trimmed.chars().count() <= max_chars {
        return trimmed.to_owned();
    }
    let mut bounded: String = trimmed.chars().take(max_chars.saturating_sub(1)).collect();
    bounded.push('\u{2026}');
    bounded
}

fn preview_chip(ui: &mut egui::Ui, palette: Palette, opacity: f32) {
    let fill = egui::Color32::from_rgba_unmultiplied(
        palette.muted.r(),
        palette.muted.g(),
        palette.muted.b(),
        30,
    );
    egui::Frame::new()
        .fill(faded(fill, opacity))
        .stroke(egui::Stroke::new(1.0, faded(palette.divider, opacity)))
        .corner_radius(egui::CornerRadius::same(8))
        .inner_margin(egui::Margin::symmetric(6, 2))
        .show(ui, |ui| {
            ui.label(
                RichText::new("Preview")
                    .size(10.0)
                    .color(faded(palette.muted, opacity)),
            );
        });
}

fn paint_badge(
    painter: &egui::Painter,
    rect: egui::Rect,
    initials: &str,
    palette: Palette,
    opacity: f32,
) {
    let center = rect.center();
    let radius = rect.width().min(rect.height()) / 2.0;
    let fill = egui::Color32::from_rgba_unmultiplied(
        palette.accent.r(),
        palette.accent.g(),
        palette.accent.b(),
        42,
    );
    let stroke = egui::Color32::from_rgba_unmultiplied(
        palette.text.r(),
        palette.text.g(),
        palette.text.b(),
        44,
    );
    painter.circle_filled(center, radius, faded(fill, opacity));
    painter.circle_stroke(
        center,
        radius,
        egui::Stroke::new(1.0, faded(stroke, opacity)),
    );
    let text_color = faded(palette.text, opacity);
    let galley = painter.layout_no_wrap(
        initials.to_owned(),
        egui::FontId::proportional(12.0),
        text_color,
    );
    painter.galley(
        egui::pos2(
            center.x - galley.size().x / 2.0,
            center.y - galley.size().y / 2.0,
        ),
        galley,
        text_color,
    );
}

fn actor_row(ui: &mut egui::Ui, width: f32, person: &XRayPerson, palette: Palette, opacity: f32) {
    let badge_size = 32.0;
    let gap = 10.0;
    let name = bounded_text(&person.name, MAX_NAME_CHARS);
    let name = if name.is_empty() {
        "Unknown".to_owned()
    } else {
        name
    };
    let role = person
        .role
        .as_deref()
        .map(|role| bounded_text(role, MAX_ROLE_CHARS))
        .filter(|role| !role.is_empty());
    let initials = badge_initials(&person.name);
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = gap;
        let (badge_rect, _) =
            ui.allocate_exact_size(egui::vec2(badge_size, badge_size), egui::Sense::hover());
        paint_badge(ui.painter(), badge_rect, &initials, palette, opacity);
        let text_width = (width - badge_size - gap).max(40.0);
        ui.allocate_ui_with_layout(
            egui::vec2(text_width, badge_size),
            egui::Layout::top_down(egui::Align::Min),
            |ui| {
                ui.spacing_mut().item_spacing.y = 1.0;
                ui.add_space(if role.is_some() { 1.0 } else { 8.0 });
                ui.add(
                    egui::Label::new(
                        RichText::new(name)
                            .size(13.0)
                            .strong()
                            .color(faded(palette.text, opacity)),
                    )
                    .truncate(),
                );
                if let Some(role) = role {
                    ui.add(
                        egui::Label::new(
                            RichText::new(role)
                                .size(11.0)
                                .color(faded(palette.muted, opacity)),
                        )
                        .truncate(),
                    );
                }
            },
        );
    });
}

/// Draw the translucent "In Scene" panel for `people` at the current playback position.
///
/// Returns without creating any UI when `people` is empty or `opacity` is zero.
pub(crate) fn show(
    ctx: &egui::Context,
    timeline: &XRayTimeline,
    people: &[&XRayPerson],
    opacity: f32,
    backdrop: Option<blur::BackdropBlur>,
) {
    let opacity = opacity.clamp(0.0, 1.0);
    if people.is_empty() || opacity <= 0.0 {
        return;
    }
    let palette = active_palette();
    let content_width =
        (ctx.content_rect().width() - 2.0 * PANEL_MARGIN).clamp(180.0, PANEL_MAX_WIDTH);
    egui::Area::new(egui::Id::unique("xray_in_scene_panel"))
        .order(egui::Order::Foreground)
        .interactable(false)
        .anchor(
            egui::Align2::RIGHT_TOP,
            egui::vec2(-PANEL_MARGIN, PANEL_TOP),
        )
        .show(ctx, |ui| {
            ui.set_max_width(content_width);
            blur::show_frosted_glass_frame(ui, backdrop, opacity, blur::overlay_margin(), |ui| {
                let inner_width =
                    (content_width - 2.0 * f32::from(blur::OVERLAY_PADDING)).max(120.0);
                ui.set_width(inner_width);
                ui.horizontal(|ui| {
                    let (dot_rect, _) =
                        ui.allocate_exact_size(egui::vec2(8.0, 18.0), egui::Sense::hover());
                    ui.painter().circle_filled(
                        dot_rect.center(),
                        3.0,
                        faded(palette.accent, opacity),
                    );
                    ui.label(
                        RichText::new("In Scene")
                            .size(14.0)
                            .strong()
                            .color(faded(palette.text, opacity)),
                    );
                    if timeline.preview {
                        ui.add_space(4.0);
                        preview_chip(ui, palette, opacity);
                    }
                });
                ui.add_space(4.0);
                let (rule_rect, _) =
                    ui.allocate_exact_size(egui::vec2(inner_width, 1.0), egui::Sense::hover());
                ui.painter()
                    .rect_filled(rule_rect, 0.0, faded(palette.divider, opacity));
                ui.add_space(6.0);
                let shown = people.len().min(MAX_SCENE_PEOPLE);
                for (index, person) in people.iter().take(shown).enumerate() {
                    if index > 0 {
                        ui.add_space(6.0);
                    }
                    actor_row(ui, inner_width, person, palette, opacity);
                }
                if people.len() > shown {
                    ui.add_space(4.0);
                    ui.label(
                        RichText::new(format!("+{} more", people.len() - shown))
                            .size(11.0)
                            .color(faded(palette.muted, opacity)),
                    );
                }
            });
        });
}

#[cfg(test)]
mod tests {
    use super::{XRayOverlayState, badge_initials, show, xray_shortcut_pressed};
    use jellyfin_api::{XRayPerson, XRayTimeline};

    fn timeline(preview: bool) -> XRayTimeline {
        XRayTimeline {
            preview,
            people: vec![
                XRayPerson {
                    id: "a".into(),
                    name: "Cary Grant".into(),
                    role: Some("Peter Joshua".into()),
                },
                XRayPerson {
                    id: "b".into(),
                    name: "Audrey Hepburn".into(),
                    role: Some("Regina Lampert".into()),
                },
                XRayPerson {
                    id: "c".into(),
                    name: "James Coburn".into(),
                    role: None,
                },
            ],
            scenes: vec![
                jellyfin_api::XRayScene {
                    start: 0.0,
                    end: 29.029,
                    people: vec![2],
                },
                jellyfin_api::XRayScene {
                    start: 29.029,
                    end: 40.04,
                    people: vec![0, 1],
                },
            ],
        }
    }

    fn ready_state() -> XRayOverlayState {
        let mut state = XRayOverlayState::default();
        state.set_supported(true);
        state.set_timeline(Some(timeline(false)));
        state
    }

    fn collect_text(shape: &egui::Shape, labels: &mut Vec<String>) {
        match shape {
            egui::Shape::Text(text) => labels.push(text.galley.text().to_owned()),
            egui::Shape::Vec(shapes) => {
                for shape in shapes {
                    collect_text(shape, labels);
                }
            }
            _ => {}
        }
    }

    fn painted_labels(output: &egui::FullOutput) -> Vec<String> {
        let mut labels = Vec::new();
        for clipped in &output.shapes {
            collect_text(&clipped.shape, &mut labels);
        }
        labels
    }

    fn render(timeline: &XRayTimeline, people: &[&XRayPerson], opacity: f32) -> egui::FullOutput {
        let context = egui::Context::default();
        let input = || egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(1280.0, 720.0),
            )),
            ..Default::default()
        };
        // An egui Area's first frame is a sizing pass and draws nothing; the second frame has
        // the final geometry and the accessibility tree.
        let mut sizing = context.run_ui(input(), |ui| {
            show(ui.ctx(), timeline, people, opacity, None);
        });
        sizing.textures_delta.clear();
        let mut output = context.run_ui(input(), |ui| {
            show(ui.ctx(), timeline, people, opacity, None);
        });
        output.textures_delta.clear();
        output
    }

    #[test]
    fn xray_overlay_initials_cover_common_names() {
        assert_eq!(badge_initials("Cary Grant"), "CG");
        assert_eq!(badge_initials("Audrey Hepburn"), "AH");
        assert_eq!(badge_initials("  Cary   Grant  "), "CG");
        assert_eq!(badge_initials("Cher"), "C");
        assert_eq!(badge_initials("Jean-Claude Van Damme"), "JD");
        assert_eq!(badge_initials(""), "?");
        assert_eq!(badge_initials("   "), "?");
    }

    #[test]
    fn xray_visibility_matches_cast_after_seeks_overlaps_gaps_and_replacement() {
        let mut state = ready_state();
        let mut sample = timeline(false);
        let scene = |start, end, people| jellyfin_api::XRayScene { start, end, people };
        sample.scenes = vec![
            scene(9.0, 14.0, vec![0]),
            scene(1.0, 5.0, vec![0, 1]),
            scene(3.0, 4.0, vec![2]),
            scene(4.0, 7.0, vec![1]),
            scene(14.0, 15.0, vec![2]),
            scene(7.0, 9.0, vec![99]),
            scene(12.0, 10.0, vec![0]),
        ];
        state.set_timeline(Some(sample.clone()));
        assert_eq!(state.cast_intervals, [1.0..7.0, 9.0..15.0]);
        for time in [
            14.0,
            9.0,
            8.0,
            7.0,
            6.9,
            4.0,
            0.0,
            1.0,
            -1.0,
            15.0,
            f64::NAN,
        ] {
            assert_eq!(state.pill_available(time), sample.has_people_at(time));
        }
        state.clear_timeline();
        assert!(!state.pill_available(3.0));
    }

    #[test]
    fn xray_overlay_visibility_follows_pause_toggle_and_scene_rules() {
        let mut state = XRayOverlayState::default();
        assert!(!state.pill_available(10.0));
        assert!(!state.visible(10.0, Some(true)));

        state.set_supported(true);
        assert!(!state.pill_available(10.0));
        state.set_timeline(Some(timeline(true)));
        // In scene, paused: auto-shown.
        assert!(state.pill_available(10.0));
        assert!(state.visible(10.0, Some(true)));
        // Playing or unknown pause state: hidden until toggled.
        assert!(!state.visible(10.0, Some(false)));
        assert!(!state.visible(10.0, None));
        // The first scene is still active at 29 seconds, and the second starts at 29.029.
        assert!(state.pill_available(29.0));
        assert!(state.pill_available(29.029));
        // After the final end boundary the controls and paused panel both disappear.
        assert!(!state.pill_available(40.04));
        assert!(!state.pill_available(45.0));
        assert!(!state.visible(45.0, Some(true)));

        // Toggle from playing shows the panel and toggling again hides it.
        state.toggle(Some(false), 10.0);
        assert!(state.visible(10.0, Some(false)));
        assert!(state.is_toggled());
        state.toggle(Some(false), 10.0);
        assert!(!state.visible(10.0, Some(false)));

        // Dismissing the paused panel hides it; resuming resets the dismissal.
        state.observe_paused(Some(true));
        assert!(state.visible(10.0, Some(true)));
        state.toggle(Some(true), 10.0);
        assert!(!state.visible(10.0, Some(true)));
        state.observe_paused(Some(false));
        assert!(state.visible(10.0, Some(true)));

        // Absent plugin or cleared timeline leaves no UI.
        state.set_supported(false);
        assert!(!state.pill_available(10.0));
        assert!(!state.visible(10.0, Some(true)));
        assert!(state.timeline().is_none());

        let mut cleared = ready_state();
        cleared.set_timeline(None);
        assert!(!cleared.pill_available(10.0));
    }

    #[test]
    fn xray_overlay_shortcut_accepts_only_plain_x_presses() {
        use egui::{Event, Key, Modifiers};
        let press = |modifiers| Event::Key {
            key: Key::X,
            physical_key: Some(Key::X),
            pressed: true,
            repeat: false,
            modifiers,
        };
        assert!(xray_shortcut_pressed(&[press(Modifiers::NONE)]));
        assert!(!xray_shortcut_pressed(&[press(Modifiers::CTRL)]));
        assert!(!xray_shortcut_pressed(&[press(Modifiers::SHIFT)]));
        assert!(!xray_shortcut_pressed(&[Event::Key {
            key: Key::X,
            physical_key: None,
            pressed: false,
            repeat: false,
            modifiers: Modifiers::NONE,
        }]));
        assert!(!xray_shortcut_pressed(&[Event::Key {
            key: Key::X,
            physical_key: None,
            pressed: true,
            repeat: true,
            modifiers: Modifiers::NONE,
        }]));
    }

    #[test]
    fn xray_overlay_headless_render_shows_cast_and_preview_chip() {
        let timeline = timeline(true);
        let people = timeline.people_at(30.0);
        assert_eq!(people.len(), 2);
        let output = render(&timeline, &people, 1.0);
        let labels = painted_labels(&output);
        for expected in [
            "In Scene",
            "Preview",
            "Cary Grant",
            "Peter Joshua",
            "Audrey Hepburn",
            "Regina Lampert",
            "CG",
            "AH",
        ] {
            assert!(
                labels.iter().any(|label| label == expected),
                "missing label {expected:?} in {labels:?}"
            );
        }
        assert!(!output.shapes.is_empty(), "panel paints shapes");
    }

    #[test]
    fn xray_overlay_headless_render_hides_preview_and_empty_scenes() {
        let timeline = timeline(false);
        let people = timeline.people_at(30.0);
        let output = render(&timeline, &people, 1.0);
        let labels = painted_labels(&output);
        assert!(labels.iter().any(|label| label == "In Scene"));
        assert!(!labels.iter().any(|label| label == "Preview"));

        let empty = render(&timeline, &[], 1.0);
        assert!(empty.shapes.is_empty(), "no people paints no panel");
        let transparent = render(&timeline, &people, 0.0);
        assert!(
            transparent.shapes.is_empty(),
            "zero opacity paints no panel"
        );
    }
}
