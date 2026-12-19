//! Colours for annotations.

/// An sRGB colour with alpha, each channel 0–255.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Color {
    /// Red channel.
    pub r: u8,
    /// Green channel.
    pub g: u8,
    /// Blue channel.
    pub b: u8,
    /// Alpha channel; 255 is opaque.
    pub a: u8,
}

impl Color {
    /// The default annotation colour.
    pub const DEFAULT: Color = Color::rgb(255, 59, 48);

    /// An opaque colour.
    pub const fn rgb(r: u8, g: u8, b: u8) -> Self {
        Self { r, g, b, a: 255 }
    }

    /// Parses a colour name, `#RRGGBB` or `#RRGGBBAA`. Returns `None` if `token` is not a colour.
    pub fn parse(token: &str) -> Option<Self> {
        if let Some(hex) = token.strip_prefix('#') {
            return Self::parse_hex(hex);
        }
        let color = match token.to_ascii_lowercase().as_str() {
            "red" => Color::rgb(255, 59, 48),
            "orange" => Color::rgb(255, 149, 0),
            "yellow" => Color::rgb(255, 204, 0),
            "green" => Color::rgb(52, 199, 89),
            "blue" => Color::rgb(0, 122, 255),
            "purple" => Color::rgb(175, 82, 222),
            "pink" => Color::rgb(255, 45, 85),
            "white" => Color::rgb(255, 255, 255),
            "black" => Color::rgb(0, 0, 0),
            "gray" | "grey" => Color::rgb(142, 142, 147),
            _ => return None,
        };
        Some(color)
    }

    fn parse_hex(hex: &str) -> Option<Self> {
        if (hex.len() != 6 && hex.len() != 8) || !hex.bytes().all(|byte| byte.is_ascii_hexdigit()) {
            return None;
        }
        let channel = |index: usize| u8::from_str_radix(&hex[index..index + 2], 16).ok();
        let alpha = if hex.len() == 8 { channel(6)? } else { 255 };
        Some(Self { r: channel(0)?, g: channel(2)?, b: channel(4)?, a: alpha })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_names_and_hex() {
        assert_eq!(Color::parse("Blue"), Some(Color::rgb(0, 122, 255)));
        assert_eq!(Color::parse("#102030"), Some(Color::rgb(16, 32, 48)));
        assert_eq!(Color::parse("#10203040"), Some(Color { r: 16, g: 32, b: 48, a: 64 }));
    }

    #[test]
    fn rejects_non_colors() {
        assert_eq!(Color::parse("id"), None);
        assert_eq!(Color::parse("#12"), None);
        assert_eq!(Color::parse("#zzzzzz"), None);
        assert_eq!(Color::parse("#é2030"), None);
        assert_eq!(Color::parse("#+1+2+3"), None);
        assert_eq!(Color::parse("#+1+2+3+4"), None);
        assert_eq!(Color::parse("#+f0000"), None);
    }
}
