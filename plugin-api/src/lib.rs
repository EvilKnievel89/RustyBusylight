//! Schnittstelle zwischen dem RustyBusylight-Hauptprogramm („Host") und seinen Modul-DLLs.
//!
//! Ein Modul ist eine DLL im Ordner `plugins` neben der EXE. Es meldet dem Host einen Zustand
//! (frei / klingelt / im Gespräch / Medien); der Host mischt die Zustände aller Module nach
//! Priorität und steuert das Licht. Die Schnittstelle ist reines C-ABI – ein Modul kann also in
//! jeder Sprache geschrieben sein, die eine DLL mit C-Exporten erzeugt (siehe `rustybusylight_plugin.h`).
//!
//! # Die vier Exporte einer Modul-DLL
//!
//! | Export | Bedeutung |
//! |---|---|
//! | `uint32_t rustybusylight_plugin_abi(void)` | muss [`ABI_VERSION`] liefern |
//! | `const char* rustybusylight_plugin_name(void)` | Anzeigename, UTF-8, nullterminiert, lebt so lange wie die DLL |
//! | `int32_t rustybusylight_plugin_start(const RustyBusylightHost*)` | startet das Modul; `0` = Erfolg |
//! | `void rustybusylight_plugin_stop(void)` | stoppt das Modul; danach keine Host-Aufrufe mehr |
//!
//! Start und Stop können mehrfach im Wechsel aufgerufen werden (Ein-/Ausschalten im Menü).
//!
//! Freiwillig ist ein fünfter Export: `void rustybusylight_plugin_pause_media(uint32_t pause)`. Ein
//! Modul, das ihn hat, kann die Medienwiedergabe anhalten; der Host zeigt dann im Menü den Schalter
//! „Medien bei Anruf pausieren" (in Rust: [`PausesMedia`]).
//!
//! # Module in Rust
//!
//! Für Rust nimmt [`Plugin`] zusammen mit [`export_plugin!`] die ganze FFI-Arbeit ab:
//!
//! ```
//! use rustybusylight_plugin_api::{export_plugin, HostHandle, Plugin, State};
//!
//! struct Demo;
//!
//! impl Plugin for Demo {
//!     const NAME: &'static std::ffi::CStr = c"Demo";
//!
//!     fn start(host: HostHandle) -> Result<Self, String> {
//!         host.set_state(State::InCall);
//!         Ok(Demo)
//!     }
//!
//!     fn stop(self) {}
//! }
//!
//! export_plugin!(Demo);
//! ```
//!
//! Dazu in der `Cargo.toml` des Moduls: `[lib] crate-type = ["cdylib"]`.

use std::ffi::{c_char, c_void, CStr};
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::path::PathBuf;
use std::sync::Mutex;

/// Version dieser Schnittstelle. Der Host lädt nur Module mit genau dieser Version.
pub const ABI_VERSION: u32 = 1;

/// Zustand, den ein Modul meldet. Der Host zeigt den höchstrangigen aller Module:
/// `InCall` > `Ringing` > `Media` > `Idle`.
#[repr(u32)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum State {
    /// Nichts los – das Modul trägt nichts zum Licht bei.
    Idle = 0,
    /// Eingehender Anruf klingelt.
    Ringing = 1,
    /// Gespräch/Meeting läuft.
    InCall = 2,
    /// Medienwiedergabe läuft.
    Media = 3,
}

/// Was der Host einem Modul beim Start übergibt (`RustyBusylightHost` im C-Header).
///
/// Der Zeiger auf diese Struktur und alles, worauf sie verweist, bleibt gültig, bis
/// `rustybusylight_plugin_stop` zurückgekehrt ist. Beide Funktionen dürfen von jedem Thread aus
/// aufgerufen werden.
#[repr(C)]
pub struct Host {
    /// Immer [`ABI_VERSION`] des Hosts.
    pub abi_version: u32,
    /// Undurchsichtiger Zeiger des Hosts; unverändert an die Funktionen zurückgeben.
    pub ctx: *mut c_void,
    /// Meldet den Zustand dieses Moduls (Wert aus [`State`]; unbekannte Werte gelten als `Idle`).
    pub set_state: unsafe extern "C" fn(ctx: *mut c_void, state: u32),
    /// Schreibt eine Zeile ins Log des Hosts (UTF-8, `len` Bytes, keine Nullterminierung nötig).
    pub log: unsafe extern "C" fn(ctx: *mut c_void, msg: *const u8, len: usize),
    /// Datenordner der Anwendung (UTF-8, `data_dir_len` Bytes) – für eigene Konfigurationsdateien.
    pub data_dir: *const u8,
    pub data_dir_len: usize,
}

/// Sichere Rust-Sicht auf den Host. Klonbar und zwischen Threads teilbar.
#[derive(Clone)]
pub struct HostHandle {
    ctx: *mut c_void,
    set_state: unsafe extern "C" fn(*mut c_void, u32),
    log: unsafe extern "C" fn(*mut c_void, *const u8, usize),
    data_dir: PathBuf,
}

// SAFETY: Der Host sichert zu, dass `set_state` und `log` von jedem Thread aus aufgerufen werden
// dürfen und `ctx` bis zum Ende von `rustybusylight_plugin_stop` gültig bleibt.
unsafe impl Send for HostHandle {}
unsafe impl Sync for HostHandle {}

impl HostHandle {
    /// # Safety
    /// `host` muss auf eine gültige [`Host`]-Struktur zeigen, deren `ctx` bis zum Stop des
    /// Moduls gültig bleibt.
    unsafe fn from_raw(host: &Host) -> Self {
        let data_dir = if host.data_dir.is_null() {
            PathBuf::new()
        } else {
            let bytes = std::slice::from_raw_parts(host.data_dir, host.data_dir_len);
            PathBuf::from(String::from_utf8_lossy(bytes).into_owned())
        };
        Self { ctx: host.ctx, set_state: host.set_state, log: host.log, data_dir }
    }

    /// Meldet den Zustand dieses Moduls an den Host.
    pub fn set_state(&self, state: State) {
        // SAFETY: siehe `unsafe impl Send`.
        unsafe { (self.set_state)(self.ctx, state as u32) }
    }

    /// Schreibt eine Zeile ins Log des Hosts (der Modulname wird vom Host vorangestellt).
    pub fn log(&self, msg: &str) {
        // SAFETY: siehe `unsafe impl Send`; Zeiger und Länge beschreiben `msg`.
        unsafe { (self.log)(self.ctx, msg.as_ptr(), msg.len()) }
    }

    /// Datenordner der Anwendung – für eigene Konfigurationsdateien des Moduls.
    pub fn data_dir(&self) -> &std::path::Path {
        &self.data_dir
    }
}

/// Ein Modul in Rust. Zusammen mit [`export_plugin!`] entstehen daraus die vier DLL-Exporte.
pub trait Plugin: Send + Sized + 'static {
    /// Anzeigename im Menü und im Log, z. B. `c"Teams"`.
    const NAME: &'static CStr;

    /// Startet das Modul (typisch: Hintergrund-Thread anwerfen, der `host.set_state` aufruft).
    /// Ein `Err` wird im Host-Log vermerkt; das Modul gilt dann als nicht gestartet.
    fn start(host: HostHandle) -> Result<Self, String>;

    /// Stoppt das Modul. Muss alle eigenen Threads beenden **und auf ihr Ende warten** – danach
    /// darf der Host nicht mehr aufgerufen werden.
    fn stop(self);
}

/// Ein Modul, das die Medienwiedergabe anhalten und fortsetzen kann. Der zugehörige Export
/// entsteht mit `export_plugin!(MeinModul, pause_media)`.
pub trait PausesMedia: Plugin {
    /// `true`: Es klingelt oder ein Gespräch läuft – laufende Wiedergabe pausieren. `false`: Der
    /// Anruf ist vorbei – die selbst pausierte Wiedergabe fortsetzen. Wird nur bei einem Wechsel
    /// aufgerufen und muss sofort zurückkehren (also nur den eigenen Thread beauftragen). Nach
    /// einem Start gilt `false`; beim Stoppen setzt das Modul von sich aus alles fort.
    fn pause_media(&self, pause: bool);
}

/// Erzeugt die DLL-Exporte für einen [`Plugin`]-Typ. Genau einmal pro Modul-Crate aufrufen.
/// `export_plugin!(Typ, pause_media)` erzeugt zusätzlich den Export zu [`PausesMedia`].
#[macro_export]
macro_rules! export_plugin {
    ($plugin:ty, pause_media) => {
        $crate::export_plugin!($plugin);

        #[no_mangle]
        pub extern "C" fn rustybusylight_plugin_pause_media(pause: u32) {
            $crate::__pause_media(&__RUSTYBUSYLIGHT_PLUGIN, pause != 0)
        }
    };
    ($plugin:ty) => {
        static __RUSTYBUSYLIGHT_PLUGIN: ::std::sync::Mutex<::std::option::Option<$plugin>> =
            ::std::sync::Mutex::new(::std::option::Option::None);

        #[no_mangle]
        pub extern "C" fn rustybusylight_plugin_abi() -> u32 {
            $crate::ABI_VERSION
        }

        #[no_mangle]
        pub extern "C" fn rustybusylight_plugin_name() -> *const ::std::ffi::c_char {
            $crate::__name::<$plugin>()
        }

        /// # Safety
        /// `host` muss den Zusagen aus `rustybusylight_plugin_api::Host` genügen.
        #[no_mangle]
        pub unsafe extern "C" fn rustybusylight_plugin_start(host: *const $crate::Host) -> i32 {
            $crate::__start(&__RUSTYBUSYLIGHT_PLUGIN, host)
        }

        #[no_mangle]
        pub extern "C" fn rustybusylight_plugin_stop() {
            $crate::__stop(&__RUSTYBUSYLIGHT_PLUGIN)
        }
    };
}

#[doc(hidden)]
pub fn __name<P: Plugin>() -> *const c_char {
    P::NAME.as_ptr()
}

/// Rückgabewerte: 0 = gestartet, 1 = ungültiger Host/falsche ABI, 2 = Start fehlgeschlagen,
/// 3 = Panic im Modul.
///
/// # Safety
/// `host` muss null sein oder den Zusagen aus [`Host`] genügen.
#[doc(hidden)]
pub unsafe fn __start<P: Plugin>(slot: &Mutex<Option<P>>, host: *const Host) -> i32 {
    let Some(host) = host.as_ref() else { return 1 };
    if host.abi_version != ABI_VERSION {
        return 1;
    }
    let handle = HostHandle::from_raw(host);

    // Ein Panic darf nicht über die FFI-Grenze laufen.
    let result = catch_unwind(AssertUnwindSafe(|| {
        let mut slot = slot.lock().unwrap_or_else(|e| e.into_inner());
        if slot.is_some() {
            return 0; // läuft bereits
        }
        match P::start(handle.clone()) {
            Ok(plugin) => {
                *slot = Some(plugin);
                0
            }
            Err(e) => {
                handle.log(&format!("Start fehlgeschlagen: {e}"));
                2
            }
        }
    }));
    result.unwrap_or(3)
}

#[doc(hidden)]
pub fn __pause_media<P: PausesMedia>(slot: &Mutex<Option<P>>, pause: bool) {
    let _ = catch_unwind(AssertUnwindSafe(|| {
        if let Some(plugin) = &*slot.lock().unwrap_or_else(|e| e.into_inner()) {
            plugin.pause_media(pause);
        }
    }));
}

#[doc(hidden)]
pub fn __stop<P: Plugin>(slot: &Mutex<Option<P>>) {
    let _ = catch_unwind(AssertUnwindSafe(|| {
        let plugin = slot.lock().unwrap_or_else(|e| e.into_inner()).take();
        if let Some(plugin) = plugin {
            plugin.stop();
        }
    }));
}
