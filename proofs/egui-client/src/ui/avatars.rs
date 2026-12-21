//! Streaming-style profile avatar pack (8 crisp vector presets + bounded custom photo loader).

use std::collections::HashMap;
use std::fs::File;
use std::io::Read;

use egui::{
    Color32, CornerRadius, FontId, Pos2, Rect, Sense, Stroke, TextureHandle, TextureOptions, Vec2,
};
use image::{ImageReader, Limits};

use crate::saved_profiles::ProfileAvatar;

const MAX_AVATAR_FILE_BYTES: u64 = 4 * 1024 * 1024;
const MAX_AVATAR_DIMENSION: u32 = 1024;
const MAX_CACHED_AVATAR_TEXTURES: usize = 64;

#[derive(Clone, Copy)]
pub(crate) struct AvatarPreset {
    pub(crate) name: &'static str,
    pub(crate) bg_top: Color32,
    pub(crate) bg_bottom: Color32,
}

pub(crate) const CHARACTER_AVATAR_PACKS: &[(&str, &str)] = &[
    ("dp", "Disney+"),
    ("nf", "Netflix"),
    ("pv", "Prime"),
    ("pp", "Paramount+"),
    ("playstation", "PlayStation"),
    ("one", "Xbox"),
    ("Steam", "Steam"),
    ("Sonny", "Sony"),
];

pub(crate) fn local_avatar_pack_dir(pack: &str) -> Option<std::path::PathBuf> {
    let safe_pack: String = pack
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_')
        .collect();
    if safe_pack.is_empty() {
        return None;
    }
    #[cfg(not(any(target_os = "android", windows)))]
    let dirs = directories::ProjectDirs::from("", "Jellyfin", "Kattri")?;
    #[cfg(any(target_os = "android", windows))]
    let dirs = kattri_platform::app_dirs::AppDirs::get()?;
    Some(dirs.data_local_dir().join("avatars").join(safe_pack))
}

pub(crate) fn list_cached_pack_avatars(pack: &str) -> Vec<std::path::PathBuf> {
    let Some(dir) = local_avatar_pack_dir(pack) else {
        return Vec::new();
    };
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut paths: Vec<std::path::PathBuf> = entries
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| {
            path.is_file()
                && path
                    .extension()
                    .and_then(|ext| ext.to_str())
                    .is_some_and(|ext| {
                        ext.eq_ignore_ascii_case("png")
                            || ext.eq_ignore_ascii_case("jpg")
                            || ext.eq_ignore_ascii_case("jpeg")
                    })
        })
        .collect();
    paths.sort();
    paths
}

pub(crate) const AVATAR_PRESETS: [AvatarPreset; 8] = [
    AvatarPreset {
        name: "Masked Hero",
        bg_top: Color32::from_rgb(229, 9, 20),
        bg_bottom: Color32::from_rgb(122, 10, 20),
    },
    AvatarPreset {
        name: "Cyber Visor",
        bg_top: Color32::from_rgb(164, 92, 232),
        bg_bottom: Color32::from_rgb(0, 128, 202),
    },
    AvatarPreset {
        name: "Mecha Bot",
        bg_top: Color32::from_rgb(38, 132, 255),
        bg_bottom: Color32::from_rgb(16, 68, 156),
    },
    AvatarPreset {
        name: "Ranger",
        bg_top: Color32::from_rgb(34, 197, 94),
        bg_bottom: Color32::from_rgb(15, 118, 110),
    },
    AvatarPreset {
        name: "Ace Pilot",
        bg_top: Color32::from_rgb(245, 158, 11),
        bg_bottom: Color32::from_rgb(168, 60, 12),
    },
    AvatarPreset {
        name: "Sorcerer",
        bg_top: Color32::from_rgb(244, 63, 94),
        bg_bottom: Color32::from_rgb(142, 20, 72),
    },
    AvatarPreset {
        name: "Detective",
        bg_top: Color32::from_rgb(20, 184, 166),
        bg_bottom: Color32::from_rgb(14, 88, 108),
    },
    AvatarPreset {
        name: "Royalty",
        bg_top: Color32::from_rgb(82, 82, 104),
        bg_bottom: Color32::from_rgb(28, 28, 40),
    },
];

/// Bounded cache of custom profile photo textures keyed by file path.
#[derive(Default)]
pub(crate) struct AvatarTextureCache {
    textures: HashMap<String, Option<TextureHandle>>,
}

impl AvatarTextureCache {
    pub(crate) fn get_or_load(&mut self, ctx: &egui::Context, path: &str) -> Option<TextureHandle> {
        let trimmed = path.trim();
        if trimmed.is_empty() {
            return None;
        }
        if let Some(entry) = self.textures.get(trimmed) {
            return entry.clone();
        }
        let loaded = load_bounded_avatar_texture(ctx, trimmed);
        self.insert_bounded(trimmed.to_owned(), loaded.clone());
        loaded
    }

    /// Loads at most one uncached texture per call budget, requesting a repaint if deferred.
    pub(crate) fn get_or_load_budgeted(
        &mut self,
        ctx: &egui::Context,
        path: &str,
        budget: &mut usize,
    ) -> Option<TextureHandle> {
        let trimmed = path.trim();
        if trimmed.is_empty() {
            return None;
        }
        if let Some(entry) = self.textures.get(trimmed) {
            return entry.clone();
        }
        if *budget == 0 {
            ctx.request_repaint();
            return None;
        }
        *budget -= 1;
        let loaded = load_bounded_avatar_texture(ctx, trimmed);
        self.insert_bounded(trimmed.to_owned(), loaded.clone());
        loaded
    }

    fn insert_bounded(&mut self, key: String, value: Option<TextureHandle>) {
        if self.textures.len() >= MAX_CACHED_AVATAR_TEXTURES && !self.textures.contains_key(&key) {
            self.textures.clear();
        }
        self.textures.insert(key, value);
    }

    pub(crate) fn invalidate(&mut self, path: &str) {
        self.textures.remove(path.trim());
    }
}

fn load_bounded_avatar_texture(ctx: &egui::Context, path: &str) -> Option<TextureHandle> {
    let file = File::open(path).ok()?;
    let mut bytes = Vec::new();
    file.take(MAX_AVATAR_FILE_BYTES + 1)
        .read_to_end(&mut bytes)
        .ok()?;
    if bytes.len() as u64 > MAX_AVATAR_FILE_BYTES {
        return None;
    }
    let mut reader = ImageReader::new(std::io::Cursor::new(bytes))
        .with_guessed_format()
        .ok()?;
    let mut limits = Limits::default();
    limits.max_image_width = Some(MAX_AVATAR_DIMENSION * 4);
    limits.max_image_height = Some(MAX_AVATAR_DIMENSION * 4);
    limits.max_alloc = Some(32 * 1024 * 1024);
    reader.limits(limits);
    let image = reader.decode().ok()?;
    let thumb = image.resize_to_fill(256, 256, image::imageops::FilterType::Triangle);
    let rgba = thumb.to_rgba8();
    let color_image = egui::ColorImage::from_rgba_unmultiplied(
        [rgba.width() as usize, rgba.height() as usize],
        rgba.as_raw(),
    );
    Some(ctx.load_texture(
        format!("avatar:{path}"),
        color_image,
        TextureOptions::LINEAR,
    ))
}

/// Paints a rounded streaming-style avatar (custom photo if available, otherwise preset).
pub(crate) fn paint_avatar(
    painter: &egui::Painter,
    rect: Rect,
    username: &str,
    avatar: &ProfileAvatar,
    custom_texture: Option<&TextureHandle>,
    rounding: f32,
) {
    let colors = crate::theme::active_palette();
    let radius = CornerRadius::same(rounding.round().clamp(0.0, 255.0) as u8);
    if let Some(tex) = custom_texture {
        painter.image(
            tex.id(),
            rect,
            Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)),
            Color32::WHITE,
        );
        painter.rect_stroke(
            rect,
            radius,
            Stroke::new(1.0, colors.divider),
            egui::StrokeKind::Inside,
        );
        return;
    }

    let preset_idx = match avatar {
        ProfileAvatar::Preset(idx) => (*idx as usize) % AVATAR_PRESETS.len(),
        ProfileAvatar::CustomPath(_) => 0,
    };
    let preset = AVATAR_PRESETS[preset_idx];
    let painter = painter.with_clip_rect(rect);
    painter.rect_filled(rect, radius, preset.bg_bottom);
    let top_rect = Rect::from_min_max(
        rect.left_top(),
        Pos2::new(rect.right(), rect.center().y + rect.height() * 0.12),
    );
    painter.rect_filled(top_rect, radius, preset.bg_top.gamma_multiply(0.85));

    // Stylized character portrait silhouette per preset.
    let _ = username;
    let c = rect.center();
    let w = rect.width();
    let h = rect.height();
    let dark = Color32::from_rgba_unmultiplied(12, 14, 20, 220);
    let light = Color32::from_rgba_unmultiplied(245, 247, 252, 235);
    let eye_r = (w * 0.055).clamp(1.6, 5.0);

    // Shoulders / bust (inset rounded pill so it never clips rounded or circular avatar corners)
    let bust_r = ((w * 0.11).clamp(2.0, 20.0)).round() as u8;
    painter.rect_filled(
        Rect::from_center_size(
            Pos2::new(c.x, rect.bottom() - h * 0.14),
            Vec2::new(w * 0.48, h * 0.22),
        ),
        CornerRadius::same(bust_r),
        Color32::from_rgba_unmultiplied(18, 20, 28, 175),
    );
    // Head
    let head_center = Pos2::new(c.x, c.y - h * 0.04);
    let head_r = w * 0.24;
    painter.circle_filled(head_center, head_r, light);

    match preset_idx {
        0 => {
            // Masked Hero: domino mask + glowing eyes
            let mask = Rect::from_center_size(
                Pos2::new(head_center.x, head_center.y - h * 0.01),
                Vec2::new(head_r * 1.85, head_r * 0.65),
            );
            painter.rect_filled(mask, CornerRadius::same(4), dark);
            painter.circle_filled(
                Pos2::new(head_center.x - head_r * 0.38, head_center.y),
                eye_r,
                Color32::WHITE,
            );
            painter.circle_filled(
                Pos2::new(head_center.x + head_r * 0.38, head_center.y),
                eye_r,
                Color32::WHITE,
            );
        }
        1 => {
            // Cyber Visor: neon visor bar
            let visor = Rect::from_center_size(
                Pos2::new(head_center.x, head_center.y - h * 0.02),
                Vec2::new(head_r * 1.9, head_r * 0.56),
            );
            painter.rect_filled(visor, CornerRadius::same(3), Color32::from_rgb(0, 235, 255));
            painter.rect_stroke(
                visor,
                CornerRadius::same(3),
                Stroke::new(1.5, dark),
                egui::StrokeKind::Outside,
            );
        }
        2 => {
            // Mecha Bot: antenna + rectangular visor eyes
            painter.line_segment(
                [
                    Pos2::new(head_center.x, head_center.y - head_r),
                    Pos2::new(head_center.x, head_center.y - head_r - h * 0.14),
                ],
                Stroke::new(2.0, light),
            );
            painter.circle_filled(
                Pos2::new(head_center.x, head_center.y - head_r - h * 0.15),
                (w * 0.045).clamp(1.5, 4.0),
                Color32::from_rgb(120, 230, 255),
            );
            let eyes_bg =
                Rect::from_center_size(head_center, Vec2::new(head_r * 1.5, head_r * 0.68));
            painter.rect_filled(eyes_bg, CornerRadius::same(3), dark);
            painter.circle_filled(
                Pos2::new(head_center.x - head_r * 0.32, head_center.y),
                eye_r,
                Color32::from_rgb(100, 225, 255),
            );
            painter.circle_filled(
                Pos2::new(head_center.x + head_r * 0.32, head_center.y),
                eye_r,
                Color32::from_rgb(100, 225, 255),
            );
        }
        3 => {
            // Ranger: hood + eyes
            painter.circle_filled(
                Pos2::new(head_center.x, head_center.y - h * 0.03),
                head_r * 1.15,
                Color32::from_rgb(12, 80, 52),
            );
            painter.circle_filled(head_center, head_r * 0.85, dark);
            painter.circle_filled(
                Pos2::new(head_center.x - head_r * 0.3, head_center.y),
                eye_r,
                Color32::from_rgb(140, 255, 180),
            );
            painter.circle_filled(
                Pos2::new(head_center.x + head_r * 0.3, head_center.y),
                eye_r,
                Color32::from_rgb(140, 255, 180),
            );
        }
        4 => {
            // Ace Pilot: aviator goggles on forehead
            let goggle_y = head_center.y - head_r * 0.32;
            painter.circle_filled(
                Pos2::new(head_center.x - head_r * 0.38, goggle_y),
                head_r * 0.36,
                Color32::from_rgb(255, 210, 90),
            );
            painter.circle_filled(
                Pos2::new(head_center.x + head_r * 0.38, goggle_y),
                head_r * 0.36,
                Color32::from_rgb(255, 210, 90),
            );
            painter.circle_filled(
                Pos2::new(head_center.x - head_r * 0.32, head_center.y + head_r * 0.2),
                eye_r * 0.85,
                dark,
            );
            painter.circle_filled(
                Pos2::new(head_center.x + head_r * 0.32, head_center.y + head_r * 0.2),
                eye_r * 0.85,
                dark,
            );
        }
        5 => {
            // Sorcerer: pointed hat
            painter.add(egui::Shape::convex_polygon(
                vec![
                    Pos2::new(head_center.x, head_center.y - head_r * 1.9),
                    Pos2::new(head_center.x - head_r * 1.1, head_center.y - head_r * 0.55),
                    Pos2::new(head_center.x + head_r * 1.1, head_center.y - head_r * 0.55),
                ],
                dark,
                Stroke::NONE,
            ));
            painter.circle_filled(
                Pos2::new(head_center.x - head_r * 0.3, head_center.y + head_r * 0.08),
                eye_r * 0.9,
                dark,
            );
            painter.circle_filled(
                Pos2::new(head_center.x + head_r * 0.3, head_center.y + head_r * 0.08),
                eye_r * 0.9,
                dark,
            );
        }
        6 => {
            // Detective: fedora brim + sunglasses
            painter.rect_filled(
                Rect::from_center_size(
                    Pos2::new(head_center.x, head_center.y - head_r * 0.72),
                    Vec2::new(head_r * 2.3, head_r * 0.34),
                ),
                CornerRadius::same(2),
                dark,
            );
            painter.rect_filled(
                Rect::from_center_size(
                    Pos2::new(head_center.x, head_center.y - head_r * 1.05),
                    Vec2::new(head_r * 1.35, head_r * 0.55),
                ),
                CornerRadius::same(3),
                dark,
            );
            painter.rect_filled(
                Rect::from_center_size(
                    Pos2::new(head_center.x - head_r * 0.34, head_center.y),
                    Vec2::new(head_r * 0.56, head_r * 0.36),
                ),
                CornerRadius::same(2),
                dark,
            );
            painter.rect_filled(
                Rect::from_center_size(
                    Pos2::new(head_center.x + head_r * 0.34, head_center.y),
                    Vec2::new(head_r * 0.56, head_r * 0.36),
                ),
                CornerRadius::same(2),
                dark,
            );
        }
        _ => {
            // Royalty: golden crown
            let crown_y = head_center.y - head_r * 0.85;
            painter.add(egui::Shape::convex_polygon(
                vec![
                    Pos2::new(head_center.x - head_r * 0.75, crown_y),
                    Pos2::new(head_center.x - head_r * 0.8, crown_y - head_r * 0.65),
                    Pos2::new(head_center.x - head_r * 0.3, crown_y - head_r * 0.25),
                    Pos2::new(head_center.x, crown_y - head_r * 0.78),
                    Pos2::new(head_center.x + head_r * 0.3, crown_y - head_r * 0.25),
                    Pos2::new(head_center.x + head_r * 0.8, crown_y - head_r * 0.65),
                    Pos2::new(head_center.x + head_r * 0.75, crown_y),
                ],
                Color32::from_rgb(250, 204, 21),
                Stroke::NONE,
            ));
            painter.circle_filled(
                Pos2::new(head_center.x - head_r * 0.32, head_center.y),
                eye_r * 0.9,
                dark,
            );
            painter.circle_filled(
                Pos2::new(head_center.x + head_r * 0.32, head_center.y),
                eye_r * 0.9,
                dark,
            );
        }
    }
    painter.rect_stroke(
        rect,
        radius,
        Stroke::new(1.0, colors.divider),
        egui::StrokeKind::Inside,
    );
}

/// Interactive avatar tile for the Netflix-style "Who's watching?" grid.
pub(crate) fn avatar_card(
    ui: &mut egui::Ui,
    _id_salt: &str,
    username: &str,
    avatar: &ProfileAvatar,
    custom_texture: Option<&TextureHandle>,
    size: f32,
) -> egui::Response {
    let (rect, response) = ui.allocate_exact_size(Vec2::new(size, size + 28.0), Sense::click());
    let tile_rect = Rect::from_min_size(rect.left_top(), Vec2::new(size, size));
    paint_avatar(
        ui.painter(),
        tile_rect,
        username,
        avatar,
        custom_texture,
        14.0,
    );
    let colors = crate::theme::active_palette();
    if response.has_focus() {
        ui.painter().rect_stroke(
            tile_rect.expand(2.0),
            crate::theme::corner_radius(crate::theme::RADIUS_CARD + 2.0),
            Stroke::new(crate::theme::FOCUS_RING_WIDTH, colors.focus),
            egui::StrokeKind::Outside,
        );
    } else if response.hovered() {
        ui.painter().rect_stroke(
            tile_rect.expand(2.0),
            crate::theme::corner_radius(crate::theme::RADIUS_CARD + 2.0),
            Stroke::new(1.5, colors.accent),
            egui::StrokeKind::Outside,
        );
    }
    let label_color = if response.hovered() || response.has_focus() {
        colors.text
    } else {
        colors.muted
    };
    ui.painter().text(
        Pos2::new(rect.center().x, tile_rect.bottom() + 14.0),
        egui::Align2::CENTER_CENTER,
        username,
        FontId::proportional(14.0),
        label_color,
    );
    response
}
