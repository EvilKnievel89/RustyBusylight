//! Zustandslogik über dem Gerät: bildet einen Anzeige-Zustand ([`Mode`]) samt Einstellungen
//! ([`Config`]) auf Licht und Ton ab – Rust-Gegenstück zu CallMonitors `BusylightNotifier`.
//!
//! Blinken ist ein weiches, software-getriebenes Fade-Blinken; der „Polizei"-Modus wechselt
//! beim eingehenden Anruf zwischen Blau und Rot. Beim Start/Aktivieren läuft einmal ein
//! Farbkreis-Selbsttest.

use std::sync::{Arc, Mutex, MutexGuard};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use crate::{epos, ringtone, Busylight, CancelToken, Model, Rgb, Sound};

const POLICE_BLUE: Rgb = Rgb::new(0, 0, 255);
const POLICE_RED: Rgb = Rgb::new(255, 0, 0);
const POLICE_PHASE: Duration = Duration::from_millis(400);

// Fade-Blinken: voll leuchten, in gleich großen Schritten bis aus abdimmen, dunkel bleiben.
const BLINK_FULL: Duration = Duration::from_millis(200);
const BLINK_FADE: Duration = Duration::from_millis(500);
const BLINK_OFF: Duration = Duration::from_millis(500);
const BLINK_FADE_STEPS: u32 = 7;

const TEST_DURATION: Duration = Duration::from_millis(2500);
// Am EPOS lang genug für das ganze Telefonklingeln (~4 s), aber kürzer als dessen Wiederholung.
const TEST_DURATION_EPOS: Duration = Duration::from_millis(4500);

type LogFn = Arc<dyn Fn(&str) + Send + Sync>;

/// Die vier Anzeige-Zustände des Busylight.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Mode {
    /// Leerlauf „Bereit/Frei" (Dauerlicht).
    Idle,
    /// Eingehender Anruf (optional blinkend/Polizei, mit Klingelton).
    Ring,
    /// Im Gespräch (optional blinkend, lautlos).
    Call,
    /// Laufende Medienwiedergabe (Dauerlicht, lautlos).
    Media,
}

impl Mode {
    pub const ALL: [Mode; 4] = [Mode::Idle, Mode::Ring, Mode::Call, Mode::Media];

    pub fn label(self) -> &'static str {
        match self {
            Mode::Idle => "Bereit/Frei",
            Mode::Ring => "Eingehender Anruf",
            Mode::Call => "Im Gespräch",
            Mode::Media => "Medienwiedergabe",
        }
    }

    /// Rang beim Mischen mehrerer Quellen: Gespräch > Anruf > Medien > frei.
    fn priority(self) -> u8 {
        match self {
            Mode::Idle => 0,
            Mode::Media => 1,
            Mode::Ring => 2,
            Mode::Call => 3,
        }
    }

    /// Ob der Zustand blinken kann (nur Anruf/Gespräch).
    pub fn has_blink(self) -> bool {
        matches!(self, Mode::Ring | Mode::Call)
    }
}

/// Alle zur Laufzeit änderbaren Einstellungen. Standardwerte wie in CallMonitor.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Config {
    /// Ob das Busylight überhaupt angesteuert wird (aus → Licht aus).
    pub enabled: bool,
    pub idle_color: Rgb,
    pub ring_color: Rgb,
    pub call_color: Rgb,
    pub media_color: Rgb,
    pub ring_blink: bool,
    pub call_blink: bool,
    /// Eingehender Anruf als Blau/Rot-Wechsel statt `ring_color` (Blinken ist dann aus).
    pub ring_police: bool,
    /// Klingelton über den eingebauten Lautsprecher – nur im Zustand [`Mode::Ring`].
    pub ring_sound: bool,
    /// Klingelton und Lautstärke am Kuando (siehe [`ringtone`]).
    pub ring_tone: u8,
    pub ring_volume: u8,
    /// Dasselbe fürs EPOS: Es hat andere Töne und einen anderen Lautstärkebereich (siehe [`epos`]).
    pub epos_ring_tone: u8,
    pub epos_ring_volume: u8,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            enabled: true,
            idle_color: Rgb::new(0, 255, 0),
            ring_color: Rgb::new(255, 20, 147),
            call_color: Rgb::new(255, 0, 0),
            media_color: Rgb::new(255, 255, 0),
            ring_blink: true,
            call_blink: true,
            ring_police: false,
            ring_sound: true,
            ring_tone: ringtone::DEFAULT_ID,
            ring_volume: ringtone::DEFAULT_VOLUME,
            epos_ring_tone: epos::DEFAULT_TONE,
            epos_ring_volume: epos::DEFAULT_VOLUME,
        }
    }
}

impl Config {
    pub fn color(&self, mode: Mode) -> Rgb {
        match mode {
            Mode::Idle => self.idle_color,
            Mode::Ring => self.ring_color,
            Mode::Call => self.call_color,
            Mode::Media => self.media_color,
        }
    }

    pub fn set_color(&mut self, mode: Mode, color: Rgb) {
        match mode {
            Mode::Idle => self.idle_color = color,
            Mode::Ring => self.ring_color = color,
            Mode::Call => self.call_color = color,
            Mode::Media => self.media_color = color,
        }
    }

    /// Blink-Einstellung des Zustands (Idle/Media: immer `false`).
    pub fn blink(&self, mode: Mode) -> bool {
        match mode {
            Mode::Ring => self.ring_blink,
            Mode::Call => self.call_blink,
            _ => false,
        }
    }

    pub fn set_blink(&mut self, mode: Mode, blink: bool) {
        match mode {
            Mode::Ring => self.ring_blink = blink,
            Mode::Call => self.call_blink = blink,
            _ => {}
        }
    }

    /// Klingelton-ID für das angegebene Modell.
    pub fn tone(&self, model: Model) -> u8 {
        match model {
            Model::Kuando => self.ring_tone,
            Model::Epos => self.epos_ring_tone,
        }
    }

    pub fn set_tone(&mut self, model: Model, id: u8) {
        match model {
            Model::Kuando => self.ring_tone = id,
            Model::Epos => self.epos_ring_tone = id,
        }
    }

    /// Klingel-Lautstärke für das angegebene Modell.
    pub fn volume(&self, model: Model) -> u8 {
        match model {
            Model::Kuando => self.ring_volume,
            Model::Epos => self.epos_ring_volume,
        }
    }

    pub fn set_volume(&mut self, model: Model, volume: u8) {
        match model {
            Model::Kuando => self.ring_volume = volume,
            Model::Epos => self.epos_ring_volume = volume,
        }
    }

    /// Der eingestellte Klingelton, unabhängig vom Schalter „Ton bei Anruf".
    fn ringtone(&self) -> Sound {
        Sound::ring(self.ring_tone, self.ring_volume)
            .with_epos(epos::Tone::new(self.epos_ring_tone, self.epos_ring_volume))
    }

    fn ring_sound(&self) -> Sound {
        if self.ring_sound {
            self.ringtone()
        } else {
            Sound::Silent
        }
    }
}

/// Was das Gerät gerade zeigen soll. Die Wertegleichheit lässt [`Shared::apply`] einen
/// überflüssigen Neustart überspringen (kein Flackern, kein Ton-Neustart).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Output {
    Off,
    Solid(Rgb, Sound),
    Police(Sound),
    Blink(Rgb, Sound),
}

/// Was das Licht gerade zeigen soll, ohne den Ton (siehe [`Notifier::display_effect`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Effect {
    /// Licht aus.
    Off,
    /// Dauerlicht.
    Solid(Rgb),
    /// Fade-Blinken in dieser Farbe; ein Durchlauf dauert [`Effect::BLINK_PERIOD`].
    Blink(Rgb),
    /// Blau und Rot im Wechsel, jede Farbe für [`Effect::POLICE_PHASE`].
    Police,
}

impl Effect {
    pub const BLINK_PERIOD: Duration =
        Duration::from_millis((BLINK_FULL.as_millis() + BLINK_FADE.as_millis() + BLINK_OFF.as_millis()) as u64);
    pub const POLICE_PHASE: Duration = POLICE_PHASE;
    pub const POLICE_COLORS: [Rgb; 2] = [POLICE_BLUE, POLICE_RED];
}

struct Anim {
    cancel: CancelToken,
    handle: JoinHandle<()>,
}

/// Eine Quelle, die gerade etwas anderes als „frei" meldet.
struct Source {
    name: String,
    mode: Mode,
    since: Instant,
}

struct Inner {
    cfg: Config,
    /// Unabhängige Teilzustände je Quelle (Handauswahl, Module …). Angezeigt wird stets deren
    /// Prioritätsmischung, damit keine Quelle die andere überschreibt (z. B. Anruf endet,
    /// Meeting einer anderen Quelle läuft weiter). Quellen im Leerlauf stehen nicht in der Liste.
    sources: Vec<Source>,
    /// Zählt jede Änderung an `sources` – daran erkennt die Oberfläche, dass sie neu zeichnen muss.
    revision: u64,
    /// Licht und Ton sind vorübergehend unterdrückt (siehe [`Notifier::set_suppressed`]).
    suppressed: bool,
    /// Zuletzt angewendete Ausgabe (auch das Ziel eines noch laufenden Farbtests).
    current: Option<Output>,
    /// Laufende Animation (Farbtest, Polizei oder Fade-Blinken). Ihr Thread greift nur aufs
    /// Gerät zu, nie auf den Zustands-Mutex → Abbrechen samt Warten unter dem Mutex ist deadlock-frei.
    anim: Option<Anim>,
    /// Laufender „Ton testen"; die Generationsnummer entwertet überholte Test-Enden.
    test: Option<CancelToken>,
    test_gen: u64,
}

struct Shared {
    device: Busylight,
    inner: Mutex<Inner>,
    log: LogFn,
}

/// Steuert ein [`Busylight`] anhand von Zustand und Einstellungen. Threadsicher.
/// `Drop` schaltet Licht und Ton aus.
pub struct Notifier {
    shared: Arc<Shared>,
}

impl Notifier {
    /// Übernimmt das Gerät und startet im Zustand [`Mode::Idle`] – bei aktiviertem Licht mit
    /// einem Farbtest, der auf der Idle-Farbe endet.
    pub fn new(device: Busylight, cfg: Config, log: impl Fn(&str) + Send + Sync + 'static) -> Self {
        let shared = Arc::new(Shared {
            device,
            inner: Mutex::new(Inner {
                cfg,
                sources: Vec::new(),
                revision: 0,
                suppressed: false,
                current: None,
                anim: None,
                test: None,
                test_gen: 0,
            }),
            log: Arc::new(log),
        });
        Self { shared }
    }

    /// Farbtest zum Programmstart (Farbkreis, endet auf der Idle-Farbe). Vom Aufrufer auszulösen,
    /// sobald alles geladen ist – Einstellungen, Module, eine evtl. Unterdrückung –, damit der
    /// Test nicht anläuft und gleich wieder abgebrochen wird. Er läuft nur, wenn das Licht aktiv
    /// und nicht unterdrückt ist und keine Quelle etwas meldet; sonst wird direkt der gültige
    /// Zustand angezeigt.
    pub fn play_start_test(&self) {
        let mut inner = self.shared.lock();
        if inner.cfg.enabled && !inner.suppressed && inner.mode() == Mode::Idle {
            self.shared.start_color_cycle(&mut inner);
        } else {
            self.shared.apply(&mut inner, false);
        }
    }

    pub fn config(&self) -> Config {
        self.shared.lock().cfg
    }

    /// Name der Quelle „Handauswahl" (siehe [`Notifier::set_mode`]).
    pub const MANUAL: &'static str = "Manuell";

    /// Der angezeigte Zustand: die Prioritätsmischung aller Quellen.
    pub fn mode(&self) -> Mode {
        self.shared.lock().mode()
    }

    /// Der Zustand, den eine einzelne Quelle gerade meldet.
    pub fn source_mode(&self, source: &str) -> Mode {
        let inner = self.shared.lock();
        inner.sources.iter().find(|s| s.name == source).map_or(Mode::Idle, |s| s.mode)
    }

    /// Ändert sich bei jeder Zustandsänderung einer Quelle (zum Erkennen von Neuzeichnen-Bedarf).
    pub fn revision(&self) -> u64 {
        self.shared.lock().revision
    }

    /// Unterdrückt Licht und Ton vorübergehend (z. B. solange der PC gesperrt ist), ohne die
    /// Zustände der Quellen anzutasten: Sie laufen weiter, und beim Aufheben zeigt das Licht
    /// sofort wieder den dann gültigen Zustand – ein noch klingelnder Anruf klingelt weiter.
    /// `reason` steht nur im Log.
    pub fn set_suppressed(&self, suppressed: bool, reason: &str) {
        let mut inner = self.shared.lock();
        if inner.suppressed == suppressed {
            return;
        }
        inner.suppressed = suppressed;
        inner.revision += 1;
        (self.shared.log)(&if suppressed {
            format!("Busylight: Licht und Ton aus ({reason}).")
        } else {
            format!("Busylight: Licht wieder an ({reason}).")
        });
        self.shared.apply(&mut inner, false);
    }

    pub fn is_suppressed(&self) -> bool {
        self.shared.lock().suppressed
    }

    /// Ob aktuell ein Gerät geöffnet ist.
    pub fn is_connected(&self) -> bool {
        self.shared.device.is_connected()
    }

    /// Das Modell des gerade geöffneten Geräts.
    pub fn model(&self) -> Option<Model> {
        self.shared.device.model()
    }

    /// Die Farbe, die gerade angezeigt werden soll (`None` = Licht aus; Polizei = Blau).
    pub fn display_color(&self) -> Option<Rgb> {
        match self.display_effect() {
            Effect::Off => None,
            Effect::Police => Some(POLICE_BLUE),
            Effect::Solid(color) | Effect::Blink(color) => Some(color),
        }
    }

    /// Was das Licht gerade zeigen soll – für eine Anzeige, die das Blinken nachbilden will.
    pub fn display_effect(&self) -> Effect {
        match self.shared.lock().desired() {
            Output::Police(_) => Effect::Police,
            Output::Solid(color, _) if color != Rgb::OFF => Effect::Solid(color),
            Output::Blink(color, _) if color != Rgb::OFF => Effect::Blink(color),
            Output::Off | Output::Solid(..) | Output::Blink(..) => Effect::Off,
        }
    }

    /// Setzt den Zustand der Quelle „Handauswahl" ([`Notifier::MANUAL`]).
    pub fn set_mode(&self, mode: Mode) {
        self.set_source(Self::MANUAL, mode);
    }

    /// Meldet den Zustand einer Quelle (z. B. eines Moduls). Angezeigt wird die
    /// Prioritätsmischung aller Quellen: Gespräch > Anruf > Medien > frei.
    pub fn set_source(&self, source: &str, mode: Mode) {
        let mut inner = self.shared.lock();
        let before = inner.mode();
        match (inner.sources.iter().position(|s| s.name == source), mode) {
            (None, Mode::Idle) => return,
            (Some(i), _) if inner.sources[i].mode == mode => return,
            (Some(i), Mode::Idle) => {
                inner.sources.remove(i);
            }
            (Some(i), _) => {
                inner.sources[i].mode = mode;
                inner.sources[i].since = Instant::now();
            }
            (None, _) => inner.sources.push(Source { name: source.to_string(), mode, since: Instant::now() }),
        }
        (self.shared.log)(&format!("Busylight: Quelle {source} = {}.", mode.label()));
        self.shared.sources_changed(&mut inner, before);
    }

    /// Sicherheitsnetz gegen hängende Quellen: Wer länger als `max` am Stück „klingelt" meldet,
    /// wird auf „frei" zurückgesetzt, damit Licht und Klingelton verstummen. Regelmäßig aufrufen.
    pub fn expire_stale_rings(&self, max: Duration) {
        let mut inner = self.shared.lock();
        let before = inner.mode();
        let count = inner.sources.len();
        inner.sources.retain(|s| {
            let stale = s.mode == Mode::Ring && s.since.elapsed() > max;
            if stale {
                (self.shared.log)(&format!("Busylight: Klingel-Timeout der Quelle {} nach {} s.", s.name, max.as_secs()));
            }
            !stale
        });
        if inner.sources.len() != count {
            self.shared.sources_changed(&mut inner, before);
        }
    }

    /// Ändert Einstellungen; die Änderung wird sofort sichtbar/hörbar, wenn sie den aktuellen
    /// Zustand betrifft. Aktivieren im Leerlauf startet den Farbtest.
    pub fn update(&self, change: impl FnOnce(&mut Config)) {
        let mut inner = self.shared.lock();
        let before = inner.cfg;
        change(&mut inner.cfg);
        inner.cfg.ring_tone = inner.cfg.ring_tone.min(15);
        inner.cfg.ring_volume = inner.cfg.ring_volume.clamp(ringtone::MIN_VOLUME, ringtone::MAX_VOLUME);
        inner.cfg.epos_ring_tone = inner.cfg.epos_ring_tone.min(epos::MAX_TONE);
        inner.cfg.epos_ring_volume = inner.cfg.epos_ring_volume.min(epos::MAX_VOLUME);
        if inner.cfg == before {
            return;
        }

        if inner.cfg.enabled && !before.enabled && inner.mode() == Mode::Idle && !inner.suppressed {
            self.shared.start_color_cycle(&mut inner);
        } else {
            self.shared.apply(&mut inner, false);
        }
    }

    /// Spielt den gewählten Klingelton kurz zur Probe (unabhängig vom Schalter „Ton bei Anruf"),
    /// sofern das Licht eingeschaltet ist und kein Anruf/Gespräch anliegt. Danach wird der echte
    /// Zustand wiederhergestellt.
    pub fn play_test_ringtone(&self) {
        let shared = &self.shared;
        let mut inner = shared.lock();
        if !inner.cfg.enabled {
            return;
        }
        if inner.suppressed {
            (shared.log)("Busylight: Testton übersprungen (Licht ist unterdrückt).");
            return;
        }
        if matches!(inner.mode(), Mode::Ring | Mode::Call) {
            (shared.log)("Busylight: Testton übersprungen (Anruf aktiv).");
            return;
        }

        // Ein laufender Farbtest würde den Testton sofort überschreiben → abbrechen.
        inner.stop_anim();
        inner.end_test();
        let model = shared.device.model().unwrap_or(Model::Kuando);
        let (tone, volume) = (inner.cfg.tone(model), inner.cfg.volume(model));
        (shared.log)(&format!("Busylight: Testton {} (Lautstärke {volume}).", ringtone::name_of(model, tone)));
        shared.device.set_solid(inner.cfg.ring_color, inner.cfg.ringtone());
        let duration = match model {
            Model::Kuando => TEST_DURATION,
            Model::Epos => TEST_DURATION_EPOS,
        };

        let token = CancelToken::new();
        let gen = inner.test_gen;
        inner.test = Some(token.clone());
        let shared = Arc::clone(shared);
        thread::spawn(move || {
            if token.wait(duration) {
                return;
            }
            let mut inner = shared.lock();
            // Überholt (inzwischen neuer Test oder neue Ausgabe)? Dann nichts tun.
            if inner.test_gen == gen {
                shared.apply(&mut inner, true);
            }
        });
    }
}

impl Drop for Notifier {
    fn drop(&mut self) {
        {
            let mut inner = self.shared.lock();
            inner.stop_anim();
            inner.end_test();
        }
        // Explizit ausschalten: Ein evtl. noch auslaufender Test-Thread hält `Shared` kurz am Leben.
        self.shared.device.off();
    }
}

impl Inner {
    /// Der höchstrangige Zustand aller Quellen.
    fn mode(&self) -> Mode {
        self.sources.iter().map(|s| s.mode).max_by_key(|m| m.priority()).unwrap_or(Mode::Idle)
    }

    fn desired(&self) -> Output {
        let c = &self.cfg;
        if !c.enabled || self.suppressed {
            return Output::Off;
        }
        match self.mode() {
            Mode::Ring if c.ring_police => Output::Police(c.ring_sound()),
            Mode::Ring if c.ring_blink => Output::Blink(c.ring_color, c.ring_sound()),
            Mode::Ring => Output::Solid(c.ring_color, c.ring_sound()),
            Mode::Call if c.call_blink => Output::Blink(c.call_color, Sound::Silent),
            mode => Output::Solid(c.color(mode), Sound::Silent),
        }
    }

    /// Bricht die laufende Animation ab und wartet auf ihr Ende.
    fn stop_anim(&mut self) {
        if let Some(anim) = self.anim.take() {
            anim.cancel.cancel();
            let _ = anim.handle.join();
        }
    }

    /// Beendet einen laufenden Testton logisch (sein Thread erkennt sich als überholt).
    fn end_test(&mut self) {
        if let Some(token) = self.test.take() {
            token.cancel();
        }
        self.test_gen += 1;
    }
}

impl Shared {
    fn lock(&self) -> MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Nach einer Änderung an den Quellen: Zähler weiterdrehen, Wechsel loggen, Licht anpassen.
    fn sources_changed(self: &Arc<Self>, inner: &mut Inner, before: Mode) {
        inner.revision += 1;
        let now = inner.mode();
        if now != before {
            (self.log)(&format!("Busylight: Zustand = {}.", now.label()));
        }
        self.apply(inner, false);
    }

    /// Bringt das Gerät auf die gewünschte Ausgabe. Ohne `force` passiert nichts, wenn sie
    /// bereits anliegt – so überlebt z. B. ein laufender Testton eine unbeteiligte Änderung.
    fn apply(self: &Arc<Self>, inner: &mut Inner, force: bool) {
        let want = inner.desired();
        if !force && inner.current == Some(want) {
            return;
        }
        inner.stop_anim();
        inner.end_test();
        inner.current = Some(want);

        match want {
            Output::Off => self.device.off(),
            Output::Solid(color, sound) => self.device.set_solid(color, sound),
            Output::Police(sound) => {
                (self.log)("Busylight: Polizei-Modus läuft (Anruf).");
                inner.anim = Some(self.spawn(move |device, cancel| police_loop(device, sound, cancel)));
            }
            Output::Blink(color, sound) => {
                (self.log)(&format!("Busylight: Fade-Blinken läuft ({color})."));
                inner.anim = Some(self.spawn(move |device, cancel| blink_loop(device, color, sound, cancel)));
            }
        }
    }

    /// Startet den Farbtest; er endet auf der Idle-Farbe. Nur im Leerlauf bei aktivem Licht sinnvoll.
    fn start_color_cycle(self: &Arc<Self>, inner: &mut Inner) {
        inner.stop_anim();
        inner.end_test();
        let final_color = inner.cfg.idle_color;
        inner.current = Some(Output::Solid(final_color, Sound::Silent));
        (self.log)("Busylight: Farbtest (Farbkreis) läuft.");
        inner.anim = Some(self.spawn(move |device, cancel| device.play_color_cycle(final_color, cancel)));
    }

    fn spawn(self: &Arc<Self>, run: impl FnOnce(&Busylight, &CancelToken) + Send + 'static) -> Anim {
        let cancel = CancelToken::new();
        let token = cancel.clone();
        let shared = Arc::clone(self);
        let handle = thread::spawn(move || run(&shared.device, &token));
        Anim { cancel, handle }
    }
}

/// Polizei-Effekt: Blau/Rot-Wechsel als Dauerlicht. Nur der erste Schritt setzt den Ton-Zustand;
/// danach bleibt der Ton unangetastet, damit er beim Farbwechsel nicht neu startet/stottert.
fn police_loop(device: &Busylight, first_sound: Sound, cancel: &CancelToken) {
    let mut sound = first_sound;
    for color in [POLICE_BLUE, POLICE_RED].into_iter().cycle() {
        if cancel.is_cancelled() {
            return;
        }
        device.set_solid(color, sound);
        sound = Sound::KeepCurrent;
        if cancel.wait(POLICE_PHASE) {
            return;
        }
    }
}

/// Fade-Blinken: voll → gleichmäßig bis aus abdimmen → dunkel → von vorn. Der Ton wird wie beim
/// Polizei-Effekt nur im allerersten Schritt gesetzt und läuft dann durch.
fn blink_loop(device: &Busylight, color: Rgb, first_sound: Sound, cancel: &CancelToken) {
    let fade_step = BLINK_FADE / BLINK_FADE_STEPS;
    let mut sound = first_sound;

    while !cancel.is_cancelled() {
        device.set_solid(color, sound);
        sound = Sound::KeepCurrent;
        if cancel.wait(BLINK_FULL) {
            return;
        }
        for step in (0..BLINK_FADE_STEPS).rev() {
            device.set_solid(color.dim(f64::from(step) / f64::from(BLINK_FADE_STEPS)), Sound::KeepCurrent);
            if cancel.wait(fade_step) {
                return;
            }
        }
        if cancel.wait(BLINK_OFF) {
            return;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn source(name: &str, mode: Mode) -> Source {
        Source { name: name.to_string(), mode, since: Instant::now() }
    }

    fn inner(mode: Mode, cfg: Config) -> Inner {
        with_sources(vec![source("Test", mode)], cfg)
    }

    fn with_sources(sources: Vec<Source>, cfg: Config) -> Inner {
        Inner { cfg, sources, revision: 0, suppressed: false, current: None, anim: None, test: None, test_gen: 0 }
    }

    #[test]
    fn suppressed_means_off_whatever_the_sources_say() {
        let mut ringing = inner(Mode::Ring, Config::default());
        assert!(matches!(ringing.desired(), Output::Blink(..)));
        ringing.suppressed = true;
        assert_eq!(ringing.desired(), Output::Off);
        assert_eq!(ringing.mode(), Mode::Ring, "die Quelle klingelt weiter");
        ringing.suppressed = false;
        assert!(matches!(ringing.desired(), Output::Blink(..)));
    }

    #[test]
    fn sources_mix_by_priority() {
        let cfg = Config::default();
        assert_eq!(with_sources(vec![], cfg).mode(), Mode::Idle);
        let mix = |modes: &[Mode]| {
            with_sources(modes.iter().map(|m| source("x", *m)).collect(), cfg).mode()
        };
        assert_eq!(mix(&[Mode::Media, Mode::Ring]), Mode::Ring);
        assert_eq!(mix(&[Mode::Ring, Mode::Call, Mode::Media]), Mode::Call);
        assert_eq!(mix(&[Mode::Call, Mode::Ring]), Mode::Call);
        assert_eq!(mix(&[Mode::Media]), Mode::Media);
    }

    #[test]
    fn defaults_map_to_expected_outputs() {
        let cfg = Config::default();
        assert_eq!(inner(Mode::Idle, cfg).desired(), Output::Solid(Rgb::new(0, 255, 0), Sound::Silent));
        assert_eq!(
            inner(Mode::Ring, cfg).desired(),
            Output::Blink(Rgb::new(255, 20, 147), Sound::ring(6, 3))
        );
        assert_eq!(inner(Mode::Call, cfg).desired(), Output::Blink(Rgb::new(255, 0, 0), Sound::Silent));
        assert_eq!(inner(Mode::Media, cfg).desired(), Output::Solid(Rgb::new(255, 255, 0), Sound::Silent));
    }

    #[test]
    fn police_overrides_blink_and_color_only_when_ringing() {
        let cfg = Config { ring_police: true, ring_sound: false, ..Config::default() };
        assert_eq!(inner(Mode::Ring, cfg).desired(), Output::Police(Sound::Silent));
        assert_eq!(inner(Mode::Call, cfg).desired(), Output::Blink(cfg.call_color, Sound::Silent));
    }

    #[test]
    fn blink_off_gives_solid_and_call_is_always_silent() {
        let cfg = Config { ring_blink: false, call_blink: false, ..Config::default() };
        assert_eq!(inner(Mode::Ring, cfg).desired(), Output::Solid(cfg.ring_color, Sound::ring(6, 3)));
        assert_eq!(inner(Mode::Call, cfg).desired(), Output::Solid(cfg.call_color, Sound::Silent));
    }

    #[test]
    fn each_model_keeps_its_own_tone() {
        let mut cfg = Config { ring_blink: false, ..Config::default() };
        cfg.set_tone(Model::Epos, 0);
        cfg.set_volume(Model::Epos, 1);
        assert_eq!((cfg.tone(Model::Kuando), cfg.volume(Model::Kuando)), (6, 3));
        let sound = Sound::ring(6, 3).with_epos(epos::Tone::new(0, 1));
        assert_eq!(inner(Mode::Ring, cfg).desired(), Output::Solid(cfg.ring_color, sound));
    }

    #[test]
    fn disabled_is_off_in_every_mode() {
        let cfg = Config { enabled: false, ..Config::default() };
        for mode in Mode::ALL {
            assert_eq!(inner(mode, cfg).desired(), Output::Off);
        }
    }
}
