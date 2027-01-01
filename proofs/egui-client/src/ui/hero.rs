//! Full-width hero banner: backdrop (or gradient placeholder), a left-to-transparent scrim,
//! title, truncated overview, and Play / More Info buttons. Content fades in when the item
//! changes. Network-free: the caller supplies the decoded backdrop texture, if any.

use super::{direction, ui_text, ui_text_args};
use egui::{Align, Color32, FontId, Pos2, Rect, RichText, Sense, Stroke, Vec2, load::SizedTexture};
use kattri_i18n::ids;

use super::anim;
use super::row::{cover_uv, gradient_quad, layout_text_aligned, seed_colors};
use crate::theme::{self, Palette};

const SIDE_PAD: f32 = 40.0;
const BUTTON_H: f32 = 48.0;
const PLAY_W: f32 = 150.0;
const INFO_W: f32 = 150.0;
const BUTTON_GAP: f32 = 12.0;
const TEXT_MAX_W: f32 = 620.0;
/// Progress-bar redraw cadence while a hero rotation is in flight. Rotation itself is
/// scheduled separately by the caller at the exact deadline; this only advances the bar.
const ROTATION_PROGRESS_REDRAW: std::time::Duration = std::time::Duration::from_millis(1000);

#[derive(Clone, Copy)]
struct HeroLayout {
    /// Text anchor: the left edge in LTR, the right edge in RTL.
    anchor: f32,
    halign: Align,
    text_width: f32,
    title_size: f32,
    overview_size: f32,
    button_top: f32,
    play_rect: Rect,
    restart_rect: Option<Rect>,
    info_rect: Option<Rect>,
    rtl: bool,
}

impl HeroLayout {
    // Keep the display size for short names. Long titles can use a third line when
    // there's room above the metadata, then step down before falling back to ellipsis.
    fn title_galley(
        &self,
        painter: &egui::Painter,
        text: &str,
        color: Color32,
        height: f32,
    ) -> std::sync::Arc<egui::Galley> {
        let layout = |size, rows| {
            layout_text_aligned(
                painter,
                text,
                FontId::proportional(size),
                color,
                self.text_width,
                rows,
                self.halign,
            )
        };
        for scale in [1.0, 0.88, 0.76, 0.64] {
            let size = self.title_size * scale;
            let rows = (height / (size * 1.2)).clamp(1.0, 3.0) as usize;
            let galley = layout(size, rows);
            if !galley.elided && galley.size().y <= height {
                return galley;
            }
        }
        let rows = (height / 30.0).clamp(1.0, 3.0) as usize;
        layout(24.0, rows)
    }

    #[cfg(test)]
    fn new(rect: Rect, show_more_info: bool) -> Self {
        Self::with_direction(rect, show_more_info, false, direction::is_rtl())
    }

    fn with_direction(rect: Rect, show_more_info: bool, show_restart: bool, rtl: bool) -> Self {
        let side_pad = SIDE_PAD.min(rect.width().max(0.0) * 0.06);
        let content_width = (rect.width() - 2.0 * side_pad).max(0.0);
        let secondary_count = u8::from(show_more_info) + u8::from(show_restart);
        let desired_width = PLAY_W + f32::from(secondary_count) * (INFO_W + BUTTON_GAP);
        let button_scale = (content_width / desired_width).clamp(0.0, 1.0);
        let play_width = PLAY_W * button_scale;
        let button_gap = BUTTON_GAP * button_scale;
        let button_height = BUTTON_H.min(rect.height().max(0.0));
        let button_top = rect.bottom() - side_pad - button_height;
        let play_left = if rtl {
            rect.right() - side_pad - play_width
        } else {
            rect.left() + side_pad
        };
        let play_rect = Rect::from_min_size(
            Pos2::new(play_left, button_top),
            Vec2::new(play_width, button_height),
        );
        let after = |previous: Rect| {
            let info_width = INFO_W * button_scale;
            let info_left = if rtl {
                previous.left() - button_gap - info_width
            } else {
                previous.right() + button_gap
            };
            Rect::from_min_size(
                Pos2::new(info_left, button_top),
                Vec2::new(info_width, button_height),
            )
        };
        let restart_rect = show_restart.then(|| after(play_rect));
        let info_rect = show_more_info.then(|| after(restart_rect.unwrap_or(play_rect)));
        let text_width = content_width.min(TEXT_MAX_W);
        let text_scale = (text_width / TEXT_MAX_W).clamp(0.75, 1.0);

        Self {
            anchor: if rtl {
                rect.right() - side_pad
            } else {
                rect.left() + side_pad
            },
            halign: if rtl { Align::RIGHT } else { Align::LEFT },
            text_width,
            title_size: 54.0 * text_scale,
            overview_size: 18.0 * text_scale,
            button_top,
            play_rect,
            restart_rect,
            info_rect,
            rtl,
        }
    }
}

/// The item shown by the banner. `id` drives the change detection and placeholder colours.
pub struct HeroItem<'a> {
    pub playable: bool,
    pub resumable: bool,
    pub id: &'a str,
    pub title: &'a str,
    pub subtitle: Option<&'a str>,
    /// Compact video/audio specifications from an available media source.
    pub specs: Option<&'a str>,
    pub overview: Option<&'a str>,
    pub backdrop: Option<SizedTexture>,
    pub logo: Option<SizedTexture>,
}

#[derive(Clone, Copy)]
pub struct HeroOptions {
    pub height: f32,
    /// Maximum overview lines before the text is elided.
    pub overview_lines: usize,
    pub show_more_info: bool,
    /// Duration (seconds) of the fade-in after the item changes.
    pub fade_secs: f32,
    pub palette: Palette,
    pub slide_index: usize,
    pub slide_count: usize,
    pub rotation_progress: Option<f32>,
    pub bar_tint: Option<Color32>,
}

impl Default for HeroOptions {
    fn default() -> Self {
        Self {
            height: 360.0,
            overview_lines: 3,
            show_more_info: true,
            fade_secs: 0.4,
            palette: theme::palette(),
            slide_index: 0,
            slide_count: 1,
            rotation_progress: None,
            bar_tint: None,
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct HeroResponse {
    pub play: bool,
    pub start_over: bool,
    pub info: bool,
    pub jump_to: Option<usize>,
}

/// Persistent banner state: which item is showing and when it started showing.
#[derive(Default)]
pub struct HeroBanner {
    controls_focused: bool,
    shown_id: Option<String>,
    changed_at: f64,
    /// Index into the caller-supplied candidate list. `None` means "use the first
    /// candidate"; the banner never advances on its own.
    rotation_index: Option<usize>,
    /// Synthetic clock value (seconds) of the last rotation, used to test timing
    /// without reading egui's input clock.
    last_advanced_at: Option<f64>,
}

#[cfg(test)]
#[test]
fn hero_rotation_waits_wraps_and_respects_pause() {
    let mut hero = HeroBanner::default();
    assert!(!hero.advance_if_due(0.0, 2, 5.0, false, false));
    assert_eq!(hero.rotation_delay(1.0, 5.0), Some(4.0));
    assert!(!hero.advance_if_due(4.0, 2, 5.0, false, false));
    assert!(hero.advance_if_due(5.0, 2, 5.0, false, false));
    assert_eq!(hero.rotation_index(), Some(1));
    assert!(!hero.advance_if_due(10.0, 2, 5.0, false, true));
    assert_eq!(hero.rotation_delay(10.0, 5.0), None);
    assert!(!hero.advance_if_due(11.0, 2, 5.0, false, false));
    assert!(hero.advance_if_due(16.0, 2, 5.0, false, false));
    assert_eq!(hero.rotation_index(), Some(0));
    assert!(!hero.advance_if_due(21.0, 2, 5.0, true, false));
    assert_eq!(hero.rotation_delay(21.0, 5.0), None);
}

impl HeroBanner {
    /// Advance to the next candidate when the rotation interval has elapsed.
    ///
    /// Returns the new candidate index. The caller is responsible for supplying
    /// the matching `HeroItem` on the next frame; this only updates internal state.
    /// Reduced motion, zero candidates, or a paused clock never advance.
    pub fn advance_if_due(
        &mut self,
        now: f64,
        candidate_count: usize,
        interval_seconds: f64,
        reduce_motion: bool,
        paused: bool,
    ) -> bool {
        if paused || reduce_motion || candidate_count < 2 || !interval_seconds.is_finite() {
            self.last_advanced_at = None;
            if reduce_motion || candidate_count < 2 {
                self.rotation_index = None;
            }
            return false;
        }
        let Some(baseline) = self.last_advanced_at else {
            self.last_advanced_at = Some(now);
            return false;
        };
        if now - baseline < interval_seconds {
            return false;
        }
        let current = self.rotation_index.unwrap_or(0);
        let next = (current + 1) % candidate_count.max(1);
        self.rotation_index = Some(next);
        self.last_advanced_at = Some(now);
        true
    }

    /// Reset the rotation to the first candidate (used when the candidate list
    /// changes or the viewer interacts). Kept for tests and callers.
    #[allow(dead_code)]
    pub fn reset_rotation(&mut self) {
        self.rotation_index = None;
        self.last_advanced_at = None;
    }

    pub fn rotation_delay(&self, now: f64, interval: f64) -> Option<f64> {
        self.last_advanced_at
            .map(|start| (interval - (now - start)).max(0.001))
    }

    pub fn rotation_index(&self) -> Option<usize> {
        self.rotation_index
    }

    pub fn set_rotation_index(&mut self, index: usize, now: f64) {
        self.rotation_index = Some(index);
        self.last_advanced_at = Some(now);
    }

    pub fn rotation_progress(&self, now: f64, interval: f64) -> Option<f32> {
        if interval <= 0.0 || !interval.is_finite() {
            return None;
        }
        self.last_advanced_at
            .map(|start| ((now - start) / interval).clamp(0.0, 1.0) as f32)
    }

    pub fn show(
        &mut self,
        ui: &mut egui::Ui,
        item: &HeroItem<'_>,
        opts: &HeroOptions,
    ) -> HeroResponse {
        let ctx = ui.ctx().clone();
        let now = ctx.input(|i| i.time);
        if self.shown_id.as_deref() != Some(item.id) {
            self.shown_id = Some(item.id.to_owned());
            self.changed_at = now;
        }
        let reduce_motion = ui.style().animation_time <= 0.0;
        let alpha = hero_alpha(now, self.changed_at, opts.fade_secs, reduce_motion);
        if alpha < 1.0 {
            ctx.request_repaint();
        }

        let width = ui.available_width().max(0.0);
        let (rect, _) = ui.allocate_exact_size(Vec2::new(width, opts.height), Sense::hover());
        let painter = ui.painter_at(rect);
        let palette = opts.palette;
        let rtl = direction::is_rtl();

        // Backdrop: the image when present, otherwise a deterministic gradient.
        match item.backdrop {
            Some(backdrop) => {
                let uv = cover_uv(backdrop.size, rect.size());
                painter.image(backdrop.id, rect, uv, Color32::WHITE.gamma_multiply(alpha));
            }
            None => {
                let (top, bottom) = seed_colors(item.id);
                let (top, bottom) = (top.gamma_multiply(alpha), bottom.gamma_multiply(alpha));
                gradient_quad(&painter, rect, [top, top, bottom, bottom]);
            }
        }
        paint_scrim(&painter, rect, alpha, palette.background, rtl);

        // Text block, laid out upward from the buttons.
        let layout = HeroLayout::with_direction(
            rect,
            item.playable && opts.show_more_info,
            item.playable && item.resumable,
            rtl,
        );
        let block_bottom = layout.button_top - 18.0;
        let overview = item.overview.map(str::trim).filter(|text| !text.is_empty());

        let hero_text = if palette.background.r() > 128 {
            Color32::from_rgb(0xF8, 0xFA, 0xFC)
        } else {
            palette.text
        };
        let hero_muted = if palette.background.r() > 128 {
            Color32::from_rgb(0xDC, 0xE2, 0xEE)
        } else {
            palette.muted
        };

        let mut overview_top = block_bottom;
        if let Some(text) = overview {
            let galley = layout_text_aligned(
                &painter,
                text,
                FontId::proportional(layout.overview_size),
                hero_muted.gamma_multiply(alpha),
                layout.text_width,
                opts.overview_lines.max(1),
                layout.halign,
            );
            overview_top = block_bottom - galley.size().y;
            painter.galley(
                Pos2::new(layout.anchor, overview_top),
                galley,
                hero_muted.gamma_multiply(alpha),
            );
        }
        let subtitle = item.subtitle.map(str::trim).filter(|text| !text.is_empty());
        let specs = item.specs.map(str::trim).filter(|text| !text.is_empty());
        let subtitle_color = hero_text.gamma_multiply(alpha * 0.88);
        let subtitle_galley = subtitle.map(|sub| {
            layout_text_aligned(
                &painter,
                sub,
                FontId::proportional((layout.overview_size + 1.0).max(15.0)),
                subtitle_color,
                layout.text_width,
                1,
                layout.halign,
            )
        });
        let specs_color = hero_muted.gamma_multiply(alpha * 0.95);
        let specs_galley = specs.map(|text| {
            let size = (layout.overview_size - 2.0).max(12.0);
            layout_text_aligned(
                &painter,
                text,
                FontId::proportional(size),
                specs_color,
                layout.text_width,
                1,
                layout.halign,
            )
        });
        let mut cursor_top = if overview.is_some() {
            overview_top
        } else {
            block_bottom
        };
        let mut subtitle_top = cursor_top;
        if let Some(galley) = subtitle_galley {
            if overview.is_some() {
                subtitle_top -= 10.0;
            }
            subtitle_top -= galley.size().y;
            painter.galley(
                Pos2::new(layout.anchor, subtitle_top),
                galley,
                subtitle_color,
            );
            cursor_top = subtitle_top;
        }
        if let Some(galley) = specs_galley {
            let mut specs_top = cursor_top - galley.size().y;
            if subtitle.is_some() || overview.is_some() {
                specs_top -= 6.0;
            }
            painter.galley(Pos2::new(layout.anchor, specs_top), galley, specs_color);
            cursor_top = specs_top;
        }
        let title_bottom = if subtitle.is_some() || specs.is_some() {
            cursor_top - 6.0
        } else if overview.is_some() {
            cursor_top - 12.0
        } else {
            block_bottom
        };
        if let Some(logo) = item.logo {
            let max_w = layout.text_width.min(320.0);
            let max_h = 92.0;
            let raw = logo.size;
            let scale = (max_w / raw.x.max(1.0))
                .min(max_h / raw.y.max(1.0))
                .min(1.0);
            let draw_size = egui::vec2((raw.x * scale).max(1.0), (raw.y * scale).max(1.0));
            let logo_rect = egui::Rect::from_min_size(
                Pos2::new(
                    if layout.rtl {
                        layout.anchor - draw_size.x
                    } else {
                        layout.anchor
                    },
                    title_bottom - draw_size.y,
                ),
                draw_size,
            );
            painter.image(
                logo.id,
                logo_rect,
                egui::Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)),
                Color32::WHITE.gamma_multiply(alpha),
            );
        } else {
            let title_galley = layout.title_galley(
                &painter,
                item.title,
                hero_text.gamma_multiply(alpha),
                title_bottom - rect.top() - 12.0,
            );
            let title_top = title_bottom - title_galley.size().y;
            painter.galley(
                Pos2::new(layout.anchor, title_top),
                title_galley,
                hero_text.gamma_multiply(alpha),
            );
        }

        let play_fg = theme::readable_on(palette.accent);
        let primary_label = if layout.restart_rect.is_some() {
            ids::PLAYBACK_BUTTON_RESUME
        } else if item.playable {
            ids::PLAYBACK_BUTTON_PLAY
        } else {
            ids::HERO_BUTTON_MORE_INFO
        };
        let label_size = (layout.play_rect.width() * 0.15).clamp(13.0, 18.0);
        let primary = ui.put(
            layout.play_rect,
            egui::Button::new(
                RichText::new(ui_text(primary_label))
                    .size(label_size)
                    .strong()
                    .color(play_fg),
            )
            .fill(palette.accent)
            .stroke(Stroke::NONE)
            .corner_radius(egui::CornerRadius::same((BUTTON_H / 2.0) as u8))
            .min_size(layout.play_rect.size()),
        );
        self.controls_focused = primary.has_focus();
        super::tv_focus_outline(ui, &primary, 26);
        let mut secondary = |info_rect: Rect, label| {
            let (info_fill, info_stroke) = if palette.background.r() > 128 {
                (
                    Color32::from_black_alpha(128),
                    Stroke::new(1.0, Color32::WHITE.gamma_multiply(64.0 / 255.0)),
                )
            } else {
                (Color32::WHITE.gamma_multiply(46.0 / 255.0), Stroke::NONE)
            };
            let button = ui.put(
                info_rect,
                egui::Button::new(
                    RichText::new(ui_text(label))
                        .size(label_size)
                        .color(hero_text),
                )
                .fill(info_fill)
                .stroke(info_stroke)
                .corner_radius(egui::CornerRadius::same((BUTTON_H / 2.0) as u8))
                .min_size(info_rect.size()),
            );
            self.controls_focused |= button.has_focus();
            super::tv_focus_outline(ui, &button, 26);
            button.clicked()
        };
        let start_over = layout
            .restart_rect
            .is_some_and(|rect| secondary(rect, ids::PLAYBACK_BUTTON_START_OVER));
        let info = layout
            .info_rect
            .is_some_and(|rect| secondary(rect, ids::HERO_BUTTON_MORE_INFO));

        let mut jump_to = None;
        if opts.slide_count > 1 {
            let dot_count = opts.slide_count.min(12);
            let active_dot = opts.slide_index % opts.slide_count;
            let dot_gap = 7.0;
            let active_w = 18.0;
            let dot_size = 6.0;
            let total_w = active_w
                + (dot_count.saturating_sub(1) as f32) * dot_size
                + (dot_count.saturating_sub(1) as f32) * dot_gap;
            let mut x = rect.center().x - total_w * 0.5;
            let y = rect.bottom() - 18.0;
            let light_page = palette.background.r() > 128;
            if light_page {
                // The dots sit in the fade into the light page, where white indicators would
                // wash out. A small dark backing pill behind just the dot row keeps them
                // readable without a band across the whole artwork.
                let pill = Rect::from_center_size(
                    Pos2::new(rect.center().x, y),
                    Vec2::new(total_w + 28.0, 22.0),
                );
                painter.rect_filled(
                    pill,
                    egui::CornerRadius::same(11),
                    Color32::from_black_alpha(150).gamma_multiply(alpha),
                );
            }
            for i in 0..dot_count {
                let is_active = i == active_dot;
                let w = if is_active { active_w } else { dot_size };
                let dot_rect =
                    Rect::from_min_size(Pos2::new(x, y - dot_size * 0.5), Vec2::new(w, dot_size));
                let hit = ui.interact(
                    dot_rect.expand(4.0),
                    ui.scope_id().with(("hero_dot", i)),
                    Sense::click(),
                );
                let slide_label =
                    ui_text_args(ids::HERO_A11Y_SLIDE, &[("number", &(i + 1).to_string())]);
                hit.widget_info(|| {
                    egui::WidgetInfo::labeled(egui::Role::Button, true, slide_label.clone())
                });
                if hit.clicked() {
                    jump_to = Some(i);
                }
                let color = if is_active {
                    Color32::WHITE.gamma_multiply(0.95)
                } else if hit.hovered() {
                    Color32::WHITE.gamma_multiply(if light_page { 0.85 } else { 0.75 })
                } else {
                    Color32::WHITE.gamma_multiply(if light_page { 0.60 } else { 0.36 })
                };
                painter.rect_filled(dot_rect, egui::CornerRadius::same(3), color);
                self.controls_focused |= hit.has_focus();
                super::tv_focus_outline(ui, &hit, 8);
                x += w + dot_gap;
            }
            if let Some(progress) = opts.rotation_progress {
                let bar_h = 2.5;
                let track = Rect::from_min_max(
                    rect.left_top(),
                    Pos2::new(rect.right(), rect.top() + bar_h),
                );
                painter.rect_filled(track, 0.0, Color32::WHITE.gamma_multiply(20.0 / 255.0));
                let fill = Rect::from_min_max(
                    track.left_top(),
                    Pos2::new(
                        track.left() + track.width() * progress.clamp(0.0, 1.0),
                        track.bottom(),
                    ),
                );
                let tint = opts.bar_tint.unwrap_or(palette.accent);
                let translucent_tint =
                    Color32::from_rgba_unmultiplied(tint.r(), tint.g(), tint.b(), 155);
                painter.rect_filled(fill, 0.0, translucent_tint);
                if ctx.input(|i| i.focused) && ui.is_rect_visible(rect) {
                    ctx.request_repaint_after(ROTATION_PROGRESS_REDRAW);
                }
            }
        }

        HeroResponse {
            play: item.playable && primary.clicked(),
            start_over,
            info: info || (!item.playable && primary.clicked()),
            jump_to,
        }
    }

    pub(super) fn controls_focused(&self) -> bool {
        self.controls_focused
    }
}

fn hero_alpha(now: f64, changed_at: f64, duration: f32, reduce_motion: bool) -> f32 {
    if reduce_motion {
        1.0
    } else {
        anim::fade_alpha((now - changed_at).max(0.0), duration)
    }
}

/// Fraction of the hero height where the bottom fade into the page begins. Both modes use one
/// long gradient rather than a short band at the edge, so there is no visible seam line.
fn bottom_fade_start(light_page: bool) -> f32 {
    if light_page { 0.52 } else { 0.45 }
}

/// Darkens the text side and the bottom edge, fading to transparent.
fn paint_scrim(painter: &egui::Painter, rect: Rect, alpha: f32, page: Color32, rtl: bool) {
    // Keep a dark cinematic scrim behind hero artwork and ClearLogos even in light mode,
    // avoiding a milky white vignette while gently blending the bottom into the page.
    let dark = Color32::from_black_alpha(215).gamma_multiply(alpha);
    let clear = Color32::TRANSPARENT;
    let page_solid = page.gamma_multiply(alpha);

    let text_side_band = Rect::from_min_max(
        rect.left_top(),
        Pos2::new(rect.left() + rect.width() * 0.62, rect.bottom()),
    );

    if page.r() > 128 {
        // One long fade into the light page first, then the text scrim over it. Painting the
        // dark bands last keeps the title and buttons readable where the artwork has already
        // dissolved toward the page, and removes the short pale edge band (and its seam)
        // that used to wash out the carousel dots at the bottom.
        let bottom_band = Rect::from_min_max(
            Pos2::new(
                rect.left(),
                rect.top() + rect.height() * bottom_fade_start(true),
            ),
            rect.right_bottom(),
        );
        scrim_quad(
            painter,
            bottom_band,
            [clear, clear, page_solid, page_solid],
            rect,
            rtl,
        );
        scrim_quad(
            painter,
            text_side_band,
            [dark, clear, clear, dark],
            rect,
            rtl,
        );

        let lower_dark = Color32::from_black_alpha(165).gamma_multiply(alpha);
        let text_band = Rect::from_min_max(
            Pos2::new(rect.left(), rect.top() + rect.height() * 0.40),
            Pos2::new(rect.left() + rect.width() * 0.64, rect.bottom()),
        );
        let fade_start = Pos2::new(rect.left() + rect.width() * 0.22, text_band.top());
        let solid_text_band = Rect::from_min_max(
            text_band.left_top(),
            Pos2::new(fade_start.x, text_band.bottom()),
        );
        let text_fade_band = Rect::from_min_max(fade_start, text_band.right_bottom());
        scrim_quad(
            painter,
            solid_text_band,
            [clear, clear, lower_dark, lower_dark],
            rect,
            rtl,
        );
        scrim_quad(
            painter,
            text_fade_band,
            [clear, clear, clear, lower_dark],
            rect,
            rtl,
        );
    } else {
        scrim_quad(
            painter,
            text_side_band,
            [dark, clear, clear, dark],
            rect,
            rtl,
        );
        let bottom_band = Rect::from_min_max(
            Pos2::new(
                rect.left(),
                rect.top() + rect.height() * bottom_fade_start(false),
            ),
            rect.right_bottom(),
        );
        scrim_quad(
            painter,
            bottom_band,
            [clear, clear, page_solid, page_solid],
            rect,
            rtl,
        );
        // Subtle lower-left cushion ensures overview text stays crisp over bright artwork.
        let lower_dark = Color32::from_black_alpha(150).gamma_multiply(alpha);
        let text_band = Rect::from_min_max(
            Pos2::new(rect.left(), rect.top() + rect.height() * 0.36),
            Pos2::new(rect.left() + rect.width() * 0.60, rect.bottom()),
        );
        scrim_quad(
            painter,
            text_band,
            [clear, clear, clear, lower_dark],
            rect,
            rtl,
        );
    }
}

/// Draws one scrim band, mirrored horizontally inside `outer` in RTL. Mirroring the rect and
/// swapping the gradient's left and right corners is the exact horizontal reflection.
fn scrim_quad(painter: &egui::Painter, band: Rect, corners: [Color32; 4], outer: Rect, rtl: bool) {
    if rtl {
        let left = outer.right() - (band.right() - outer.left());
        let right = outer.right() - (band.left() - outer.left());
        gradient_quad(
            painter,
            Rect::from_min_max(Pos2::new(left, band.top()), Pos2::new(right, band.bottom())),
            [corners[1], corners[0], corners[3], corners[2]],
        );
    } else {
        gradient_quad(painter, band, corners);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn long_hero_title_fits_above_metadata_in_both_directions() {
        let ctx = egui::Context::default();
        let mut output = ctx.run_ui(Default::default(), |ui| {
            for rtl in [true, false] {
                for (width, height) in [(1100.0, 290.0), (740.0, 118.0), (480.0, 110.0)] {
                    let rect = Rect::from_min_size(Pos2::ZERO, Vec2::new(width, 340.0));
                    let layout = HeroLayout::with_direction(rect, true, false, rtl);
                    let galley = layout.title_galley(
                        ui.painter(),
                        "KONOSUBA \u{2013} An Explosion on This Wonderful World!",
                        Color32::WHITE,
                        height,
                    );
                    assert!(!galley.elided, "width={width}");
                    assert!(galley.size().y <= height);
                    assert!(galley.size().x <= layout.text_width + 1.0);
                }
            }
        });
        output.textures_delta.clear();
    }

    #[test]
    fn default_options_are_sane() {
        let opts = HeroOptions::default();
        assert!(opts.height > 0.0);
        assert!(opts.overview_lines >= 1);
        assert!(opts.fade_secs > 0.0);
    }

    #[test]
    fn hero_response_defaults_to_no_action() {
        assert_eq!(
            HeroResponse::default(),
            HeroResponse {
                play: false,
                start_over: false,
                info: false,
                jump_to: None,
            }
        );
    }

    #[test]
    fn responsive_layout_keeps_text_and_actions_inside_narrow_and_wide_heroes() {
        for width in [320.0, 960.0] {
            let rect = Rect::from_min_size(Pos2::ZERO, Vec2::new(width, 360.0));
            let layout = HeroLayout::new(rect, true);
            let info_rect = layout.info_rect.expect("More Info is enabled");

            assert!(layout.text_width > 0.0 && layout.text_width <= rect.width());
            match layout.halign {
                Align::LEFT => {
                    assert!(layout.anchor >= rect.left());
                    assert!(layout.anchor + layout.text_width <= rect.right());
                }
                Align::RIGHT => {
                    assert!(layout.anchor <= rect.right());
                    assert!(layout.anchor - layout.text_width >= rect.left());
                }
                _ => panic!("unexpected text alignment {:?}", layout.halign),
            }
            assert!(layout.play_rect.width() > 0.0);
            assert!(info_rect.width() > 0.0);
            assert!(rect.contains_rect(layout.play_rect));
            assert!(rect.contains_rect(info_rect));
            assert!(layout.play_rect.right() <= info_rect.left());
        }
    }

    #[test]
    fn restart_sits_between_resume_and_details_in_both_directions() {
        for width in [320.0, 960.0] {
            for rtl in [false, true] {
                let rect = Rect::from_min_size(Pos2::ZERO, Vec2::new(width, 360.0));
                let layout = HeroLayout::with_direction(rect, true, true, rtl);
                let mut buttons = [
                    layout.play_rect,
                    layout.restart_rect.unwrap(),
                    layout.info_rect.unwrap(),
                ];
                if rtl {
                    buttons.reverse();
                }
                assert!(buttons.iter().all(|button| rect.contains_rect(*button)));
                assert!(
                    buttons
                        .windows(2)
                        .all(|pair| pair[0].right() < pair[1].left())
                );
            }
        }
    }

    #[test]
    fn rtl_layout_mirrors_text_and_buttons() {
        let rect = Rect::from_min_size(Pos2::ZERO, Vec2::new(960.0, 360.0));
        let ltr = HeroLayout::with_direction(rect, true, false, false);
        let rtl = HeroLayout::with_direction(rect, true, false, true);
        assert_eq!(ltr.halign, Align::LEFT);
        assert_eq!(rtl.halign, Align::RIGHT);
        assert!((ltr.anchor - (rect.left() + 40.0)).abs() < 1e-3);
        assert!((rtl.anchor - (rect.right() - 40.0)).abs() < 1e-3);
        assert!((rtl.play_rect.right() - (rect.right() - 40.0)).abs() < 1e-3);
        let info = rtl.info_rect.expect("More Info is enabled");
        assert!(info.right() <= rtl.play_rect.left() + 1e-3);
        // Same sizes, other side.
        assert!((ltr.play_rect.width() - rtl.play_rect.width()).abs() < 1e-6);
        assert!((ltr.play_rect.height() - rtl.play_rect.height()).abs() < 1e-6);
    }

    #[test]
    fn responsive_layout_keeps_play_reachable_without_more_info() {
        let rect = Rect::from_min_size(Pos2::ZERO, Vec2::new(320.0, 360.0));
        let layout = HeroLayout::new(rect, false);

        assert!(layout.info_rect.is_none());
        assert!(layout.play_rect.width() > 0.0);
        assert!(rect.contains_rect(layout.play_rect));
    }

    #[test]
    fn hero_fade_respects_normal_and_reduced_motion() {
        assert_eq!(hero_alpha(10.0, 10.0, 0.4, false), 0.0);
        assert!(hero_alpha(10.2, 10.0, 0.4, false) > 0.0);
        assert_eq!(hero_alpha(10.0, 10.0, 0.4, true), 1.0);
    }

    #[test]
    fn bottom_fade_is_one_long_gradient_in_both_modes() {
        // The light fade must not regress to a short edge band near the bottom.
        assert!(bottom_fade_start(true) < 0.70);
        assert!(bottom_fade_start(true) > 0.40);
        assert_eq!(bottom_fade_start(false), 0.45);
    }

    #[test]
    fn primary_button_opens_details_for_non_playable_items() {
        for playable in [false, true] {
            let ctx = egui::Context::default();
            let mut hero = HeroBanner::default();
            let item = HeroItem {
                id: "item",
                playable,
                resumable: false,
                title: "Fixture",
                subtitle: None,
                specs: None,
                overview: None,
                backdrop: None,
                logo: None,
            };
            let opts = HeroOptions::default();
            let screen = Rect::from_min_size(Pos2::ZERO, Vec2::new(1280.0, 720.0));
            let mut response = HeroResponse::default();
            let mut pos = Pos2::ZERO;
            for pressed in [None, Some(true), Some(false)] {
                let mut input = egui::RawInput {
                    screen_rect: Some(screen),
                    ..Default::default()
                };
                if let Some(pressed) = pressed {
                    input.events.push(egui::Event::PointerMoved(pos));
                    input.events.push(egui::Event::PointerButton {
                        pos,
                        button: egui::PointerButton::Primary,
                        pressed,
                        modifiers: egui::Modifiers::NONE,
                    });
                }
                let mut output = ctx.run_ui(input, |ui| {
                    let rect = Rect::from_min_size(
                        ui.cursor().min,
                        Vec2::new(ui.available_width(), opts.height),
                    );
                    pos = HeroLayout::new(rect, playable).play_rect.center();
                    response = hero.show(ui, &item, &opts);
                });
                output.textures_delta.clear();
            }
            assert_eq!(response.play, playable);
            assert_eq!(response.info, !playable);
        }
    }

    #[test]
    fn light_hero_with_carousel_dots_paints_without_panic() {
        let ctx = egui::Context::default();
        let mut hero = HeroBanner::default();
        let item = HeroItem {
            id: "hero-item",
            playable: true,
            resumable: false,
            title: "Hero Title",
            subtitle: Some("A subtitle"),
            specs: None,
            overview: Some("An overview that sits over the dark text scrim."),
            backdrop: None,
            logo: None,
        };
        let opts = HeroOptions {
            palette: crate::theme::palette_for(kattri_settings::ThemePreset::Light),
            slide_count: 3,
            slide_index: 1,
            ..HeroOptions::default()
        };
        for time in [1.0, 2.0] {
            let mut output = ctx.run_ui(
                egui::RawInput {
                    time: Some(time),
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1280.0, 720.0))),
                    ..egui::RawInput::default()
                },
                |ui| {
                    hero.show(ui, &item, &opts);
                },
            );
            output.textures_delta.clear();
        }
    }

    #[test]
    fn rotation_progress_redraw_is_throttled() {
        let ctx = egui::Context::default();
        let delays = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let observed = std::sync::Arc::clone(&delays);
        ctx.set_repaint_observer(move |info| {
            if info.delay > std::time::Duration::ZERO {
                observed.lock().expect("observer lock").push(info.delay);
            }
        });
        let mut hero = HeroBanner::default();
        let item = HeroItem {
            id: "hero-item",
            playable: true,
            resumable: false,
            title: "Hero",
            subtitle: None,
            specs: None,
            overview: None,
            backdrop: None,
            logo: None,
        };
        let opts = HeroOptions {
            slide_count: 3,
            rotation_progress: Some(0.5),
            ..HeroOptions::default()
        };
        let run = |time: f64, hero: &mut HeroBanner| {
            let mut output = ctx.run_ui(
                egui::RawInput {
                    time: Some(time),
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1280.0, 720.0))),
                    ..egui::RawInput::default()
                },
                |ui| {
                    hero.show(ui, &item, &opts);
                },
            );
            output.textures_delta.clear();
        };
        run(1.0, &mut hero);
        delays.lock().expect("observer lock").clear();
        run(2.0, &mut hero);
        let delays = delays.lock().expect("observer lock");
        assert!(
            !delays.is_empty(),
            "hero progress schedules a delayed redraw"
        );
        assert!(
            delays
                .iter()
                .all(|delay| *delay >= std::time::Duration::from_millis(200)),
            "progress redraws must not wake at frame rate: {delays:?}"
        );
    }

    fn text_shape<'a>(
        output: &'a egui::FullOutput,
        expected: &str,
    ) -> Option<&'a egui::epaint::TextShape> {
        fn find<'a>(shape: &'a egui::Shape, expected: &str) -> Option<&'a egui::epaint::TextShape> {
            match shape {
                egui::Shape::Text(text) if text.galley.job.text == expected => Some(text),
                egui::Shape::Vec(shapes) => shapes.iter().find_map(|shape| find(shape, expected)),
                _ => None,
            }
        }
        output
            .shapes
            .iter()
            .find_map(|clipped| find(&clipped.shape, expected))
    }

    #[test]
    fn hero_specs_stay_inside_narrow_and_wide_layouts() {
        let specs = "4K · HEVC · HDR10 · E-AC-3 5.1";
        for width in [320.0_f32, 960.0] {
            let ctx = egui::Context::default();
            let mut hero = HeroBanner::default();
            let item = HeroItem {
                id: "hero-specs",
                playable: true,
                resumable: false,
                title: "Hero Title",
                subtitle: Some("A subtitle"),
                specs: Some(specs),
                overview: Some("An overview that sits over the dark text scrim."),
                backdrop: None,
                logo: None,
            };
            let opts = HeroOptions {
                height: 360.0,
                show_more_info: false,
                ..HeroOptions::default()
            };
            let mut output = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(width, 500.0))),
                    ..Default::default()
                },
                |ui| {
                    hero.show(ui, &item, &opts);
                },
            );
            output.textures_delta.clear();
            let specs_shape = text_shape(&output, specs).expect("hero specs are rendered");
            assert!(specs_shape.pos.x >= 0.0, "width={width} specs escaped left");
            assert!(
                specs_shape.pos.x + specs_shape.galley.size().x <= width + 1.0,
                "width={width} specs escaped right"
            );
            let title = text_shape(&output, item.title).expect("title rendered");
            assert!(
                specs_shape.pos.y > title.pos.y,
                "width={width} specs sit below the title"
            );
        }
    }
}
