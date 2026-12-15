//! Das 64-Byte-Kommandoprotokoll des Kuando Busylight (Omega/Alpha).
//!
//! Aufbau (65-Byte-Report, Byte\[0\] = Report-ID 0):
//! - Schritt ab Byte\[1\]: `[NextStep, Repeat, R, G, B, OnTime, OffTime, Audio]`
//!   (NextStep high-nibble 0 → `|0x10`), OnTime/OffTime in 1/10 s
//! - Footer: `[57]=6 [58]=4 [59]=85 [60..=62]=0xFF`,
//!   Prüfsumme = Σ Byte\[1..=62\] als 16-Bit big-endian in `[63],[64]`
//! - Audio-Byte: siehe [`crate::Sound`]

use crate::Rgb;

/// Länge eines Kommando-Reports inkl. führendem Report-ID-Byte.
pub const REPORT_LEN: usize = 65;

/// Explizites „Ton aus". Achtung: `0x00` beendet einen laufenden Ton NICHT.
pub const AUDIO_OFF: u8 = 0x80;

/// Position des Audio-Bytes im Report (8. Schritt-Byte nach der Report-ID).
pub const AUDIO_INDEX: usize = 8;

pub type Report = [u8; REPORT_LEN];

/// Baut einen einzelnen Programmschritt.
pub fn build_step(next_step: u8, repeat: u8, color: Rgb, on_time: u8, off_time: u8, audio: u8) -> Report {
    let mut a = [0u8; REPORT_LEN];
    a[1] = if next_step & 0xF0 == 0 { next_step | 0x10 } else { next_step };
    a[2] = repeat;
    a[3] = color.r;
    a[4] = color.g;
    a[5] = color.b;
    a[6] = on_time;
    a[7] = off_time;
    a[AUDIO_INDEX] = audio;
    write_footer(&mut a);
    a
}

/// Dauerlicht: ein Schritt, Selbst-Loop, On=255, Off=0.
pub fn build_solid(color: Rgb, audio: u8) -> Report {
    build_step(0, 120, color, 255, 0, audio)
}

/// Licht UND Ton aus (`AUDIO_OFF` stoppt einen laufenden Klingelton aktiv).
pub fn build_off() -> Report {
    build_step(0, 0, Rgb::OFF, 0, 0, AUDIO_OFF)
}

/// Keep-Alive: high-nibble `0x8` = Keep-Alive, low `0xF` = 15 s. Ändert weder Farbe noch Ton.
pub fn build_keep_alive() -> Report {
    let mut a = [0u8; REPORT_LEN];
    a[1] = 0x8F;
    write_footer(&mut a);
    a
}

/// Schreibt Footer und Prüfsumme (neu); nach jeder Änderung an einem Report aufzurufen.
pub fn write_footer(a: &mut Report) {
    a[57] = 6; // sensitivity (Plenom-Standardwerte)
    a[58] = 4; // timeout
    a[59] = 85; // triggertime
    a[60] = 0xFF;
    a[61] = 0xFF;
    a[62] = 0xFF;

    let sum: u16 = a[1..63].iter().map(|&b| u16::from(b)).sum();
    a[63..65].copy_from_slice(&sum.to_be_bytes());
}

#[cfg(test)]
mod tests {
    use super::*;

    // Footer-Anteil der Prüfsumme: 6 + 4 + 85 + 3 * 255
    const FOOTER_SUM: u16 = 860;

    #[test]
    fn solid_step_layout() {
        let a = build_solid(Rgb::new(255, 20, 147), 0xB3);
        assert_eq!(a[0], 0, "Report-ID");
        assert_eq!(&a[1..9], &[0x10, 120, 255, 20, 147, 255, 0, 0xB3]);
        assert!(a[9..57].iter().all(|&b| b == 0));
        assert_eq!(&a[57..63], &[6, 4, 85, 0xFF, 0xFF, 0xFF]);

        let expected = 0x10 + 120 + 255 + 20 + 147 + 255 + 0xB3 + FOOTER_SUM;
        assert_eq!(u16::from_be_bytes([a[63], a[64]]), expected);
    }

    #[test]
    fn keep_alive_layout() {
        let a = build_keep_alive();
        assert_eq!(a[1], 0x8F);
        assert!(a[2..57].iter().all(|&b| b == 0));
        assert_eq!(u16::from_be_bytes([a[63], a[64]]), 0x8F + FOOTER_SUM);
    }

    #[test]
    fn off_stops_audio() {
        let a = build_off();
        assert_eq!(&a[1..9], &[0x10, 0, 0, 0, 0, 0, 0, AUDIO_OFF]);
    }

    #[test]
    fn next_step_high_nibble_is_kept() {
        assert_eq!(build_step(0x23, 0, Rgb::OFF, 0, 0, 0)[1], 0x23);
        assert_eq!(build_step(0x03, 0, Rgb::OFF, 0, 0, 0)[1], 0x13);
    }

    #[test]
    fn footer_is_idempotent() {
        let mut a = build_solid(Rgb::new(1, 2, 3), AUDIO_OFF);
        let before = a;
        write_footer(&mut a);
        assert_eq!(a, before);
    }
}
