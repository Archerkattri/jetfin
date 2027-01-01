//! Netflix / Apple-TV style horizontal poster row.
//!
//! Network-free: callers supply already-decoded textures (or none, for the gradient
//! placeholder). Only visible cards are painted; `RowResponse::visible` tells the caller
//! which cards to lazy-load artwork for.

use super::{direction, ui_text, ui_text_args};
use kattri_i18n::{Direction, ids};
use std::hash::{DefaultHasher, Hash, Hasher};
use std::ops::Range;
use std::sync::Arc;

use egui::text::LayoutJob;
use egui::{
    Align, Color32, CornerRadius, FontId, Galley, Mesh, Painter, Pos2, Rect, RichText, Role, Sense,
    Shape, Stroke, Vec2, WidgetInfo, load::SizedTexture,
};

use super::anim::{self, EDGE_PADDING};
use crate::theme::{self, Palette};

/// Poster height / width.
const POSTER_ASPECT: f32 = 1.5;
/// Corner radius of a poster.
const POSTER_RADIUS: CornerRadius = CornerRadius::same(theme::RADIUS_CARD as u8);
/// Vertical space reserved for the title and subtitle under each poster.
const TEXT_BLOCK_H: f32 = 64.0;
const TEXT_GAP: f32 = 8.0;
/// Half-life (seconds) of the kinetic scroll.
const SCROLL_HALF_LIFE: f32 = 0.08;
/// Duration (seconds) of the focus scale/brighten transition.
const FOCUS_ANIM_SECS: f32 = 0.16;
/// Largest frame step used for smoothing, so stalls do not teleport the row.
const MAX_DT: f32 = 0.05;

/// Only painted posters need a view. The row summary needs just the focused item's name,
/// which may be off screen while the row is scrolling toward it.
pub(super) trait RowItem {
    fn poster(&self) -> PosterView<'_>;
    fn accessible_name(&self) -> String;

    fn quality(&self) -> Option<&str> {
        None
    }
    fn remaining_minutes(&self) -> Option<u64> {
        None
    }

    /// Compact video/audio facts shown only while this card is focused or hovered.
    fn spec_line(&self) -> Option<&str> {
        None
    }

    fn image_aspect(&self, row_aspect: f32) -> f32 {
        row_aspect
    }
}

pub(super) struct PosterView<'a> {
    /// Stable identifier, used for animation state and placeholder colours.
    pub id: &'a str,
    pub title: &'a str,
    pub subtitle: Option<&'a str>,
    /// Watched fraction in `0..=1`; `None` hides the progress bar.
    pub progress: Option<f32>,
    /// Decoded poster texture and its pixel size (used for cover cropping).
    pub image: Option<SizedTexture>,
}

#[derive(Clone, Copy)]
pub struct RowOptions {
    pub card_width: f32,
    /// Image height divided by width; use 2/3 for landscape episode shelves.
    pub image_aspect: f32,
    pub gap: f32,
    pub palette: Palette,
    /// Place items from the right edge and mirror pointer, drag and wheel input. The
    /// default follows the interface language; tests set it explicitly.
    pub direction: Direction,
}

impl Default for RowOptions {
    fn default() -> Self {
        Self {
            card_width: 190.0,
            image_aspect: POSTER_ASPECT,
            gap: 22.0,
            palette: theme::palette(),
            direction: direction::direction(),
        }
    }
}

pub struct RowResponse {
    /// Card activated this frame by a pointer click.
    pub activated: Option<usize>,
    /// Index holding keyboard focus within the row (`None` when the row is empty).
    pub focused: Option<usize>,
    /// Indices of cards that were painted this frame.
    pub visible: Range<usize>,
    /// Row-level egui focus target; the focus graph chooses a card within the row.
    pub focus_response: egui::Response,
    /// Horizontal center of each card, in the UI's logical coordinate space.
    pub card_centers: Vec<f32>,
    /// Card whose context menu is open (set by a secondary click, kept while the menu shows).
    pub menu_card: Option<usize>,
    /// Poster rectangles of cards painted this frame, paired with their card index.
    pub visible_posters: Vec<(usize, Rect)>,
}

/// Persistent state for one row: focus index plus displayed and target scroll offsets.
#[derive(Debug, Default)]
pub struct PosterRow {
    focus: usize,
    offset: f32,
    target: f32,
    pending_focus: Option<usize>,
    menu_card: Option<usize>,
}

impl PosterRow {
    /// Draws the row title and cards. Keyboard input is handled while the row has focus
    /// (Left/Right move, Enter/Space activate); the mouse wheel and drag pan the row.
    pub(super) fn show(
        &mut self,
        ui: &mut egui::Ui,
        title: &str,
        cards: &[impl RowItem],
        opts: &RowOptions,
    ) -> RowResponse {
        let ctx = ui.ctx().clone();
        let palette = opts.palette;
        ui.label(RichText::new(title).size(22.0).strong().color(palette.text));
        ui.add_space(8.0);

        let card_w = opts.card_width.max(1.0);
        let gap = opts.gap.max(0.0);
        let step = card_w + gap;
        let dir = opts.direction;
        let rtl = dir.is_rtl();
        let poster_h = card_w * opts.image_aspect.clamp(0.5, 2.0);
        // Room above and below the poster for the focus scale to grow into.
        let pad_y = poster_h * anim::FOCUS_SCALE_MAX * 0.5;
        let row_h = poster_h + 2.0 * pad_y + TEXT_GAP + TEXT_BLOCK_H;
        // The row starts at the content column so the page never drifts sideways. Only the paint
        // clip reaches EDGE_PADDING into the gutters, which leaves a focused poster room to grow
        // without moving the layout.
        let viewport_w = ui.available_width().max(0.0);
        let row_rect = Rect::from_min_size(ui.cursor().min, Vec2::new(viewport_w, row_h));
        let paint_clip = row_rect.expand2(Vec2::new(EDGE_PADDING, 0.0));
        let count = cards.len();

        if count == 0 {
            let response = ui.allocate_rect(row_rect, Sense::hover());
            let rect = response.rect;
            ui.painter().text(
                egui::pos2(direction::start_x(rect, 0.0), rect.center().y),
                direction::start_anchor(),
                ui_text(ids::ROW_EMPTY_NO_ITEMS),
                FontId::proportional(16.0),
                palette.muted,
            );
            let label = ui_text_args(ids::ROW_LABEL_NO_ITEMS, &[("title", title)]);
            response.widget_info(move || WidgetInfo::labeled(Role::Label, true, label.clone()));
            *self = Self::default();
            return RowResponse {
                activated: None,
                focused: None,
                visible: 0..0,
                focus_response: response,
                card_centers: Vec::new(),
                menu_card: self.menu_card.filter(|index| *index < count),
                visible_posters: Vec::new(),
            };
        }

        if let Some(index) = self.pending_focus.take() {
            self.set_focus(index.min(count - 1), card_w, gap, viewport_w);
        }
        self.focus = self.focus.min(count - 1);
        let response = ui.allocate_rect(row_rect, Sense::click_and_drag());
        let rect = response.rect;
        let max_offset = anim::max_scroll(count, card_w, gap, viewport_w);
        let row_active = response.has_focus();
        let mut activated = None;

        // Pointer: a click focuses and activates the poster under it; dragging pans.
        if response.clicked() {
            response.request_focus();
            if let Some(pos) = response.interact_pointer_pos()
                && let Some(index) = direction::run_pointer_index_for(
                    dir,
                    rect,
                    pos.x,
                    self.offset,
                    count,
                    card_w,
                    step,
                )
            {
                self.set_focus(index, card_w, gap, viewport_w);
                activated = Some(index);
            }
        }
        if response.has_focus()
            && ctx.input(|input| {
                input.key_pressed(egui::Key::Menu)
                    || (input.modifiers.shift && input.key_pressed(egui::Key::F10))
            })
        {
            self.menu_card = Some(self.focus);
        } else if response.secondary_clicked()
            && let Some(pos) = response.interact_pointer_pos()
        {
            self.menu_card = direction::run_pointer_index_for(
                dir,
                rect,
                pos.x,
                self.offset,
                count,
                card_w,
                step,
            );
        }
        if response.dragged() {
            let delta = response.drag_delta().x;
            self.offset = (self.offset + if rtl { delta } else { -delta }).clamp(0.0, max_offset);
            self.target = self.offset;
        }
        if response.hovered() {
            // Leave vertical wheel input to the containing page.
            let wheel = ctx.input(|input| input.smooth_scroll_delta.x);
            self.target += if rtl { wheel } else { -wheel };
        }

        // Kinetic scroll: ease the displayed offset toward the target.
        let dt = ctx.input(|i| i.stable_dt).clamp(0.0, MAX_DT);
        self.target = self.target.clamp(0.0, max_offset);
        let reduce_motion = ui.style().animation_time <= 0.0;
        self.offset = if reduce_motion {
            self.target
        } else {
            anim::smooth_toward(self.offset, self.target, dt, SCROLL_HALF_LIFE)
        }
        .clamp(0.0, max_offset);
        let mut animating = (self.offset - self.target).abs() > 0.5;

        let visible = anim::visible_range(count, card_w, gap, viewport_w, self.offset);
        let mut visible_posters = Vec::with_capacity(visible.len());
        let painter = ui.painter_at(paint_clip);
        let base_y = rect.top() + pad_y;
        let text_y = base_y + poster_h + pad_y + TEXT_GAP;
        let pointer_hover = if response.hovered() {
            ctx.input(|i| i.pointer.hover_pos())
        } else {
            None
        };
        for index in visible.clone() {
            let card = cards[index].poster();
            let focused = row_active && index == self.focus;
            let goal = if focused { 1.0 } else { 0.0 };
            let t = ctx.animate_value_with_time(
                response.id.with(("poster_focus", card.id)),
                goal,
                FOCUS_ANIM_SECS,
            );
            animating |= (t - goal).abs() > 1e-3;

            let x = direction::run_item_left_for(dir, rect, index, step, self.offset, card_w);
            let scale = anim::focus_scale(t);
            let image_h = (card_w * cards[index].image_aspect(opts.image_aspect)).min(poster_h);
            let poster = Rect::from_center_size(
                Pos2::new(x + card_w / 2.0, base_y + poster_h - image_h / 2.0),
                Vec2::new(card_w, image_h) * scale,
            );
            paint_poster(&painter, poster, &card, t, palette, rtl);
            let hovered = pointer_hover.is_some_and(|pos| poster.expand(4.0).contains(pos));
            if let Some(specs) = cards[index]
                .quality()
                .or_else(|| {
                    if focused || hovered {
                        cards[index].spec_line()
                    } else {
                        None
                    }
                })
                .map(str::trim)
                .filter(|text| !text.is_empty())
            {
                paint_spec_badge(&painter, poster, specs, rtl);
            }
            visible_posters.push((index, poster));

            let halign = direction::text_align_for(dir);
            let text_anchor = if rtl { x + card_w } else { x };
            let text_left = Pos2::new(text_anchor, text_y);
            let title_galley = layout_text_aligned(
                &painter,
                card.title,
                FontId::proportional(15.0),
                palette.text,
                card_w,
                2,
                halign,
            );
            let subtitle_y = title_galley.size().y + 3.0;
            painter.galley(text_left, title_galley, palette.text);
            let remaining = cards[index]
                .remaining_minutes()
                .map(|minutes| match card.subtitle {
                    Some(label) => format!("{minutes} min left · {label}"),
                    None => format!("{minutes} min left"),
                });
            if let Some(subtitle) = remaining.as_deref().or(card.subtitle) {
                let galley = layout_text_aligned(
                    &painter,
                    subtitle,
                    FontId::proportional(12.5),
                    palette.muted,
                    card_w,
                    1,
                    halign,
                );
                painter.galley(
                    text_left + Vec2::new(0.0, subtitle_y),
                    galley,
                    palette.muted,
                );
            }
        }

        if animating {
            ctx.request_repaint();
        }
        let focused_title = cards[self.focus].accessible_name();
        let label = ui_text_args(
            ids::ROW_LABEL_COUNT_FOCUSED,
            &[
                ("title", title),
                ("count", &count.to_string()),
                ("focused_title", &focused_title),
            ],
        );
        response.widget_info(move || WidgetInfo::labeled(Role::Label, true, label.clone()));

        let card_centers = (0..count)
            .map(|index| {
                direction::run_item_left_for(dir, rect, index, step, self.offset, card_w)
                    + card_w / 2.0
            })
            .collect();
        RowResponse {
            activated,
            focused: Some(self.focus),
            visible,
            focus_response: response,
            card_centers,
            menu_card: self.menu_card.filter(|index| *index < count),
            visible_posters,
        }
    }

    pub fn queue_focus(&mut self, index: usize) {
        self.pending_focus = Some(index);
    }

    fn set_focus(&mut self, index: usize, card_w: f32, gap: f32, viewport_w: f32) {
        self.focus = index;
        self.target = anim::scroll_offset_to_reveal(index, card_w, gap, viewport_w, self.target);
    }
}

fn paint_poster(
    painter: &Painter,
    rect: Rect,
    card: &PosterView<'_>,
    t: f32,
    palette: Palette,
    rtl: bool,
) {
    match card.image {
        Some(texture) => {
            let uv = cover_uv(texture.size, rect.size());
            let shade = (204.0 + 51.0 * t.clamp(0.0, 1.0)) as u8;
            painter.add(
                egui::epaint::RectShape::filled(rect, POSTER_RADIUS, Color32::from_gray(shade))
                    .with_texture(texture.id, uv),
            );
        }
        None => {
            let (top, bottom) = seed_colors(card.id);
            let lift = 0.25 * t.clamp(0.0, 1.0);
            // Rounded corners need a filled rectangle, so the placeholder uses the mid colour.
            let mid = Color32::from_rgb(
                ((u16::from(top.r()) + u16::from(bottom.r())) / 2) as u8,
                ((u16::from(top.g()) + u16::from(bottom.g())) / 2) as u8,
                ((u16::from(top.b()) + u16::from(bottom.b())) / 2) as u8,
            );
            painter.rect_filled(rect, POSTER_RADIUS, brighten(mid, lift));
        }
    }
    if let Some(progress) = card.progress {
        let progress = if progress.is_finite() {
            progress.clamp(0.0, 1.0)
        } else {
            0.0
        };
        // Inset and fully rounded so the bar sits inside the poster's rounded corners.
        let bar_h = 4.0;
        let inset = 12.0;
        let track = Rect::from_min_size(
            Pos2::new(rect.left() + inset, rect.bottom() - inset - bar_h),
            Vec2::new((rect.width() - 2.0 * inset).max(0.0), bar_h),
        );
        let round = CornerRadius::same(2);
        painter.rect_filled(track, round, Color32::from_black_alpha(150));
        let fill_width = track.width() * progress;
        let fill = if rtl {
            Rect::from_min_size(
                Pos2::new(track.right() - fill_width, track.top()),
                Vec2::new(fill_width, bar_h),
            )
        } else {
            Rect::from_min_size(track.min, Vec2::new(fill_width, bar_h))
        };
        painter.rect_filled(fill, round, palette.accent);
    }
    if t > 0.05 {
        painter.rect_stroke(
            rect.expand(3.0 * t),
            CornerRadius::same(POSTER_RADIUS.nw + 3),
            Stroke::new(theme::FOCUS_RING_WIDTH * t, palette.focus),
            egui::StrokeKind::Outside,
        );
    }
}

/// Draw compact specifications inside the poster so focused and hovered cards stay
/// informative without changing the row's height or the narrow TV layout.
fn paint_spec_badge(painter: &Painter, poster: Rect, text: &str, rtl: bool) {
    let pad = Vec2::new(6.0, 3.0);
    let max_text_w = (poster.width() - 16.0 - pad.x * 2.0).max(20.0);
    let color = Color32::WHITE;
    let font = FontId::proportional(11.0);
    let halign = if rtl { Align::RIGHT } else { Align::LEFT };
    let galley = layout_text_aligned(painter, text, font, color, max_text_w, 1, halign);
    let size = galley.size() + pad * 2.0;
    let left = if rtl {
        poster.right() - 8.0 - size.x
    } else {
        poster.left() + 8.0
    };
    let left = left.clamp(
        poster.left() + 4.0,
        (poster.right() - 4.0 - size.x).max(poster.left() + 4.0),
    );
    let bottom_pad = if poster.height() > 40.0 { 18.0 } else { 6.0 };
    let top = (poster.bottom() - bottom_pad - size.y).max(poster.top() + 4.0);
    let pill = Rect::from_min_size(Pos2::new(left, top), size);
    painter.rect_filled(pill, CornerRadius::same(5), Color32::from_black_alpha(185));
    let text_pos = if rtl {
        Pos2::new(pill.right() - pad.x, pill.top() + pad.y)
    } else {
        Pos2::new(pill.left() + pad.x, pill.top() + pad.y)
    };
    painter.galley(text_pos, galley, color);
}

/// Two-stop placeholder colours derived deterministically from `seed`.
pub(super) fn seed_colors(seed: &str) -> (Color32, Color32) {
    let mut hasher = DefaultHasher::new();
    seed.hash(&mut hasher);
    let hue = (hasher.finish() % 360) as f32 / 360.0;
    (hsv(hue, 0.55, 0.45), hsv((hue + 0.12) % 1.0, 0.7, 0.85))
}

pub(super) fn hsv(h: f32, s: f32, v: f32) -> Color32 {
    let i = (h * 6.0).floor();
    let f = h * 6.0 - i;
    let p = v * (1.0 - s);
    let q = v * (1.0 - f * s);
    let t = v * (1.0 - (1.0 - f) * s);
    let (r, g, b) = match (i as i32).rem_euclid(6) {
        0 => (v, t, p),
        1 => (q, v, p),
        2 => (p, v, t),
        3 => (p, q, v),
        4 => (t, p, v),
        _ => (v, p, q),
    };
    Color32::from_rgb((r * 255.0) as u8, (g * 255.0) as u8, (b * 255.0) as u8)
}

/// Mixes `c` toward white by `t` (clamped to 0..=1).
pub(super) fn brighten(c: Color32, t: f32) -> Color32 {
    let t = t.clamp(0.0, 1.0);
    let mix = |x: u8| (f32::from(x) + (255.0 - f32::from(x)) * t) as u8;
    Color32::from_rgb(mix(c.r()), mix(c.g()), mix(c.b()))
}

/// Fills `rect` with a quad whose corners are coloured `[tl, tr, br, bl]`.
pub(super) fn gradient_quad(painter: &Painter, rect: Rect, corners: [Color32; 4]) {
    let mut mesh = Mesh::default();
    mesh.colored_vertex(rect.left_top(), corners[0]);
    mesh.colored_vertex(rect.right_top(), corners[1]);
    mesh.colored_vertex(rect.right_bottom(), corners[2]);
    mesh.colored_vertex(rect.left_bottom(), corners[3]);
    mesh.add_triangle(0, 1, 2);
    mesh.add_triangle(0, 2, 3);
    painter.add(Shape::mesh(mesh));
}

/// Lays out `text` wrapped to `width` and capped at `max_rows` (elided with an ellipsis).
pub(super) fn layout_text(
    painter: &Painter,
    text: &str,
    font: FontId,
    color: Color32,
    width: f32,
    max_rows: usize,
) -> Arc<Galley> {
    layout_text_aligned(painter, text, font, color, width, max_rows, Align::LEFT)
}

/// [`layout_text`] with an explicit paragraph alignment. Right-aligned text is anchored at
/// its right edge: pass the right edge as the galley position.
pub(super) fn layout_text_aligned(
    painter: &Painter,
    text: &str,
    font: FontId,
    color: Color32,
    width: f32,
    max_rows: usize,
    halign: Align,
) -> Arc<Galley> {
    let mut job = LayoutJob::simple(text.to_owned(), font, color, width.max(1.0));
    job.halign = halign;
    job.wrap.max_rows = max_rows.max(1);
    job.wrap.break_anywhere = max_rows <= 1;
    painter.layout_job(job)
}

/// UV rectangle that fills `target` with an image of `image` size without distortion,
/// cropping the overflowing axis equally on both sides.
pub(super) fn cover_uv(image: Vec2, target: Vec2) -> Rect {
    if image.x <= 0.0 || image.y <= 0.0 || target.x <= 0.0 || target.y <= 0.0 {
        return Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0));
    }
    let image_aspect = image.x / image.y;
    let target_aspect = target.x / target.y;
    if image_aspect > target_aspect {
        let crop = (1.0 - target_aspect / image_aspect) * 0.5;
        Rect::from_min_max(Pos2::new(crop, 0.0), Pos2::new(1.0 - crop, 1.0))
    } else {
        let crop = (1.0 - image_aspect / target_aspect) * 0.5;
        Rect::from_min_max(Pos2::new(0.0, crop), Pos2::new(1.0, 1.0 - crop))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct RowCard {
        id: String,
        title: String,
        accessible_name: Option<String>,
        subtitle: Option<String>,
        specs: Option<String>,
        progress: Option<f32>,
        image: Option<SizedTexture>,
    }

    impl RowItem for RowCard {
        fn poster(&self) -> PosterView<'_> {
            PosterView {
                id: &self.id,
                title: &self.title,
                subtitle: self.subtitle.as_deref(),
                progress: self.progress,
                image: self.image,
            }
        }

        fn spec_line(&self) -> Option<&str> {
            self.specs.as_deref()
        }

        fn accessible_name(&self) -> String {
            self.accessible_name.as_ref().unwrap_or(&self.title).clone()
        }
    }

    #[test]
    fn only_painted_posters_and_the_focused_name_are_requested() {
        use std::cell::Cell;

        #[derive(Default)]
        struct Probe {
            paints: Cell<usize>,
            names: Cell<usize>,
        }
        impl RowItem for Probe {
            fn poster(&self) -> PosterView<'_> {
                self.paints.set(self.paints.get() + 1);
                PosterView {
                    id: "probe",
                    title: "Episode",
                    subtitle: None,
                    progress: None,
                    image: None,
                }
            }

            fn accessible_name(&self) -> String {
                self.names.set(self.names.get() + 1);
                "Episode".into()
            }
        }

        let cards: [Probe; 100] = std::array::from_fn(|_| Probe::default());
        let mut row = PosterRow::default();
        row.queue_focus(99);
        let ctx = egui::Context::default();
        let mut output = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(620.0, 500.0))),
                ..Default::default()
            },
            |ui| {
                for card in &cards {
                    card.paints.set(0);
                    card.names.set(0);
                }
                let response = row.show(ui, "Movies", &cards, &RowOptions::default());
                assert_eq!(response.focused, Some(99));
                assert!(!response.visible.contains(&99));
                assert_eq!(response.card_centers.len(), cards.len());
                for (index, card) in cards.iter().enumerate() {
                    assert_eq!(
                        card.paints.get(),
                        usize::from(response.visible.contains(&index))
                    );
                    assert_eq!(card.names.get(), usize::from(index == 99));
                }
            },
        );
        output.textures_delta.clear();
    }

    #[test]
    fn vertical_wheel_over_a_poster_row_does_not_pan_it() {
        let ctx = egui::Context::default();
        let mut row = PosterRow::default();
        let cards: Vec<_> = (0..12)
            .map(|n| RowCard {
                id: n.to_string(),
                title: n.to_string(),
                accessible_name: None,
                subtitle: None,
                specs: None,
                progress: None,
                image: None,
            })
            .collect();
        for delta in [
            Vec2::ZERO,
            Vec2::new(0.0, -150.0),
            Vec2::ZERO,
            Vec2::new(-150.0, 0.0),
        ] {
            let mut output = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(620.0, 500.0))),
                    events: vec![
                        egui::Event::PointerMoved(Pos2::new(100.0, 100.0)),
                        egui::Event::MouseWheel {
                            unit: egui::MouseWheelUnit::Point,
                            delta,
                            modifiers: egui::Modifiers::NONE,
                            phase: egui::TouchPhase::Move,
                            source: egui::MouseWheelSource::Unknown,
                        },
                    ],
                    ..Default::default()
                },
                |ui| {
                    row.show(ui, "Movies", &cards, &RowOptions::default());
                },
            );
            output.textures_delta.clear();
            if delta.x == 0.0 {
                assert_eq!(row.target, 0.0);
            }
        }
        assert!(
            row.target > 0.0,
            "an explicit horizontal wheel gesture still pans the row"
        );
    }

    #[test]
    fn rtl_row_centers_descend_with_the_index() {
        let ctx = egui::Context::default();
        let cards: Vec<_> = (0..6)
            .map(|n| RowCard {
                id: n.to_string(),
                title: "A deliberately long card title that wraps".to_owned(),
                accessible_name: None,
                subtitle: None,
                specs: None,
                progress: None,
                image: None,
            })
            .collect();
        let mut row = PosterRow::default();
        let mut centers = Vec::new();
        let mut output = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(900.0, 700.0))),
                ..Default::default()
            },
            |ui| {
                let response = row.show(
                    ui,
                    "RTL",
                    &cards,
                    &RowOptions {
                        direction: Direction::Rtl,
                        ..RowOptions::default()
                    },
                );
                centers = response.card_centers;
            },
        );
        output.textures_delta.clear();
        assert_eq!(centers.len(), cards.len());
        assert!(
            centers.windows(2).all(|pair| pair[0] > pair[1]),
            "index order must run right to left: {centers:?}"
        );
    }

    #[test]
    fn long_rtl_titles_stay_within_the_card_width() {
        let ctx = egui::Context::default();
        let long = "A very long pseudo-localized title ".repeat(6);
        let mut width = f32::NAN;
        let mut rows = 0;
        let mut output = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(900.0, 400.0))),
                ..Default::default()
            },
            |ui| {
                let galley = layout_text_aligned(
                    ui.painter(),
                    &long,
                    FontId::proportional(15.0),
                    Color32::WHITE,
                    190.0,
                    2,
                    Align::RIGHT,
                );
                width = galley.size().x;
                rows = galley.rows.len();
            },
        );
        output.textures_delta.clear();
        assert!(width <= 190.5, "title must wrap inside the card: {width}");
        assert!(rows <= 2, "title must elide after two rows: {rows}");
    }

    #[test]
    fn consecutive_rows_keep_the_same_left_edge() {
        // Regression: a row used to start EDGE_PADDING left of the content column and leave the
        // cursor there, so every following row drifted another EDGE_PADDING off-screen.
        let ctx = egui::Context::default();
        let mut first = PosterRow::default();
        let mut second = PosterRow::default();
        let cards: Vec<_> = (0..6)
            .map(|n| RowCard {
                id: n.to_string(),
                title: n.to_string(),
                accessible_name: None,
                subtitle: None,
                specs: None,
                progress: None,
                image: None,
            })
            .collect();
        let mut start = f32::NAN;
        let mut after_first = f32::NAN;
        let mut first_rect_left = f32::NAN;
        let mut output = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(900.0, 700.0))),
                ..Default::default()
            },
            |ui| {
                start = ui.cursor().min.x;
                first.show(ui, "First", &cards, &RowOptions::default());
                after_first = ui.cursor().min.x;
                first_rect_left = ui.min_rect().left();
                second.show(ui, "Second", &cards, &RowOptions::default());
            },
        );
        output.textures_delta.clear();
        assert_eq!(after_first, start, "a row must not move the content column");
        assert!(
            first_rect_left >= start,
            "a row must not extend left of the column"
        );
    }

    #[test]
    fn brighten_moves_toward_white_and_clamps() {
        let c = Color32::from_rgb(0, 100, 200);
        assert_eq!(brighten(c, 0.0), c);
        assert_eq!(brighten(c, 1.0), Color32::WHITE);
        assert_eq!(brighten(c, 9.0), Color32::WHITE);
        let half = brighten(c, 0.5);
        assert!(half.r() >= c.r() && half.g() > c.g() && half.b() > c.b());
    }

    #[test]
    fn seed_colors_are_deterministic_and_distinct_for_different_ids() {
        assert_eq!(seed_colors("item-a"), seed_colors("item-a"));
        assert_ne!(seed_colors("item-a"), seed_colors("item-b"));
    }

    #[test]
    fn cover_uv_crops_like_the_artwork_module() {
        let landscape = cover_uv(Vec2::new(2.0, 1.0), Vec2::new(1.0, 1.0));
        assert!((landscape.left() - 0.25).abs() < 1e-6);
        assert!((landscape.right() - 0.75).abs() < 1e-6);
        let portrait = cover_uv(Vec2::new(1.0, 2.0), Vec2::new(2.0, 1.0));
        assert!((portrait.top() - 0.375).abs() < 1e-6);
        assert!((portrait.bottom() - 0.625).abs() < 1e-6);
        let degenerate = cover_uv(Vec2::ZERO, Vec2::new(1.0, 1.0));
        assert_eq!(
            degenerate,
            Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0))
        );
    }

    #[test]
    fn accessible_row_label_tracks_focused_card_kind_and_optional_progress() {
        fn accessible_label(
            context: &egui::Context,
            row: &mut PosterRow,
            cards: &[RowCard],
        ) -> String {
            let mut output = context.run_ui(
                egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(960.0, 600.0))),
                    ..Default::default()
                },
                |ui| {
                    row.show(ui, "Continue Watching", cards, &RowOptions::default());
                },
            );
            output.textures_delta.clear();
            let update = output
                .platform_output
                .accesskit_update
                .expect("row emits an AccessKit update");
            let item_count = format!("{} items", cards.len());
            let all = update
                .nodes
                .iter()
                .map(|(_, node)| {
                    (
                        node.role(),
                        node.label().map(str::to_owned),
                        node.value().map(str::to_owned),
                    )
                })
                .collect::<Vec<_>>();
            // egui exposes a labelled Role::Label widget's text as the node value, so accept
            // either field: a screen reader reads the value of a label node.
            let labels = all
                .iter()
                .filter_map(|(_, label, value)| value.clone().or_else(|| label.clone()))
                .collect::<Vec<_>>();
            labels
                .iter()
                .find(|label| label.contains(&item_count))
                .cloned()
                .unwrap_or_else(|| panic!("row summary accessible text missing; nodes={all:?}"))
        }

        let card = |id: &str, title: &str, accessible_name: Option<&str>, progress| RowCard {
            id: id.into(),
            title: title.into(),
            accessible_name: accessible_name.map(str::to_owned),
            subtitle: None,
            specs: None,
            progress,
            image: None,
        };
        let cards = [
            card(
                "movie-a",
                "Movie A",
                Some("Movie A, Movie, 42% watched"),
                Some(0.42),
            ),
            card("episode-b", "Episode B", Some("Episode B, Episode"), None),
        ];
        let context = egui::Context::default();
        context.enable_accesskit();
        let mut row = PosterRow::default();

        let first = accessible_label(&context, &mut row, &cards);
        assert!(first.contains("Movie A"));
        assert!(first.contains("Movie"));
        assert!(first.contains("42%"));

        row.queue_focus(1);
        let second = accessible_label(&context, &mut row, &cards);
        assert!(second.contains("Episode B"));
        assert!(second.contains("Episode"));
        assert!(!second.contains("42%"));

        let no_detail = [card("plain", "Plain item", None, None)];
        let fallback = accessible_label(&context, &mut row, &no_detail);
        assert!(fallback.contains("Plain item"));
    }

    fn text_shape<'a>(
        output: &'a egui::FullOutput,
        expected: &str,
    ) -> Option<&'a egui::epaint::TextShape> {
        fn find<'a>(shape: &'a Shape, expected: &str) -> Option<&'a egui::epaint::TextShape> {
            match shape {
                Shape::Text(text) if text.galley.job.text == expected => Some(text),
                Shape::Vec(shapes) => shapes.iter().find_map(|shape| find(shape, expected)),
                _ => None,
            }
        }
        output
            .shapes
            .iter()
            .find_map(|clipped| find(&clipped.shape, expected))
    }

    #[test]
    fn focused_card_shows_compact_specs_without_requiring_hover() {
        let ctx = egui::Context::default();
        let specs = "4K · HEVC · HDR10 · E-AC-3 5.1";
        let cards = [RowCard {
            id: "movie".to_owned(),
            title: "Movie".to_owned(),
            accessible_name: None,
            subtitle: None,
            specs: Some(specs.to_owned()),
            progress: None,
            image: None,
        }];
        let opts = RowOptions {
            direction: Direction::Ltr,
            ..RowOptions::default()
        };
        let screen = Rect::from_min_size(Pos2::ZERO, Vec2::new(900.0, 420.0));
        let mut row = PosterRow::default();
        let mut first = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(screen),
                ..Default::default()
            },
            |ui| {
                let response = row.show(ui, "Movies", &cards, &opts);
                response.focus_response.request_focus();
            },
        );
        first.textures_delta.clear();
        assert!(
            text_shape(&first, specs).is_none(),
            "an unfocused, unhovered card stays clean"
        );
        let mut focused = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(screen),
                ..Default::default()
            },
            |ui| {
                row.show(ui, "Movies", &cards, &opts);
            },
        );
        focused.textures_delta.clear();
        assert!(
            text_shape(&focused, specs).is_some(),
            "keyboard focus shows specs without pointer hover"
        );
    }

    #[test]
    fn hovered_card_shows_compact_specs_inside_the_poster() {
        let ctx = egui::Context::default();
        let specs = "1080p · H.264 · AAC Stereo";
        let cards = [RowCard {
            id: "movie".to_owned(),
            title: "Movie".to_owned(),
            accessible_name: None,
            subtitle: None,
            specs: Some(specs.to_owned()),
            progress: Some(0.5),
            image: None,
        }];
        let opts = RowOptions {
            direction: Direction::Ltr,
            ..RowOptions::default()
        };
        let screen = Rect::from_min_size(Pos2::ZERO, Vec2::new(900.0, 420.0));
        let mut row = PosterRow::default();
        let mut poster_center = Pos2::ZERO;
        let mut first = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(screen),
                ..Default::default()
            },
            |ui| {
                let response = row.show(ui, "Movies", &cards, &opts);
                poster_center = response.visible_posters[0].1.center();
            },
        );
        first.textures_delta.clear();
        assert!(text_shape(&first, specs).is_none());
        let mut hovered = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(screen),
                events: vec![egui::Event::PointerMoved(poster_center)],
                ..Default::default()
            },
            |ui| {
                row.show(ui, "Movies", &cards, &opts);
            },
        );
        hovered.textures_delta.clear();
        let badge = text_shape(&hovered, specs).expect("hovered card shows specs");
        assert!(
            badge.pos.x >= 0.0 && badge.pos.x + badge.galley.size().x <= screen.width(),
            "spec badge stays inside the narrow row"
        );
    }
}
