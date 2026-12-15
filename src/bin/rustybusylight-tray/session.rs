//! Zustand der eigenen Windows-Sitzung: gesperrt? per Remotedesktop verbunden?
//!
//! Beides wird abgefragt statt abonniert – die Nachrichtenschleife wacht ohnehin jede Sekunde auf,
//! und für Benachrichtigungen bräuchte es ein eigenes Fenster.

use std::ptr::null_mut;

use windows_sys::Win32::System::RemoteDesktop::{
    WTSActive, WTSFreeMemory, WTSQuerySessionInformationW, WTSSessionInfoEx, WTSINFOEXW, WTS_CURRENT_SERVER_HANDLE,
    WTS_CURRENT_SESSION, WTS_SESSIONSTATE_LOCK,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{GetSystemMetrics, SM_REMOTESESSION};

/// Warum gerade niemand vor dem Licht sitzt.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Away {
    /// Sperrbildschirm – oder die Sitzung ist gar nicht mit einem Bildschirm verbunden (nach
    /// dem Trennen einer Remotedesktop-Verbindung, beim Benutzerwechsel).
    Locked,
    /// Die Sitzung wird über Remotedesktop bedient; am Rechner selbst sitzt niemand.
    Remote,
}

impl Away {
    pub fn label(self) -> &'static str {
        match self {
            Away::Locked => "PC gesperrt",
            Away::Remote => "Remotedesktop-Sitzung",
        }
    }
}

/// Fragt die Sitzung ab; `watch_lock`/`watch_remote` legen fest, was überhaupt zählt.
pub fn away(watch_lock: bool, watch_remote: bool) -> Option<Away> {
    if watch_lock && is_locked() {
        Some(Away::Locked)
    } else if watch_remote && is_remote() {
        Some(Away::Remote)
    } else {
        None
    }
}

fn is_remote() -> bool {
    // SAFETY: GetSystemMetrics hat keine Vorbedingungen.
    unsafe { GetSystemMetrics(SM_REMOTESESSION) != 0 }
}

/// Lässt sich die Sitzung nicht abfragen, gilt sie als nicht gesperrt – im Zweifel leuchtet
/// das Licht.
fn is_locked() -> bool {
    let mut buffer: *mut u16 = null_mut();
    let mut bytes = 0u32;
    // SAFETY: Bei Erfolg zeigt `buffer` auf `bytes` Bytes, die Windows angelegt hat und die wir
    // mit WTSFreeMemory freigeben; gelesen wird nur, wenn die Struktur vollständig hineinpasst.
    unsafe {
        let ok = WTSQuerySessionInformationW(
            WTS_CURRENT_SERVER_HANDLE,
            WTS_CURRENT_SESSION,
            WTSSessionInfoEx,
            &mut buffer,
            &mut bytes,
        );
        if ok == 0 || buffer.is_null() {
            return false;
        }
        let mut locked = false;
        if bytes as usize >= size_of::<WTSINFOEXW>() {
            let info = std::ptr::read_unaligned(buffer.cast::<WTSINFOEXW>());
            if info.Level == 1 {
                let level1 = info.Data.WTSInfoExLevel1;
                locked = level1.SessionFlags as u32 == WTS_SESSIONSTATE_LOCK || level1.SessionState != WTSActive;
            }
        }
        WTSFreeMemory(buffer.cast());
        locked
    }
}
