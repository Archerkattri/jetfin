//! Shared materials for inline groups, floating controls and dialogs.
use super::{Palette, RADIUS_PANEL, corner_radius, current_custom_theme};
use egui::{Color32, Frame, Margin, Stroke, epaint::Shadow};

impl Palette {
    fn layer(self, color: Color32, opacity: u8) -> Color32 {
        // The contrast slider progressively removes backdrop bleed-through.
        let boost = u16::from(current_custom_theme().contrast_percent.min(100));
        let alpha = opacity + ((255 - u16::from(opacity)) * boost / 100) as u8;
        Color32::from_rgba_unmultiplied(color.r(), color.g(), color.b(), alpha)
    }

    /// Let the ambient light carry across sections, keeping text on a stable surface.
    pub fn surface(self) -> Color32 {
        let opacity = if self.panel.r() > 128 { 200 } else { 210 };
        self.layer(self.surface_tint(), opacity)
    }

    fn surface_tint(self) -> Color32 {
        if self.panel == Color32::from_rgb(21, 21, 23) {
            Color32::from_rgb(30, 30, 38)
        } else {
            self.panel
        }
    }

    /// Popups sit over text or video and need more coverage than inline groups.
    pub fn overlay_fill(self) -> Color32 {
        self.layer(self.surface_tint(), 242)
    }

    /// A blurred video layer already softens the image behind the text.
    pub fn video_surface(self, blurred: bool) -> Color32 {
        self.layer(self.surface_tint(), if blurred { 232 } else { 248 })
    }

    pub fn inset(self) -> Color32 {
        self.layer(self.raised, if self.panel.r() > 128 { 176 } else { 186 })
    }

    pub fn rim(self) -> Stroke {
        let color = if current_custom_theme().contrast_percent > 0 {
            self.divider
        } else {
            Color32::from_rgba_unmultiplied(self.text.r(), self.text.g(), self.text.b(), 40)
        };
        Stroke::new(1.0, color)
    }

    pub(super) fn shadow(self) -> Shadow {
        Shadow {
            offset: [0, 12],
            blur: 32,
            spread: 1,
            color: Color32::from_black_alpha(if self.panel.r() > 128 { 44 } else { 104 }),
        }
    }

    pub(crate) fn dialog_frame(self) -> Frame {
        Frame::new()
            .fill(self.overlay_fill())
            .stroke(self.rim())
            .shadow(self.shadow())
            .corner_radius(corner_radius(RADIUS_PANEL))
            .inner_margin(Margin::same(22))
    }

    pub(crate) fn primary_fill(self) -> Color32 {
        // The stock night theme uses white for focus. Reserve Jetfin red for actions.
        if self.accent == Color32::from_rgb(245, 245, 247)
            && current_custom_theme().contrast_percent == 0
        {
            Color32::from_rgb(196, 27, 55)
        } else {
            self.accent
        }
    }
}
