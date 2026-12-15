use std::sync::mpsc::{self, RecvTimeoutError};
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use hidapi::{DeviceInfo, HidApi, HidDevice, HidError};

use crate::{epos, protocol, CancelToken, Rgb, Sound};

// Plenom/Kuando. Omega = 0x3BCD (getestet), 0x3BCF (neuere Omega-Revision),
// Alpha = 0x3BCA – alle mit demselben 64-Byte-Protokoll.
const VENDOR_ID: u16 = 0x27BB;
const PRODUCT_IDS: [u16; 3] = [0x3BCD, 0x3BCF, 0x3BCA];

// EPOS/Sennheiser UI 20 BL USB. Hier zählt nur die exakte PID: Unter derselben VID melden sich
// auch Headsets, an die keine Lichtpakete gehen dürfen.
const EPOS_VENDOR_ID: u16 = 0x1395;
const EPOS_PRODUCT_ID: u16 = 0x0074;
const EPOS_USAGE_PAGE: u16 = 0xFF00;

// Weniger als der Geräte-Watchdog (~15 s), damit das Licht lückenlos bleibt.
const KEEP_ALIVE_INTERVAL: Duration = Duration::from_secs(8);

// Ein EPOS-Ton endet von selbst (das Telefonklingeln nach ~4 s), das Kuando klingelt durch.
// Deshalb wird er in diesem Abstand neu ausgelöst – mit kurzer Pause, wie bei einem Telefon.
const EPOS_RING_INTERVAL: Duration = Duration::from_secs(5);

// So lange wird höchstens auf die Antwort des EPOS gewartet; normal sind wenige Millisekunden.
const EPOS_REPLY_TIMEOUT: Duration = Duration::from_millis(100);

type LogFn = Arc<dyn Fn(&str) + Send + Sync>;

/// Direkte HID-Ansteuerung eines Kuando Busylight (Omega/Alpha) oder EPOS UI 20 BL.
/// Sind beide angeschlossen, wird das Kuando benutzt.
///
/// Hält das Gerät per periodischem Keep-Alive wach (der Omega-Watchdog schaltet sonst nach
/// ~15 s ab). Threadsicher (`&self`-Methoden, in `Arc` teilbar): alle Schreibpfade sind über
/// einen Mutex serialisiert. Hot-Plug wird abgefangen: Bei Schreibfehlern gilt das Gerät als
/// getrennt; das Keep-Alive öffnet es später wieder und sendet den zuletzt gewünschten Zustand
/// erneut. `Drop` schaltet Licht und Ton aus.
pub struct Busylight {
    state: Arc<Mutex<State>>,
    log: LogFn,
    /// Weckt den Keep-Alive-Thread, damit er seinen nächsten Termin neu bestimmt; wird der
    /// Sender verworfen, endet der Thread.
    wake_keep_alive: Option<mpsc::Sender<()>>,
    keep_alive: Option<JoinHandle<()>>,
}

struct State {
    api: Option<HidApi>,
    device: Option<(HidDevice, Model)>,
    was_connected: bool,
    /// Zuletzt gewünschter Zustand, um ihn nach einem Reconnect erneut zu senden.
    desired: Command,
    /// Der Ton, der am EPOS gerade klingelt, und wann er neu auszulösen ist.
    epos_ring: Option<(epos::Tone, Instant)>,
}

/// Was das Gerät tun soll – unabhängig vom Protokoll des jeweiligen Modells.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Command {
    /// Noch nichts angefordert: Licht und Ton bleiben, wie sie sind.
    Untouched,
    Solid(Rgb, Sound),
    Off,
}

impl Command {
    fn sound(self) -> Sound {
        match self {
            Command::Untouched => Sound::KeepCurrent,
            Command::Solid(_, sound) => sound,
            Command::Off => Sound::Silent,
        }
    }

    /// Der Zustand, der nach `self` und dann `next` gilt. Ein `KeepCurrent`-Schritt darf den
    /// zuletzt gesetzten Ton-Zustand NICHT überschreiben, sonst bliebe ein frisch geöffnetes
    /// Gerät stumm.
    fn then(self, next: Command) -> Command {
        match next {
            Command::Solid(color, Sound::KeepCurrent) => Command::Solid(color, self.sound()),
            next => next,
        }
    }
}

/// Die unterstützten Modellreihen.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Model {
    Kuando,
    Epos,
}

impl Model {
    fn detect(vendor_id: u16, product_id: u16, usage_page: u16) -> Option<Self> {
        match (vendor_id, product_id, usage_page) {
            (VENDOR_ID, _, _) => Some(Model::Kuando),
            (EPOS_VENDOR_ID, EPOS_PRODUCT_ID, EPOS_USAGE_PAGE) => Some(Model::Epos),
            _ => None,
        }
    }

    fn of(info: &DeviceInfo) -> Option<Self> {
        Self::detect(info.vendor_id(), info.product_id(), info.usage_page())
    }

    /// Die Pakete für `command` (leer, wenn nichts zu senden ist). `ringing`: Am EPOS klingelt
    /// gerade ein Ton; nur dann braucht ein stummer Schritt dort ein zusätzliches Stopp-Paket.
    fn encode(self, command: Command, ringing: bool) -> Vec<Vec<u8>> {
        match (self, command) {
            (Model::Kuando, Command::Untouched) => vec![protocol::build_keep_alive().to_vec()],
            (Model::Kuando, Command::Solid(color, sound)) => {
                vec![protocol::build_solid(color, sound.to_audio_byte()).to_vec()]
            }
            (Model::Kuando, Command::Off) => vec![protocol::build_off().to_vec()],
            (Model::Epos, Command::Untouched) => Vec::new(),
            (Model::Epos, Command::Solid(color, sound)) => {
                let mut reports = vec![epos::build_color(color).to_vec()];
                match sound {
                    Sound::Ring { epos: tone, .. } => reports.push(epos::build_tone(tone).to_vec()),
                    Sound::Silent if ringing => reports.push(epos::build_silence().to_vec()),
                    Sound::Silent | Sound::KeepCurrent => {}
                }
                reports
            }
            // Ausdrücklich „aus": immer stoppen, auch einen Ton aus einem früheren Programmlauf.
            (Model::Epos, Command::Off) => {
                vec![epos::build_color(Rgb::OFF).to_vec(), epos::build_silence().to_vec()]
            }
        }
    }

    /// Ein Paket, das nichts Sichtbares ändert: hält das Gerät wach und deckt ein Abstecken auf.
    /// Das EPOS kennt kein eigenes Keep-Alive, deshalb bekommt es die geltende Farbe noch einmal –
    /// nie den Ton, der würde sonst von vorn beginnen.
    fn keep_alive(self, desired: Command) -> Option<Vec<u8>> {
        match (self, desired) {
            (Model::Kuando, _) => Some(protocol::build_keep_alive().to_vec()),
            (Model::Epos, Command::Untouched) => None,
            (Model::Epos, Command::Solid(color, _)) => Some(epos::build_color(color).to_vec()),
            (Model::Epos, Command::Off) => Some(epos::build_color(Rgb::OFF).to_vec()),
        }
    }
}

impl Busylight {
    /// Sucht und öffnet das Gerät und startet das Keep-Alive. Schlägt nie fehl: Ist (noch) kein
    /// Gerät angeschlossen, wird das im Log vermerkt und im Hintergrund weiter gesucht.
    pub fn new(log: impl Fn(&str) + Send + Sync + 'static) -> Self {
        let log: LogFn = Arc::new(log);
        let mut state = State {
            api: None,
            device: None,
            was_connected: false,
            desired: Command::Untouched,
            epos_ring: None,
        };
        // Startdiagnose immer ausführlich: So steht im Log, ob ein Busylight gefunden wurde.
        state.try_open(&log, true);
        let state = Arc::new(Mutex::new(state));

        let (wake_tx, wake_rx) = mpsc::channel::<()>();
        let keep_alive = {
            let state = Arc::clone(&state);
            let thread_log = Arc::clone(&log);
            thread::Builder::new()
                .name("rustybusylight-keepalive".into())
                .spawn(move || {
                    let mut next_keep_alive = Instant::now() + KEEP_ALIVE_INTERVAL;
                    loop {
                        let next_ring = lock(&state).epos_ring.map(|(_, at)| at);
                        let next = next_ring.map_or(next_keep_alive, |at| at.min(next_keep_alive));
                        match wake_rx.recv_timeout(next.saturating_duration_since(Instant::now())) {
                            Ok(()) => continue, // ein Ton hat begonnen → Termin neu bestimmen
                            Err(RecvTimeoutError::Disconnected) => return,
                            Err(RecvTimeoutError::Timeout) => {}
                        }
                        let mut state = lock(&state);
                        if Instant::now() >= next_keep_alive {
                            state.keep_alive(&thread_log);
                            next_keep_alive = Instant::now() + KEEP_ALIVE_INTERVAL;
                        }
                        state.repeat_epos_ring(&thread_log, Instant::now());
                    }
                })
                .map_err(|e| log(&format!("Busylight: Keep-Alive-Thread konnte nicht starten ({e}).")))
                .ok()
        };

        Self { state, log, wake_keep_alive: Some(wake_tx), keep_alive }
    }

    /// Ob aktuell ein Gerät geöffnet ist (Hot-Plug: kann sich zur Laufzeit ändern).
    pub fn is_connected(&self) -> bool {
        self.model().is_some()
    }

    /// Das Modell des gerade geöffneten Geräts.
    pub fn model(&self) -> Option<Model> {
        lock(&self.state).device.as_ref().map(|(_, model)| *model)
    }

    /// Dauerlicht in der angegebenen Farbe, optional mit Ton aus dem eingebauten Lautsprecher.
    /// Ein Klingelton läuft, bis ein späterer Schritt ihn mit [`Sound::Silent`] beendet.
    /// Blink-/Fade-Effekte baut man software-seitig aus mehreren solchen Schritten auf.
    pub fn set_solid(&self, color: Rgb, sound: Sound) {
        self.apply(Command::Solid(color, sound));
    }

    /// Licht und Ton aus.
    pub fn off(&self) {
        self.apply(Command::Off);
    }

    /// Spielt einmal einen sanften Farbverlauf durch den Farbkreis (~2,5 s) und endet auf
    /// `final_color`. Blockiert bis zum Ende; bei Abbruch kehrt die Methode sofort zurück,
    /// ohne `final_color` zu setzen.
    pub fn play_color_cycle(&self, final_color: Rgb, cancel: &CancelToken) {
        const STEPS: u32 = 100;
        const DELAY: Duration = Duration::from_millis(25);

        for i in 0..STEPS {
            if cancel.is_cancelled() {
                return;
            }
            self.set_solid(Rgb::from_hue(360.0 * f64::from(i) / f64::from(STEPS)), Sound::Silent);
            if cancel.wait(DELAY) {
                return;
            }
        }
        self.set_solid(final_color, Sound::Silent);
    }

    fn apply(&self, command: Command) {
        let mut state = lock(&self.state);
        // Exakt das Angeforderte senden (`KeepCurrent` lässt einen laufenden Ton unberührt), für
        // einen Reconnect aber den daraus folgenden Gesamtzustand merken.
        state.send(&self.log, command);
        state.desired = state.desired.then(command);
        if let (Command::Solid(_, Sound::Ring { .. }), Some(wake)) = (command, &self.wake_keep_alive) {
            let _ = wake.send(());
        }
    }
}

impl Drop for Busylight {
    fn drop(&mut self) {
        drop(self.wake_keep_alive.take()); // weckt den Keep-Alive-Thread sofort
        if let Some(handle) = self.keep_alive.take() {
            let _ = handle.join();
        }
        let mut state = lock(&self.state);
        state.send(&self.log, Command::Off);
        state.device = None;
    }
}

impl State {
    fn keep_alive(&mut self, log: &LogFn) {
        let Some((_, model)) = &self.device else {
            // Getrennt → erneut öffnen und den gewünschten Zustand wiederherstellen.
            if self.try_open(log, false) {
                self.send(log, self.desired);
            }
            return;
        };
        if let Some(report) = model.keep_alive(self.desired) {
            self.write(log, &report);
        }
    }

    fn send(&mut self, log: &LogFn, command: Command) {
        let Some((_, model)) = self.device else { return };
        for report in model.encode(command, self.epos_ring.is_some()) {
            self.write(log, &report);
        }
        // Ging ein Schreibversuch schief, ist das Gerät jetzt weg und damit auch sein Ton.
        self.epos_ring = match command {
            _ if self.device.is_none() || model != Model::Epos => None,
            Command::Solid(_, Sound::Ring { epos: tone, .. }) => Some((tone, Instant::now() + EPOS_RING_INTERVAL)),
            Command::Solid(_, Sound::KeepCurrent) | Command::Untouched => self.epos_ring,
            Command::Solid(_, Sound::Silent) | Command::Off => None,
        };
    }

    /// Löst den am EPOS laufenden Klingelton erneut aus, sobald er fällig ist.
    fn repeat_epos_ring(&mut self, log: &LogFn, now: Instant) {
        match self.epos_ring {
            Some((tone, at)) if now >= at => {
                self.epos_ring = Some((tone, now + EPOS_RING_INTERVAL));
                self.write(log, &epos::build_tone(tone));
            }
            _ => {}
        }
    }

    /// Schreibt einen Report; markiert das Gerät bei Fehlern als getrennt.
    fn write(&mut self, log: &LogFn, report: &[u8]) {
        let Some((device, model)) = &self.device else { return };
        if let Err(e) = write_report(device, *model, report) {
            log(&format!("Busylight: Schreibfehler ({e}) – Gerät gilt als getrennt."));
            self.device = None;
            self.epos_ring = None;
        }
    }

    /// Versucht, das Gerät zu öffnen. `verbose` erzwingt eine ausführliche Fund-/Fehlanzeige
    /// (Startdiagnose); sonst wird „nicht gefunden" nur bei einem Zustandswechsel geloggt.
    fn try_open(&mut self, log: &LogFn, verbose: bool) -> bool {
        // HidApi::new() scannt selbst; eine vorhandene Instanz muss für Hot-Plug neu scannen.
        let scan = match &mut self.api {
            Some(api) => api.refresh_devices(),
            None => HidApi::new().map(|api| self.api = Some(api)),
        };
        if let Err(e) = scan {
            log(&format!("Busylight: Fehler beim Scannen der HID-Geräte ({e})."));
            return false;
        }
        let Some(api) = &self.api else { return false };

        let total = api.device_list().count();
        let mut candidates: Vec<(&DeviceInfo, Model)> =
            api.device_list().filter_map(|d| Model::of(d).map(|m| (d, m))).collect();
        // Kuando vor EPOS, darin gewinnt die bekannte PID. Sonst greift der Fallback: Plenom
        // vergibt für neue Hardware-Revisionen neue PIDs, das Protokoll bleibt aber gleich.
        candidates.sort_by_key(|(d, model)| (*model != Model::Kuando, !is_known(d)));

        // Ein Gerät kann mehrere HID-Interfaces melden. Benutzt wird das erste, das sich öffnen
        // lässt UND einen Report annimmt – geprüft mit einem Keep-Alive, das weder Farbe noch Ton
        // verändert.
        let mut failures = Vec::new();
        for (info, model) in candidates {
            let opened = info.open_device(api).and_then(|dev| {
                if let Some(probe) = model.keep_alive(self.desired) {
                    write_report(&dev, model, &probe)?;
                }
                Ok(dev)
            });
            match opened {
                Ok(device) => {
                    let note = match model {
                        Model::Epos => "",
                        Model::Kuando if is_known(info) => "",
                        Model::Kuando => " (unbekannte PID, per Plenom-Fallback übernommen)",
                    };
                    log(&format!("Busylight verbunden{note}: {}.", describe(info)));
                    self.device = Some((device, model));
                    self.was_connected = true;
                    return true;
                }
                Err(e) => failures.push(format!("{} → {e}", describe(info))),
            }
        }

        if verbose || self.was_connected {
            let wanted = format!(
                "VID_{VENDOR_ID:04X} mit {} oder VID_{EPOS_VENDOR_ID:04X} mit PID_{EPOS_PRODUCT_ID:04X}",
                PRODUCT_IDS.map(|p| format!("PID_{p:04X}")).join("/")
            );
            if failures.is_empty() {
                log(&format!(
                    "Busylight: kein Gerät gefunden (gesucht: {wanted}). \
                     Kein Kuando- oder EPOS-Busylight angeschlossen. {total} HID-Geräte gescannt."
                ));
            } else {
                log(&format!(
                    "Busylight: Gerät gefunden, aber nicht benutzbar (evtl. durch ein anderes Programm \
                     belegt oder kein passender Output-Report): {}. {total} HID-Geräte gescannt.",
                    failures.join("; ")
                ));
            }
        }
        self.was_connected = false;
        false
    }
}

/// Schreibt einen Report. Das EPOS verschluckt ein Paket, das direkt auf das vorige folgt;
/// deshalb wird dort erst dessen Antwort abgewartet. Bleibt sie aus, geht es trotzdem weiter.
fn write_report(device: &HidDevice, model: Model, report: &[u8]) -> Result<(), HidError> {
    device.write(report)?;
    if model == Model::Epos {
        let deadline = Instant::now() + EPOS_REPLY_TIMEOUT;
        let mut reply = [0u8; epos::REPORT_LEN];
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            let len = device.read_timeout(&mut reply, left.as_millis() as i32)?;
            if len == 0 || epos::is_reply_to(&reply[..len], report) {
                break;
            }
        }
    }
    Ok(())
}

/// Listet alle angeschlossenen Busylight-HID-Interfaces (Kuando und EPOS) als Kurzbeschreibung (Diagnose).
pub fn list_devices() -> Result<Vec<String>, HidError> {
    let api = HidApi::new()?;
    Ok(api
        .device_list()
        .filter(|d| Model::of(d).is_some())
        .map(describe)
        .collect())
}

fn lock(state: &Mutex<State>) -> MutexGuard<'_, State> {
    // Ein vergifteter Mutex (Panic in einem anderen Thread) darf das Licht nicht lahmlegen.
    state.lock().unwrap_or_else(|e| e.into_inner())
}

fn is_known(info: &DeviceInfo) -> bool {
    Model::of(info) == Some(Model::Epos) || PRODUCT_IDS.contains(&info.product_id())
}

/// Kurzbeschreibung eines HID-Geräts fürs Log (VID/PID, Modell, Name, Hersteller, Seriennr.).
fn describe(info: &DeviceInfo) -> String {
    let model = match info.product_id() {
        EPOS_PRODUCT_ID if Model::of(info) == Some(Model::Epos) => "EPOS UI 20 BL",
        0x3BCD => "Omega",
        0x3BCF => "Omega (neuere Revision)",
        0x3BCA => "Alpha",
        _ => "unbekanntes Modell",
    };
    let mut parts = vec![
        format!("VID_{:04X}/PID_{:04X}", info.vendor_id(), info.product_id()),
        model.to_string(),
    ];
    let filled = |s: Option<&str>| s.map(str::trim).filter(|s| !s.is_empty()).map(str::to_string);
    if let Some(name) = filled(info.product_string()) {
        parts.push(format!("„{name}\""));
    }
    if let Some(manufacturer) = filled(info.manufacturer_string()) {
        parts.push(format!("Hersteller „{manufacturer}\""));
    }
    if let Some(serial) = filled(info.serial_number()) {
        parts.push(format!("S/N {serial}"));
    }
    parts.push(format!("Usage {:04X}:{:04X}", info.usage_page(), info.usage()));
    parts.join(", ")
}

#[cfg(test)]
mod tests {
    use super::*;

    const RED: Rgb = Rgb::new(255, 0, 0);

    #[test]
    fn detects_lights_but_not_epos_headsets() {
        assert_eq!(Model::detect(0x27BB, 0x3BCD, 0xFF00), Some(Model::Kuando));
        assert_eq!(Model::detect(0x27BB, 0x9999, 0x0001), Some(Model::Kuando), "Plenom-Fallback");
        assert_eq!(Model::detect(0x1395, 0x0074, 0xFF00), Some(Model::Epos));
        assert_eq!(Model::detect(0x1395, 0x0024, 0x000C), None, "Sennheiser-Headset");
        assert_eq!(Model::detect(0x1395, 0x0024, 0xFF00), None);
    }

    #[test]
    fn keep_current_preserves_last_sound_for_reconnect() {
        let ring = Sound::ring(6, 3);
        let state = Command::Untouched.then(Command::Solid(RED, ring));
        assert_eq!(state.then(Command::Solid(Rgb::OFF, Sound::KeepCurrent)), Command::Solid(Rgb::OFF, ring));
        assert_eq!(state.then(Command::Off), Command::Off);
        assert_eq!(
            Command::Off.then(Command::Solid(RED, Sound::KeepCurrent)),
            Command::Solid(RED, Sound::Silent)
        );
    }

    #[test]
    fn kuando_packets_are_unchanged() {
        let encode = |c| {
            let reports = Model::Kuando.encode(c, false);
            assert_eq!(reports.len(), 1);
            reports.into_iter().next().unwrap()
        };
        assert_eq!(encode(Command::Solid(RED, Sound::ring(6, 3))), protocol::build_solid(RED, 0xB3));
        assert_eq!(encode(Command::Solid(RED, Sound::KeepCurrent)), protocol::build_solid(RED, 0x00));
        assert_eq!(encode(Command::Off), protocol::build_off());
        let keep_alive = Model::Kuando.keep_alive(Command::Solid(RED, Sound::Silent)).unwrap();
        assert_eq!(keep_alive, protocol::build_keep_alive());
    }

    #[test]
    fn epos_keep_alive_repeats_the_color_but_never_the_tone() {
        assert_eq!(Model::Epos.keep_alive(Command::Untouched), None);
        let red = Command::Solid(RED, Sound::ring(6, 3));
        assert_eq!(Model::Epos.keep_alive(red).unwrap(), epos::build_color(RED));
        assert_eq!(Model::Epos.keep_alive(Command::Off).unwrap(), epos::build_color(Rgb::OFF));
    }

    #[test]
    fn epos_sends_tone_packets_only_when_needed() {
        let tone = epos::Tone::new(2, 1);
        let encode = |sound, ringing| Model::Epos.encode(Command::Solid(RED, sound), ringing);
        let color = epos::build_color(RED).to_vec();
        let silence = epos::build_silence().to_vec();

        let ring = Sound::ring(6, 7).with_epos(tone);
        assert_eq!(encode(ring, false), [color.clone(), epos::build_tone(tone).to_vec()]);
        assert_eq!(encode(Sound::KeepCurrent, true), std::slice::from_ref(&color), "Blinken lässt den Ton laufen");
        assert_eq!(encode(Sound::Silent, true), [color.clone(), silence.clone()]);
        assert_eq!(encode(Sound::Silent, false), [color]);
        assert_eq!(Model::Epos.encode(Command::Off, false), [epos::build_color(Rgb::OFF).to_vec(), silence]);
        assert!(Model::Epos.encode(Command::Untouched, false).is_empty());
    }
}
