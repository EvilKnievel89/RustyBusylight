//! RustyBusylight-Modul „Teams": verfolgt die aktive `MSTeams_*.log` des neuen Teams-Clients live
//! und meldet Anruf-/Meeting-Zustände an den Host. Liest nur. Rust-Portierung von CallMonitors
//! `TeamsCallWatcher`.
//!
//! Der Log-Ordner lässt sich über die Umgebungsvariable `RUSTYBUSYLIGHT_TEAMS_LOG_DIR` umlenken.

mod tracker;

use std::path::PathBuf;
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use rustybusylight_logtail::LogTail;
use rustybusylight_plugin_api::{export_plugin, HostHandle, Plugin, State};
use tracker::CallTracker;

const POLL: Duration = Duration::from_millis(250);
const POLL_NO_LOG: Duration = Duration::from_secs(1);

/// Ein Klingeln, das so lange weder verbunden noch beendet wurde, gilt als „Ende verpasst" und
/// wird zwangsweise beendet – Schutz vor endlosem Klingeln (real endet es nach < ~60 s).
const MAX_RING: Duration = Duration::from_secs(120);

struct Teams {
    stop: Sender<()>,
    thread: JoinHandle<()>,
}

impl Plugin for Teams {
    const NAME: &'static std::ffi::CStr = c"Teams";

    fn start(host: HostHandle) -> Result<Self, String> {
        let dir = log_directory().ok_or("Log-Ordner nicht ermittelbar (LOCALAPPDATA fehlt)")?;
        host.log(&format!("überwacht {}", dir.display()));

        let (stop, stop_rx) = mpsc::channel();
        let thread = thread::Builder::new()
            .name("rustybusylight-teams".into())
            .spawn(move || Watcher::new(host, dir).run(&stop_rx))
            .map_err(|e| format!("Thread konnte nicht starten: {e}"))?;
        Ok(Self { stop, thread })
    }

    fn stop(self) {
        drop(self.stop); // weckt den Tail-Thread sofort
        let _ = self.thread.join();
    }
}

export_plugin!(Teams);

/// Standard-Log-Verzeichnis des neuen Teams-Clients (MSTeams-MSIX-Paket).
fn log_directory() -> Option<PathBuf> {
    if let Some(dir) = std::env::var_os("RUSTYBUSYLIGHT_TEAMS_LOG_DIR").filter(|d| !d.is_empty()) {
        return Some(PathBuf::from(dir));
    }
    let local = std::env::var_os("LOCALAPPDATA")?;
    Some(PathBuf::from(local).join(r"Packages\MSTeams_8wekyb3d8bbwe\LocalCache\Microsoft\MSTeams\Logs"))
}

/// Verfolgt das Log und meldet Zustandsänderungen des Trackers an den Host.
struct Watcher {
    host: HostHandle,
    tail: LogTail,
    tracker: CallTracker,
    last: State,
    ringing_since: Instant,
}

impl Watcher {
    fn new(host: HostHandle, dir: PathBuf) -> Self {
        Self {
            host,
            tail: LogTail::new(dir, is_main_log),
            tracker: CallTracker::default(),
            last: State::Idle,
            ringing_since: Instant::now(),
        }
    }

    fn run(mut self, stop: &Receiver<()>) {
        loop {
            let (host, tracker) = (&self.host, &mut self.tracker);
            let mut changed = false;
            let polled =
                self.tail.poll(&|msg| host.log(msg), &mut |line| changed |= tracker.process_line(line));
            let pause = match polled {
                Ok(true) => POLL,
                Ok(false) => POLL_NO_LOG, // noch keine Logdatei (Teams evtl. nicht gestartet)
                Err(e) => {
                    self.host.log(&format!("WARNUNG: Fehler beim Lesen der Teams-Logdatei: {e}"));
                    POLL
                }
            };
            if changed {
                self.emit();
            }

            if self.last == State::Ringing && self.ringing_since.elapsed() > MAX_RING {
                self.host.log("Klingeln-Timeout – erzwinge 'beendet' (Ende-Signal verpasst?).");
                self.tracker.clear();
                self.emit();
            }

            // Timeout = weiter pollen; Signal oder abgehängter Sender = stoppen.
            if !matches!(stop.recv_timeout(pause), Err(RecvTimeoutError::Timeout)) {
                break;
            }
        }
        // Beim Stoppen keinen Zustand zurücklassen.
        self.tracker.clear();
        self.emit();
    }

    /// Meldet den Zustand an den Host – nur bei echter Änderung.
    fn emit(&mut self) {
        let state = self.tracker.state();
        if state == self.last {
            return;
        }
        self.last = state;
        if state == State::Ringing {
            self.ringing_since = Instant::now();
        }
        self.host.set_state(state);
    }
}

/// Die Haupt-App-Logdateien heißen `MSTeams_*.log`. NM/SlimCore/Update-Logs beginnen mit
/// `MSTeamsX…` und fallen durch das Muster bewusst heraus.
fn is_main_log(name: &str) -> bool {
    name.starts_with("MSTeams_") && name.ends_with(".log")
}
