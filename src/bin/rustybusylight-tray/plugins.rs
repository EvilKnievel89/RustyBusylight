//! Lädt Modul-DLLs aus dem Ordner `plugins` neben der EXE und verbindet sie mit dem Notifier.
//! Die Schnittstelle selbst beschreibt die Crate `rustybusylight-plugin-api`.

use std::ffi::{c_char, c_void, CStr};
use std::mem::ManuallyDrop;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use libloading::Library;
use rustybusylight::{Mode, Notifier};
use rustybusylight_plugin_api::{Host, ABI_VERSION};

use crate::tray::{LogFn, WakeFn};

/// Der Ordner, aus dem Module geladen werden: `plugins` neben der EXE.
pub fn plugin_dir() -> Option<PathBuf> {
    Some(std::env::current_exe().ok()?.parent()?.join("plugins"))
}

/// Was die Rückrufe eines Moduls erreichen: seinen Namen als Quelle, den Notifier und das Log.
struct Context {
    name: String,
    notifier: Arc<Notifier>,
    log: LogFn,
    /// Weckt die Oberfläche, damit Icon und Menü den neuen Zustand zeigen.
    wake: WakeFn,
}

/// Ein geladenes Modul.
pub struct Plugin {
    /// Dateiname der DLL – stabiler Schlüssel für „deaktiviert" in den Einstellungen.
    pub file: String,
    /// Anzeigename aus der DLL; zugleich der Quellenname im Notifier.
    pub name: String,
    running: bool,
    start: unsafe extern "C" fn(*const Host) -> i32,
    stop: unsafe extern "C" fn(),
    /// Freiwilliger Export: hält die Medienwiedergabe an (≠ 0) bzw. setzt sie fort (0).
    pause_media: Option<unsafe extern "C" fn(u32)>,
    /// Was dem laufenden Modul zuletzt über `pause_media` gesagt wurde.
    media_paused: bool,
    // Die folgenden Boxen haben feste Adressen, auf die das Modul bis zum Stop zeigt.
    host: Box<Host>,
    context: Box<Context>,
    _data_dir: Box<str>,
    /// Bewusst nie entladen: Sollte ein Modul beim Stop einen Thread vergessen, liefe dieser
    /// sonst in freigegebenem Code weiter. Die DLL bleibt bis zum Prozessende geladen.
    _library: ManuallyDrop<Library>,
}

impl Plugin {
    pub fn is_running(&self) -> bool {
        self.running
    }

    /// Läuft das Modul, und kann es die Medienwiedergabe anhalten?
    pub fn can_pause_media(&self) -> bool {
        self.running && self.pause_media.is_some()
    }

    /// Lässt das Modul die Medienwiedergabe anhalten bzw. fortsetzen. Ohne Wirkung, wenn sich
    /// nichts ändert, das Modul nicht läuft oder es das nicht kann.
    pub fn set_media_paused(&mut self, paused: bool) {
        let Some(pause_media) = self.pause_media else { return };
        if self.running && self.media_paused != paused {
            self.media_paused = paused;
            // SAFETY: Signatur laut Schnittstelle; das Modul läuft.
            unsafe { pause_media(u32::from(paused)) };
        }
    }

    /// Startet das Modul. Liefert `false`, wenn es den Start ablehnt.
    pub fn start(&mut self) -> bool {
        if self.running {
            return true;
        }
        // SAFETY: `host` und alles, worauf es zeigt, lebt in Boxen dieses Plugins und bleibt
        // bis nach `stop` gültig (siehe `Plugin::stop` und `Drop`).
        let code = unsafe { (self.start)(&*self.host) };
        self.running = code == 0;
        let log = &self.context.log;
        if self.running {
            log(&format!("Modul {} gestartet.", self.name));
        } else {
            log(&format!("Modul {} konnte nicht gestartet werden (Code {code}).", self.name));
        }
        self.running
    }

    /// Stoppt das Modul und nimmt seinen Beitrag zum Licht zurück.
    pub fn stop(&mut self) {
        if !self.running {
            return;
        }
        // SAFETY: Das Modul wurde über denselben Export-Satz gestartet.
        unsafe { (self.stop)() };
        self.running = false;
        self.media_paused = false; // das Modul hat beim Stoppen selbst alles fortgesetzt
        self.context.notifier.set_source(&self.name, Mode::Idle);
        (self.context.log)(&format!("Modul {} gestoppt.", self.name));
    }
}

impl Drop for Plugin {
    fn drop(&mut self) {
        // Erst stoppen, dann erst werden `host`/`context` freigegeben.
        self.stop();
    }
}

/// Lädt alle `*.dll` aus `dir` (alphabetisch). Fehlerhafte oder fremde DLLs werden mit einem
/// Log-Eintrag übersprungen. Gestartet wird hier noch nichts.
pub fn load_all(dir: &Path, data_dir: &Path, notifier: &Arc<Notifier>, log: &LogFn, wake: &WakeFn) -> Vec<Plugin> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        log(&format!("Kein Modul-Ordner ({}) – es werden keine Module geladen.", dir.display()));
        return Vec::new();
    };
    let mut files: Vec<PathBuf> = entries
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| path.extension().is_some_and(|ext| ext.eq_ignore_ascii_case("dll")))
        .collect();
    files.sort();

    let mut plugins: Vec<Plugin> = Vec::new();
    for path in files {
        let file = path.file_name().unwrap_or_default().to_string_lossy().into_owned();
        match load(&path, &file, data_dir, notifier, log, wake) {
            Ok(plugin) if plugins.iter().any(|p| p.name == plugin.name) => {
                log(&format!("Modul {file} übersprungen: Der Name „{}\" ist schon vergeben.", plugin.name));
            }
            Ok(plugin) => {
                log(&format!("Modul geladen: {} ({file}).", plugin.name));
                plugins.push(plugin);
            }
            Err(e) => log(&format!("Modul {file} übersprungen: {e}.")),
        }
    }
    plugins
}

fn load(
    path: &Path,
    file: &str,
    data_dir: &Path,
    notifier: &Arc<Notifier>,
    log: &LogFn,
    wake: &WakeFn,
) -> Result<Plugin, String> {
    // SAFETY: Das Laden führt den Initialisierungscode der DLL aus – wer eine DLL in den
    // Modul-Ordner legt, dem wird vertraut. Die Signaturen der Exporte sind durch die
    // ABI-Version festgelegt, die vor allen anderen Aufrufen geprüft wird.
    unsafe {
        let library = Library::new(path).map_err(|e| format!("nicht ladbar ({e})"))?;
        let symbol_error = |e| format!("kein RustyBusylight-Modul ({e})");

        let abi = *library.get::<unsafe extern "C" fn() -> u32>(b"rustybusylight_plugin_abi\0").map_err(symbol_error)?;
        let version = abi();
        if version != ABI_VERSION {
            return Err(format!("Schnittstellen-Version {version} passt nicht (erwartet {ABI_VERSION})"));
        }
        let name_fn =
            *library.get::<unsafe extern "C" fn() -> *const c_char>(b"rustybusylight_plugin_name\0").map_err(symbol_error)?;
        let start =
            *library.get::<unsafe extern "C" fn(*const Host) -> i32>(b"rustybusylight_plugin_start\0").map_err(symbol_error)?;
        let stop = *library.get::<unsafe extern "C" fn()>(b"rustybusylight_plugin_stop\0").map_err(symbol_error)?;
        let pause_media =
            library.get::<unsafe extern "C" fn(u32)>(b"rustybusylight_plugin_pause_media\0").ok().map(|symbol| *symbol);

        let name_ptr = name_fn();
        let name = if name_ptr.is_null() { String::new() } else { CStr::from_ptr(name_ptr).to_string_lossy().trim().to_string() };
        // Ohne Namen (oder mit dem der Handauswahl) dient der Dateiname als Quelle.
        let name = if name.is_empty() || name == Notifier::MANUAL { file.to_string() } else { name };

        let data_dir: Box<str> = data_dir.to_string_lossy().into();
        let mut context = Box::new(Context {
            name: name.clone(),
            notifier: Arc::clone(notifier),
            log: Arc::clone(log),
            wake: Arc::clone(wake),
        });
        let host = Box::new(Host {
            abi_version: ABI_VERSION,
            ctx: (&mut *context as *mut Context).cast(),
            set_state: host_set_state,
            log: host_log,
            data_dir: data_dir.as_ptr(),
            data_dir_len: data_dir.len(),
        });

        Ok(Plugin {
            file: file.to_string(),
            name,
            running: false,
            start,
            stop,
            pause_media,
            media_paused: false,
            host,
            context,
            _data_dir: data_dir,
            _library: ManuallyDrop::new(library),
        })
    }
}

/// Rückruf `Host::set_state`. `ctx` ist der `Context` des aufrufenden Moduls.
unsafe extern "C" fn host_set_state(ctx: *mut c_void, state: u32) {
    // SAFETY: `ctx` stammt aus `load` und lebt, solange das Modul läuft.
    let context = &*(ctx as *const Context);
    let mode = match state {
        1 => Mode::Ring,
        2 => Mode::Call,
        3 => Mode::Media,
        _ => Mode::Idle,
    };
    context.notifier.set_source(&context.name, mode);
    (context.wake)();
}

/// Rückruf `Host::log`.
unsafe extern "C" fn host_log(ctx: *mut c_void, msg: *const u8, len: usize) {
    if msg.is_null() {
        return;
    }
    // SAFETY: wie oben; `msg`/`len` beschreiben laut Schnittstelle einen gültigen Puffer.
    let context = &*(ctx as *const Context);
    let text = String::from_utf8_lossy(std::slice::from_raw_parts(msg, len));
    (context.log)(&format!("[{}] {text}", context.name));
}
