use std::fmt;

/// Eine RGB-Farbe für das Busylight (je Kanal 0–255, wie vom Omega erwartet).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct Rgb {
    pub r: u8,
    pub g: u8,
    pub b: u8,
}

impl Rgb {
    pub const OFF: Rgb = Rgb::new(0, 0, 0);

    pub const fn new(r: u8, g: u8, b: u8) -> Self {
        Self { r, g, b }
    }

    /// Parst eine Hex-Farbe (`#RRGGBB` oder `RRGGBB`). `None` bei leerem/ungültigem Wert.
    pub fn parse(hex: &str) -> Option<Self> {
        let s = hex.trim().trim_start_matches('#');
        if s.len() != 6 || !s.bytes().all(|c| c.is_ascii_hexdigit()) {
            return None;
        }
        let channel = |i: usize| u8::from_str_radix(&s[i..i + 2], 16).ok();
        Some(Self::new(channel(0)?, channel(2)?, channel(4)?))
    }

    /// HSV→RGB mit voller Sättigung/Helligkeit (`hue` in Grad, 0–360).
    pub fn from_hue(hue: f64) -> Self {
        let x = 1.0 - ((hue / 60.0) % 2.0 - 1.0).abs();
        let (r, g, b) = match hue {
            h if h < 60.0 => (1.0, x, 0.0),
            h if h < 120.0 => (x, 1.0, 0.0),
            h if h < 180.0 => (0.0, 1.0, x),
            h if h < 240.0 => (0.0, x, 1.0),
            h if h < 300.0 => (x, 0.0, 1.0),
            _ => (1.0, 0.0, x),
        };
        let byte = |v: f64| (v * 255.0).round() as u8;
        Self::new(byte(r), byte(g), byte(b))
    }

    /// Skaliert die Helligkeit linear (Faktor 0..1; 0 = aus) – Baustein für Software-Fades.
    pub fn dim(self, factor: f64) -> Self {
        let scale = |v: u8| (f64::from(v) * factor.clamp(0.0, 1.0)).round() as u8;
        Self::new(scale(self.r), scale(self.g), scale(self.b))
    }
}

impl fmt::Display for Rgb {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "#{:02X}{:02X}{:02X}", self.r, self.g, self.b)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_accepts_with_and_without_hash() {
        assert_eq!(Rgb::parse("#FF8000"), Some(Rgb::new(255, 128, 0)));
        assert_eq!(Rgb::parse(" ff1493 "), Some(Rgb::new(255, 20, 147)));
    }

    #[test]
    fn parse_rejects_invalid() {
        assert_eq!(Rgb::parse(""), None);
        assert_eq!(Rgb::parse("#FFF"), None);
        assert_eq!(Rgb::parse("GG0000"), None);
        assert_eq!(Rgb::parse("+F0000"), None);
        assert_eq!(Rgb::parse("ÄÄÄ"), None); // 6 Bytes, aber kein Hex – darf nicht paniken
    }

    #[test]
    fn display_round_trips() {
        assert_eq!(Rgb::new(255, 20, 147).to_string(), "#FF1493");
    }

    #[test]
    fn hue_hits_primaries() {
        assert_eq!(Rgb::from_hue(0.0), Rgb::new(255, 0, 0));
        assert_eq!(Rgb::from_hue(120.0), Rgb::new(0, 255, 0));
        assert_eq!(Rgb::from_hue(240.0), Rgb::new(0, 0, 255));
        assert_eq!(Rgb::from_hue(60.0), Rgb::new(255, 255, 0));
    }

    #[test]
    fn dim_scales() {
        assert_eq!(Rgb::new(255, 128, 0).dim(0.0), Rgb::OFF);
        assert_eq!(Rgb::new(200, 100, 0).dim(0.5), Rgb::new(100, 50, 0));
    }
}
