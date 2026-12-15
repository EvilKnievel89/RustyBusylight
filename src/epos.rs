//! Das Kommandoprotokoll des EPOS/Sennheiser UI 20 BL USB (Licht und Ton).
//!
//! EPOS dokumentiert es nicht; die Pakete stammen aus dem Reverse Engineering von
//! <https://github.com/EthyMoney/Sennheiser-EPOS-USB-BusyLight-Control> (MIT) und sind am
//! Gerät geprüft (Rot/Grün/Blau, Aus, 60 s Dauerlicht ohne weiteres Paket). Die Bedeutung der
//! Ton-Parameter ist dort nicht beschrieben, sondern durch Ausprobieren am Gerät ermittelt.
//!
//! Aufbau (64-Byte-Report, Byte\[0\] = Report-ID 1), Rest 0, keine Prüfsumme:
//! `[0x01, Gesamtlänge, Befehl, Parameter …]`
//!
//! - Licht: `[0x01, 0x12, 0x02, R, G, B, R, G, B, An]`
//! - Ton: `[0x01, 0x09, 0x04, Klingelton, Lautstärke, Wiederholungen, 0, 0, 0]`
//!
//! Ein Ton endet von selbst (das Telefonklingeln nach ~4 s); ein neuer Ton-Befehl ersetzt den
//! laufenden sofort. Einen eigenen Stopp-Befehl kennen wir nicht, ein Ton mit Lautstärke 0
//! bewirkt aber genau das.
//!
//! Das Gerät antwortet mit `[0x02, 0x04, Befehl, Status]`. Status 0 = angenommen; ein ungültiger
//! Klingelton ergab 1, eine zu hohe Lautstärke 2. Vor dem nächsten Paket ist diese Antwort
//! abzuwarten, sonst geht es verloren.

use crate::Rgb;

/// Länge eines Kommando-Reports inkl. führendem Report-ID-Byte.
pub const REPORT_LEN: usize = 64;

/// Größter Kanalwert, dessen Wirkung bekannt ist; 0–255 wird linear darauf abgebildet.
pub const MAX_CHANNEL: u8 = 0xC0;

/// Die im Gerät gespeicherten Klingeltöne als (Anzeigename, Geräte-ID).
pub const TONES: &[(&str, u8)] = &[("Ton 1", 0), ("Ton 2 (Telefon)", 1), ("Ton 3", 2)];
/// Standard-Klingelton (klingelt wie ein Festnetztelefon).
pub const DEFAULT_TONE: u8 = 1;
pub const MAX_TONE: u8 = 2;
/// Höchste Lautstärke, die das Gerät nachweislich annimmt (5 lehnt es ab, 4 ist ungeprüft).
pub const MAX_VOLUME: u8 = 3;
/// Standard-Lautstärke.
pub const DEFAULT_VOLUME: u8 = 3;

pub type Report = [u8; REPORT_LEN];

/// Ein Klingelton des EPOS.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Tone {
    id: u8,
    volume: u8,
}

impl Tone {
    /// `id` wird auf 0–2, `volume` auf 0–3 begrenzt (Lautstärke 0 = still).
    pub fn new(id: u8, volume: u8) -> Self {
        Self { id: id.min(MAX_TONE), volume: volume.min(MAX_VOLUME) }
    }
}

impl Default for Tone {
    fn default() -> Self {
        Self::new(DEFAULT_TONE, DEFAULT_VOLUME)
    }
}

/// Spielt den Klingelton einmal ab; ein laufender Ton wird ersetzt.
pub fn build_tone(tone: Tone) -> Report {
    let mut a = [0u8; REPORT_LEN];
    a[..6].copy_from_slice(&[0x01, 0x09, 0x04, tone.id, tone.volume, 1]);
    a
}

/// Bringt einen laufenden Klingelton sofort zum Schweigen.
pub fn build_silence() -> Report {
    build_tone(Tone::new(DEFAULT_TONE, 0))
}

/// Dauerlicht; Schwarz schaltet das Licht aus.
pub fn build_color(color: Rgb) -> Report {
    let scale = |v: u8| ((u16::from(v) * u16::from(MAX_CHANNEL) + 127) / 255) as u8;
    let rgb = [scale(color.r), scale(color.g), scale(color.b)];

    let mut a = [0u8; REPORT_LEN];
    a[..3].copy_from_slice(&[0x01, 0x12, 0x02]);
    a[3..6].copy_from_slice(&rgb);
    a[6..9].copy_from_slice(&rgb);
    a[9] = u8::from(color != Rgb::OFF);
    a
}

/// Ob `reply` die Antwort des Geräts auf `report` ist.
pub fn is_reply_to(reply: &[u8], report: &[u8]) -> bool {
    reply.first() == Some(&0x02) && reply.get(2).is_some() && reply.get(2) == report.get(2)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn color_layout() {
        let a = build_color(Rgb::new(255, 0, 0));
        assert_eq!(&a[..10], &[0x01, 0x12, 0x02, 0xC0, 0, 0, 0xC0, 0, 0, 1]);
        assert!(a[10..].iter().all(|&b| b == 0));
    }

    #[test]
    fn black_is_off() {
        let a = build_color(Rgb::OFF);
        assert_eq!(&a[..3], &[0x01, 0x12, 0x02]);
        assert!(a[3..].iter().all(|&b| b == 0));
    }

    #[test]
    fn tone_layout() {
        let a = build_tone(Tone::default());
        assert_eq!(&a[..6], &[0x01, 0x09, 0x04, 1, 3, 1]);
        assert!(a[6..].iter().all(|&b| b == 0));
        assert_eq!(&build_silence()[..6], &[0x01, 0x09, 0x04, 1, 0, 1]);
    }

    #[test]
    fn tone_clamps_to_what_the_device_accepts() {
        assert_eq!(Tone::new(6, 7), Tone { id: 2, volume: 3 });
        assert!(TONES.iter().all(|(_, id)| *id <= MAX_TONE));
    }

    #[test]
    fn replies_are_matched_by_command() {
        let tone = build_silence();
        assert!(is_reply_to(&[0x02, 0x04, 0x04, 0x00], &tone));
        assert!(!is_reply_to(&[0x02, 0x04, 0x02, 0x00], &tone), "Antwort auf ein Lichtpaket");
        assert!(!is_reply_to(&[], &tone));
    }

    #[test]
    fn channels_are_scaled() {
        assert_eq!(&build_color(Rgb::new(128, 1, 254))[3..6], &[96, 1, 191]);
    }
}
