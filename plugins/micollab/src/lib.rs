//! RustyBusylight-Modul „MiCollab": liest die aktive `UcaLog*`-Datei des Mitel-MiCollab-Clients live
//! mit und meldet Anruf-Zustände an den Host. Liest nur. Rust-Portierung von CallMonitors
//! `MiCollabCallMonitor` – ohne Telefonbuch, Popup und Journal, nur der Zustand fürs Licht.
//!
//! Wie im Vorbild: Ein eingehender Anruf klingelt, ein verbundener Anruf (ein- wie ausgehend)
//! gilt als Gespräch; ausgehendes Wählen allein ändert das Licht nicht.
//!
//! Der Log-Ordner lässt sich über die Umgebungsvariable `RUSTYBUSYLIGHT_MICOLLAB_LOG_DIR` umlenken.

mod parser;

use std::path::PathBuf;
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use rustybusylight_logtail::LogTail;
use rustybusylight_plugin_api::{export_plugin, HostHandle, Plugin, State};
use parser::{Event, Parser};

const POLL: Duration = Duration::from_millis(250);
const POLL_NO_LOG: Duration = Duration::from_secs(1);

/// Ein Klingeln, das so lange weder verbunden noch beendet wurde, gilt fürs Licht als vorbei.
/// Der Anruf selbst bleibt verfolgt: Kommt später doch noch „verbunden", zeigt das Licht das an.
const MAX_RING: Duration = Duration::from_secs(120);

struct MiCollab {
    stop: Sender<()>,
    thread: JoinHandle<()>,
}

impl Plugin for MiCollab {
    const NAME: &'static std::ffi::CStr = c"MiCollab";

    fn start(host: HostHandle) -> Result<Self, String> {
        let dir = log_directory().ok_or("Log-Ordner nicht ermittelbar (APPDATA fehlt)")?;
        host.log(&format!("überwacht {}", dir.display()));

        let (stop, stop_rx) = mpsc::channel();
        let thread = thread::Builder::new()
            .name("rustybusylight-micollab".into())
            .spawn(move || Watcher::new(host, dir).run(&stop_rx))
            .map_err(|e| format!("Thread konnte nicht starten: {e}"))?;
        Ok(Self { stop, thread })
    }

    fn stop(self) {
        drop(self.stop); // weckt den Tail-Thread sofort
        let _ = self.thread.join();
    }
}

export_plugin!(MiCollab);

/// Standard-Log-Verzeichnis des MiCollab-Clients.
fn log_directory() -> Option<PathBuf> {
    if let Some(dir) = std::env::var_os("RUSTYBUSYLIGHT_MICOLLAB_LOG_DIR").filter(|d| !d.is_empty()) {
        return Some(PathBuf::from(dir));
    }
    let roaming = std::env::var_os("APPDATA")?;
    Some(PathBuf::from(roaming).join(r"Mitel Networks Corporation\MiCollab\log"))
}

/// Die aktive Datei heißt `UcaLog0`; ältere Inhalte wandern in höher nummerierte `UcaLog*`.
fn is_uca_log(name: &str) -> bool {
    name.starts_with("UcaLog")
}

struct Watcher {
    host: HostHandle,
    tail: LogTail,
    parser: Parser,
    /// Zustand laut Log.
    state: State,
    /// Zuletzt an den Host gemeldeter Zustand.
    reported: State,
    ringing_since: Instant,
}

impl Watcher {
    fn new(host: HostHandle, dir: PathBuf) -> Self {
        Self {
            host,
            tail: LogTail::new(dir, is_uca_log),
            parser: Parser::default(),
            state: State::Idle,
            reported: State::Idle,
            ringing_since: Instant::now(),
        }
    }

    fn run(mut self, stop: &Receiver<()>) {
        loop {
            let (host, parser, state, ringing_since) =
                (&self.host, &mut self.parser, &mut self.state, &mut self.ringing_since);
            let polled = self.tail.poll(&|msg| host.log(msg), &mut |line| {
                let Some(event) = parser.feed(line) else { return };
                match event {
                    Event::Started { incoming: true } => {
                        host.log("Eingehender Anruf.");
                        *state = State::Ringing;
                        *ringing_since = Instant::now();
                    }
                    // Wählen allein zeigt das Licht nicht an – erst das verbundene Gespräch.
                    // Ein evtl. nie beendeter Vorgänger-Anruf ist damit aber abgelöst.
                    Event::Started { incoming: false } => {
                        host.log("Ausgehender Anruf.");
                        *state = State::Idle;
                    }
                    Event::Connected => {
                        host.log("Anruf verbunden.");
                        *state = State::InCall;
                    }
                    Event::Ended => {
                        host.log("Anruf beendet.");
                        *state = State::Idle;
                    }
                }
            });

            let pause = match polled {
                Ok(true) => POLL,
                Ok(false) => POLL_NO_LOG, // noch keine Logdatei (MiCollab evtl. nicht gestartet)
                Err(e) => {
                    self.host.log(&format!("WARNUNG: Fehler beim Lesen der MiCollab-Logdatei: {e}"));
                    POLL
                }
            };

            if self.state == State::Ringing && self.ringing_since.elapsed() > MAX_RING {
                self.host.log("Klingel-Timeout – Licht wird freigegeben (Ende-Signal verpasst?).");
                self.state = State::Idle;
            }
            self.report();

            // Timeout = weiter pollen; Signal oder abgehängter Sender = stoppen.
            if !matches!(stop.recv_timeout(pause), Err(RecvTimeoutError::Timeout)) {
                break;
            }
        }
        // Beim Stoppen keinen Zustand zurücklassen.
        self.state = State::Idle;
        self.report();
    }

    /// Meldet den Zustand an den Host – nur bei echter Änderung.
    fn report(&mut self) {
        if self.state != self.reported {
            self.reported = self.state;
            self.host.set_state(self.state);
        }
    }
}
