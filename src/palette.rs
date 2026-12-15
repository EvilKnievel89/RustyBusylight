//! Vordefinierte, benannte Farben – kräftige, gut unterscheidbare Töne für die RGB-LED.

use crate::Rgb;

/// Alle Farben als (Anzeigename, Farbe).
pub const COLORS: &[(&str, Rgb)] = &[
    ("Grün", Rgb::new(0, 255, 0)),
    ("Türkis", Rgb::new(0, 255, 255)),
    ("Blau", Rgb::new(0, 0, 255)),
    ("Violett", Rgb::new(128, 0, 255)),
    ("Magenta", Rgb::new(255, 0, 255)),
    ("Rosa", Rgb::new(255, 20, 147)),
    ("Rot", Rgb::new(255, 0, 0)),
    ("Orange", Rgb::new(255, 128, 0)),
    ("Gelb", Rgb::new(255, 255, 0)),
    ("Weiß", Rgb::new(255, 255, 255)),
];

/// Anzeigename einer Farbe, sonst der Hex-Wert.
pub fn name_of(color: Rgb) -> String {
    COLORS
        .iter()
        .find(|(_, c)| *c == color)
        .map(|(name, _)| (*name).to_string())
        .unwrap_or_else(|| color.to_string())
}

/// Sucht eine Farbe über ihren Anzeigenamen (Groß-/Kleinschreibung egal).
pub fn by_name(name: &str) -> Option<Rgb> {
    let wanted = name.trim().to_lowercase();
    COLORS
        .iter()
        .find(|(n, _)| n.to_lowercase() == wanted)
        .map(|(_, c)| *c)
}
