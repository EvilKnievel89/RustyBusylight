//! Die im Kuando Busylight (Omega/Alpha) fest hinterlegten Klingeltöne.
//! IDs aus der offiziellen Busylight-API-Spec (Rev 2.2). Das EPOS hat eigene, siehe [`crate::epos`].

use crate::{epos, Model};

/// Alle auswählbaren Klingeltöne des Kuando als (Anzeigename, Geräte-ID).
pub const ALL: &[(&str, u8)] = &[
    ("Open Office", 1),
    ("Ruhig", 2),
    ("Funky", 3),
    ("Märchen", 4),
    ("Kuando Train", 5),
    ("Telefon (Nordic)", 6),
    ("Telefon (Original)", 7),
    ("Telefon (Pick Me Up)", 8),
    ("IM 1", 9),
    ("IM 2", 10),
    ("IM 3", 13),
];

/// Standard-Klingelton (Telefon Nordic).
pub const DEFAULT_ID: u8 = 6;
/// Standard-Lautstärke (mittig, deutlich hörbar).
pub const DEFAULT_VOLUME: u8 = 3;
pub const MIN_VOLUME: u8 = 0;
pub const MAX_VOLUME: u8 = 7;

/// Die auswählbaren Klingeltöne eines Modells als (Anzeigename, Geräte-ID).
pub fn all(model: Model) -> &'static [(&'static str, u8)] {
    match model {
        Model::Kuando => ALL,
        Model::Epos => epos::TONES,
    }
}

/// Die höchste Lautstärke eines Modells.
pub fn max_volume(model: Model) -> u8 {
    match model {
        Model::Kuando => MAX_VOLUME,
        Model::Epos => epos::MAX_VOLUME,
    }
}

/// Anzeigename eines Klingeltons, sonst „Ton <id>".
pub fn name_of(model: Model, id: u8) -> String {
    all(model)
        .iter()
        .find(|(_, tone)| *tone == id)
        .map(|(name, _)| (*name).to_string())
        .unwrap_or_else(|| format!("Ton {id}"))
}
