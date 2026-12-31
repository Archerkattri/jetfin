//! Streaming-style profile avatar pack (8 crisp vector presets + bounded custom photo loader).

use std::collections::HashMap;
use std::fs::File;
use std::io::Read;

use egui::{
    Color32, CornerRadius, FontId, Pos2, Rect, Sense, Stroke, TextureHandle, TextureOptions, Vec2,
};
use image::{ImageReader, Limits};

use crate::saved_profiles::ProfileAvatar;

pub(crate) const MAX_AVATAR_FILE_BYTES: u64 = 4 * 1024 * 1024;
pub(crate) const MAX_PACK_ICONS: usize = 400;
const MAX_AVATAR_DIMENSION: u32 = 4096;
// The picker paints five columns and at most six rows at once.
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
    ("sonny", "Sony"),
];

pub(crate) fn pack_display_name(pack_id: &str) -> &str {
    CHARACTER_AVATAR_PACKS
        .iter()
        .find(|(id, _)| id.eq_ignore_ascii_case(pack_id))
        .map_or(pack_id, |(_, label)| *label)
}

/// Natural numeric sort key so `dp-2.png` comes before `dp-10.png` and `dp-100.png`.
pub(crate) fn natural_avatar_sort_key(path: &std::path::Path) -> (String, u64, String) {
    let stem = path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase();
    let digits_start = stem.trim_end_matches(|c: char| c.is_ascii_digit()).len();
    if digits_start < stem.len()
        && let Ok(num) = stem[digits_start..].parse::<u64>()
    {
        return (stem[..digits_start].to_owned(), num, stem);
    }
    (stem.clone(), u64::MAX, stem)
}

/// Format a human-readable tooltip label for a character pack avatar file.
pub(crate) fn format_avatar_label(pack_id: &str, path: &std::path::Path) -> String {
    let stem = path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("Character");
    let pack_name = pack_display_name(pack_id);
    let prefix = format!("{}-", pack_id.to_ascii_lowercase());
    if let Some(rest) = stem.to_ascii_lowercase().strip_prefix(&prefix)
        && rest.chars().all(|c| c.is_ascii_digit())
    {
        return format!("{pack_name} #{rest}");
    }
    let cleaned = stem.replace(['-', '_'], " ");
    let trimmed = cleaned.trim();
    if trimmed.is_empty() {
        pack_name.to_owned()
    } else {
        trimmed.to_owned()
    }
}

pub(crate) fn local_avatar_pack_dir(pack: &str) -> Option<std::path::PathBuf> {
    let (safe_pack, _) = CHARACTER_AVATAR_PACKS.iter().find(|(id, _)| *id == pack)?;
    #[cfg(not(any(target_os = "android", windows)))]
    let dirs = directories::ProjectDirs::from("", "Jellyfin", "Kattri")?;
    #[cfg(any(target_os = "android", windows))]
    let dirs = kattri_platform::app_dirs::AppDirs::get()?;
    Some(dirs.data_local_dir().join("avatars").join(safe_pack))
}

pub(crate) fn is_avatar_path(path: &std::path::Path) -> bool {
    path.extension()
        .and_then(|s| s.to_str())
        .is_some_and(|ext| {
            ["png", "jpg", "jpeg", "gif", "webp"]
                .iter()
                .any(|v| ext.eq_ignore_ascii_case(v))
        })
}

pub(crate) fn valid_avatar_header(reader: impl std::io::BufRead + std::io::Seek) -> bool {
    let Ok(reader) = ImageReader::new(reader).with_guessed_format() else {
        return false;
    };
    reader.into_dimensions().is_ok_and(|(width, height)| {
        (1..=MAX_AVATAR_DIMENSION).contains(&width) && (1..=MAX_AVATAR_DIMENSION).contains(&height)
    })
}

pub(crate) fn list_cached_pack_avatars(pack: &str) -> Vec<std::path::PathBuf> {
    let Some(dir) = local_avatar_pack_dir(pack) else {
        return Vec::new();
    };
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut paths: Vec<_> = entries
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| {
            is_avatar_path(path)
                && path
                    .symlink_metadata()
                    .is_ok_and(|m| m.is_file() && (1..=MAX_AVATAR_FILE_BYTES).contains(&m.len()))
        })
        .take(MAX_PACK_ICONS)
        .collect();
    paths.sort_by_cached_key(|p| natural_avatar_sort_key(p));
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
    textures: HashMap<String, (u64, Option<TextureHandle>)>,
    clock: u64,
    #[cfg(test)]
    attempts: usize,
}

impl AvatarTextureCache {
    pub(crate) fn get_or_load(&mut self, ctx: &egui::Context, path: &str) -> Option<TextureHandle> {
        self.get_or_load_budgeted(ctx, path, &mut 1)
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
        self.clock = self.clock.wrapping_add(1);
        if let Some((last_used, entry)) = self.textures.get_mut(trimmed) {
            *last_used = self.clock;
            return entry.clone();
        }
        if *budget == 0 {
            ctx.request_repaint();
            return None;
        }
        *budget -= 1;
        #[cfg(test)]
        {
            self.attempts += 1;
        }
        let loaded = load_bounded_avatar_texture(ctx, trimmed);
        if self.textures.len() >= MAX_CACHED_AVATAR_TEXTURES
            && let Some(oldest) = self
                .textures
                .iter()
                .min_by_key(|(_, (tick, _))| tick)
                .map(|(key, _)| key.clone())
        {
            self.textures.remove(&oldest);
        }
        self.textures
            .insert(trimmed.to_owned(), (self.clock, loaded.clone()));
        loaded
    }

    pub(crate) fn retry_missing(&mut self) {
        self.textures.retain(|_, (_, texture)| texture.is_some());
    }

    pub(crate) fn invalidate(&mut self, path: &str) {
        self.textures.remove(path.trim());
    }
}

// Crop before resizing. Scaling an entire 1 x 4096 image to cover a
// 256 px square would allocate a 256 x 1,048,576 intermediate.
fn avatar_thumbnail(image: image::DynamicImage) -> Option<image::RgbaImage> {
    const SIDE: u32 = 256;
    let (width, height) = (image.width(), image.height());
    let side = width.min(height);
    if side == 0 {
        return None;
    }
    let square = if width == height {
        image
    } else {
        image.crop_imm((width - side) / 2, (height - side) / 2, side, side)
    };
    let thumb = if side == SIDE {
        square
    } else {
        square.resize_exact(SIDE, SIDE, image::imageops::FilterType::Lanczos3)
    };
    Some(thumb.into_rgba8())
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
    limits.max_image_width = Some(MAX_AVATAR_DIMENSION);
    limits.max_image_height = Some(MAX_AVATAR_DIMENSION);
    limits.max_alloc = Some(32 * 1024 * 1024);
    reader.limits(limits);
    let rgba = avatar_thumbnail(reader.decode().ok()?)?;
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
    // Smooth vertical gradient (no harsh mid-card seam).
    painter.rect_filled(rect, radius, preset.bg_bottom);
    super::row::gradient_quad(
        &painter,
        rect,
        [
            preset.bg_top,
            preset.bg_top.lerp_to_gamma(preset.bg_bottom, 0.25),
            preset.bg_bottom,
            preset.bg_bottom.lerp_to_gamma(Color32::BLACK, 0.22),
        ],
    );

    // Stylized shaded portrait silhouette per preset.
    let _ = username;
    let c = rect.center();
    let w = rect.width();
    let h = rect.height();
    let dark = Color32::from_rgba_unmultiplied(12, 14, 22, 232);
    let light = Color32::from_rgba_unmultiplied(248, 250, 255, 245);
    let eye_r = (w * 0.052).clamp(1.6, 5.0);

    // Soft radial ambient glow behind the character.
    painter.circle_filled(
        Pos2::new(c.x, c.y - h * 0.08),
        w * 0.44,
        Color32::from_white_alpha(26),
    );
    painter.circle_filled(
        Pos2::new(c.x - w * 0.14, c.y - h * 0.22),
        w * 0.24,
        Color32::from_white_alpha(18),
    );

    // Grounded curved shoulder silhouette with soft rim highlight.
    let shoulder_center = Pos2::new(c.x, rect.bottom() + h * 0.06);
    painter.add(egui::Shape::ellipse_filled(
        shoulder_center,
        Vec2::new(w * 0.42, h * 0.28),
        Color32::from_rgba_unmultiplied(14, 16, 26, 205),
    ));
    painter.add(egui::Shape::ellipse_stroke(
        shoulder_center,
        Vec2::new(w * 0.42, h * 0.28),
        Stroke::new(1.0, Color32::from_white_alpha(38)),
    ));

    // Soft drop shadow + head sphere with subtle top-left specular shading.
    let head_center = Pos2::new(c.x, c.y - h * 0.05);
    let head_r = w * 0.235;
    painter.circle_filled(
        Pos2::new(head_center.x, head_center.y + head_r * 0.16),
        head_r * 1.02,
        Color32::from_black_alpha(68),
    );
    painter.circle_filled(head_center, head_r, light);
    painter.circle_filled(
        Pos2::new(head_center.x - head_r * 0.26, head_center.y - head_r * 0.28),
        head_r * 0.46,
        Color32::from_white_alpha(48),
    );
    painter.circle_stroke(
        head_center,
        head_r,
        Stroke::new(1.0, Color32::from_white_alpha(90)),
    );

    match preset_idx {
        0 => {
            // Masked Hero: crimson scarf collar + contoured domino mask + glowing eyes
            painter.rect_filled(
                Rect::from_center_size(
                    Pos2::new(c.x, rect.bottom() - h * 0.14),
                    Vec2::new(w * 0.34, h * 0.11),
                ),
                CornerRadius::same(6),
                Color32::from_rgb(200, 32, 58),
            );
            let mask = Rect::from_center_size(
                Pos2::new(head_center.x, head_center.y - h * 0.01),
                Vec2::new(head_r * 1.92, head_r * 0.68),
            );
            painter.rect_filled(mask, CornerRadius::same(7), dark);
            painter.rect_stroke(
                mask,
                CornerRadius::same(7),
                Stroke::new(1.0, Color32::from_white_alpha(45)),
                egui::StrokeKind::Inside,
            );
            for dx in [-0.38_f32, 0.38_f32] {
                let eye = Pos2::new(head_center.x + head_r * dx, head_center.y);
                painter.circle_filled(
                    eye,
                    eye_r * 1.55,
                    Color32::from_rgba_unmultiplied(255, 255, 255, 55),
                );
                painter.circle_filled(eye, eye_r, Color32::WHITE);
            }
        }
        1 => {
            // Cyber Visor: neon visor with sheen + side ear pods + tech collar
            for dx in [-1.06_f32, 1.06_f32] {
                painter.rect_filled(
                    Rect::from_center_size(
                        Pos2::new(head_center.x + head_r * dx, head_center.y - h * 0.02),
                        Vec2::new(head_r * 0.28, head_r * 0.62),
                    ),
                    CornerRadius::same(4),
                    dark,
                );
            }
            let visor = Rect::from_center_size(
                Pos2::new(head_center.x, head_center.y - h * 0.02),
                Vec2::new(head_r * 1.96, head_r * 0.56),
            );
            painter.rect_filled(visor, CornerRadius::same(5), Color32::from_rgb(0, 210, 255));
            let shine = Rect::from_min_max(
                Pos2::new(visor.left() + 3.0, visor.top() + 2.0),
                Pos2::new(visor.right() - 3.0, visor.center().y),
            );
            painter.rect_filled(shine, CornerRadius::same(3), Color32::from_white_alpha(95));
            painter.rect_stroke(
                visor,
                CornerRadius::same(5),
                Stroke::new(1.5, dark),
                egui::StrokeKind::Outside,
            );
            painter.line_segment(
                [
                    Pos2::new(c.x - w * 0.18, rect.bottom() - h * 0.14),
                    Pos2::new(c.x + w * 0.18, rect.bottom() - h * 0.14),
                ],
                Stroke::new(2.0, Color32::from_rgb(0, 235, 255)),
            );
        }
        2 => {
            // Mecha Bot: glowing antenna + ear bolts + dark glass LED visor
            painter.line_segment(
                [
                    Pos2::new(head_center.x, head_center.y - head_r),
                    Pos2::new(head_center.x, head_center.y - head_r - h * 0.14),
                ],
                Stroke::new(2.2, light),
            );
            let tip = Pos2::new(head_center.x, head_center.y - head_r - h * 0.15);
            painter.circle_filled(
                tip,
                (w * 0.09).clamp(3.0, 9.0),
                Color32::from_rgba_unmultiplied(100, 225, 255, 70),
            );
            painter.circle_filled(
                tip,
                (w * 0.048).clamp(1.8, 4.5),
                Color32::from_rgb(130, 240, 255),
            );
            for dx in [-1.04_f32, 1.04_f32] {
                painter.circle_filled(
                    Pos2::new(head_center.x + head_r * dx, head_center.y),
                    (w * 0.055).clamp(2.0, 5.5),
                    Color32::from_rgb(148, 163, 184),
                );
            }
            let eyes_bg =
                Rect::from_center_size(head_center, Vec2::new(head_r * 1.56, head_r * 0.7));
            painter.rect_filled(eyes_bg, CornerRadius::same(5), dark);
            for dx in [-0.34_f32, 0.34_f32] {
                let eye = Pos2::new(head_center.x + head_r * dx, head_center.y);
                painter.circle_filled(
                    eye,
                    eye_r * 1.45,
                    Color32::from_rgba_unmultiplied(100, 225, 255, 65),
                );
                painter.circle_filled(eye, eye_r, Color32::from_rgb(120, 238, 255));
                painter.circle_filled(
                    Pos2::new(eye.x - eye_r * 0.3, eye.y - eye_r * 0.3),
                    eye_r * 0.32,
                    Color32::WHITE,
                );
            }
        }
        3 => {
            // Ranger: layered emerald hood + gold clasp + glowing mint eyes
            painter.circle_filled(
                Pos2::new(head_center.x, head_center.y - h * 0.03),
                head_r * 1.18,
                Color32::from_rgb(10, 74, 48),
            );
            painter.circle_stroke(
                Pos2::new(head_center.x, head_center.y - h * 0.03),
                head_r * 1.18,
                Stroke::new(1.2, Color32::from_rgba_unmultiplied(110, 231, 183, 95)),
            );
            painter.circle_filled(head_center, head_r * 0.84, dark);
            painter.circle_filled(
                Pos2::new(c.x, rect.bottom() - h * 0.14),
                (w * 0.05).clamp(2.0, 4.5),
                Color32::from_rgb(250, 204, 21),
            );
            for dx in [-0.31_f32, 0.31_f32] {
                let eye = Pos2::new(head_center.x + head_r * dx, head_center.y);
                painter.circle_filled(
                    eye,
                    eye_r * 1.45,
                    Color32::from_rgba_unmultiplied(140, 255, 180, 60),
                );
                painter.circle_filled(eye, eye_r, Color32::from_rgb(155, 255, 195));
            }
        }
        4 => {
            // Ace Pilot: leather strap + brass aviator goggles with blue lenses + warm scarf
            painter.rect_filled(
                Rect::from_center_size(
                    Pos2::new(c.x, rect.bottom() - h * 0.14),
                    Vec2::new(w * 0.36, h * 0.1),
                ),
                CornerRadius::same(5),
                Color32::from_rgb(180, 83, 9),
            );
            let goggle_y = head_center.y - head_r * 0.32;
            painter.rect_filled(
                Rect::from_center_size(
                    Pos2::new(head_center.x, goggle_y),
                    Vec2::new(head_r * 2.04, head_r * 0.24),
                ),
                CornerRadius::same(2),
                Color32::from_rgb(120, 53, 15),
            );
            for dx in [-0.38_f32, 0.38_f32] {
                let lens = Pos2::new(head_center.x + head_r * dx, goggle_y);
                painter.circle_filled(lens, head_r * 0.38, Color32::from_rgb(245, 188, 66));
                painter.circle_filled(lens, head_r * 0.27, Color32::from_rgb(56, 189, 248));
                painter.circle_filled(
                    Pos2::new(lens.x - head_r * 0.08, lens.y - head_r * 0.09),
                    head_r * 0.09,
                    Color32::from_white_alpha(180),
                );
            }
            for dx in [-0.32_f32, 0.32_f32] {
                let eye = Pos2::new(head_center.x + head_r * dx, head_center.y + head_r * 0.22);
                painter.circle_filled(eye, eye_r * 0.88, dark);
                painter.circle_filled(
                    Pos2::new(eye.x - eye_r * 0.25, eye.y - eye_r * 0.25),
                    eye_r * 0.28,
                    Color32::WHITE,
                );
            }
        }
        5 => {
            // Sorcerer: pointed hat with gold band & star emblem + amber eyes
            painter.add(egui::Shape::convex_polygon(
                vec![
                    Pos2::new(head_center.x, head_center.y - head_r * 1.92),
                    Pos2::new(head_center.x - head_r * 1.05, head_center.y - head_r * 0.56),
                    Pos2::new(head_center.x + head_r * 1.05, head_center.y - head_r * 0.56),
                ],
                Color32::from_rgb(30, 27, 75),
                Stroke::new(1.0, Color32::from_white_alpha(40)),
            ));
            painter.rect_filled(
                Rect::from_center_size(
                    Pos2::new(head_center.x, head_center.y - head_r * 0.56),
                    Vec2::new(head_r * 2.25, head_r * 0.22),
                ),
                CornerRadius::same(4),
                Color32::from_rgb(245, 190, 56),
            );
            painter.circle_filled(
                Pos2::new(head_center.x, head_center.y - head_r * 1.15),
                (w * 0.042).clamp(1.6, 3.8),
                Color32::from_rgb(253, 224, 71),
            );
            for dx in [-0.30_f32, 0.30_f32] {
                let eye = Pos2::new(head_center.x + head_r * dx, head_center.y + head_r * 0.1);
                painter.circle_filled(eye, eye_r * 0.9, Color32::from_rgb(251, 191, 36));
                painter.circle_filled(eye, eye_r * 0.42, dark);
            }
        }
        6 => {
            // Detective: fedora with burgundy band + glossy sunglasses + trench collar
            painter.rect_filled(
                Rect::from_center_size(
                    Pos2::new(head_center.x, head_center.y - head_r * 0.72),
                    Vec2::new(head_r * 2.34, head_r * 0.32),
                ),
                CornerRadius::same(4),
                Color32::from_rgb(24, 24, 32),
            );
            painter.rect_filled(
                Rect::from_center_size(
                    Pos2::new(head_center.x, head_center.y - head_r * 1.06),
                    Vec2::new(head_r * 1.38, head_r * 0.56),
                ),
                CornerRadius::same(4),
                Color32::from_rgb(30, 30, 42),
            );
            painter.rect_filled(
                Rect::from_center_size(
                    Pos2::new(head_center.x, head_center.y - head_r * 0.84),
                    Vec2::new(head_r * 1.38, head_r * 0.14),
                ),
                CornerRadius::same(1),
                Color32::from_rgb(159, 18, 57),
            );
            for dx in [-0.36_f32, 0.36_f32] {
                let glass = Rect::from_center_size(
                    Pos2::new(head_center.x + head_r * dx, head_center.y),
                    Vec2::new(head_r * 0.62, head_r * 0.38),
                );
                painter.rect_filled(glass, CornerRadius::same(4), dark);
                painter.line_segment(
                    [
                        Pos2::new(glass.left() + 2.0, glass.bottom() - 2.0),
                        Pos2::new(glass.center().x, glass.top() + 2.0),
                    ],
                    Stroke::new(1.2, Color32::from_white_alpha(95)),
                );
            }
            painter.line_segment(
                [
                    Pos2::new(head_center.x - head_r * 0.08, head_center.y - head_r * 0.08),
                    Pos2::new(head_center.x + head_r * 0.08, head_center.y - head_r * 0.08),
                ],
                Stroke::new(1.6, dark),
            );
        }
        _ => {
            // Royalty: sculpted golden crown with ruby/sapphire jewels + velvet collar
            let crown_y = head_center.y - head_r * 0.82;
            painter.add(egui::Shape::convex_polygon(
                vec![
                    Pos2::new(head_center.x - head_r * 0.78, crown_y),
                    Pos2::new(head_center.x - head_r * 0.84, crown_y - head_r * 0.68),
                    Pos2::new(head_center.x - head_r * 0.32, crown_y - head_r * 0.26),
                    Pos2::new(head_center.x, crown_y - head_r * 0.82),
                    Pos2::new(head_center.x + head_r * 0.32, crown_y - head_r * 0.26),
                    Pos2::new(head_center.x + head_r * 0.84, crown_y - head_r * 0.68),
                    Pos2::new(head_center.x + head_r * 0.78, crown_y),
                ],
                Color32::from_rgb(250, 204, 21),
                Stroke::new(1.0, Color32::from_rgb(180, 120, 10)),
            ));
            let jewel_r = (w * 0.032).clamp(1.2, 3.0);
            painter.circle_filled(
                Pos2::new(head_center.x, crown_y - head_r * 0.22),
                jewel_r,
                Color32::from_rgb(225, 29, 72),
            );
            painter.circle_filled(
                Pos2::new(head_center.x - head_r * 0.44, crown_y - head_r * 0.18),
                jewel_r * 0.85,
                Color32::from_rgb(14, 165, 233),
            );
            painter.circle_filled(
                Pos2::new(head_center.x + head_r * 0.44, crown_y - head_r * 0.18),
                jewel_r * 0.85,
                Color32::from_rgb(14, 165, 233),
            );
            for dx in [-0.32_f32, 0.32_f32] {
                let eye = Pos2::new(head_center.x + head_r * dx, head_center.y);
                painter.circle_filled(eye, eye_r * 0.9, dark);
                painter.circle_filled(
                    Pos2::new(eye.x - eye_r * 0.25, eye.y - eye_r * 0.25),
                    eye_r * 0.28,
                    Color32::WHITE,
                );
            }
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pack_sort_accepts_unicode_before_any_numeric_suffix() {
        for prefix in ["dp-", "é", "東京", "𐐀"] {
            for n in [0, 1, 9, 10, 100, 400] {
                let file = format!("{prefix}{n}.png");
                let (base, number, _) = natural_avatar_sort_key(std::path::Path::new(&file));
                assert_eq!((base.as_str(), number), (prefix, n));
            }
        }
    }

    #[test]
    fn stationary_picker_stops_decoding_even_when_pack_exceeds_cache() {
        use crate::app::KattriApp;
        let ctx = egui::Context::default();
        let mut app = KattriApp::new_for_test(ctx.clone());
        app.avatar_picker_open = true;
        // Missing images exercise the negative cache without real user files or GPU uploads.
        let paths = (0..400)
            .map(|n| std::env::temp_dir().join(format!("jetfin-absent-avatar-{n}.png")))
            .collect();
        app.avatar_pack_paths.insert("dp".to_owned(), paths);
        let mut warm = 0;
        let start = std::time::Instant::now();
        for frame in 0..40 {
            let input = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1280.0, 960.0))),
                ..Default::default()
            };
            let mut output = ctx.run_ui(input, |ui| {
                super::super::avatar_picker_window(ui.ctx(), &mut app, crate::theme::palette());
            });
            output.textures_delta.clear();
            if frame == 19 {
                warm = app.avatar_cache.attempts;
            }
        }
        eprintln!(
            "picker 400 items, 40 frames: {:?}, attempts at 20 and 40 frames: {warm}, {}",
            start.elapsed(),
            app.avatar_cache.attempts
        );
        assert!(warm > 0);
        assert_eq!(
            warm, app.avatar_cache.attempts,
            "offscreen cells keep requesting repaints"
        );
    }

    #[test]
    fn thumbnail_samples_the_center_even_at_extreme_aspect_ratios() {
        use image::{DynamicImage, Rgba, RgbaImage};

        assert!(avatar_thumbnail(DynamicImage::new_rgba8(0, 1)).is_none());
        for (w, h) in [(1, 4096), (4096, 1), (256, 256), (257, 256), (256, 257)] {
            let mut input = RgbaImage::new(w, h);
            let side = w.min(h);
            let origin = ((w - side) / 2, (h - side) / 2);
            let color = Rgba([15, 125, 245, 255]);
            for x in origin.0..origin.0 + side {
                for y in origin.1..origin.1 + side {
                    input.put_pixel(x, y, color);
                }
            }
            let thumb = avatar_thumbnail(DynamicImage::ImageRgba8(input)).unwrap();
            assert_eq!(thumb.dimensions(), (256, 256));
            assert!(thumb.pixels().all(|p| *p == color));
        }
    }
}
