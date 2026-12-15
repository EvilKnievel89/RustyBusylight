use crate::protocol::AUDIO_OFF;
use crate::{epos, ringtone};

/// Ton-Einstellung eines Busylight-Schritts.
///
/// Kodiert das Audio-Byte des Omega-Protokolls (Busylight-API-Spec Rev 2.2). **Bit 7 bedeutet
/// „Ton-Zustand setzen"**, nicht bloß „Ton an":
/// - Bit 7 (`0x80`): Ton-Zustand wird durch diesen Schritt gesetzt
/// - Bits 6–3 (`0x78`): Klingelton-ID 0–15; ID 0 = Ton aus
/// - Bits 2–0 (`0x07`): Lautstärke 0–7
///
/// WICHTIG: Audio-Byte `0x00` heißt „Sound NICHT anfassen" und stoppt einen laufenden
/// Klingelton **nicht**. Deshalb ist der Standardwert [`Sound::Silent`] = `0x80` (Ton explizit aus).
///
/// Das EPOS hat eigene Töne und ein eigenes Ton-Paket (siehe [`crate::epos`]). Ein Klingelton
/// nennt deshalb beide; welcher erklingt, entscheidet das gerade angeschlossene Gerät.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Sound {
    /// Ton explizit aus (Audio-Byte `0x80`).
    #[default]
    Silent,
    /// Ton-Zustand unverändert lassen (Audio-Byte `0x00`): ein laufender Klingelton läuft weiter,
    /// der Schritt setzt nur die Farbe. Für schnelle Farbwechsel, damit der Ton nicht stottert.
    KeepCurrent,
    /// Eingebauter Klingelton: am Kuando `tone_id` (0–15) mit `volume` (0–7), am EPOS `epos`.
    Ring { tone_id: u8, volume: u8, epos: epos::Tone },
}

impl Sound {
    /// Alias für [`Sound::Silent`].
    pub const SILENT: Sound = Sound::Silent;

    /// Ein Klingelton des Kuando; `tone_id` wird auf 0–15, `volume` auf 0–7 begrenzt. Am EPOS
    /// erklingt dessen Standardton, sofern [`Sound::with_epos`] keinen anderen vorgibt.
    pub fn ring(tone_id: u8, volume: u8) -> Self {
        Sound::Ring {
            tone_id: tone_id.min(15),
            volume: volume.clamp(ringtone::MIN_VOLUME, ringtone::MAX_VOLUME),
            epos: epos::Tone::default(),
        }
    }

    /// Legt fest, welcher Ton am EPOS erklingt (ohne Wirkung, wenn gar nicht geklingelt wird).
    pub fn with_epos(self, tone: epos::Tone) -> Self {
        match self {
            Sound::Ring { tone_id, volume, .. } => Sound::Ring { tone_id, volume, epos: tone },
            other => other,
        }
    }

    /// Das Audio-Byte für das Omega-Protokoll.
    pub fn to_audio_byte(self) -> u8 {
        match self {
            Sound::Silent => AUDIO_OFF,
            Sound::KeepCurrent => 0x00,
            Sound::Ring { tone_id, volume, .. } => 0x80 | ((tone_id & 0x0F) << 3) | (volume & 0x07),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn audio_bytes() {
        assert_eq!(Sound::default().to_audio_byte(), 0x80);
        assert_eq!(Sound::KeepCurrent.to_audio_byte(), 0x00);
        // Ton 6 (Telefon Nordic), Lautstärke 3 → 0x80 | 0x30 | 0x03
        assert_eq!(Sound::ring(6, 3).to_audio_byte(), 0xB3);
        assert_eq!(Sound::ring(15, 7).to_audio_byte(), 0xFF);
    }

    #[test]
    fn ring_clamps() {
        assert_eq!(Sound::ring(200, 99), Sound::Ring { tone_id: 15, volume: 7, epos: epos::Tone::default() });
    }

    #[test]
    fn epos_tone_does_not_change_the_kuando_tone() {
        let sound = Sound::ring(6, 3).with_epos(epos::Tone::new(0, 1));
        assert_eq!(sound.to_audio_byte(), 0xB3);
        assert_eq!(Sound::Silent.with_epos(epos::Tone::default()), Sound::Silent);
    }
}
