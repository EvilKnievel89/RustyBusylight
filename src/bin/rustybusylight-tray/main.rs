//! Tray-Programm: steuert das Busylight über ein Kontextmenü im Infobereich
//! (Farben je Zustand, Blinken, Polizei-Modus, Klingelton, Lautstärke) – nach dem Vorbild
//! des CallMonitor-Menüs.

// Kein Konsolenfenster; Meldungen landen in der Log-Datei.
#![cfg_attr(windows, windows_subsystem = "windows")]

#[cfg(windows)]
mod logfile;
#[cfg(windows)]
mod plugins;
#[cfg(windows)]
mod session;
#[cfg(windows)]
mod settings;
#[cfg(windows)]
mod tray;
#[cfg(windows)]
mod update;

#[cfg(windows)]
fn main() {
    tray::run();
}

#[cfg(not(windows))]
fn main() {
    eprintln!("rustybusylight-tray läuft nur unter Windows.");
}
