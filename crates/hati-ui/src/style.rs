//! Visual styles, colors, radii, borders, shadows, gradients, and layout style wrapper.

use hati_core::CursorShape;
use mani::core::LinearColor;
use mani::render2d::peniko;

/// sRGB color with components in `0.0..=1.0`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Color {
    pub r: f32,
    pub g: f32,
    pub b: f32,
    pub a: f32,
}

impl Default for Color {
    fn default() -> Self {
        Self::WHITE
    }
}

impl Color {
    pub const WHITE: Self = Self::new(1.0, 1.0, 1.0, 1.0);
    pub const BLACK: Self = Self::new(0.0, 0.0, 0.0, 1.0);
    pub const TRANSPARENT: Self = Self::new(0.0, 0.0, 0.0, 0.0);

    #[inline]
    pub const fn new(r: f32, g: f32, b: f32, a: f32) -> Self {
        Self { r, g, b, a }
    }

    #[inline]
    pub const fn rgb(r: f32, g: f32, b: f32) -> Self {
        Self { r, g, b, a: 1.0 }
    }

    /// Parses `#RGB`, `#RGBA`, `#RRGGBB`, or `#RRGGBBAA` hex color strings.
    pub fn parse_hex(raw: &str) -> Option<Self> {
        let hex = raw.trim().strip_prefix('#')?;
        let bytes = hex.as_bytes();
        match bytes.len() {
            3 => {
                let r = hex_nibble(bytes[0])?;
                let g = hex_nibble(bytes[1])?;
                let b = hex_nibble(bytes[2])?;
                Some(Self::from_u8(r * 17, g * 17, b * 17, 255))
            }
            4 => {
                let r = hex_nibble(bytes[0])?;
                let g = hex_nibble(bytes[1])?;
                let b = hex_nibble(bytes[2])?;
                let a = hex_nibble(bytes[3])?;
                Some(Self::from_u8(r * 17, g * 17, b * 17, a * 17))
            }
            6 => {
                let r = hex_byte(bytes[0], bytes[1])?;
                let g = hex_byte(bytes[2], bytes[3])?;
                let b = hex_byte(bytes[4], bytes[5])?;
                Some(Self::from_u8(r, g, b, 255))
            }
            8 => {
                let r = hex_byte(bytes[0], bytes[1])?;
                let g = hex_byte(bytes[2], bytes[3])?;
                let b = hex_byte(bytes[4], bytes[5])?;
                let a = hex_byte(bytes[6], bytes[7])?;
                Some(Self::from_u8(r, g, b, a))
            }
            _ => None,
        }
    }

    #[inline]
    pub fn from_u8(r: u8, g: u8, b: u8, a: u8) -> Self {
        Self {
            r: f32::from(r) / 255.0,
            g: f32::from(g) / 255.0,
            b: f32::from(b) / 255.0,
            a: f32::from(a) / 255.0,
        }
    }

    /// Passes sRGB channels directly into [`LinearColor`] for non-sRGB (`Bgra8Unorm`) UI surfaces.
    #[inline]
    pub fn to_linear(self) -> LinearColor {
        LinearColor::new(self.r, self.g, self.b, self.a)
    }

    /// Converts sRGB channels into [`peniko::Color`] for Vello 2D scenes.
    #[inline]
    pub fn to_peniko(self) -> peniko::Color {
        peniko::Color::new([self.r, self.g, self.b, self.a])
    }

    /// Returns linear-light `[r, g, b, a]` components.
    #[inline]
    pub fn to_linear_array(self) -> [f32; 4] {
        self.to_linear().to_array()
    }

    #[inline]
    pub fn with_alpha(self, alpha: f32) -> Self {
        Self {
            a: alpha.clamp(0.0, 1.0),
            ..self
        }
    }

    #[inline]
    pub fn scale_alpha(self, factor: f32) -> Self {
        Self {
            a: (self.a * factor.clamp(0.0, 1.0)).clamp(0.0, 1.0),
            ..self
        }
    }
}

fn hex_nibble(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}

fn hex_byte(hi: u8, lo: u8) -> Option<u8> {
    Some((hex_nibble(hi)? << 4) | hex_nibble(lo)?)
}

/// Per-corner border radii in pixels.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct CornerRadii {
    pub tl: f32,
    pub tr: f32,
    pub br: f32,
    pub bl: f32,
}

impl CornerRadii {
    pub const ZERO: Self = Self {
        tl: 0.0,
        tr: 0.0,
        br: 0.0,
        bl: 0.0,
    };

    #[inline]
    pub const fn uniform(radius: f32) -> Self {
        Self {
            tl: radius,
            tr: radius,
            br: radius,
            bl: radius,
        }
    }

    #[inline]
    pub const fn to_array(self) -> [f32; 4] {
        [self.tl, self.tr, self.br, self.bl]
    }
}

/// Stroke around a container rectangle.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Border {
    pub width: f32,
    pub color: Color,
}

/// Drop shadow behind a container rectangle.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Shadow {
    pub offset_x: f32,
    pub offset_y: f32,
    pub blur: f32,
    pub spread: f32,
    pub color: Color,
}

/// Gradient geometry mode.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum GradientKind {
    Linear { angle_deg: f32 },
    Radial,
}

/// Two-stop color gradient fill.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Gradient {
    pub kind: GradientKind,
    pub from: Color,
    pub to: Color,
}

/// How an image or window preview scales inside its layout box.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum ImageFit {
    #[default]
    Contain,
    Cover,
    Fill,
    None,
}

/// Horizontal text alignment within a text node's layout box.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum TextAlign {
    #[default]
    Left,
    Center,
    Right,
}

/// Combined layout, visual, scrolling, and interaction styling for a [`crate::UiNode`].
#[derive(Debug, Clone, PartialEq)]
pub struct NodeStyle {
    pub layout: taffy::Style,
    pub background: Option<Color>,
    pub gradient: Option<Gradient>,
    pub border: Option<Border>,
    pub shadow: Option<Shadow>,
    pub radius: CornerRadii,
    pub opacity: f32,
    pub clip: bool,
    pub scroll_x: bool,
    pub scroll_y: bool,
    pub cursor: Option<CursorShape>,
    pub focusable: bool,
}

impl Default for NodeStyle {
    fn default() -> Self {
        Self {
            layout: taffy::Style {
                flex_direction: taffy::FlexDirection::Column,
                ..taffy::Style::default()
            },
            background: None,
            gradient: None,
            border: None,
            shadow: None,
            radius: CornerRadii::ZERO,
            opacity: 1.0,
            clip: false,
            scroll_x: false,
            scroll_y: false,
            cursor: None,
            focusable: false,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_hex_handles_all_valid_and_invalid_forms() {
        assert_eq!(
            Color::parse_hex("#f0a"),
            Some(Color::from_u8(255, 0, 170, 255))
        );
        assert_eq!(
            Color::parse_hex("#f0a8"),
            Some(Color::from_u8(255, 0, 170, 136))
        );
        assert_eq!(
            Color::parse_hex(" #123456 "),
            Some(Color::from_u8(0x12, 0x34, 0x56, 0xff))
        );
        assert_eq!(
            Color::parse_hex("#12345678"),
            Some(Color::from_u8(0x12, 0x34, 0x56, 0x78))
        );

        assert_eq!(Color::parse_hex("123456"), None);
        assert_eq!(Color::parse_hex("#12"), None);
        assert_eq!(Color::parse_hex("#12345"), None);
        assert_eq!(Color::parse_hex("#gggggg"), None);
    }

    #[test]
    fn color_linear_conversion_and_alpha_clamping() {
        let mid = Color::new(0.5, 0.5, 0.5, 1.0);
        let lin = mid.to_linear_array();
        assert!((lin[0] - 0.5).abs() < f32::EPSILON);
        assert!((lin[3] - 1.0).abs() < f32::EPSILON);

        let clamped = mid.with_alpha(2.0);
        assert!((clamped.a - 1.0).abs() < f32::EPSILON);
        let scaled = mid.with_alpha(0.5).scale_alpha(0.5);
        assert!((scaled.a - 0.25).abs() < f32::EPSILON);
    }
}
