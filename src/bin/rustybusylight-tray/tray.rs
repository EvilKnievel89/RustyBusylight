use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::ptr::null_mut;
use std::sync::Arc;
use std::time::{Duration, Instant};

use rustybusylight::{palette, ringtone, Busylight, Config, Effect, Mode, Model, Notifier, Rgb};
use tray_icon::menu::{CheckMenuItem, IsMenuItem, Menu, MenuEvent, MenuId, MenuItem, PredefinedMenuItem, Submenu};
use tray_icon::{Icon, TrayIcon, TrayIconBuilder};
use windows_sys::Win32::Foundation::{CloseHandle, GetLastError, ERROR_ALREADY_EXISTS, HANDLE};
use windows_sys::Win32::System::Threading::{CreateMutexW, GetCurrentThreadId};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    DispatchMessageW, GetMessageW, KillTimer, MessageBoxW, PostThreadMessageW, SetTimer, TranslateMessage,
    MB_ICONERROR, MB_ICONINFORMATION, MESSAGEBOX_RESULT, MESSAGEBOX_STYLE, WM_APP,
};

use crate::logfile::{app_dir, LogFile};
use crate::plugins::{self, Plugin};
use crate::session::{self, Away};
use crate::settings::{self, Settings};
use crate::update::{self, Updater};

pub const APP_NAME: &str = "RustyBusylight";

/// So oft wacht die Nachrichtenschleife mindestens auf (Gerät an-/abgesteckt? Klingeln zu lang?).
const TICK_MS: u32 = 1000;

/// Harte Obergrenze für ein „klingelt" einer Quelle – Sicherheitsnetz gegen ein verpasstes
/// Ende-Signal (real endet ein Klingeln nach spätestens ~60 s).
const MAX_RING: Duration = Duration::from_secs(120);

/// So oft wird geprüft, ob die Sitzung gesperrt ist oder über Remotedesktop läuft.
const AWAY_CHECK: Duration = Duration::from_millis(900);

pub type LogFn = Arc<dyn Fn(&str) + Send + Sync>;
/// Weckt die Nachrichtenschleife des UI-Threads.
pub type WakeFn = Arc<dyn Fn() + Send + Sync>;

/// Was ein Klick auf einen Menüeintrag auslöst.
#[derive(Clone, Copy)]
enum Action {
    ToggleEnabled,
    ToggleOffWhenLocked,
    ToggleOffWhenRemote,
    TogglePauseMedia,
    SetMode(Mode),
    ToggleBlink(Mode),
    TogglePolice,
    SetColor(Mode, Rgb),
    ResetMode(Mode),
    ToggleRingSound,
    SetTone(Model, u8),
    SetVolume(Model, u8),
    TestTone,
    ResetTone(Model),
    /// Index in `App::plugins`.
    TogglePlugin(usize),
    OpenPluginFolder,
    OpenLogFolder,
    Update,
    Quit,
}

/// Wie es nach einem Durchlauf der Nachrichtenschleife weitergeht.
enum Next {
    Continue,
    Quit,
    /// Beenden und das (aktualisierte) Programm neu starten.
    Restart(PathBuf),
}

pub fn run() {
    let Some(instance) = acquire_single_instance() else {
        message_box(&format!("{APP_NAME} läuft bereits (siehe Infobereich)."), MB_ICONINFORMATION);
        return;
    };

    let logfile = LogFile::open();
    let log: LogFn = Arc::new(move |msg: &str| logfile.log(msg));
    log(&format!("{APP_NAME} {} gestartet.", env!("CARGO_PKG_VERSION")));

    let settings = settings::load(&*log);
    let device = Busylight::new({
        let log = Arc::clone(&log);
        move |msg: &str| log(msg)
    });
    let notifier = Arc::new(Notifier::new(device, settings.config, {
        let log = Arc::clone(&log);
        move |msg: &str| log(msg)
    }));

    // Module melden ihren Zustand von eigenen Threads aus; diese Nachricht weckt die
    // Nachrichtenschleife, damit Icon und Menü sofort nachziehen.
    // SAFETY: GetCurrentThreadId hat keine Vorbedingungen.
    let ui_thread = unsafe { GetCurrentThreadId() };
    let wake: WakeFn = Arc::new(move || {
        // SAFETY: PostThreadMessageW ist threadsicher; ein Fehlschlag (Schleife schon beendet)
        // ist unkritisch, der Timer weckt ohnehin regelmäßig.
        unsafe { PostThreadMessageW(ui_thread, WM_APP, 0, 0) };
    });

    let mut loaded = match plugins::plugin_dir() {
        Some(dir) => plugins::load_all(&dir, &app_dir(), &notifier, &log, &wake),
        None => Vec::new(),
    };
    for plugin in &mut loaded {
        if settings.disabled_plugins.contains(&plugin.file) {
            log(&format!("Modul {} ist abgeschaltet.", plugin.name));
        } else {
            plugin.start();
        }
    }

    let updater = Updater::new(Arc::clone(&log), wake);
    let mut app = match App::new(notifier, loaded, updater, settings, Arc::clone(&log)) {
        Ok(app) => app,
        Err(e) => {
            log(&format!("FEHLER: Tray-Icon konnte nicht angelegt werden ({e})."));
            message_box(&format!("Das Tray-Icon konnte nicht angelegt werden:\n{e}"), MB_ICONERROR);
            return;
        }
    };

    // Jetzt steht alles: Einstellungen geladen, Module gestartet, Sitzung geprüft.
    app.notifier.play_start_test();
    // Erst hier: Nach einem Update ist das alte Programm nun wirklich beendet und löschbar.
    update::clean_up();

    // Nachrichtenschleife des UI-Threads: Tray-Icon und Menü leben von ihr.
    let mut restart = None;
    // SAFETY: Standard-Win32-Nachrichtenschleife; `msg` ist eine gültige, von GetMessageW gefüllte MSG.
    unsafe {
        SetTimer(null_mut(), 0, TICK_MS, None);
        let mut msg = std::mem::zeroed();
        while GetMessageW(&mut msg, null_mut(), 0, 0) > 0 {
            TranslateMessage(&msg);
            DispatchMessageW(&msg);
            match app.process_events() {
                Next::Continue => {}
                Next::Quit => break,
                Next::Restart(program) => {
                    restart = Some(program);
                    break;
                }
            }
        }
    }

    drop(app); // Module stoppen, Tray-Icon weg, Licht und Ton aus
    log(&format!("{APP_NAME} beendet."));

    if let Some(program) = restart {
        // Die Sperre zuerst freigeben, sonst hält sich das neue Programm für den zweiten Start.
        // SAFETY: `instance` ist das offene Handle aus `acquire_single_instance`, danach unbenutzt.
        unsafe { CloseHandle(instance) };
        if let Err(e) = std::process::Command::new(&program).spawn() {
            log(&format!("Neustart nach dem Update fehlgeschlagen ({e})."));
            message_box(&format!("{APP_NAME} konnte nach dem Update nicht neu gestartet werden:\n{e}"), MB_ICONERROR);
        }
    }
}

struct App {
    // Reihenfolge = Reihenfolge beim Aufräumen: zuerst die Module stoppen (sie halten den
    // Notifier), dann das Icon, zuletzt der Notifier (Licht aus).
    plugins: Vec<Plugin>,
    updater: Updater,
    tray: TrayIcon,
    notifier: Arc<Notifier>,
    disabled_plugins: Vec<String>,
    off_when_locked: bool,
    off_when_remote: bool,
    pause_media_on_call: bool,
    /// Warum das Licht gerade unterdrückt ist (gesperrt, Remotedesktop) – oder eben nicht.
    away: Option<Away>,
    away_checked: Instant,
    actions: HashMap<MenuId, Action>,
    /// Das angeschlossene Modell, das das Menü gerade zeigt (`None` = keins).
    model: Option<Model>,
    /// Stand des Notifiers, den Menü/Icon gerade zeigen.
    revision: u64,
    blink: IconBlink,
    log: LogFn,
}

impl App {
    fn new(
        notifier: Arc<Notifier>,
        plugins: Vec<Plugin>,
        updater: Updater,
        settings: Settings,
        log: LogFn,
    ) -> tray_icon::Result<Self> {
        // Vor dem ersten Zeichnen: Startet das Programm in einer gesperrten oder entfernten
        // Sitzung, bleibt das Licht von Anfang an aus.
        let away = session::away(settings.off_when_locked, settings.off_when_remote);
        if let Some(away) = away {
            notifier.set_suppressed(true, away.label());
        }
        let model = notifier.model();
        let revision = notifier.revision();
        let view = View {
            model,
            off_when_locked: settings.off_when_locked,
            off_when_remote: settings.off_when_remote,
            pause_media_on_call: settings.pause_media_on_call,
            away,
        };
        let built = build_menu(&notifier, &plugins, &updater, view);
        let tray = TrayIconBuilder::new()
            .with_menu(Box::new(built.menu))
            .with_tooltip(tooltip(&notifier, away))
            .with_icon(dot_icon(None))
            .build()?;
        let mut blink = IconBlink::default();
        blink.show(&tray, notifier.display_effect(), &log);
        Ok(Self {
            plugins,
            updater,
            tray,
            notifier,
            disabled_plugins: settings.disabled_plugins,
            off_when_locked: settings.off_when_locked,
            off_when_remote: settings.off_when_remote,
            pause_media_on_call: settings.pause_media_on_call,
            away,
            away_checked: Instant::now(),
            actions: built.actions,
            model,
            revision,
            blink,
            log,
        })
    }

    /// Verarbeitet anstehende Menü-Klicks und hält Menü, Icon und Statuszeile aktuell.
    fn process_events(&mut self) -> Next {
        // Die Klicks werden hier – nach DispatchMessageW – abgearbeitet und nicht in einem
        // Event-Handler, weil das Menü dabei neu aufgebaut wird; das darf nicht passieren,
        // während die Menü-Bibliothek noch mitten in der Klick-Verarbeitung steckt.
        let mut dirty = self.updater.poll();
        let mut restart_now = false;
        while let Ok(event) = MenuEvent::receiver().try_recv() {
            let Some(action) = self.actions.get(event.id()).copied() else { continue };
            match action {
                Action::Quit => return Next::Quit,
                Action::Update if self.updater.installed().is_some() => restart_now = true,
                _ => self.perform(action),
            }
            dirty = true;
        }

        self.notifier.expire_stale_rings(MAX_RING);
        // Nach einem Update neu starten – aber nicht mitten in einem Anruf, außer auf Wunsch.
        if let Some(program) = self.updater.installed() {
            if restart_now || !matches!(self.notifier.mode(), Mode::Ring | Mode::Call) {
                return Next::Restart(program.to_path_buf());
            }
        }

        // Deckt alles ab: Anruf beginnt/endet, Schalter umgelegt, Modul mitten im Anruf gestartet.
        let pause = self.pause_media_on_call && matches!(self.notifier.mode(), Mode::Ring | Mode::Call);
        for plugin in &mut self.plugins {
            plugin.set_media_paused(pause);
        }

        if dirty || self.away_checked.elapsed() >= AWAY_CHECK {
            self.check_away();
        }

        // Hat ein Modul (oder der Timeout) den Zustand geändert oder wurde ein Gerät an- oder
        // abgesteckt (die Klingeltöne hängen vom Modell ab)? Dann neu zeichnen.
        let revision = self.notifier.revision();
        let model = self.notifier.model();
        if dirty || revision != self.revision || model != self.model {
            self.revision = revision;
            self.model = model;
            self.refresh();
        }

        // Läuft ein Blinken, weckt dessen Timer die Schleife: nächstes Bild fällig?
        self.blink.advance(&self.tray, &self.log);
        Next::Continue
    }

    /// Gleicht die Unterdrückung des Lichts mit dem Zustand der Sitzung ab.
    fn check_away(&mut self) {
        self.away_checked = Instant::now();
        let away = session::away(self.off_when_locked, self.off_when_remote);
        if away != self.away {
            let reason = away.or(self.away).map_or("", Away::label);
            self.away = away;
            self.notifier.set_suppressed(away.is_some(), reason);
        }
    }

    fn perform(&mut self, action: Action) {
        let n = &self.notifier;
        let defaults = Config::default();
        match action {
            Action::ToggleEnabled => n.update(|c| c.enabled = !c.enabled),
            Action::ToggleOffWhenLocked => self.off_when_locked = !self.off_when_locked,
            Action::ToggleOffWhenRemote => self.off_when_remote = !self.off_when_remote,
            Action::TogglePauseMedia => self.pause_media_on_call = !self.pause_media_on_call,
            Action::SetMode(mode) => n.set_mode(mode),
            Action::ToggleBlink(mode) => n.update(|c| c.set_blink(mode, !c.blink(mode))),
            Action::TogglePolice => n.update(|c| c.ring_police = !c.ring_police),
            Action::SetColor(mode, color) => n.update(|c| {
                c.set_color(mode, color);
                // Eine feste Farbe zu wählen beendet den Polizei-Modus (nur beim Anruf relevant).
                if mode == Mode::Ring {
                    c.ring_police = false;
                }
            }),
            Action::ResetMode(mode) => n.update(|c| {
                c.set_color(mode, defaults.color(mode));
                c.set_blink(mode, defaults.blink(mode));
                if mode == Mode::Ring {
                    c.ring_police = defaults.ring_police;
                }
            }),
            Action::ToggleRingSound => n.update(|c| c.ring_sound = !c.ring_sound),
            Action::SetTone(model, id) => n.update(|c| c.set_tone(model, id)),
            Action::SetVolume(model, volume) => n.update(|c| c.set_volume(model, volume)),
            Action::TestTone => n.play_test_ringtone(),
            Action::ResetTone(model) => n.update(|c| {
                c.set_tone(model, defaults.tone(model));
                c.set_volume(model, defaults.volume(model));
            }),
            Action::TogglePlugin(index) => {
                let Some(plugin) = self.plugins.get_mut(index) else { return };
                self.disabled_plugins.retain(|file| *file != plugin.file);
                if plugin.is_running() {
                    plugin.stop();
                    self.disabled_plugins.push(plugin.file.clone());
                } else {
                    plugin.start();
                }
            }
            Action::OpenPluginFolder => {
                if let Some(dir) = plugins::plugin_dir() {
                    let _ = std::fs::create_dir_all(&dir);
                    self.open_folder(&dir);
                }
            }
            Action::OpenLogFolder => self.open_folder(&app_dir()),
            Action::Update => self.updater.start(),
            Action::Quit => {}
        }

        let transient = matches!(
            action,
            Action::SetMode(_)
                | Action::TestTone
                | Action::OpenPluginFolder
                | Action::OpenLogFolder
                | Action::Update
        );
        if !transient {
            let settings = Settings {
                config: self.notifier.config(),
                disabled_plugins: self.disabled_plugins.clone(),
                off_when_locked: self.off_when_locked,
                off_when_remote: self.off_when_remote,
                pause_media_on_call: self.pause_media_on_call,
            };
            settings::save(&settings, &*self.log);
        }
    }

    fn open_folder(&self, dir: &Path) {
        if let Err(e) = std::process::Command::new("explorer.exe").arg(dir).spawn() {
            (self.log)(&format!("Ordner {} konnte nicht geöffnet werden ({e}).", dir.display()));
        }
    }

    /// Baut Menü, Icon und Tooltip aus dem aktuellen Zustand neu auf – so stimmen alle Häkchen.
    fn refresh(&mut self) {
        let built = build_menu(&self.notifier, &self.plugins, &self.updater, self.view());
        self.tray.set_menu(Some(Box::new(built.menu)));
        self.actions = built.actions;
        self.blink.show(&self.tray, self.notifier.display_effect(), &self.log);
        let _ = self.tray.set_tooltip(Some(tooltip(&self.notifier, self.away)));
    }

    fn view(&self) -> View {
        View {
            model: self.model,
            off_when_locked: self.off_when_locked,
            off_when_remote: self.off_when_remote,
            pause_media_on_call: self.pause_media_on_call,
            away: self.away,
        }
    }
}

// ----- Menü -----

struct BuiltMenu {
    menu: Menu,
    actions: HashMap<MenuId, Action>,
}

/// Gemeinsame Sicht auf Hauptmenü und Untermenüs zum Anhängen von Einträgen.
trait Parent {
    fn add(&self, item: &dyn IsMenuItem);

    fn separator(&self) {
        self.add(&PredefinedMenuItem::separator());
    }
}

impl Parent for Menu {
    fn add(&self, item: &dyn IsMenuItem) {
        let _ = self.append(item);
    }
}

impl Parent for Submenu {
    fn add(&self, item: &dyn IsMenuItem) {
        let _ = self.append(item);
    }
}

/// Legt Einträge an und merkt sich, welche Aktion zu welcher Menü-ID gehört.
#[derive(Default)]
struct Items {
    actions: HashMap<MenuId, Action>,
}

impl Items {
    fn check(&mut self, parent: &dyn Parent, text: &str, checked: bool, action: Action) {
        let item = CheckMenuItem::new(text, true, checked, None);
        self.actions.insert(item.id().clone(), action);
        parent.add(&item);
    }

    fn button(&mut self, parent: &dyn Parent, text: &str, action: Action) {
        let item = MenuItem::new(text, true, None);
        self.actions.insert(item.id().clone(), action);
        parent.add(&item);
    }

    /// Nicht anklickbarer Eintrag mit Häkchen – zeigt einen Wert außerhalb der Auswahlliste.
    fn fixed(parent: &dyn Parent, text: &str, checked: bool) {
        parent.add(&CheckMenuItem::new(text, false, checked, None));
    }
}

/// Was das Menü außer Notifier und Modulen noch anzeigt.
#[derive(Clone, Copy)]
struct View {
    model: Option<Model>,
    off_when_locked: bool,
    off_when_remote: bool,
    pause_media_on_call: bool,
    away: Option<Away>,
}

fn build_menu(notifier: &Notifier, plugins: &[Plugin], updater: &Updater, view: View) -> BuiltMenu {
    let cfg = notifier.config();
    let mut items = Items::default();
    let menu = Menu::new();

    menu.add(&MenuItem::new(status_text(view.model.is_some(), view.away), false, None));
    menu.add(&MenuItem::new(format!("Version: {}", env!("CARGO_PKG_VERSION")), false, None));
    menu.separator();

    items.check(&menu, "Busylight aktiv", cfg.enabled, Action::ToggleEnabled);
    items.check(&menu, "Aus bei gesperrtem PC", view.off_when_locked, Action::ToggleOffWhenLocked);
    items.check(&menu, "Aus bei Remotedesktop-Sitzung", view.off_when_remote, Action::ToggleOffWhenRemote);

    // Handauswahl: eine Quelle wie jedes Modul. Angezeigt wird die Prioritätsmischung aller
    // Quellen – „Bereit/Frei" heißt hier also: Die Module bestimmen das Licht.
    let manual = notifier.source_mode(Notifier::MANUAL);
    let mode_menu = Submenu::new("Zustand (manuell)", true);
    for mode in Mode::ALL {
        items.check(&mode_menu, mode.label(), mode == manual, Action::SetMode(mode));
    }
    menu.add(&mode_menu);
    menu.add(&build_plugin_menu(&mut items, notifier, plugins));

    let color_menu = Submenu::new("Busylight-Farbe", true);
    for mode in Mode::ALL {
        color_menu.add(&build_mode_menu(&mut items, &cfg, mode));
    }
    menu.add(&color_menu);

    // Nur solange ein Modul läuft, das die Wiedergabe auch anhalten kann („Medien").
    if plugins.iter().any(Plugin::can_pause_media) {
        items.check(&menu, "Medien bei Anruf pausieren", view.pause_media_on_call, Action::TogglePauseMedia);
    }
    items.check(&menu, "Ton bei Anruf", cfg.ring_sound, Action::ToggleRingSound);
    menu.add(&build_ringtone_menu(&mut items, &cfg, view.model.unwrap_or(Model::Kuando)));
    menu.separator();

    let (text, clickable) = updater.menu_entry();
    if clickable {
        items.button(&menu, &text, Action::Update);
    } else {
        menu.add(&MenuItem::new(text, false, None));
    }
    items.button(&menu, "Log-Ordner öffnen", Action::OpenLogFolder);
    menu.separator();
    items.button(&menu, "Beenden", Action::Quit);

    BuiltMenu { menu, actions: items.actions }
}

/// Untermenü „Module": je geladener DLL ein Ein/Aus-Schalter mit ihrem aktuellen Zustand.
fn build_plugin_menu(items: &mut Items, notifier: &Notifier, plugins: &[Plugin]) -> Submenu {
    let menu = Submenu::new("Module", true);
    if plugins.is_empty() {
        menu.add(&MenuItem::new("Keine Module gefunden", false, None));
    }
    for (index, plugin) in plugins.iter().enumerate() {
        let text = if plugin.is_running() {
            format!("{} – {}", plugin.name, notifier.source_mode(&plugin.name).label())
        } else {
            plugin.name.clone()
        };
        items.check(&menu, &text, plugin.is_running(), Action::TogglePlugin(index));
    }
    menu.separator();
    items.button(&menu, "Modul-Ordner öffnen", Action::OpenPluginFolder);
    menu
}

/// Farb-Untermenü eines Zustands: Blinken (nur Anruf/Gespräch), Polizei (nur Anruf),
/// Palette, „Aus" und „Standard".
fn build_mode_menu(items: &mut Items, cfg: &Config, mode: Mode) -> Submenu {
    let menu = Submenu::new(mode.label(), true);
    let current = cfg.color(mode);
    // Polizei ist ein eigener Anzeige-Stil und nur für den eingehenden Anruf verfügbar. Ist er
    // aktiv, gilt keine feste Farbe – Farb-Häkchen werden dann unterdrückt.
    let police = mode == Mode::Ring && cfg.ring_police;

    if mode.has_blink() {
        if police {
            // Im Polizei-Modus ist Blinken bewusst deaktiviert → ausgegraut und „aus".
            Items::fixed(&menu, "Blinken", false);
        } else {
            items.check(&menu, "Blinken", cfg.blink(mode), Action::ToggleBlink(mode));
        }
        menu.separator();
    }

    if mode == Mode::Ring {
        items.check(&menu, "Polizei (Blau/Rot-Wechsel)", police, Action::TogglePolice);
        menu.separator();
    }

    // Aktuelle Farbe außerhalb der Palette (z. B. von Hand in settings.json) sichtbar machen.
    let known = current == Rgb::OFF || palette::COLORS.iter().any(|(_, c)| *c == current);
    if !known && !police {
        Items::fixed(&menu, &format!("Eigene Farbe ({current})"), true);
        menu.separator();
    }

    for (name, color) in palette::COLORS {
        items.check(&menu, name, !police && *color == current, Action::SetColor(mode, *color));
    }
    menu.separator();
    items.check(&menu, "Aus (kein Licht)", !police && current == Rgb::OFF, Action::SetColor(mode, Rgb::OFF));
    menu.separator();
    items.button(&menu, "Standard", Action::ResetMode(mode));
    menu
}

/// Untermenü „Klingelton" mit den Tönen des angeschlossenen Modells: Ton-Auswahl, Lautstärke,
/// „Ton testen" und „Standard".
fn build_ringtone_menu(items: &mut Items, cfg: &Config, model: Model) -> Submenu {
    let menu = Submenu::new("Klingelton", true);
    let (tone, current_volume) = (cfg.tone(model), cfg.volume(model));

    if !ringtone::all(model).iter().any(|(_, id)| *id == tone) {
        Items::fixed(&menu, &format!("Eigener Ton ({})", ringtone::name_of(model, tone)), true);
        menu.separator();
    }
    for (name, id) in ringtone::all(model) {
        items.check(&menu, name, *id == tone, Action::SetTone(model, *id));
    }
    menu.separator();

    let volume_menu = Submenu::new("Lautstärke", true);
    if current_volume < 1 {
        Items::fixed(&volume_menu, &format!("Eigene Lautstärke ({current_volume})"), true);
        volume_menu.separator();
    }
    // Von laut nach leise (1); Ein/Aus regelt der Schalter „Ton bei Anruf".
    for volume in (1..=ringtone::max_volume(model)).rev() {
        let checked = volume == current_volume;
        items.check(&volume_menu, &volume.to_string(), checked, Action::SetVolume(model, volume));
    }
    menu.add(&volume_menu);
    menu.separator();

    items.button(&menu, "Ton testen", Action::TestTone);
    items.button(&menu, "Standard", Action::ResetTone(model));
    menu
}

fn status_text(connected: bool, away: Option<Away>) -> String {
    match (connected, away) {
        (false, _) => "Status: kein Busylight gefunden".to_string(),
        (true, None) => "Status: Busylight verbunden".to_string(),
        (true, Some(away)) => format!("Status: Licht aus ({})", away.label()),
    }
}

fn tooltip(notifier: &Notifier, away: Option<Away>) -> String {
    let cfg = notifier.config();
    if !cfg.enabled {
        return format!("{APP_NAME} – deaktiviert");
    }
    if let Some(away) = away {
        return format!("{APP_NAME} – aus ({})", away.label());
    }
    let mode = notifier.mode();
    let look = if mode == Mode::Ring && cfg.ring_police {
        "Polizei".to_string()
    } else if cfg.color(mode) == Rgb::OFF {
        "aus".to_string()
    } else {
        palette::name_of(cfg.color(mode))
    };
    format!("{APP_NAME} – {} ({look})", mode.label())
}

// ----- Icon -----

/// Lässt das Tray-Icon so blinken wie das Licht: beim Fade-Blinken wechselt der Punkt zwischen
/// voller und dunkler Farbe, im Polizei-Modus zwischen Blau und Rot. Der Takt entspricht dem des
/// Lichts, läuft aber unabhängig davon – die beiden sind nicht aufs Bild genau synchron.
struct IconBlink {
    effect: Effect,
    /// Beginn des laufenden Blinkens; daraus ergibt sich, welches Bild gerade dran ist.
    started: Instant,
    /// Das Bild, das gerade im Tray steht.
    frame: usize,
    /// Weck-Timer der Nachrichtenschleife, solange geblinkt wird (0 = keiner).
    timer: usize,
}

impl Default for IconBlink {
    fn default() -> Self {
        Self { effect: Effect::Off, started: Instant::now(), frame: 0, timer: 0 }
    }
}

impl IconBlink {
    /// So dunkel wird der Punkt in der dunklen Phase des Blinkens – nicht ganz schwarz, damit
    /// die Farbe erkennbar bleibt.
    const DIMMED: f64 = 0.3;

    /// Dauer eines Bildes; `None`, wenn nichts blinkt.
    fn frame_time(effect: Effect) -> Option<Duration> {
        match effect {
            Effect::Blink(_) => Some(Effect::BLINK_PERIOD / 2),
            Effect::Police => Some(Effect::POLICE_PHASE),
            Effect::Off | Effect::Solid(_) => None,
        }
    }

    fn color(effect: Effect, frame: usize) -> Option<Rgb> {
        match effect {
            Effect::Off => None,
            Effect::Solid(color) => Some(color),
            Effect::Blink(color) => Some(if frame.is_multiple_of(2) { color } else { color.dim(Self::DIMMED) }),
            Effect::Police => Some(Effect::POLICE_COLORS[frame % 2]),
        }
    }

    /// Zeigt einen (möglicherweise neuen) Effekt an. Ein bereits laufendes Blinken läuft dabei
    /// im Takt weiter.
    fn show(&mut self, tray: &TrayIcon, effect: Effect, log: &LogFn) {
        if effect != self.effect {
            self.effect = effect;
            self.started = Instant::now();
            self.set_timer(Self::frame_time(effect));
        }
        self.frame = self.due_frame();
        self.draw(tray, log);
    }

    /// Wechselt aufs nächste Bild, wenn es fällig ist.
    fn advance(&mut self, tray: &TrayIcon, log: &LogFn) {
        let due = self.due_frame();
        if due != self.frame {
            self.frame = due;
            self.draw(tray, log);
        }
    }

    fn due_frame(&self) -> usize {
        Self::frame_time(self.effect)
            .map_or(0, |time| (self.started.elapsed().as_millis() / time.as_millis()) as usize)
    }

    fn draw(&self, tray: &TrayIcon, log: &LogFn) {
        if let Err(e) = tray.set_icon(Some(dot_icon(Self::color(self.effect, self.frame)))) {
            log(&format!("Tray-Icon konnte nicht aktualisiert werden ({e})."));
        }
    }

    fn set_timer(&mut self, interval: Option<Duration>) {
        // SAFETY: Thread-Timer ohne Fenster; `timer` stammt aus SetTimer desselben Threads.
        unsafe {
            if self.timer != 0 {
                KillTimer(null_mut(), self.timer);
                self.timer = 0;
            }
            if let Some(interval) = interval {
                // Etwas öfter als der Bildwechsel, damit ein verspäteter Weckruf kaum auffällt.
                self.timer = SetTimer(null_mut(), 0, (interval.as_millis() / 4) as u32, None);
            }
        }
    }
}

/// Zeichnet das Tray-Icon: ein Punkt in der aktuellen Lichtfarbe (grau = Licht aus).
fn dot_icon(color: Option<Rgb>) -> Icon {
    const SIZE: u32 = 32;
    const RADIUS: f32 = 14.0;
    const RIM: f32 = 2.5;
    let fill = color.unwrap_or(Rgb::new(96, 96, 96));
    let center = (SIZE as f32 - 1.0) / 2.0;

    let mut rgba = Vec::with_capacity((SIZE * SIZE * 4) as usize);
    for y in 0..SIZE {
        for x in 0..SIZE {
            let distance = (x as f32 - center).hypot(y as f32 - center);
            // Weicher Rand (Kantenglättung) und ein dunklerer Saum, damit auch helle Farben
            // auf einer hellen Taskleiste erkennbar bleiben.
            let alpha = (RADIUS + 0.5 - distance).clamp(0.0, 1.0);
            let shade = if distance > RADIUS - RIM { 0.55 } else { 1.0 };
            let channel = |v: u8| (f32::from(v) * shade) as u8;
            rgba.extend([channel(fill.r), channel(fill.g), channel(fill.b), (alpha * 255.0) as u8]);
        }
    }
    Icon::from_rgba(rgba, SIZE, SIZE).expect("Icon-Puffer hat genau SIZE*SIZE*4 Bytes")
}

// ----- Win32-Helfer -----

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

/// Verhindert einen zweiten Start: Zwei Instanzen würden sich am Gerät gegenseitig überschreiben.
/// Die Sperre hält, bis das gelieferte Handle geschlossen wird oder der Prozess endet; `None`,
/// wenn schon eine Instanz läuft.
fn acquire_single_instance() -> Option<HANDLE> {
    let name = wide("Local\\RustyBusylight.Tray");
    // SAFETY: `name` ist ein gültiger, nullterminierter UTF-16-String, der den Aufruf überlebt.
    unsafe {
        let handle = CreateMutexW(std::ptr::null(), 0, name.as_ptr());
        (!handle.is_null() && GetLastError() != ERROR_ALREADY_EXISTS).then_some(handle)
    }
}

/// Zeigt ein Meldungsfenster und liefert den gedrückten Knopf (ohne weitere Angabe nur „OK").
pub fn message_box(text: &str, style: MESSAGEBOX_STYLE) -> MESSAGEBOX_RESULT {
    let (text, title) = (wide(text), wide(APP_NAME));
    // SAFETY: Beide Zeiger verweisen auf gültige, nullterminierte UTF-16-Strings.
    unsafe { MessageBoxW(null_mut(), text.as_ptr(), title.as_ptr(), style) }
}
