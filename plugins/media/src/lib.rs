//! RustyBusylight-Modul „Medien": fragt jede Sekunde die Windows-Mediensteuerung (System Media
//! Transport Controls) ab und meldet „Medien", solange irgendeine Sitzung abspielt – Browser,
//! Spotify, Mediaplayer usw. Auf Anweisung des Hosts (Schalter „Medien bei Anruf pausieren") hält es
//! die laufende Wiedergabe an und setzt später genau die selbst angehaltenen Sitzungen fort.
//! Rust-Portierung von CallMonitors `MediaPlaybackWatcher`.
//!
//! Abfragen statt Ereignisse: Der Zustand wird jeden Durchlauf neu berechnet, hängende oder
//! verwaiste Sitzungen heilen sich damit von selbst.
#![cfg(windows)]

use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use rustybusylight_plugin_api::{export_plugin, HostHandle, PausesMedia, Plugin, State};
use windows::Media::Control::{
    GlobalSystemMediaTransportControlsSession as Session,
    GlobalSystemMediaTransportControlsSessionManager as SessionManager,
    GlobalSystemMediaTransportControlsSessionPlaybackStatus as PlaybackStatus,
};

const POLL: Duration = Duration::from_secs(1);

struct Media {
    /// Überträgt `pause_media` an den Abfrage-Thread; abgehängt = stoppen.
    pause: Sender<bool>,
    thread: JoinHandle<()>,
}

impl Plugin for Media {
    const NAME: &'static std::ffi::CStr = c"Medien";

    fn start(host: HostHandle) -> Result<Self, String> {
        let (pause, pause_rx) = mpsc::channel();
        let thread = thread::Builder::new()
            .name("rustybusylight-media".into())
            .spawn(move || run(&host, &pause_rx))
            .map_err(|e| format!("Thread konnte nicht starten: {e}"))?;
        Ok(Self { pause, thread })
    }

    fn stop(self) {
        drop(self.pause); // weckt den Abfrage-Thread sofort
        let _ = self.thread.join();
    }
}

impl PausesMedia for Media {
    fn pause_media(&self, pause: bool) {
        let _ = self.pause.send(pause);
    }
}

export_plugin!(Media, pause_media);

fn run(host: &HostHandle, commands: &Receiver<bool>) {
    // Über die Laufzeit gehalten; nach einem Fehler verworfen und neu angefordert.
    let mut manager: Option<SessionManager> = None;
    let mut reported = false;
    // Dauerfehler (z. B. Mediensteuerung in der Sitzung nicht verfügbar) nur einmal melden –
    // sonst käme eine Warnung pro Sekunde.
    let mut logged_failure = false;

    // Soll die Wiedergabe pausiert sein, und ist das schon umgesetzt? Pausiert wird nur einmal je
    // Anruf: Was der Nutzer währenddessen selbst startet, läuft weiter.
    let mut want_paused = false;
    let mut is_paused = false;
    // Die Sitzungen, die dieses Modul pausiert hat – nur sie werden wieder fortgesetzt.
    let mut paused: Vec<Session> = Vec::new();

    loop {
        if want_paused != is_paused {
            if want_paused {
                // Schlägt schon die Abfrage fehl, bleibt der Auftrag für den nächsten Durchlauf stehen.
                is_paused = pause_playing(&mut manager, &mut paused, host).is_ok();
            } else {
                resume(&mut paused, host);
                is_paused = false;
            }
        }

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

        match commands.recv_timeout(POLL) {
            // Haben sich mehrere Aufträge angesammelt, zählt nur der letzte.
            Ok(pause) => want_paused = commands.try_iter().last().unwrap_or(pause),
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => break,
        }
    }

    // Beim Stoppen nichts zurücklassen: weder pausierte Wiedergabe noch einen Zustand.
    resume(&mut paused, host);
    if reported {
        host.set_state(State::Idle);
    }
}

fn get_manager(manager: &mut Option<SessionManager>) -> windows::core::Result<&SessionManager> {
    Ok(match manager {
        Some(manager) => manager,
        None => manager.insert(SessionManager::RequestAsync()?.join()?),
    })
}

/// Als Wiedergabe zählt nur der Status „Playing"; pausiert, gestoppt, geschlossen oder im Wechsel
/// gilt als „spielt nicht". Das gilt auch für eine Sitzung, die gerade verschwindet: Sie soll die
/// Abfrage der übrigen nicht scheitern lassen.
fn plays(session: &Session) -> bool {
    session.GetPlaybackInfo().and_then(|info| info.PlaybackStatus()) == Ok(PlaybackStatus::Playing)
}

/// Spielt gerade irgendeine Sitzung ab?
fn is_playing(manager: &mut Option<SessionManager>) -> windows::core::Result<bool> {
    Ok(get_manager(manager)?.GetSessions()?.into_iter().any(|session| plays(&session)))
}

/// Name des abspielenden Programms fürs Log, z. B. `Spotify.exe`.
fn app_name(session: &Session) -> String {
    session.SourceAppUserModelId().map_or_else(|_| "unbekanntes Programm".into(), |id| String::from_utf16_lossy(&id))
}

/// Pausiert alle gerade abspielenden Sitzungen und merkt sie sich in `paused`.
fn pause_playing(
    manager: &mut Option<SessionManager>,
    paused: &mut Vec<Session>,
    host: &HostHandle,
) -> windows::core::Result<()> {
    for session in get_manager(manager)?.GetSessions()? {
        if !plays(&session) {
            continue;
        }
        let name = app_name(&session);
        match session.TryPauseAsync().and_then(|request| request.join()) {
            Ok(true) => {
                host.log(&format!("Wiedergabe pausiert: {name}."));
                paused.push(session);
            }
            Ok(false) => host.log(&format!("Wiedergabe lässt sich nicht pausieren: {name}.")),
            Err(e) => host.log(&format!("WARNUNG: Wiedergabe konnte nicht pausiert werden: {name} ({e}).")),
        }
    }
    Ok(())
}

/// Setzt die von [`pause_playing`] angehaltenen Sitzungen fort.
fn resume(paused: &mut Vec<Session>, host: &HostHandle) {
    for session in paused.drain(..) {
        let name = app_name(&session);
        match session.TryPlayAsync().and_then(|request| request.join()) {
            Ok(true) => host.log(&format!("Wiedergabe fortgesetzt: {name}.")),
            Ok(false) => host.log(&format!("Wiedergabe lässt sich nicht fortsetzen: {name}.")),
            Err(e) => host.log(&format!("WARNUNG: Wiedergabe konnte nicht fortgesetzt werden: {name} ({e}).")),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rustybusylight_plugin_api::{Host, ABI_VERSION};
    use std::ffi::c_void;
    use windows::core::HSTRING;
    use windows::Foundation::Uri;
    use windows::Media::Core::MediaSource;
    use windows::Media::Playback::{MediaPlaybackState, MediaPlayer};

    unsafe extern "C" fn set_state(_: *mut c_void, _: u32) {}
    unsafe extern "C" fn log(_: *mut c_void, msg: *const u8, len: usize) {
        println!("{}", String::from_utf8_lossy(std::slice::from_raw_parts(msg, len)));
    }

    /// Wartet, bis der Player den Zustand erreicht und kurz danach noch immer hat.
    fn expect(player: &MediaPlayer, state: MediaPlaybackState, what: &str) {
        let now = || player.PlaybackSession().unwrap().PlaybackState().unwrap();
        for _ in 0..50 {
            if now() == state {
                break;
            }
            thread::sleep(Duration::from_millis(100));
        }
        thread::sleep(Duration::from_millis(500));
        assert_eq!(now(), state, "{what}");
    }

    /// Spielt stumm einen Windows-Klang in Schleife und steuert ihn über die echten DLL-Exporte:
    /// `cargo test -p rustybusylight-media -- --ignored`
    #[test]
    #[ignore = "braucht eine Desktop-Sitzung mit Audiogerät, in der sonst nichts abspielt"]
    fn pausiert_und_setzt_fort() {
        const PLAYING: MediaPlaybackState = MediaPlaybackState::Playing;
        const PAUSED: MediaPlaybackState = MediaPlaybackState::Paused;
        assert!(!is_playing(&mut None).unwrap(), "es spielt schon etwas ab");

        let player = MediaPlayer::new().unwrap();
        let uri = Uri::CreateUri(&HSTRING::from("file:///C:/Windows/Media/Alarm01.wav")).unwrap();
        player.SetVolume(0.0).unwrap();
        player.SetIsLoopingEnabled(true).unwrap();
        player.SetSource(&MediaSource::CreateFromUri(&uri).unwrap()).unwrap();
        player.Play().unwrap();
        expect(&player, PLAYING, "Vorbereitung");
        assert!(is_playing(&mut None).unwrap(), "Windows kennt die Sitzung nicht");

        let host = Host {
            abi_version: ABI_VERSION,
            ctx: std::ptr::null_mut(),
            set_state,
            log,
            data_dir: std::ptr::null(),
            data_dir_len: 0,
        };
        // SAFETY: `host` überlebt das Modul; die Rückrufe benutzen `ctx` nicht.
        let start = || assert_eq!(unsafe { rustybusylight_plugin_start(&host) }, 0);

        start();
        expect(&player, PLAYING, "ohne Anruf");
        rustybusylight_plugin_pause_media(1);
        expect(&player, PAUSED, "Anruf");
        rustybusylight_plugin_pause_media(0);
        expect(&player, PLAYING, "Anruf vorbei");

        rustybusylight_plugin_pause_media(1);
        expect(&player, PAUSED, "zweiter Anruf");
        player.Play().unwrap();
        thread::sleep(POLL * 2);
        expect(&player, PLAYING, "im Gespräch selbst gestartet");
        rustybusylight_plugin_pause_media(0);

        player.Pause().unwrap();
        expect(&player, PAUSED, "vom Nutzer pausiert");
        rustybusylight_plugin_pause_media(1);
        rustybusylight_plugin_pause_media(0);
        thread::sleep(POLL * 2);
        expect(&player, PAUSED, "vom Nutzer pausiert, Anruf vorbei");

        player.Play().unwrap();
        expect(&player, PLAYING, "wieder an");
        rustybusylight_plugin_pause_media(1);
        expect(&player, PAUSED, "dritter Anruf");
        rustybusylight_plugin_stop();
        expect(&player, PLAYING, "Modul im Anruf abgeschaltet");
    }
}
