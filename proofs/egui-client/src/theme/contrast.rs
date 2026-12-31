//! Pure color and contrast math for the interface themes.
//!
//! This module has no egui dependency on purpose: it is compiled and tested on its own
//! (`rustc --test theme/contrast.rs`), so the WCAG ratios behind the contrast setting are
//! checked without building the client. `theme.rs` converts the resolved palette to egui
//! colors.

/// An opaque sRGB color.
pub type Rgb = [u8; 3];

pub const WHITE: Rgb = [0xFF, 0xFF, 0xFF];
pub const BLACK: Rgb = [0x00, 0x00, 0x00];

/// Lowest contrast boost: the shipped palette.
/// Highest contrast boost: the high-contrast preset.
pub const CONTRAST_MAX: u8 = 100;

/// The three shipped theme presets.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Preset {
    JellyfinDark,
    WarmDark,
    Light,
}

impl Preset {
    #[cfg(test)]
    pub const ALL: [Self; 3] = [Self::JellyfinDark, Self::WarmDark, Self::Light];
}

/// Optional per-profile colors and the contrast boost, resolved to plain values.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct CustomColors {
    pub enabled: bool,
    pub accent: Option<Rgb>,
    pub background: Option<Rgb>,
    pub surface: Option<Rgb>,
    /// Contrast boost from 0 (shipped) to 100 (high contrast).
    pub contrast_percent: u8,
}

/// A resolved interface palette.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Palette {
    pub background: Rgb,
    pub panel: Rgb,
    pub raised: Rgb,
    pub hover: Rgb,
    pub active: Rgb,
    pub text: Rgb,
    pub muted: Rgb,
    pub accent: Rgb,
    pub focus: Rgb,
    pub divider: Rgb,
    pub warning: Rgb,
    pub danger: Rgb,
    pub success: Rgb,
}

impl Palette {
    /// The five surfaces text and controls can sit on.
    pub fn surfaces(self) -> [Rgb; 5] {
        [
            self.background,
            self.panel,
            self.raised,
            self.hover,
            self.active,
        ]
    }
}

// The shipped colors, shared by the themes and the widgets.
pub const NIGHT_SLATE: Rgb = [0x0A, 0x0A, 0x0C];
pub const PANEL: Rgb = [0x15, 0x15, 0x17];
pub const RAISED: Rgb = [0x2D, 0x2D, 0x36];
pub const PRIMARY_TEXT: Rgb = [0xF5, 0xF5, 0xF7];
pub const MUTED_TEXT: Rgb = [0xBA, 0xBA, 0xBF];
pub const WARNING_TEXT: Rgb = [0xE8, 0xB9, 0x77];
pub const DANGER_TEXT: Rgb = [0xF4, 0xA9, 0xA2];
pub const SUCCESS_TEXT: Rgb = [0x34, 0xD3, 0x99];
pub const SELECTION_BLUE: Rgb = [0x48, 0x48, 0x4C];
pub const HOVER_FILL: Rgb = [0x3A, 0x3A, 0x3E];
pub const FIELD: Rgb = [0x27, 0x27, 0x30];
pub const HAIRLINE: Rgb = [0x4A, 0x4A, 0x55];

/// egui's default weak-text alpha. The contrast boost raises it to 1.
pub const WEAK_TEXT_ALPHA: f32 = 0.6;

/// The shipped palette of one preset.
pub fn palette(preset: Preset) -> Palette {
    match preset {
        Preset::JellyfinDark => Palette {
            background: NIGHT_SLATE,
            panel: PANEL,
            raised: RAISED,
            hover: HOVER_FILL,
            active: SELECTION_BLUE,
            text: PRIMARY_TEXT,
            muted: MUTED_TEXT,
            accent: [0xF5, 0xF5, 0xF7],
            focus: WHITE,
            divider: [0x3B, 0x3B, 0x45],
            warning: WARNING_TEXT,
            danger: DANGER_TEXT,
            success: SUCCESS_TEXT,
        },
        Preset::Light => Palette {
            // A muted blue-slate light surface: easy on the eyes in long sessions
            // and still leaves dark text well above WCAG AAA contrast.
            background: [0xBE, 0xCB, 0xDD],
            panel: [0xCB, 0xD7, 0xE5],
            raised: [0xB8, 0xC6, 0xD8],
            hover: [0xAE, 0xBE, 0xD2],
            active: [0xA4, 0xB6, 0xCB],
            text: [0x0E, 0x15, 0x21],
            muted: [0x2A, 0x37, 0x49],
            accent: [0x8A, 0x0C, 0x1B],
            focus: [0x11, 0x23, 0x3D],
            divider: [0x7E, 0x92, 0xAC],
            warning: [0x50, 0x2B, 0x00],
            danger: [0x7D, 0x0C, 0x14],
            success: [0x02, 0x40, 0x2F],
        },
        Preset::WarmDark => Palette {
            background: [0x18, 0x12, 0x10],
            panel: [0x27, 0x1B, 0x16],
            raised: [0x3B, 0x29, 0x20],
            hover: [0x4A, 0x35, 0x28],
            active: [0x54, 0x3D, 0x2E],
            text: [0xFF, 0xF3, 0xE5],
            muted: [0xD2, 0xB9, 0xA5],
            accent: [0xFF, 0xB4, 0x5C],
            focus: [0xFF, 0xD1, 0x7A],
            divider: [0x55, 0x3B, 0x2E],
            warning: WARNING_TEXT,
            danger: DANGER_TEXT,
            success: SUCCESS_TEXT,
        },
    }
}

/// Resolve a preset, its optional profile colors and the contrast boost.
///
/// The boost is applied to the preset first and the profile colors last, so an
/// explicit color choice always wins and keeps its own AA guarantee.
pub fn palette_for_customization(preset: Preset, custom: CustomColors) -> Palette {
    let base = apply_contrast(palette(preset), custom.contrast_percent);
    if custom.enabled {
        customize(base, custom)
    } else {
        base
    }
}

/// Apply the optional profile colors without touching the shared active palette.
fn customize(mut colors: Palette, custom: CustomColors) -> Palette {
    let has_surface_override = custom.background.is_some() || custom.surface.is_some();
    if let Some(background) = custom.background {
        colors.background = background;
    }
    if let Some(surface) = custom.surface {
        colors.panel = surface;
    } else if custom.background.is_some() {
        colors.panel = colors.background;
    }

    if has_surface_override && !has_neutral_contrast(&[colors.background, colors.panel], 4.5) {
        if custom.background.is_some() && custom.surface.is_some() {
            // Keep the requested page color when the two selected surfaces cannot share
            // readable foregrounds. The page remains customized and the panel follows it.
            colors.panel = colors.background;
        } else if let Some(surface) = custom.surface {
            // Keep a lone selected surface effective when it cannot share foregrounds with
            // the preset. In that case it becomes the page and panel surface together.
            colors.background = surface;
            colors.panel = colors.background;
        } else {
            // Defensive: a single custom background is made one surface above.
            return Palette {
                background: colors.background,
                panel: colors.background,
                ..palette(Preset::JellyfinDark)
            };
        }
    }

    if has_surface_override {
        let [raised, hover, active] = custom_surface_ladder(colors.panel, colors.background);
        if has_neutral_contrast(
            &[colors.background, colors.panel, raised, hover, active],
            4.5,
        ) {
            colors.raised = raised;
            colors.hover = hover;
            colors.active = active;
        } else {
            // Extreme combinations such as pure black and pure white cannot support both
            // a derived shade and AA text on every surface. Keep the readable panel.
            colors.raised = colors.panel;
            colors.hover = colors.panel;
            colors.active = colors.panel;
        }
        let divider_target = if relative_luminance(colors.panel) < 0.5 {
            WHITE
        } else {
            BLACK
        };
        colors.divider = blend(colors.panel, divider_target, 0.22);
    }

    let surfaces = colors.surfaces();
    colors.text = contrast_safe_color(colors.text, &surfaces, 4.5);
    colors.muted = contrast_safe_color(colors.muted, &surfaces, 4.5);
    colors.warning = contrast_safe_color(colors.warning, &surfaces, 4.5);
    colors.danger = contrast_safe_color(colors.danger, &surfaces, 4.5);
    colors.success = contrast_safe_color(colors.success, &surfaces, 4.5);
    colors.focus = contrast_safe_color(colors.focus, &surfaces, 3.0);
    if let Some(accent) = custom.accent {
        colors.accent = accent;
    }
    colors.accent = contrast_safe_color(colors.accent, &surfaces, 4.5);
    colors
}

/// Raise the contrast of a palette. Zero returns it unchanged and 100 is the high-contrast
/// preset. Every foreground is checked against every surface afterwards, so an extreme value
/// can never produce unreadable text.
pub fn apply_contrast(colors: Palette, percent: u8) -> Palette {
    let percent = percent.min(CONTRAST_MAX);
    let t = f32::from(percent) / f32::from(CONTRAST_MAX);
    if t == 0.0 {
        return colors;
    }

    let mut colors = colors;
    let dark = relative_luminance(colors.background) < 0.5;
    // Ink is the foreground extreme; paper is the surface extreme.
    let ink = if dark { WHITE } else { BLACK };
    let paper = if dark { BLACK } else { WHITE };

    // Every surface moves the same share toward paper, so the hover/active ladder keeps its
    // order while the gap to the foreground grows.
    let surface_shift = 0.12 * t;
    colors.background = blend(colors.background, paper, surface_shift);
    colors.panel = blend(colors.panel, paper, surface_shift);
    colors.raised = blend(colors.raised, paper, surface_shift);
    colors.hover = blend(colors.hover, paper, surface_shift);
    colors.active = blend(colors.active, paper, surface_shift);

    colors.text = blend(colors.text, ink, 0.55 * t);
    colors.muted = blend(colors.muted, colors.text, 0.80 * t);
    colors.focus = blend(colors.focus, ink, 0.70 * t);
    colors.warning = blend(colors.warning, ink, 0.50 * t);
    colors.danger = blend(colors.danger, ink, 0.50 * t);
    colors.success = blend(colors.success, ink, 0.50 * t);
    colors.accent = blend(colors.accent, ink, 0.25 * t);
    colors.divider = blend(colors.divider, ink, 0.45 * t);

    let surfaces = colors.surfaces();
    colors.text = contrast_safe_color(colors.text, &surfaces, 7.0);
    colors.muted = contrast_safe_color(colors.muted, &surfaces, 4.5);
    colors.warning = contrast_safe_color(colors.warning, &surfaces, 4.5);
    colors.danger = contrast_safe_color(colors.danger, &surfaces, 4.5);
    colors.success = contrast_safe_color(colors.success, &surfaces, 4.5);
    colors.accent = contrast_safe_color(colors.accent, &surfaces, 4.5);
    colors.focus = contrast_safe_color(colors.focus, &surfaces, 3.0);
    colors
}

/// Weak-text alpha for a contrast level: egui's default at 0, fully opaque at 100.
pub fn weak_text_alpha(percent: u8) -> f32 {
    let t = f32::from(percent.min(CONTRAST_MAX)) / f32::from(CONTRAST_MAX);
    WEAK_TEXT_ALPHA + (1.0 - WEAK_TEXT_ALPHA) * t
}

/// Compose weak text over a surface, as egui's alpha blend does.
#[cfg(test)]
pub fn weak_text(text: Rgb, surface: Rgb, alpha: f32) -> Rgb {
    blend(surface, text, alpha.clamp(0.0, 1.0))
}

/// Pick the readable foreground (black or white) for an arbitrary fill color.
pub fn readable_on(fill: Rgb) -> Rgb {
    let offset = relative_luminance(fill) + 0.05;
    if 1.05 / offset >= offset / 0.05 {
        WHITE
    } else {
        BLACK
    }
}

/// WCAG 2.1 relative luminance, from 0.0 to 1.0.
pub fn relative_luminance(color: Rgb) -> f32 {
    // The input has only 256 possible channel values. Share the 1 KiB
    // conversion table across all themes and foreground comparisons.
    static LINEAR: std::sync::LazyLock<[f32; 256]> = std::sync::LazyLock::new(|| {
        std::array::from_fn(|i| {
            let channel = i as f32 / 255.0;
            if channel <= 0.04045 {
                channel / 12.92
            } else {
                ((channel + 0.055) / 1.055).powf(2.4)
            }
        })
    });
    let [r, g, b] = color.map(usize::from);
    let linear = &*LINEAR;
    0.2126 * linear[r] + 0.7152 * linear[g] + 0.0722 * linear[b]
}

/// WCAG 2.1 contrast ratio, from 1.0 to 21.0.
pub fn contrast_ratio(foreground: Rgb, background: Rgb) -> f32 {
    let foreground = relative_luminance(foreground);
    let background = relative_luminance(background);
    (foreground.max(background) + 0.05) / (foreground.min(background) + 0.05)
}

/// Whether some neutral gray keeps `minimum` contrast on every surface.
fn has_neutral_contrast(surfaces: &[Rgb], minimum: f32) -> bool {
    (0..=255).any(|channel| {
        let neutral = [channel, channel, channel];
        surfaces
            .iter()
            .copied()
            .all(|surface| contrast_ratio(neutral, surface) >= minimum)
    })
}

/// The color closest to `preferred` that keeps `minimum` contrast on every surface.
fn contrast_safe_color(preferred: Rgb, surfaces: &[Rgb], minimum: f32) -> Rgb {
    let passes = |color: Rgb| {
        surfaces
            .iter()
            .copied()
            .all(|surface| contrast_ratio(color, surface) >= minimum)
    };
    if passes(preferred) {
        return preferred;
    }

    let mut closest: Option<(u32, Rgb)> = None;
    for target in [BLACK, WHITE] {
        for step in 1..=64 {
            let amount = step as f32 / 64.0;
            let candidate = blend(preferred, target, amount);
            if passes(candidate) {
                let distance = color_distance(preferred, candidate);
                if closest.is_none_or(|(best, _)| distance < best) {
                    closest = Some((distance, candidate));
                }
                break;
            }
        }
    }
    if let Some((_, color)) = closest {
        return color;
    }

    for channel in 0..=255 {
        let candidate = [channel, channel, channel];
        if passes(candidate) {
            let distance = color_distance(preferred, candidate);
            if closest.is_none_or(|(best, _)| distance < best) {
                closest = Some((distance, candidate));
            }
        }
    }
    closest.map_or(preferred, |(_, color)| color)
}

/// Build distinct raised, hovered and active surfaces from the custom panel/background
/// luminance.
fn custom_surface_ladder(panel: Rgb, background: Rgb) -> [Rgb; 3] {
    let average_luminance = (relative_luminance(panel) + relative_luminance(background)) * 0.5;
    let target = if average_luminance < 0.5 {
        WHITE
    } else {
        BLACK
    };
    [
        blend(panel, target, 0.10),
        blend(panel, target, 0.18),
        blend(panel, target, 0.26),
    ]
}

/// Mix two colors by `amount` (0 keeps `from`, 1 gives `to`).
pub fn blend(from: Rgb, to: Rgb, amount: f32) -> Rgb {
    let amount = amount.clamp(0.0, 1.0);
    [
        blend_channel(from[0], to[0], amount),
        blend_channel(from[1], to[1], amount),
        blend_channel(from[2], to[2], amount),
    ]
}

fn blend_channel(from: u8, to: u8, amount: f32) -> u8 {
    (f32::from(from) + (f32::from(to) - f32::from(from)) * amount).round() as u8
}

fn color_distance(left: Rgb, right: Rgb) -> u32 {
    let square = |a: u8, b: u8| (i32::from(a) - i32::from(b)).unsigned_abs().pow(2);
    square(left[0], right[0]) + square(left[1], right[1]) + square(left[2], right[2])
}

#[cfg(test)]
mod tests {
    use super::*;

    /// WCAG 2.1 AA minimum for normal text.
    const AA_TEXT: f32 = 4.5;
    /// WCAG 2.1 AA minimum for large text, focus rings and other UI indicators.
    const AA_NON_TEXT: f32 = 3.0;
    /// The stricter text target this client already holds itself to.
    const PREFERRED_TEXT: f32 = 7.0;

    const LEVELS: [u8; 5] = [0, 25, 50, 75, 100];

    fn every_palette() -> impl Iterator<Item = (Preset, u8, Palette)> {
        Preset::ALL.into_iter().flat_map(|preset| {
            LEVELS
                .into_iter()
                .map(move |level| (preset, level, apply_contrast(palette(preset), level)))
        })
    }

    #[test]
    fn readable_text_is_the_stronger_pair_for_every_channel_and_extreme() {
        for v in 0..=255 {
            for a in [0, 127, 255] {
                for b in [0, 127, 255] {
                    for fill in [[v, a, b], [a, v, b], [a, b, v], [v; 3]] {
                        let chosen = contrast_ratio(readable_on(fill), fill);
                        assert!(chosen >= 4.5);
                        assert_eq!(
                            chosen,
                            contrast_ratio(WHITE, fill).max(contrast_ratio(BLACK, fill))
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn known_pairs_land_on_their_published_ratios() {
        // Black on white is the 21:1 maximum.
        let maximum = contrast_ratio(BLACK, WHITE);
        assert!(
            (maximum - 21.0).abs() < 0.01,
            "black on white was {maximum}"
        );

        // #767676 on white is 4.54:1, the lightest grey that passes AA text.
        let passing = contrast_ratio([0x76, 0x76, 0x76], WHITE);
        assert!(passing >= AA_TEXT, "#767676 on white was {passing}");

        // #777777 on white is 4.48:1, just under the AA text minimum.
        let failing = contrast_ratio([0x77, 0x77, 0x77], WHITE);
        assert!(failing < AA_TEXT, "#777777 on white was {failing}");
    }

    #[test]
    fn every_preset_and_contrast_level_keeps_aa_on_every_surface() {
        for (preset, level, colors) in every_palette() {
            let surfaces = colors.surfaces();
            for surface in surfaces {
                for (name, foreground, minimum) in [
                    ("text", colors.text, PREFERRED_TEXT),
                    ("muted text", colors.muted, AA_TEXT),
                    ("warning", colors.warning, AA_TEXT),
                    ("danger", colors.danger, AA_TEXT),
                    ("success", colors.success, AA_TEXT),
                    ("accent", colors.accent, AA_TEXT),
                    ("focus ring", colors.focus, AA_NON_TEXT),
                ] {
                    let ratio = contrast_ratio(foreground, surface);
                    assert!(
                        ratio >= minimum,
                        "{preset:?} at {level}%: {name} {ratio:.2}:1 on {surface:?} is below {minimum}:1"
                    );
                }
            }
            // The primary button draws the page color on the accent fill, and the hero
            // Play button picks black or white on it.
            let primary = contrast_ratio(colors.background, colors.accent);
            assert!(
                primary >= AA_TEXT,
                "{preset:?} at {level}%: page on accent was {primary:.2}:1"
            );
            let play = contrast_ratio(readable_on(colors.accent), colors.accent);
            assert!(
                play >= AA_TEXT,
                "{preset:?} at {level}%: play label on accent was {play:.2}:1"
            );
            // Selected rows draw the text color on the active fill.
            let selected = contrast_ratio(colors.text, colors.active);
            assert!(
                selected >= PREFERRED_TEXT,
                "{preset:?} at {level}%: text on active was {selected:.2}:1"
            );
        }
    }

    #[test]
    fn weak_text_reaches_full_opacity_at_the_high_contrast_preset() {
        assert!((weak_text_alpha(0) - WEAK_TEXT_ALPHA).abs() < f32::EPSILON);
        assert!((weak_text_alpha(100) - 1.0).abs() < f32::EPSILON);
        assert!(weak_text_alpha(50) > weak_text_alpha(25));

        for (preset, level, colors) in every_palette() {
            let alpha = weak_text_alpha(level);
            let surface = colors.panel;
            let effective = weak_text(colors.text, surface, alpha);
            let ratio = contrast_ratio(effective, surface);
            // Inactive controls are exempt from WCAG 1.4.3. The shipped Light
            // weak text is 4.43:1; the boost reaches AA immediately above zero
            // and keeps rising.
            let minimum = if level == 0 { 4.0 } else { AA_TEXT };
            assert!(
                ratio >= minimum,
                "{preset:?} at {level}%: weak text was {ratio:.2}:1"
            );
        }
    }

    #[test]
    fn raising_contrast_never_lowers_the_worst_pair() {
        for preset in Preset::ALL {
            let worst = |level: u8| {
                let colors = apply_contrast(palette(preset), level);
                colors
                    .surfaces()
                    .into_iter()
                    .flat_map(|surface| {
                        [
                            contrast_ratio(colors.text, surface),
                            contrast_ratio(colors.muted, surface),
                            contrast_ratio(colors.focus, surface),
                        ]
                    })
                    .fold(f32::INFINITY, f32::min)
            };
            let base = worst(0);
            for level in LEVELS {
                assert!(
                    worst(level) >= base,
                    "{preset:?} at {level}% lowered the worst pair below {base:.2}"
                );
            }
        }
    }

    #[test]
    fn extreme_levels_clamp_to_the_high_contrast_preset() {
        let preset = palette(Preset::JellyfinDark);
        assert_eq!(apply_contrast(preset, 255), apply_contrast(preset, 100));
    }

    #[test]
    fn custom_palettes_keep_aa_with_the_contrast_boost() {
        for (background, surface, accent) in [
            ([0, 0, 0], [255, 255, 255], [0, 255, 255]),
            ([255, 0, 0], [0, 0, 255], [255, 0, 255]),
            ([18, 28, 42], [38, 20, 48], [0, 200, 120]),
        ] {
            for level in LEVELS {
                let colors = palette_for_customization(
                    Preset::WarmDark,
                    CustomColors {
                        enabled: true,
                        accent: Some(accent),
                        background: Some(background),
                        surface: Some(surface),
                        contrast_percent: level,
                    },
                );
                for surface_color in colors.surfaces() {
                    for (name, foreground) in [
                        ("text", colors.text),
                        ("muted", colors.muted),
                        ("warning", colors.warning),
                        ("danger", colors.danger),
                        ("success", colors.success),
                        ("accent", colors.accent),
                    ] {
                        let ratio = contrast_ratio(foreground, surface_color);
                        assert!(
                            ratio >= AA_TEXT,
                            "{name} at {level}% on {surface_color:?} was {ratio:.2}:1"
                        );
                    }
                    let focus = contrast_ratio(colors.focus, surface_color);
                    assert!(
                        focus >= AA_NON_TEXT,
                        "focus at {level}% on {surface_color:?} was {focus:.2}:1"
                    );
                }
            }
        }
    }

    #[test]
    fn zero_contrast_is_exactly_the_shipped_palette() {
        for preset in Preset::ALL {
            assert_eq!(
                palette_for_customization(preset, CustomColors::default()),
                palette(preset)
            );
        }
    }

    #[test]
    fn success_keeps_aa_on_every_surface_across_presets() {
        for preset in Preset::ALL {
            let colors = palette(preset);
            for surface in colors.surfaces() {
                let ratio = contrast_ratio(colors.success, surface);
                assert!(
                    ratio >= AA_TEXT,
                    "{preset:?}: success {ratio:.2}:1 on {surface:?} is below {AA_TEXT}:1"
                );
            }
        }
    }
}
