use egui::{Color32, Rect, load::SizedTexture};

use super::row::{cover_uv, gradient_quad};
use crate::theme::Palette;

/// Which view state determines the ambient backdrop rule.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AmbientPageKind {
    Disconnected,
    Home,
    Details,
    Browse,
    Utility,
}

/// Inputs used to choose which item drives the ambient backdrop this frame.
#[derive(Debug, Clone, Copy)]
pub struct AmbientInput<'a> {
    pub page: AmbientPageKind,
    pub selected_item_id: Option<&'a str>,
    pub hovered_backdrop_id: Option<&'a str>,
    pub hero_item_id: Option<&'a str>,
    pub hero_visible: bool,
    pub page_fallback_id: Option<&'a str>,
}

/// Chosen ambient target for the current frame.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AmbientTarget<'a> {
    pub item_id: Option<&'a str>,
    /// When true, callers must only display artwork belonging to `item_id` (no stale previous slide).
    pub strict: bool,
}

/// Pure per-page ambient backdrop selection rules:
/// - Disconnected: use the theme glow until the account is known.
/// - Details: locked to the open item.
/// - Home with hovered/TV-focused card: follows that card immediately.
/// - Home with hero visible and no hover: strictly locked to the active hero slide.
/// - Home scrolled past hero: unlimited (hovered card, otherwise hero/last ambient).
/// - Browse / Search: hovered/TV-focused card, otherwise first page item or last ambient.
/// - Utility / Settings: calm theme fallback glow (`item_id = None`).
pub fn resolve_ambient_target(input: AmbientInput<'_>) -> AmbientTarget<'_> {
    match input.page {
        AmbientPageKind::Disconnected | AmbientPageKind::Utility => AmbientTarget {
            item_id: None,
            strict: false,
        },
        AmbientPageKind::Details => AmbientTarget {
            item_id: input.selected_item_id,
            strict: input.selected_item_id.is_some(),
        },
        AmbientPageKind::Home => {
            if let Some(hovered) = input.hovered_backdrop_id {
                AmbientTarget {
                    item_id: Some(hovered),
                    strict: false,
                }
            } else if input.hero_visible {
                AmbientTarget {
                    item_id: input.hero_item_id,
                    strict: input.hero_item_id.is_some(),
                }
            } else {
                AmbientTarget {
                    item_id: input.hero_item_id.or(input.page_fallback_id),
                    strict: false,
                }
            }
        }
        AmbientPageKind::Browse => AmbientTarget {
            item_id: input.hovered_backdrop_id.or(input.page_fallback_id),
            strict: false,
        },
    }
}

#[derive(Default)]
pub struct AmbientBackdrop {
    current: Option<SizedTexture>,
    previous: Option<SizedTexture>,
    changed_at: f64,
}

impl AmbientBackdrop {
    pub fn paint(
        &mut self,
        ui: &egui::Ui,
        rect: Rect,
        next: Option<SizedTexture>,
        palette: Palette,
    ) {
        if rect.width() <= 0.0 || rect.height() <= 0.0 {
            return;
        }
        if next.is_none() {
            self.current = None;
            self.previous = None;
            return;
        }
        let now = ui.input(|input| input.time);
        let reduced_motion = ui.style().animation_time <= 0.0;
        let next_id = next.map(|texture| texture.id);
        if self.current.map(|texture| texture.id) != next_id {
            self.previous = self.current.take();
            self.current = next;
            self.changed_at = now;
        }
        let alpha = transition_alpha(now, self.changed_at, reduced_motion);
        if alpha < 1.0 {
            ui.ctx().request_repaint();
        }
        let painter = ui.painter_at(rect);
        if let Some(previous) = self.previous.filter(|_| alpha < 1.0) {
            painter.image(
                previous.id,
                rect,
                cover_uv(previous.size, rect.size()),
                Color32::WHITE,
            );
        }
        if let Some(current) = self.current {
            painter.image(
                current.id,
                rect,
                cover_uv(current.size, rect.size()),
                Color32::WHITE.gamma_multiply(alpha),
            );
        }
        paint_scrim(&painter, rect, palette);
    }

    /// Subtle cinematic ambient glow when no server backdrop image is cached yet.
    pub fn paint_fallback_glow(ui: &egui::Ui, rect: Rect, palette: Palette) {
        if rect.width() <= 0.0 || rect.height() <= 0.0 {
            return;
        }
        // A single low-resolution mesh keeps the light pools soft at any viewport size.
        // Interpolate vertex colors on the GPU instead of uploading a screen-sized image.
        let mut mesh = egui::Mesh::default();
        let light = palette.background.r() > 128;
        const COLS: u32 = 28;
        const ROWS: u32 = 18;
        for row in 0..=ROWS {
            let y = row as f32 / ROWS as f32;
            for col in 0..=COLS {
                let x = col as f32 / COLS as f32;
                let falloff = |dx: f32, dy: f32| (1.0 - dx * dx - dy * dy).max(0.0).powi(3);
                let warm = falloff((x - 0.115) / 0.46, (y - 0.26) / 0.69);
                let cool = falloff((x - 0.815) / 0.46, (y - 0.79) / 0.65);
                let color = if warm >= cool {
                    Color32::from_rgba_unmultiplied(
                        190,
                        39,
                        70,
                        (warm * if light { 23.0 } else { 63.0 }) as u8,
                    )
                } else {
                    Color32::from_rgba_unmultiplied(
                        105,
                        83,
                        162,
                        (cool * if light { 30.0 } else { 56.0 }) as u8,
                    )
                };
                mesh.colored_vertex(
                    rect.min + egui::vec2(x * rect.width(), y * rect.height()),
                    color,
                );
                if row > 0 && col > 0 {
                    let i = row * (COLS + 1) + col;
                    mesh.add_triangle(i - COLS - 2, i - COLS - 1, i);
                    mesh.add_triangle(i - COLS - 2, i, i - 1);
                }
            }
        }
        ui.painter_at(rect).add(egui::Shape::mesh(mesh));
    }
}

fn transition_alpha(now: f64, changed_at: f64, reduced_motion: bool) -> f32 {
    if reduced_motion {
        1.0
    } else {
        ((now - changed_at).max(0.0) as f32 / 0.3).clamp(0.0, 1.0)
    }
}

fn paint_scrim(painter: &egui::Painter, rect: Rect, palette: Palette) {
    let is_light = palette.background.r() > 128;
    let dark = if is_light {
        Color32::from_rgba_unmultiplied(
            palette.background.r(),
            palette.background.g(),
            palette.background.b(),
            175,
        )
    } else {
        Color32::from_black_alpha(205)
    };
    let clear = Color32::TRANSPARENT;
    let left_ratio = if is_light { 0.52 } else { 0.72 };
    let bottom_start = if is_light { 0.58 } else { 0.28 };
    gradient_quad(
        painter,
        Rect::from_min_max(
            rect.left_top(),
            egui::pos2(rect.left() + rect.width() * left_ratio, rect.bottom()),
        ),
        [dark, clear, clear, dark],
    );
    gradient_quad(
        painter,
        Rect::from_min_max(
            egui::pos2(rect.left(), rect.top() + rect.height() * bottom_start),
            rect.right_bottom(),
        ),
        [clear, clear, palette.background, palette.background],
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn crossfade_finishes_in_300_ms_and_reduced_motion_is_instant() {
        assert_eq!(transition_alpha(10.0, 10.0, false), 0.0);
        assert_eq!(transition_alpha(10.15, 10.0, false), 0.5);
        assert_eq!(transition_alpha(10.3, 10.0, false), 1.0);
        assert_eq!(transition_alpha(10.0, 10.0, true), 1.0);
    }

    #[test]
    fn cover_crop_handles_narrow_and_wide_targets() {
        for size in [egui::vec2(1.0, 900.0), egui::vec2(1600.0, 1.0)] {
            let uv = cover_uv(egui::vec2(1920.0, 1080.0), size);
            assert!(uv.min.is_finite() && uv.max.is_finite());
            assert!(uv.min.x >= 0.0 && uv.min.y >= 0.0 && uv.max.x <= 1.0 && uv.max.y <= 1.0);
        }
    }

    #[test]
    fn home_hero_visible_is_strictly_locked_to_hero_slide() {
        let target = resolve_ambient_target(AmbientInput {
            page: AmbientPageKind::Home,
            selected_item_id: None,
            hovered_backdrop_id: None,
            hero_item_id: Some("hero-2"),
            hero_visible: true,
            page_fallback_id: Some("fallback"),
        });
        assert_eq!(
            target,
            AmbientTarget {
                item_id: Some("hero-2"),
                strict: true,
            }
        );
    }

    #[test]
    fn home_hover_overrides_hero_and_scrolled_is_unlimited() {
        let hovered = resolve_ambient_target(AmbientInput {
            page: AmbientPageKind::Home,
            selected_item_id: None,
            hovered_backdrop_id: Some("card-9"),
            hero_item_id: Some("hero-2"),
            hero_visible: true,
            page_fallback_id: None,
        });
        assert_eq!(
            hovered,
            AmbientTarget {
                item_id: Some("card-9"),
                strict: false,
            }
        );

        let scrolled = resolve_ambient_target(AmbientInput {
            page: AmbientPageKind::Home,
            selected_item_id: None,
            hovered_backdrop_id: None,
            hero_item_id: None,
            hero_visible: false,
            page_fallback_id: Some("row-item-1"),
        });
        assert_eq!(
            scrolled,
            AmbientTarget {
                item_id: Some("row-item-1"),
                strict: false,
            }
        );
    }

    #[test]
    fn details_browse_and_utility_pages_follow_distinct_rules() {
        assert_eq!(
            resolve_ambient_target(AmbientInput {
                page: AmbientPageKind::Details,
                selected_item_id: Some("detail-1"),
                hovered_backdrop_id: Some("other"),
                hero_item_id: Some("hero"),
                hero_visible: true,
                page_fallback_id: None,
            }),
            AmbientTarget {
                item_id: Some("detail-1"),
                strict: true,
            }
        );
        assert_eq!(
            resolve_ambient_target(AmbientInput {
                page: AmbientPageKind::Browse,
                selected_item_id: None,
                hovered_backdrop_id: None,
                hero_item_id: None,
                hero_visible: false,
                page_fallback_id: Some("movie-1"),
            }),
            AmbientTarget {
                item_id: Some("movie-1"),
                strict: false,
            }
        );
        assert_eq!(
            resolve_ambient_target(AmbientInput {
                page: AmbientPageKind::Utility,
                selected_item_id: None,
                hovered_backdrop_id: Some("movie-1"),
                hero_item_id: Some("hero"),
                hero_visible: true,
                page_fallback_id: Some("movie-1"),
            }),
            AmbientTarget {
                item_id: None,
                strict: false,
            }
        );
    }
}
