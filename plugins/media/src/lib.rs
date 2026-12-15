//! RustyBusylight-Modul „Medien": fragt jede Sekunde die Windows-Mediensteuerung (System Media
//! Transport Controls) ab und meldet „Medien", solange irgendeine Sitzung abspielt – Browser,
//! Spotify, Mediaplayer usw. Rust-Portierung der Erkennung aus CallMonitors
//! `MediaPlaybackWatcher`; das Pausieren der Wiedergabe bei Anrufen ist nicht enthalten.
//!
//! Abfragen statt Ereignisse: Der Zustand wird jeden Durchlauf neu berechnet, hängende oder
//! verwaiste Sitzungen heilen sich damit von selbst.
#![cfg(windows)]

use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use rustybusylight_plugin_api::{export_plugin, HostHandle, Plugin, State};
use windows::Media::Control::{
    GlobalSystemMediaTransportControlsSessionManager as SessionManager,
    GlobalSystemMediaTransportControlsSessionPlaybackStatus as PlaybackStatus,
};

const POLL: Duration = Duration::from_secs(1);

struct Media {
    stop: Sender<()>,
    thread: JoinHandle<()>,
}

impl Plugin for Media {
    const NAME: &'static std::ffi::CStr = c"Medien";

    fn start(host: HostHandle) -> Result<Self, String> {
        let (stop, stop_rx) = mpsc::channel();
        let thread = thread::Builder::new()
            .name("rustybusylight-media".into())
            .spawn(move || run(&host, &stop_rx))
            .map_err(|e| format!("Thread konnte nicht starten: {e}"))?;
        Ok(Self { stop, thread })
    }

    fn stop(self) {
        drop(self.stop); // weckt den Abfrage-Thread sofort
        let _ = self.thread.join();
    }
}

export_plugin!(Media);

fn run(host: &HostHandle, stop: &Receiver<()>) {
    // Über die Laufzeit gehalten; nach einem Fehler verworfen und neu angefordert.
    let mut manager: Option<SessionManager> = None;
    let mut reported = false;
    // Dauerfehler (z. B. Mediensteuerung in der Sitzung nicht verfügbar) nur einmal melden –
    // sonst käme eine Warnung pro Sekunde.
    let mut logged_failure = false;

    loop {
        let playing = match is_playing(&mut manager) {
            Ok(playing) => {
                logged_failure = false;
                playing
            }
            Err(e) => {
                if !logged_failure {
                    host.log(&format!(
                        "WARNUNG: Medien-Abfrage fehlgeschlagen (weitere gleichartige Meldungen unterdrückt): {e}"
                    ));
                    logged_failure = true;
                }
                manager = None;
                false // im Zweifel „spielt nicht"
            }
        };

        if playing != reported {
            reported = playing;
            host.set_state(if playing { State::Media } else { State::Idle });
        }

        // Timeout = weiter abfragen; Signal oder abgehängter Sender = stoppen.
        if !matches!(stop.recv_timeout(POLL), Err(RecvTimeoutError::Timeout)) {
            break;
        }
    }

    // Beim Stoppen keinen Zustand zurücklassen.
    if reported {
        host.set_state(State::Idle);
    }
}

/// Spielt gerade irgendeine Sitzung ab? Als Wiedergabe zählt nur der Status „Playing";
/// pausiert, gestoppt, geschlossen oder im Wechsel gilt als „spielt nicht".
fn is_playing(manager: &mut Option<SessionManager>) -> windows::core::Result<bool> {
    let manager = match manager {
        Some(manager) => manager,
        None => manager.insert(SessionManager::RequestAsync()?.join()?),
    };
    for session in manager.GetSessions()? {
        // Eine einzelne Sitzung, die gerade verschwindet, soll die Abfrage nicht scheitern lassen.
        let status = session.GetPlaybackInfo().and_then(|info| info.PlaybackStatus());
        if status == Ok(PlaybackStatus::Playing) {
            return Ok(true);
        }
    }
    Ok(false)
}
