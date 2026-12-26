use egui::{self, Color32, Stroke};
use kattri_settings::{GeneralSettings, ThemePreset};
use std::cell::RefCell;
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU32, Ordering};
use std::sync::{Arc, OnceLock};

mod contrast;
mod host;

thread_local! {
    static PALETTE_CACHE: RefCell<Option<(ThemePreset, CustomTheme, Palette)>> = const { RefCell::new(None) };
}

static CURRENT_PRESET: AtomicU8 = AtomicU8::new(0);
/// Last color scheme the window reported: 0 unknown, 1 dark, 2 light. An
/// unknown report never overwrites a known value, so a transient failed query
/// keeps the last theme.
static CURRENT_HOST_SCHEME: AtomicU8 = AtomicU8::new(0);
const NO_CUSTOM_COLOR: u32 = 0x0100_0000;
static CURRENT_CUSTOM_THEME_ENABLED: AtomicBool = AtomicBool::new(false);
static CURRENT_CUSTOM_ACCENT: AtomicU32 = AtomicU32::new(NO_CUSTOM_COLOR);
static CURRENT_CUSTOM_BACKGROUND: AtomicU32 = AtomicU32::new(NO_CUSTOM_COLOR);
static CURRENT_CUSTOM_SURFACE: AtomicU32 = AtomicU32::new(NO_CUSTOM_COLOR);
static CURRENT_CONTRAST_PERCENT: AtomicU8 = AtomicU8::new(0);

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct CustomTheme {
    enabled: bool,
    accent: Option<[u8; 3]>,
    background: Option<[u8; 3]>,
    surface: Option<[u8; 3]>,
    /// Contrast boost from 0 (shipped) to 100 (high contrast).
    contrast_percent: u8,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct ThemeCacheKey {
    requested: ThemePreset,
    resolved: ThemePreset,
    reduce_motion: bool,
    custom: CustomTheme,
}

fn pack_color(color: Option<[u8; 3]>) -> u32 {
    color.map_or(NO_CUSTOM_COLOR, |[r, g, b]| {
        (u32::from(r) << 16) | (u32::from(g) << 8) | u32::from(b)
    })
}

fn unpack_color(value: u32) -> Option<[u8; 3]> {
    (value != NO_CUSTOM_COLOR).then_some([
        ((value >> 16) & 0xff) as u8,
        ((value >> 8) & 0xff) as u8,
        (value & 0xff) as u8,
    ])
}

fn current_custom_theme() -> CustomTheme {
    CustomTheme {
        enabled: CURRENT_CUSTOM_THEME_ENABLED.load(Ordering::Relaxed),
        accent: unpack_color(CURRENT_CUSTOM_ACCENT.load(Ordering::Relaxed)),
        background: unpack_color(CURRENT_CUSTOM_BACKGROUND.load(Ordering::Relaxed)),
        surface: unpack_color(CURRENT_CUSTOM_SURFACE.load(Ordering::Relaxed)),
        contrast_percent: CURRENT_CONTRAST_PERCENT.load(Ordering::Relaxed),
    }
}

fn publish_custom_theme(custom: CustomTheme) {
    CURRENT_CUSTOM_THEME_ENABLED.store(custom.enabled, Ordering::Relaxed);
    CURRENT_CUSTOM_ACCENT.store(pack_color(custom.accent), Ordering::Relaxed);
    CURRENT_CUSTOM_BACKGROUND.store(pack_color(custom.background), Ordering::Relaxed);
    CURRENT_CUSTOM_SURFACE.store(pack_color(custom.surface), Ordering::Relaxed);
    CURRENT_CONTRAST_PERCENT.store(custom.contrast_percent, Ordering::Relaxed);
}

fn current_preset() -> ThemePreset {
    match CURRENT_PRESET.load(Ordering::Relaxed) {
        1 => ThemePreset::WarmDark,
        2 => ThemePreset::Light,
        _ => ThemePreset::JellyfinDark,
    }
}

/// The resolved preset currently drawn. Settings previews use this after a
/// choice changes so a `System` choice shows what the host will actually draw.
pub fn active_preset() -> ThemePreset {
    current_preset()
}

fn current_host_scheme() -> host::HostScheme {
    match CURRENT_HOST_SCHEME.load(Ordering::Relaxed) {
        1 => host::HostScheme::Dark,
        2 => host::HostScheme::Light,
        _ => host::HostScheme::Unknown,
    }
}

/// Remember the window's report. Unknown reports keep the last known scheme.
fn publish_host_scheme(scheme: host::HostScheme) {
    let value = match scheme {
        host::HostScheme::Unknown => return,
        host::HostScheme::Dark => 1,
        host::HostScheme::Light => 2,
    };
    CURRENT_HOST_SCHEME.store(value, Ordering::Relaxed);
}

fn host_scheme(ctx: &egui::Context) -> host::HostScheme {
    host::HostScheme::from_light(ctx.system_theme().map(|theme| theme == egui::Theme::Light))
}

fn store_preset(preset: ThemePreset) {
    let value = match preset {
        ThemePreset::WarmDark => 1,
        ThemePreset::Light => 2,
        // `System` is resolved against the host before it gets here.
        ThemePreset::JellyfinDark | ThemePreset::System => 0,
    };
    CURRENT_PRESET.store(value, Ordering::Relaxed);
}

/// Set the preset used by the existing shared palette and apply entry points.
///
/// `System` resolves against the last known host scheme; when the host has
/// never reported one, the current theme is kept.
pub fn set_current_preset(preset: ThemePreset) {
    store_preset(resolve_preset(
        preset,
        current_host_scheme(),
        current_preset(),
    ));
}

#[cfg(test)]
fn apply(ctx: &egui::Context, reduce_motion: bool) {
    apply_to_context(
        ctx,
        ThemePreset::JellyfinDark,
        reduce_motion,
        CustomTheme::default(),
        false,
    );
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Palette {
    pub background: Color32,
    pub panel: Color32,
    pub raised: Color32,
    /// Hovered control surface, distinct from `raised`.
    pub hover: Color32,
    /// Pressed/active control surface, distinct from `hover`.
    pub active: Color32,
    pub text: Color32,
    pub muted: Color32,
    pub accent: Color32,
    pub focus: Color32,
    pub divider: Color32,
    /// Warning copy that stays legible on this page.
    pub warning: Color32,
    /// Failure copy that stays legible on this page.
    pub danger: Color32,
    /// Success/online copy that stays legible on this page.
    pub success: Color32,
}

/// Shared corner radii, in points.
pub const RADIUS_CARD: f32 = 14.0;
pub const RADIUS_CONTROL: f32 = 10.0;
pub const RADIUS_PANEL: f32 = 16.0;
pub const RADIUS_OVERLAY: f32 = 12.0;

/// Shared spacing tokens, in points.
pub const SPACE_XS: f32 = 4.0;
pub const SPACE_SM: f32 = 8.0;
pub const SPACE_MD: f32 = 12.0;
pub const SPACE_LG: f32 = 16.0;
pub const SPACE_XL: f32 = 24.0;

/// Shared focus-ring stroke width.
pub const FOCUS_RING_WIDTH: f32 = 2.5;

/// Convert a point radius into egui's integer corner radius.
pub fn corner_radius(points: f32) -> egui::CornerRadius {
    egui::CornerRadius::same(points.round().clamp(0.0, 255.0) as u8)
}

/// Warning and failure copy on the interface pages.
#[cfg(test)]
const SELECTION_BLUE: Color32 = color(contrast::SELECTION_BLUE);
#[cfg(test)]
const HOVER_FILL: Color32 = color(contrast::HOVER_FILL);
/// Fill of text fields, a step above the page so an empty field is still visible.
pub const FIELD: Color32 = color(contrast::FIELD);
/// Hairline border of text fields and quiet controls.
const HAIRLINE: Color32 = color(contrast::HAIRLINE);

/// Type scale, in points. Body text is 14 pt so long settings pages stay readable from a
/// laptop's viewing distance.
const SMALL_SIZE: f32 = 11.5;
const BODY_SIZE: f32 = 14.0;
const HEADING_SIZE: f32 = 22.0;

pub fn palette() -> Palette {
    cached_palette(current_preset(), current_custom_theme())
}

/// The palette the app last applied, for chrome drawn outside the client's own draw pass (the
/// host's status bar and notices), which never sees the app's settings directly.
pub fn active_palette() -> Palette {
    cached_palette(current_preset(), current_custom_theme())
}

fn cached_palette(preset: ThemePreset, custom: CustomTheme) -> Palette {
    PALETTE_CACHE.with(|cache| {
        if let Some((cached_preset, cached_custom, palette)) = cache.borrow().as_ref()
            && *cached_preset == preset
            && *cached_custom == custom
        {
            return *palette;
        }
        let palette = palette_for_customization(preset, custom);
        *cache.borrow_mut() = Some((preset, custom, palette));
        palette
    })
}

/// Pick the readable foreground (black or white) for an arbitrary fill color.
pub fn readable_on(fill: Color32) -> Color32 {
    color(contrast::readable_on([fill.r(), fill.g(), fill.b()]))
}

/// Resolve a preset to the shared semantic palette.
pub fn palette_for(preset: ThemePreset) -> Palette {
    palette_from(contrast::palette(contrast::Preset::from(preset)))
}

impl From<ThemePreset> for contrast::Preset {
    fn from(preset: ThemePreset) -> Self {
        match preset {
            // A palette lookup has no host context; the apply path resolves
            // `System` before it gets here.
            ThemePreset::JellyfinDark | ThemePreset::System => Self::JellyfinDark,
            ThemePreset::WarmDark => Self::WarmDark,
            ThemePreset::Light => Self::Light,
        }
    }
}

/// Convert the tested, egui-free palette into the client's egui colors.
fn palette_from(colors: contrast::Palette) -> Palette {
    Palette {
        background: color(colors.background),
        panel: color(colors.panel),
        raised: color(colors.raised),
        hover: color(colors.hover),
        active: color(colors.active),
        text: color(colors.text),
        muted: color(colors.muted),
        accent: color(colors.accent),
        focus: color(colors.focus),
        divider: color(colors.divider),
        warning: color(colors.warning),
        danger: color(colors.danger),
        success: color(colors.success),
    }
}

/// Resolve optional profile colors and the contrast boost without touching the shared active
/// palette.
fn palette_for_customization(preset: ThemePreset, custom: CustomTheme) -> Palette {
    palette_from(contrast::palette_for_customization(
        preset.into(),
        contrast::CustomColors {
            enabled: custom.enabled,
            accent: custom.accent,
            background: custom.background,
            surface: custom.surface,
            contrast_percent: custom.contrast_percent,
        },
    ))
}

/// Open-licensed interface font.
const UI_FONT: &[u8] = include_bytes!("../../../assets/fonts/Inter.ttf");

/// Install Inter, egui's proportional font, and the small system fallbacks used for Arabic,
/// Hebrew, Cyrillic and symbols. Large CJK font collections load lazily when server text needs
/// them instead of retaining 20+ MiB at every startup.
pub fn install_fonts(ctx: &egui::Context) {
    install_fonts_with(ctx, false);
}

fn install_fonts_with(ctx: &egui::Context, include_large: bool) {
    let mut fonts = egui::FontDefinitions::default();
    fonts.font_data.insert(
        "inter".to_owned(),
        Arc::new(egui::FontData::from_static(UI_FONT)),
    );
    let monospace = fonts
        .families
        .get(&egui::FontFamily::Monospace)
        .and_then(|family| family.first().cloned());
    if let Some(proportional) = fonts.families.get_mut(&egui::FontFamily::Proportional) {
        proportional.insert(0, "inter".to_owned());
        if let Some(fallback) = monospace
            && !proportional.contains(&fallback)
        {
            proportional.push(fallback);
        }
    }
    install_system_fallback_fonts(&mut fonts, false);
    if include_large {
        install_system_fallback_fonts(&mut fonts, true);
    }
    ctx.set_fonts(fonts);
}

static LARGE_FALLBACKS_ENABLED: AtomicBool = AtomicBool::new(false);

/// Whether the large CJK fallback set has been installed for this process.
pub fn large_fallback_fonts_enabled() -> bool {
    LARGE_FALLBACKS_ENABLED.load(Ordering::Acquire)
}

/// True when `text` contains script ranges normally covered by the large CJK font
/// collections (Han, Hiragana, Katakana, Hangul, compatibility and extension blocks).
pub fn needs_large_fallback(text: &str) -> bool {
    text.chars().any(|character| {
        matches!(
            character as u32,
            0x1100..=0x11FF
                | 0x2E80..=0x2FFF
                | 0x3000..=0x30FF
                | 0x3100..=0x31FF
                | 0x3200..=0x9FFF
                | 0xA960..=0xA97F
                | 0xAC00..=0xD7AF
                | 0xF900..=0xFAFF
                | 0xFE30..=0xFE4F
                | 0xFF00..=0xFFEF
                | 0x20000..=0x2FA1F
        )
    })
}

/// Retain the chosen large fallback fonts once, when the UI first displays CJK text.
/// Reinstalling the font definitions resets egui's glyph atlas once; subsequent calls are no-ops.
pub fn install_large_fallback_fonts(ctx: &egui::Context) -> bool {
    if LARGE_FALLBACKS_ENABLED.swap(true, Ordering::AcqRel) {
        return false;
    }
    install_fonts_with(ctx, true);
    true
}

fn install_system_fallback_fonts(fonts: &mut egui::FontDefinitions, large: bool) {
    for (key, font_data) in system_fallback_fonts(large) {
        fonts.font_data.insert(key.clone(), Arc::clone(font_data));
        // Latin/Arabic fonts must not crowd out CJK or symbol fallbacks, and monospace text
        // needs the same fallback coverage as proportional text.
        for family in [egui::FontFamily::Proportional, egui::FontFamily::Monospace] {
            if let Some(fonts_in_family) = fonts.families.get_mut(&family)
                && !fonts_in_family.contains(key)
            {
                fonts_in_family.push(key.clone());
            }
        }
    }
}

fn system_fallback_fonts(large: bool) -> &'static Vec<(String, Arc<egui::FontData>)> {
    static SMALL: OnceLock<Vec<(String, Arc<egui::FontData>)>> = OnceLock::new();
    static LARGE: OnceLock<Vec<(String, Arc<egui::FontData>)>> = OnceLock::new();
    if large {
        LARGE.get_or_init(|| load_fallback_fonts(true))
    } else {
        SMALL.get_or_init(|| load_fallback_fonts(false))
    }
}

fn load_fallback_fonts(large: bool) -> Vec<(String, Arc<egui::FontData>)> {
    const MAX_FALLBACK_FONT_BYTES: u64 = 24 * 1024 * 1024;
    /// Font collections above this size are treated as CJK/large fallbacks and loaded on demand.
    const SMALL_FONT_LIMIT_BYTES: u64 = 4 * 1024 * 1024;
    const MAX_SMALL_TOTAL_BYTES: u64 = 4 * 1024 * 1024;
    const MAX_LARGE_TOTAL_BYTES: u64 = 24 * 1024 * 1024;
    #[cfg(target_os = "windows")]
    let candidates: &[&str] = &[
        r"C:\Windows\Fonts\tahoma.ttf",
        r"C:\Windows\Fonts\segoeui.ttf",
        r"C:\Windows\Fonts\msyh.ttc",
        r"C:\Windows\Fonts\YuGothR.ttc",
    ];
    #[cfg(target_os = "macos")]
    let candidates: &[&str] = &[
        "/System/Library/Fonts/SFArabic.ttf",
        "/System/Library/Fonts/Supplemental/Arial.ttf",
        "/System/Library/Fonts/PingFang.ttc",
        "/System/Library/Fonts/Hiragino Sans GB.ttc",
    ];
    #[cfg(target_os = "android")]
    let candidates: &[&str] = &[
        "/system/fonts/NotoSansArabic-Regular.ttf",
        // Android 12+ ships NotoNaskhArabic rather than NotoSansArabic.
        "/system/fonts/NotoNaskhArabic-Regular.ttf",
        "/system/fonts/NotoSansCJK-Regular.ttc",
        "/system/fonts/Roboto-Regular.ttf",
    ];
    #[cfg(all(unix, not(any(target_os = "macos", target_os = "android"))))]
    let candidates: &[&str] = &[
        "/usr/share/fonts/truetype/noto/NotoSansArabic-Regular.ttf",
        "/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf",
        "/usr/share/fonts/opentype/noto/NotoSansCJK-Regular.ttc",
    ];
    #[cfg(not(any(target_os = "windows", unix)))]
    let candidates: &[&str] = &[];

    let mut loaded = Vec::new();
    let mut total_bytes = 0_u64;
    let (total_limit, per_font_limit) = if large {
        (MAX_LARGE_TOTAL_BYTES, MAX_FALLBACK_FONT_BYTES)
    } else {
        (MAX_SMALL_TOTAL_BYTES, SMALL_FONT_LIMIT_BYTES)
    };
    for (idx, path) in candidates.iter().enumerate() {
        let Ok(meta) = std::fs::metadata(path) else {
            continue;
        };
        if meta.len() == 0
            || meta.len() > per_font_limit
            || total_bytes.saturating_add(meta.len()) > total_limit
        {
            continue;
        }
        if large != (meta.len() > SMALL_FONT_LIMIT_BYTES) {
            continue;
        }
        let Ok(bytes) = std::fs::read(path) else {
            continue;
        };
        total_bytes = total_bytes.saturating_add(meta.len());
        loaded.push((
            format!("sys_fallback_{idx}"),
            Arc::new(egui::FontData::from_owned(bytes)),
        ));
    }
    loaded
}

/// Apply the active profile's General settings, including its optional theme colors.
pub fn apply_with_general_settings(ctx: &egui::Context, general: &GeneralSettings) {
    apply_with_custom_theme(
        ctx,
        general.theme_preset,
        kattri_platform::appearance::reduce_motion(general.reduce_motion),
        CustomTheme {
            enabled: general.custom_theme_enabled,
            accent: general.custom_accent,
            background: general.custom_background,
            surface: general.custom_surface,
            contrast_percent: u8::try_from(general.contrast_level().percent()).unwrap_or(100),
        },
    );
}

fn apply_with_custom_theme(
    ctx: &egui::Context,
    requested: ThemePreset,
    reduce_motion: bool,
    custom: CustomTheme,
) {
    apply_to_context(ctx, requested, reduce_motion, custom, true);
}

fn apply_to_context(
    ctx: &egui::Context,
    requested: ThemePreset,
    reduce_motion: bool,
    custom: CustomTheme,
    publish_active: bool,
) {
    let reported = host_scheme(ctx);
    // Once a scheme is known, an unknown report keeps it instead of flipping.
    let host = if reported == host::HostScheme::Unknown && publish_active {
        current_host_scheme()
    } else {
        reported
    };
    let last = if publish_active {
        current_preset()
    } else {
        ThemePreset::JellyfinDark
    };
    let preset = resolve_preset(requested, host, last);
    if publish_active {
        publish_host_scheme(reported);
        store_preset(preset);
        publish_custom_theme(custom);
    }
    // The whole style is rebuilt only when its key changes. The draw loop calls this before each
    // pass, so unchanged colors and accessibility flags must not trigger another style update.
    let applied = egui::Id::unique("kattri-theme-applied");
    let wanted = ThemeCacheKey {
        requested,
        resolved: preset,
        reduce_motion,
        custom,
    };
    if ctx.data(|data| data.get_temp::<ThemeCacheKey>(applied)) == Some(wanted) {
        return;
    }
    ctx.data_mut(|data| data.insert_temp(applied, wanted));
    let colors = palette_for_customization(preset, custom);
    let custom_surfaces =
        custom.enabled && (custom.background.is_some() || custom.surface.is_some());
    let light_mode = preset == ThemePreset::Light;
    ctx.set_theme(if requested == ThemePreset::System {
        // Let egui keep the native window following the OS, so ThemeChanged
        // stays live. The resolved style is pinned by `fallback_theme` below.
        egui::ThemePreference::System
    } else if light_mode {
        egui::ThemePreference::Light
    } else {
        egui::ThemePreference::Dark
    });
    if requested == ThemePreset::System {
        ctx.options_mut(|options| {
            options.fallback_theme = if light_mode {
                egui::Theme::Light
            } else {
                egui::Theme::Dark
            };
        });
    }
    ctx.global_style_mut(|style| {
        let hover_fill = colors.hover;
        let active_fill = colors.active;
        let light_surfaces = light_mode || relative_luminance(colors.panel) >= 0.35;
        style.visuals = if light_mode {
            egui::Visuals::light()
        } else {
            egui::Visuals::dark()
        };
        // Disabled and secondary copy fades toward the surface at the shipped alpha; the
        // contrast boost makes it opaque again.
        style.visuals.weak_text_alpha = contrast::weak_text_alpha(custom.contrast_percent);
        style.visuals.panel_fill = colors.background;
        style.visuals.window_fill = if custom_surfaces {
            Color32::from_rgba_unmultiplied(
                colors.panel.r(),
                colors.panel.g(),
                colors.panel.b(),
                242,
            )
        } else if preset == ThemePreset::WarmDark {
            Color32::from_rgba_unmultiplied(0x27, 0x1B, 0x16, 242)
        } else if light_mode {
            // Follow the softened light panel instead of a hard-coded near-white window fill.
            Color32::from_rgba_unmultiplied(
                colors.panel.r(),
                colors.panel.g(),
                colors.panel.b(),
                248,
            )
        } else {
            Color32::from_rgba_unmultiplied(24, 26, 32, 242)
        };
        style.visuals.window_stroke = Stroke::new(1.0, colors.divider);
        style.visuals.popup_shadow = egui::epaint::Shadow {
            offset: [0, 8],
            blur: 20,
            spread: 0,
            color: Color32::from_black_alpha(if light_surfaces { 48 } else { 140 }),
        };
        style.visuals.window_shadow = style.visuals.popup_shadow;
        style.visuals.extreme_bg_color = colors.background;
        style.visuals.text_edit_bg_color = Some(if custom_surfaces {
            colors.panel
        } else if preset == ThemePreset::WarmDark {
            Color32::from_rgb(0x30, 0x22, 0x1B)
        } else if light_mode {
            colors.panel
        } else {
            FIELD
        });
        style.visuals.faint_bg_color = colors.panel;
        // A global text override would mask the dark foreground on blue active controls.
        style.visuals.override_text_color = None;
        style.visuals.selection.bg_fill = active_fill;
        style.visuals.selection.stroke = Stroke::new(1.0, colors.text);
        style.visuals.widgets.noninteractive.bg_fill = colors.panel;
        style.visuals.widgets.noninteractive.weak_bg_fill = colors.panel;
        style.visuals.widgets.noninteractive.fg_stroke.color = colors.text;
        style.visuals.widgets.inactive.bg_fill = colors.raised;
        style.visuals.widgets.inactive.weak_bg_fill = colors.raised;
        style.visuals.widgets.inactive.fg_stroke.color = colors.text;
        // A hairline outlines text fields and checkboxes, which otherwise vanish on the page.
        style.visuals.widgets.inactive.bg_stroke = Stroke::new(
            1.0,
            if light_surfaces {
                colors.divider
            } else {
                HAIRLINE
            },
        );
        style.visuals.widgets.hovered.bg_fill = hover_fill;
        style.visuals.widgets.hovered.weak_bg_fill = hover_fill;
        style.visuals.widgets.hovered.fg_stroke.color = colors.text;
        // egui draws `strong()` text, and the text of a pressed widget, in this foreground, so it
        // must be light. Pressed widgets get a mid-grey fill (a deep blue in high contrast).
        style.visuals.widgets.active.bg_fill = active_fill;
        style.visuals.widgets.active.weak_bg_fill = active_fill;
        style.visuals.widgets.active.fg_stroke.color = colors.text;
        // egui 0.36 resolves keyboard-focused widgets through the active visual state.
        style.visuals.widgets.active.bg_stroke = Stroke::new(FOCUS_RING_WIDTH, colors.focus);
        style.visuals.widgets.open.bg_fill = hover_fill;
        style.visuals.widgets.open.weak_bg_fill = hover_fill;
        style.visuals.widgets.open.fg_stroke = Stroke::new(1.0, colors.text);
        style.visuals.widgets.open.bg_stroke = Stroke::new(1.0, colors.divider);
        let control_radius = corner_radius(RADIUS_CONTROL);
        style.visuals.widgets.noninteractive.corner_radius = control_radius;
        style.visuals.widgets.inactive.corner_radius = control_radius;
        style.visuals.widgets.hovered.corner_radius = control_radius;
        style.visuals.widgets.active.corner_radius = control_radius;
        style.visuals.widgets.open.corner_radius = control_radius;
        style.visuals.window_corner_radius = corner_radius(RADIUS_PANEL);
        style.visuals.menu_corner_radius = corner_radius(RADIUS_CARD);
        style.spacing.item_spacing = egui::vec2(14.0, 10.0);
        style.spacing.button_padding = egui::vec2(14.0, 7.0);
        style.spacing.interact_size.y = 30.0;
        let mut scroll = egui::style::ScrollStyle::thin();
        scroll.bar_width = 8.0;
        scroll.floating_width = 4.0;
        scroll.floating_allocated_width = 4.0;
        scroll.bar_inner_margin = 2.0;
        scroll.bar_outer_margin = 2.0;
        scroll.handle_min_length = 28.0;
        scroll.foreground_color = false;
        scroll.dormant_background_opacity = 0.0;
        scroll.active_background_opacity = 0.0;
        scroll.interact_background_opacity = 0.35;
        scroll.dormant_handle_opacity = 0.55;
        scroll.active_handle_opacity = 0.8;
        scroll.interact_handle_opacity = 0.95;
        style.spacing.scroll = scroll;
        // Sliders fill the track up to the handle, as system controls do.
        style.visuals.slider_trailing_fill = true;
        style.spacing.slider_width = 200.0;
        for (text_style, size) in [
            (egui::TextStyle::Small, SMALL_SIZE),
            (egui::TextStyle::Body, BODY_SIZE),
            (egui::TextStyle::Button, BODY_SIZE),
            (egui::TextStyle::Heading, HEADING_SIZE),
        ] {
            if let Some(font) = style.text_styles.get_mut(&text_style) {
                font.size = size;
            }
        }
        style.animation_time = if reduce_motion { 0.0 } else { 0.12 };
    });
}

/// Resolve a saved preset against the host color scheme. Only `System` follows the host;
/// explicit choices stay pinned. An unknown host preference keeps `last`, the previously
/// drawn theme, so a failed query does not flip the interface.
fn resolve_preset(preset: ThemePreset, host: host::HostScheme, last: ThemePreset) -> ThemePreset {
    let requested = match preset {
        ThemePreset::JellyfinDark => host::Requested::JellyfinDark,
        ThemePreset::WarmDark => host::Requested::WarmDark,
        ThemePreset::Light => host::Requested::Light,
        ThemePreset::System => host::Requested::System,
    };
    let last = match last {
        ThemePreset::WarmDark => host::Resolved::WarmDark,
        ThemePreset::Light => host::Resolved::Light,
        ThemePreset::JellyfinDark | ThemePreset::System => host::Resolved::JellyfinDark,
    };
    match host::resolve(requested, host, last) {
        host::Resolved::JellyfinDark => ThemePreset::JellyfinDark,
        host::Resolved::WarmDark => ThemePreset::WarmDark,
        host::Resolved::Light => ThemePreset::Light,
    }
}

/// Scale the whole interface to the chosen factor. egui composes this with the display's DPI
/// scale (`pixels_per_point = native * zoom`), and repaints only when the factor changes.
#[cfg(any(test, not(target_os = "android")))]
pub fn apply_interface_scale(ctx: &egui::Context, scale: kattri_settings::InterfaceScale) {
    let factor = scale.get();
    if (ctx.zoom_factor() - factor).abs() > f32::EPSILON {
        ctx.set_zoom_factor(factor);
    }
}

pub const fn color(rgb: [u8; 3]) -> Color32 {
    Color32::from_rgb(rgb[0], rgb[1], rgb[2])
}

/// WCAG 2.1 relative luminance, from 0.0 to 1.0.
fn relative_luminance(color: Color32) -> f32 {
    contrast::relative_luminance([color.r(), color.g(), color.b()])
}

/// WCAG 2.1 contrast ratio, from 1.0 to 21.0.
#[cfg(test)]
fn contrast_ratio(foreground: Color32, background: Color32) -> f32 {
    contrast::contrast_ratio(
        [foreground.r(), foreground.g(), foreground.b()],
        [background.r(), background.g(), background.b()],
    )
}

/// WCAG 2.1 AA minimum for normal text.
#[cfg(test)]
const AA_TEXT_MIN: f32 = 4.5;

/// WCAG 2.1 AA minimum for a non-text focus indicator.
#[cfg(test)]
const AA_NON_TEXT_MIN: f32 = 3.0;

/// The text and focus pairs of the default (not high-contrast) theme, each with its AA minimum.
#[cfg(test)]
fn default_theme_pairs() -> Vec<(&'static str, Color32, Color32, f32)> {
    let colors = palette_for(ThemePreset::JellyfinDark);
    vec![
        (
            "text on background",
            colors.text,
            colors.background,
            AA_TEXT_MIN,
        ),
        ("text on panel", colors.text, colors.panel, AA_TEXT_MIN),
        ("text on raised", colors.text, colors.raised, AA_TEXT_MIN),
        (
            "muted text on background",
            colors.muted,
            colors.background,
            AA_TEXT_MIN,
        ),
        (
            "muted text on panel",
            colors.muted,
            colors.panel,
            AA_TEXT_MIN,
        ),
        (
            "muted text on raised",
            colors.muted,
            colors.raised,
            AA_TEXT_MIN,
        ),
        (
            "text on hovered control",
            colors.text,
            HOVER_FILL,
            AA_TEXT_MIN,
        ),
        (
            "background on accent (active control)",
            colors.background,
            colors.accent,
            AA_TEXT_MIN,
        ),
        (
            "focus ring on background",
            colors.focus,
            colors.background,
            AA_NON_TEXT_MIN,
        ),
        (
            "focus ring on panel",
            colors.focus,
            colors.panel,
            AA_NON_TEXT_MIN,
        ),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn contrast_ratio_passes_and_fails_known_pairs() {
        // Black on white is the 21:1 maximum.
        let maximum = contrast_ratio(Color32::BLACK, Color32::WHITE);
        assert!(
            (maximum - 21.0).abs() < 0.01,
            "black on white was {maximum}"
        );

        // #767676 on white is 4.54:1, the lightest grey that passes AA text.
        let passing = contrast_ratio(Color32::from_rgb(0x76, 0x76, 0x76), Color32::WHITE);
        assert!(passing >= AA_TEXT_MIN, "#767676 on white was {passing}");

        // #777777 on white is 4.48:1, just under the AA text minimum.
        let failing = contrast_ratio(Color32::from_rgb(0x77, 0x77, 0x77), Color32::WHITE);
        assert!(failing < AA_TEXT_MIN, "#777777 on white was {failing}");
    }

    #[test]
    fn default_theme_text_and_focus_pairs_meet_wcag_aa() {
        for (name, foreground, background, minimum) in default_theme_pairs() {
            let ratio = contrast_ratio(foreground, background);
            assert!(
                ratio >= minimum,
                "{name}: {ratio:.2}:1 is below the {minimum}:1 minimum"
            );
        }
    }

    #[test]
    fn palette_text_and_focus_keep_contrast_on_each_surface() {
        {
            let colors = palette_for(ThemePreset::JellyfinDark);
            for surface in [
                colors.background,
                colors.panel,
                colors.raised,
                colors.hover,
                colors.active,
            ] {
                assert!(contrast_ratio(colors.text, surface) >= 7.0);
                assert!(contrast_ratio(colors.muted, surface) >= 4.5);
                assert!(contrast_ratio(colors.focus, surface) >= 3.0);
            }
            assert!(contrast_ratio(colors.background, colors.accent) >= 4.5);
            assert!(contrast_ratio(colors.text, SELECTION_BLUE) >= 4.5);
        }
    }

    #[test]
    fn apply_styles_scrollbars_with_the_thin_palette_scroll_style() {
        let ctx = egui::Context::default();
        apply(&ctx, false);
        let style = ctx.style_of(egui::Theme::Dark);
        let scroll = style.spacing.scroll;
        assert!(scroll.floating);
        assert_eq!(scroll.bar_width, 8.0);
        assert_eq!(scroll.floating_width, 4.0);
        assert!(!scroll.foreground_color);
        assert_eq!(scroll.dormant_handle_opacity, 0.55);
        assert_eq!(style.visuals.widgets.hovered.bg_fill, HOVER_FILL);
        assert_eq!(style.visuals.widgets.active.bg_fill, SELECTION_BLUE);
    }

    #[test]
    fn palette_uses_apple_tv_surfaces_and_white_focus() {
        {
            let colors = palette_for(ThemePreset::JellyfinDark);
            assert_eq!(colors.background, Color32::from_rgb(0x0A, 0x0A, 0x0C));
            assert_eq!(colors.panel, Color32::from_rgb(0x15, 0x15, 0x17));
            assert_eq!(colors.focus, Color32::WHITE);
        }

        // The theme selects with a near-white accent.
        assert_eq!(
            palette_for(ThemePreset::JellyfinDark).accent,
            Color32::from_rgb(0xF5, 0xF5, 0xF7)
        );
    }

    #[test]
    fn apply_uses_consistent_widget_geometry_and_motion_setting() {
        let ctx = egui::Context::default();
        apply(&ctx, true);
        let style = ctx.style_of(egui::Theme::Dark);

        assert_eq!(style.visuals.override_text_color, None);
        assert_eq!(
            style.visuals.text_color(),
            palette_for(ThemePreset::JellyfinDark).text
        );
        assert!(
            contrast_ratio(
                style.visuals.selection.stroke.color,
                style.visuals.selection.bg_fill
            ) >= AA_TEXT_MIN
        );
        assert!(
            contrast_ratio(
                style.visuals.widgets.active.fg_stroke.color,
                style.visuals.widgets.active.bg_fill,
            ) >= 4.5
        );

        assert_eq!(style.spacing.item_spacing, egui::vec2(14.0, 10.0));
        assert_eq!(style.spacing.button_padding, egui::vec2(14.0, 7.0));
        assert_eq!(
            style.visuals.widgets.inactive.corner_radius,
            egui::CornerRadius::same(10)
        );
        assert_eq!(
            style.visuals.widgets.hovered.corner_radius,
            egui::CornerRadius::same(10)
        );
        assert_eq!(
            style.visuals.widgets.active.corner_radius,
            egui::CornerRadius::same(10)
        );
        assert_eq!(style.animation_time, 0.0);
        assert_eq!(style.visuals.text_edit_bg_color(), FIELD);
        assert_eq!(
            style
                .text_styles
                .get(&egui::TextStyle::Body)
                .map(|f| f.size),
            Some(BODY_SIZE)
        );
    }

    #[test]
    fn the_style_is_rebuilt_only_when_the_flags_change() {
        let ctx = egui::Context::default();
        apply(&ctx, false);

        // A marker the theme would overwrite: the second call with the same flags must leave it
        // alone, which is how the per-frame rebuild is skipped.
        ctx.global_style_mut(|style| style.spacing.item_spacing = egui::vec2(1.0, 1.0));
        apply(&ctx, false);
        assert_eq!(
            ctx.style_of(egui::Theme::Dark).spacing.item_spacing,
            egui::vec2(1.0, 1.0),
            "unchanged flags skip the rebuild"
        );

        // A flag change rebuilds the whole style, marker included.
        apply(&ctx, true);
        assert_eq!(
            ctx.style_of(egui::Theme::Dark).spacing.item_spacing,
            egui::vec2(14.0, 10.0)
        );
    }

    #[test]
    fn the_style_cache_tracks_custom_colors_and_skips_unchanged_colors() {
        let ctx = egui::Context::default();
        let mut custom = CustomTheme {
            enabled: true,
            background: Some([18, 28, 42]),
            ..CustomTheme::default()
        };
        let apply_custom = |custom| {
            apply_to_context(&ctx, ThemePreset::JellyfinDark, false, custom, false);
        };
        apply_custom(custom);
        assert_eq!(
            ctx.style_of(egui::Theme::Dark).visuals.panel_fill,
            Color32::from_rgb(18, 28, 42)
        );

        ctx.global_style_mut(|style| style.spacing.item_spacing = egui::vec2(1.0, 1.0));
        apply_custom(custom);
        assert_eq!(
            ctx.style_of(egui::Theme::Dark).spacing.item_spacing,
            egui::vec2(1.0, 1.0),
            "unchanged colors skip the rebuild"
        );

        custom.background = Some([38, 20, 48]);
        apply_custom(custom);
        assert_eq!(
            ctx.style_of(egui::Theme::Dark).visuals.panel_fill,
            Color32::from_rgb(38, 20, 48)
        );
        assert_eq!(
            ctx.style_of(egui::Theme::Dark).spacing.item_spacing,
            egui::vec2(14.0, 10.0),
            "a color change rebuilds the style"
        );
    }

    #[test]
    fn the_interface_scale_sets_the_zoom_factor() {
        use kattri_settings::InterfaceScale;
        let ctx = egui::Context::default();
        for scale in [
            InterfaceScale::MIN,
            InterfaceScale::STANDARD,
            InterfaceScale::new(1.31),
            InterfaceScale::TEN_FOOT,
        ] {
            apply_interface_scale(&ctx, scale);
            // egui applies a new zoom factor at the start of the next frame.
            let mut output = ctx.run_ui(egui::RawInput::default(), |_| {});
            output.textures_delta.clear();
            assert_eq!(ctx.zoom_factor(), scale.get());
        }
    }

    #[test]
    fn every_preset_keeps_text_and_focus_contrast_on_its_surfaces() {
        for preset in [
            ThemePreset::JellyfinDark,
            ThemePreset::WarmDark,
            ThemePreset::Light,
            ThemePreset::System,
        ] {
            let colors = palette_for(preset);
            for surface in [
                colors.background,
                colors.panel,
                colors.raised,
                colors.hover,
                colors.active,
            ] {
                assert!(
                    contrast_ratio(colors.text, surface) >= 7.0,
                    "{preset:?} text is below 7:1 on {surface:?}"
                );
                assert!(
                    contrast_ratio(colors.muted, surface) >= AA_TEXT_MIN,
                    "{preset:?} muted text is below AA on {surface:?}"
                );
                assert!(
                    contrast_ratio(colors.focus, surface) >= 3.0,
                    "{preset:?} focus ring is below 3:1 on {surface:?}"
                );
                assert!(
                    contrast_ratio(colors.danger, surface) >= AA_TEXT_MIN,
                    "{preset:?} failure copy is below AA on {surface:?}"
                );
                assert!(
                    contrast_ratio(colors.warning, surface) >= AA_TEXT_MIN,
                    "{preset:?} warning copy is below AA on {surface:?}"
                );
                assert!(
                    contrast_ratio(colors.accent, surface) >= AA_TEXT_MIN,
                    "{preset:?} accent is below AA on {surface:?}"
                );
            }
        }
    }

    #[test]
    fn presets_have_distinct_surfaces() {
        let dark = palette_for(ThemePreset::JellyfinDark);
        let warm = palette_for(ThemePreset::WarmDark);
        assert_ne!(dark.background, warm.background);
        assert_ne!(dark.accent, warm.accent);
        assert_eq!(dark.focus, Color32::WHITE);
    }

    fn assert_custom_palette_contrast(colors: Palette) {
        let surfaces = [
            colors.background,
            colors.panel,
            colors.raised,
            colors.hover,
            colors.active,
        ];
        for surface in surfaces {
            assert!(contrast_ratio(colors.text, surface) >= AA_TEXT_MIN);
            assert!(contrast_ratio(colors.muted, surface) >= AA_TEXT_MIN);
            assert!(contrast_ratio(colors.warning, surface) >= AA_TEXT_MIN);
            assert!(contrast_ratio(colors.danger, surface) >= AA_TEXT_MIN);
            assert!(contrast_ratio(colors.focus, surface) >= AA_NON_TEXT_MIN);
            assert!(contrast_ratio(colors.accent, surface) >= AA_TEXT_MIN);
        }
        assert!(contrast_ratio(colors.background, colors.accent) >= AA_TEXT_MIN);
    }

    #[test]
    fn disabled_custom_theme_preserves_each_preset_exactly() {
        for preset in [
            ThemePreset::JellyfinDark,
            ThemePreset::WarmDark,
            ThemePreset::Light,
            ThemePreset::System,
        ] {
            assert_eq!(
                palette_for_customization(
                    preset,
                    CustomTheme {
                        enabled: false,
                        accent: Some([255, 0, 255]),
                        background: Some([255, 255, 255]),
                        surface: Some([0, 0, 0]),
                        ..CustomTheme::default()
                    },
                ),
                palette_for(preset)
            );
        }
    }

    #[test]
    fn custom_palette_keeps_contrast_for_black_white_and_saturated_choices() {
        let black_and_white = palette_for_customization(
            ThemePreset::JellyfinDark,
            CustomTheme {
                enabled: true,
                accent: Some([0, 255, 255]),
                background: Some([0, 0, 0]),
                surface: Some([255, 255, 255]),
                ..CustomTheme::default()
            },
        );
        assert_eq!(black_and_white.background, Color32::BLACK);
        assert_eq!(black_and_white.panel, Color32::WHITE);
        assert_custom_palette_contrast(black_and_white);

        let saturated = palette_for_customization(
            ThemePreset::WarmDark,
            CustomTheme {
                enabled: true,
                accent: Some([255, 0, 255]),
                background: Some([255, 0, 0]),
                surface: Some([0, 0, 255]),
                ..CustomTheme::default()
            },
        );
        assert_eq!(saturated.background, Color32::from_rgb(255, 0, 0));
        assert_eq!(saturated.panel, saturated.background);
        assert_custom_palette_contrast(saturated);
    }

    #[test]
    fn light_and_dark_presets_keep_accessible_contrast() {
        let light = palette_for(ThemePreset::Light);
        assert!(contrast_ratio(light.text, light.background) >= 4.5);
        assert!(contrast_ratio(light.text, light.panel) >= 4.5);
        assert!(contrast_ratio(light.muted, light.background) >= 4.5);

        let ctx = egui::Context::default();
        let mut out = ctx.run_ui(egui::RawInput::default(), |ui| {
            apply_to_context(
                ui.ctx(),
                ThemePreset::Light,
                true,
                CustomTheme::default(),
                false,
            );
            assert!(!ui.ctx().global_style().visuals.dark_mode);
        });
        out.textures_delta.clear();
    }

    #[test]
    fn custom_surfaces_get_distinct_visible_hover_and_active_shades() {
        for background in [[18, 28, 42], [236, 240, 246]] {
            let palette = palette_for_customization(
                ThemePreset::JellyfinDark,
                CustomTheme {
                    enabled: true,
                    background: Some(background),
                    ..CustomTheme::default()
                },
            );
            assert_ne!(palette.raised, palette.panel);
            assert_ne!(palette.hover, palette.raised);
            assert_ne!(palette.active, palette.hover);

            let ctx = egui::Context::default();
            let mut out = ctx.run_ui(egui::RawInput::default(), |ui| {
                apply_to_context(
                    ui.ctx(),
                    ThemePreset::JellyfinDark,
                    true,
                    CustomTheme {
                        enabled: true,
                        background: Some(background),
                        surface: None,
                        accent: None,
                        ..CustomTheme::default()
                    },
                    false,
                );
                let style = ui.ctx().global_style();
                assert_eq!(style.visuals.widgets.inactive.bg_fill, palette.raised);
                assert_eq!(style.visuals.widgets.hovered.bg_fill, palette.hover);
                assert_eq!(style.visuals.widgets.active.bg_fill, palette.active);
            });
            out.textures_delta.clear();
        }
    }

    #[test]
    fn light_surfaces_are_softened_and_tinted_without_losing_contrast() {
        let light = palette_for(ThemePreset::Light);
        // No near-white large surfaces: the page and panel sit below the old washed-out
        // fills while keeping a visible cool tint for the ambient shell.
        assert_ne!(light.panel, Color32::from_rgb(0xF5, 0xF7, 0xFA));
        assert!(relative_luminance(light.background) < 0.80);
        assert!(relative_luminance(light.panel) < 0.88);
        assert!(i32::from(light.background.b()) - i32::from(light.background.r()) >= 10);
        assert!(i32::from(light.panel.b()) - i32::from(light.panel.r()) >= 10);
        for surface in [
            light.background,
            light.panel,
            light.raised,
            light.hover,
            light.active,
        ] {
            assert!(contrast_ratio(light.text, surface) >= 7.0);
            assert!(contrast_ratio(light.muted, surface) >= AA_TEXT_MIN);
            assert!(contrast_ratio(light.accent, surface) >= AA_TEXT_MIN);
            assert!(contrast_ratio(light.warning, surface) >= AA_TEXT_MIN);
            assert!(contrast_ratio(light.danger, surface) >= AA_TEXT_MIN);
            assert!(contrast_ratio(light.focus, surface) >= AA_NON_TEXT_MIN);
        }
        // Material on the accent (the hero Play button) keeps a readable foreground.
        assert!(contrast_ratio(Color32::WHITE, light.accent) >= AA_TEXT_MIN);
        assert_eq!(readable_on(light.accent), Color32::WHITE);
    }

    #[test]
    fn preset_resolution_follows_the_host_only_for_system() {
        use super::host::HostScheme;
        let last = ThemePreset::WarmDark;
        assert_eq!(
            resolve_preset(ThemePreset::Light, HostScheme::Dark, last),
            ThemePreset::Light
        );
        assert_eq!(
            resolve_preset(ThemePreset::JellyfinDark, HostScheme::Light, last),
            ThemePreset::JellyfinDark
        );
        assert_eq!(
            resolve_preset(ThemePreset::WarmDark, HostScheme::Light, ThemePreset::Light),
            ThemePreset::WarmDark
        );
        assert_eq!(
            resolve_preset(
                ThemePreset::System,
                HostScheme::Light,
                ThemePreset::JellyfinDark
            ),
            ThemePreset::Light
        );
        assert_eq!(
            resolve_preset(ThemePreset::System, HostScheme::Dark, ThemePreset::Light),
            ThemePreset::JellyfinDark
        );
        assert_eq!(
            resolve_preset(ThemePreset::System, HostScheme::Unknown, last),
            last
        );
        assert_eq!(ThemePreset::default(), ThemePreset::JellyfinDark);
    }

    #[test]
    fn system_theme_reapplies_when_the_host_scheme_changes() {
        let ctx = egui::Context::default();
        let raw = |theme| egui::RawInput {
            system_theme: Some(theme),
            ..Default::default()
        };
        let mut output = ctx.run_ui(raw(egui::Theme::Dark), |ui| {
            apply_to_context(
                ui.ctx(),
                ThemePreset::System,
                false,
                CustomTheme::default(),
                false,
            );
            assert_eq!(ui.ctx().theme(), egui::Theme::Dark);
            assert_eq!(
                ui.ctx().global_style().visuals.panel_fill,
                palette_for(ThemePreset::JellyfinDark).background
            );
        });
        output.textures_delta.clear();
        let mut output = ctx.run_ui(raw(egui::Theme::Light), |ui| {
            apply_to_context(
                ui.ctx(),
                ThemePreset::System,
                false,
                CustomTheme::default(),
                false,
            );
            assert_eq!(ui.ctx().theme(), egui::Theme::Light);
            assert_eq!(
                ui.ctx().global_style().visuals.panel_fill,
                palette_for(ThemePreset::Light).background
            );
        });
        output.textures_delta.clear();
    }

    #[test]
    fn unavailable_host_preference_keeps_the_dark_default() {
        let ctx = egui::Context::default();
        let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
            apply_to_context(
                ui.ctx(),
                ThemePreset::System,
                false,
                CustomTheme::default(),
                false,
            );
            assert_eq!(ui.ctx().theme(), egui::Theme::Dark);
            assert_eq!(
                ui.ctx().global_style().visuals.panel_fill,
                palette_for(ThemePreset::JellyfinDark).background
            );
        });
        output.textures_delta.clear();
    }

    #[test]
    fn explicit_theme_wins_over_the_host_and_keeps_accessibility_composition() {
        let ctx = egui::Context::default();
        let custom = CustomTheme {
            contrast_percent: 100,
            ..CustomTheme::default()
        };
        let mut output = ctx.run_ui(
            egui::RawInput {
                system_theme: Some(egui::Theme::Dark),
                ..Default::default()
            },
            |ui| {
                apply_to_context(ui.ctx(), ThemePreset::Light, true, custom, false);
                assert_eq!(ui.ctx().theme(), egui::Theme::Light);
                let style = ui.ctx().global_style();
                assert_eq!(style.animation_time, 0.0);
                assert_eq!(style.visuals.weak_text_alpha, 1.0);
                assert_eq!(
                    style.visuals.panel_fill,
                    palette_for_customization(ThemePreset::Light, custom).background
                );
            },
        );
        output.textures_delta.clear();
    }

    #[test]
    fn text_fields_stand_out_from_the_page_and_keep_text_contrast() {
        let colors = palette_for(ThemePreset::JellyfinDark);
        assert_ne!(FIELD, colors.background);
        assert!(contrast_ratio(colors.text, FIELD) >= 7.0);
        assert!(contrast_ratio(colors.muted, FIELD) >= AA_TEXT_MIN);
    }

    #[test]
    fn proportional_text_falls_back_to_a_font_with_arrows() {
        let ctx = egui::Context::default();
        install_fonts(&ctx);
        let mut output = ctx.run_ui(egui::RawInput::default(), |_| {});
        output.textures_delta.clear();
        for ch in ['←', '→', '↑', '↓', '◌', '▾'] {
            let has_glyph =
                ctx.fonts_mut(|fonts| fonts.has_glyph(&egui::FontId::proportional(14.0), ch));
            assert!(has_glyph, "no glyph for {ch}");
        }
    }

    #[test]
    fn contrast_raises_weak_text_and_strengthens_the_focus_ring() {
        let ctx = egui::Context::default();
        let custom = |contrast_percent| CustomTheme {
            contrast_percent,
            ..CustomTheme::default()
        };
        apply_to_context(&ctx, ThemePreset::Light, true, custom(0), false);
        let shipped = ctx.style_of(egui::Theme::Light).clone();
        assert_eq!(shipped.visuals.weak_text_alpha, contrast::WEAK_TEXT_ALPHA);

        apply_to_context(&ctx, ThemePreset::Light, true, custom(100), false);
        let boosted = ctx.style_of(egui::Theme::Light).clone();
        assert_eq!(boosted.visuals.weak_text_alpha, 1.0);
        assert!(
            contrast_ratio(
                boosted.visuals.widgets.active.bg_stroke.color,
                boosted.visuals.widgets.active.bg_fill,
            ) >= contrast_ratio(
                shipped.visuals.widgets.active.bg_stroke.color,
                shipped.visuals.widgets.active.bg_fill,
            ),
            "the focus ring must not lose contrast"
        );
    }

    #[test]
    fn the_style_cache_tracks_the_contrast_level() {
        let ctx = egui::Context::default();
        let apply_custom = |contrast_percent| {
            apply_to_context(
                &ctx,
                ThemePreset::JellyfinDark,
                false,
                CustomTheme {
                    contrast_percent,
                    ..CustomTheme::default()
                },
                false,
            );
        };
        apply_custom(0);
        ctx.global_style_mut(|style| style.spacing.item_spacing = egui::vec2(1.0, 1.0));
        apply_custom(0);
        assert_eq!(
            ctx.style_of(egui::Theme::Dark).spacing.item_spacing,
            egui::vec2(1.0, 1.0),
            "unchanged contrast skips the rebuild"
        );

        apply_custom(20);
        assert_eq!(
            ctx.style_of(egui::Theme::Dark).spacing.item_spacing,
            egui::vec2(14.0, 10.0),
            "a contrast change rebuilds the style"
        );
    }
}
