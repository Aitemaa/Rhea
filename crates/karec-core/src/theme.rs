//! Kavox-family ka-suite visual design tokens.

pub const RADIUS_FIELD: f32 = 10.0;
pub const RADIUS_SEGMENT: f32 = 15.0;
pub const RADIUS_PAD: f32 = 16.0;
pub const RADIUS_PANEL: f32 = 20.0;
pub const SHADOW_OFFSET_Y: f32 = 12.0;
pub const SHADOW_BLUR: f32 = 32.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ThemeMode {
    Dark,
    Light,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Color {
    pub r: u8,
    pub g: u8,
    pub b: u8,
    pub a: u8,
}

impl Color {
    pub const fn rgb(r: u8, g: u8, b: u8) -> Self {
        Self { r, g, b, a: 255 }
    }

    pub const fn rgba(r: u8, g: u8, b: u8, a: u8) -> Self {
        Self { r, g, b, a }
    }

    pub const fn with_alpha(self, a: u8) -> Self {
        Self { a, ..self }
    }

    /// Win32 `COLORREF` (`0x00BBGGRR`) for `DwmSetWindowAttribute`.
    pub const fn to_colorref(self) -> u32 {
        (self.r as u32) | ((self.g as u32) << 8) | ((self.b as u32) << 16)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Palette {
    pub mode: ThemeMode,
    pub bg: Color,
    pub panel: Color,
    pub surface: Color,
    pub surface_2: Color,
    pub line: Color,
    pub line_strong: Color,
    pub text: Color,
    pub muted: Color,
    pub faint: Color,
    pub lit: Color,
    pub on_lit: Color,
    pub red: Color,
    pub red_text: Color,
    pub amber: Color,
    pub focus: Color,
    pub scrim: Color,
    pub shadow: Color,
}

impl Palette {
    pub const DARK: Self = Self {
        mode: ThemeMode::Dark,
        bg: Color::rgb(0x14, 0x14, 0x14),
        panel: Color::rgb(0x1B, 0x1B, 0x1B),
        surface: Color::rgb(0x22, 0x22, 0x22),
        surface_2: Color::rgb(0x2B, 0x2B, 0x2B),
        line: Color::rgb(0x2B, 0x2B, 0x2B),
        line_strong: Color::rgb(0x3D, 0x3D, 0x3D),
        text: Color::rgb(0xF2, 0xF1, 0xEE),
        muted: Color::rgb(0x8F, 0x8E, 0x89),
        faint: Color::rgb(0x5C, 0x5B, 0x57),
        lit: Color::rgb(0xF2, 0xF1, 0xEE),
        on_lit: Color::rgb(0x14, 0x14, 0x14),
        red: Color::rgb(0xE8, 0x26, 0x2D),
        red_text: Color::rgb(0xFF, 0x4D, 0x53),
        amber: Color::rgb(0xF2, 0xA9, 0x3B),
        focus: Color::rgb(0xF2, 0xF1, 0xEE),
        scrim: Color::rgba(0, 0, 0, 153),
        shadow: Color::rgba(0, 0, 0, 160),
    };

    pub const LIGHT: Self = Self {
        mode: ThemeMode::Light,
        bg: Color::rgb(0xEF, 0xEE, 0xE9),
        panel: Color::rgb(0xF8, 0xF7, 0xF4),
        surface: Color::rgb(0xE4, 0xE3, 0xDE),
        surface_2: Color::rgb(0xD9, 0xD8, 0xD2),
        line: Color::rgb(0xD8, 0xD6, 0xCF),
        line_strong: Color::rgb(0xBD, 0xBB, 0xB4),
        text: Color::rgb(0x19, 0x19, 0x19),
        muted: Color::rgb(0x69, 0x68, 0x63),
        faint: Color::rgb(0xA3, 0xA1, 0x9A),
        lit: Color::rgb(0x1E, 0x1E, 0x1E),
        on_lit: Color::rgb(0xF4, 0xF3, 0xEF),
        red: Color::rgb(0xE8, 0x26, 0x2D),
        red_text: Color::rgb(0xC2, 0x16, 0x1C),
        amber: Color::rgb(0xA8, 0x64, 0x00),
        focus: Color::rgb(0x19, 0x19, 0x19),
        scrim: Color::rgba(20, 20, 20, 89),
        shadow: Color::rgba(0, 0, 0, 64),
    };

    pub const fn for_mode(mode: ThemeMode) -> &'static Self {
        match mode {
            ThemeMode::Dark => &Self::DARK,
            ThemeMode::Light => &Self::LIGHT,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn colorref_packs_bgr() {
        assert_eq!(Palette::DARK.panel.to_colorref(), 0x001B_1B1B);
        assert_eq!(Palette::DARK.red.to_colorref(), 0x002D_26E8);
    }
}
