//! Direkte HID-Ansteuerung eines Kuando Busylight (Omega/Alpha) oder EPOS UI 20 BL USB
//! – ohne die proprietäre Hersteller-Software. Rust-Portierung der Geräteschicht aus CallMonitor (`src/Busylight`).
//!
//! ```no_run
//! use rustybusylight::{Busylight, Rgb, Sound};
//!
//! let light = Busylight::new(|msg| eprintln!("{msg}"));
//! light.set_solid(Rgb::new(255, 0, 0), Sound::SILENT);
//! std::thread::sleep(std::time::Duration::from_secs(30)); // Keep-Alive läuft im Hintergrund
//! // Drop schaltet Licht und Ton aus.
//! ```

mod cancel;
mod controller;
pub mod epos;
mod notifier;
pub mod palette;
pub mod protocol;
mod rgb;
pub mod ringtone;
mod sound;

pub use cancel::CancelToken;
pub use controller::{list_devices, Busylight, Model};
pub use notifier::{Config, Effect, Mode, Notifier};
pub use rgb::Rgb;
pub use sound::Sound;
