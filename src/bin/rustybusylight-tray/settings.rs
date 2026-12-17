//! Persistenz der Tray-Einstellungen in `%APPDATA%\RustyBusylight\settings.json`.
//! Feldnamen wie in CallMonitors `appsettings.json`.

use std::fs;
use std::path::PathBuf;

use rustybusylight::{Config, Rgb};
use serde::{Deserialize, Serialize};

use crate::logfile::app_dir;

/// Alles, was das Tray-Programm dauerhaft speichert.
#[derive(Clone)]
pub struct Settings {
    pub config: Config,
    /// Dateinamen der Module, die der Nutzer im Menü abgeschaltet hat.
    pub disabled_plugins: Vec<String>,
    /// Licht und Ton aus, solange der PC gesperrt ist.
    pub off_when_locked: bool,
    /// Licht und Ton aus, solange die Sitzung über Remotedesktop bedient wird.
    pub off_when_remote: bool,
    /// Laufende Medienwiedergabe pausieren, solange es klingelt oder ein Gespräch läuft.
    pub pause_media_on_call: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            config: Config::default(),
            disabled_plugins: Vec::new(),
            off_when_locked: true,
            off_when_remote: true,
            pause_media_on_call: false,
        }
    }
}

#[derive(Serialize, Deserialize)]
#[serde(default, rename_all = "PascalCase")]
struct Stored {
    busylight_enabled: bool,
    busylight_idle_color: String,
    busylight_ring_color: String,
    busylight_call_color: String,
    busylight_media_color: String,
    busylight_ring_blink: bool,
    busylight_call_blink: bool,
    busylight_ring_police: bool,
    ringtone_enabled: bool,
    ringtone_id: u8,
    ringtone_volume: u8,
    epos_ringtone_id: u8,
    epos_ringtone_volume: u8,
    disabled_plugins: Vec<String>,
    busylight_off_when_locked: bool,
    busylight_off_when_remote: bool,
    media_pause_on_call_enabled: bool,
}

impl Default for Stored {
    fn default() -> Self {
        Self::from(&Settings::default())
    }
}

impl From<&Settings> for Stored {
    fn from(settings: &Settings) -> Self {
        let c = &settings.config;
        Self {
            busylight_enabled: c.enabled,
            busylight_idle_color: c.idle_color.to_string(),
            busylight_ring_color: c.ring_color.to_string(),
            busylight_call_color: c.call_color.to_string(),
            busylight_media_color: c.media_color.to_string(),
            busylight_ring_blink: c.ring_blink,
            busylight_call_blink: c.call_blink,
            busylight_ring_police: c.ring_police,
            ringtone_enabled: c.ring_sound,
            ringtone_id: c.ring_tone,
            ringtone_volume: c.ring_volume,
            epos_ringtone_id: c.epos_ring_tone,
            epos_ringtone_volume: c.epos_ring_volume,
            disabled_plugins: settings.disabled_plugins.clone(),
            busylight_off_when_locked: settings.off_when_locked,
            busylight_off_when_remote: settings.off_when_remote,
            media_pause_on_call_enabled: settings.pause_media_on_call,
        }
    }
}

impl Stored {
    /// Ungültige Farbwerte fallen einzeln auf den Standard zurück.
    fn into_settings(self) -> Settings {
        let d = Config::default();
        let color = |hex: &str, fallback: Rgb| Rgb::parse(hex).unwrap_or(fallback);
        let config = Config {
            enabled: self.busylight_enabled,
            idle_color: color(&self.busylight_idle_color, d.idle_color),
            ring_color: color(&self.busylight_ring_color, d.ring_color),
            call_color: color(&self.busylight_call_color, d.call_color),
            media_color: color(&self.busylight_media_color, d.media_color),
            ring_blink: self.busylight_ring_blink,
            call_blink: self.busylight_call_blink,
            ring_police: self.busylight_ring_police,
            ring_sound: self.ringtone_enabled,
            ring_tone: self.ringtone_id,
            ring_volume: self.ringtone_volume,
            epos_ring_tone: self.epos_ringtone_id,
            epos_ring_volume: self.epos_ringtone_volume,
        };
        Settings {
            config,
            disabled_plugins: self.disabled_plugins,
            off_when_locked: self.busylight_off_when_locked,
            off_when_remote: self.busylight_off_when_remote,
            pause_media_on_call: self.media_pause_on_call_enabled,
        }
    }
}

fn path() -> PathBuf {
    app_dir().join("settings.json")
}

/// Lädt die Einstellungen. Fehlt die Datei, gelten die Standardwerte; ist sie beschädigt,
/// ebenfalls – mit Hinweis, und ohne sie zu überschreiben, bis der Nutzer etwas ändert.
pub fn load(log: &dyn Fn(&str)) -> Settings {
    adopt_old_settings(log);
    let Ok(json) = fs::read_to_string(path()) else {
        return Settings::default();
    };
    match serde_json::from_str::<Stored>(&json) {
        Ok(stored) => stored.into_settings(),
        Err(e) => {
            log(&format!("Einstellungen unlesbar ({e}) – es gelten die Standardwerte."));
            Settings::default()
        }
    }
}

/// Übernimmt einmalig die Einstellungen aus der Zeit, als das Programm noch „BusylightRust" hieß.
/// Die alte Datei bleibt unverändert liegen.
fn adopt_old_settings(log: &dyn Fn(&str)) {
    let target = path();
    if target.exists() {
        return;
    }
    let Ok(json) = fs::read_to_string(app_dir().with_file_name("BusylightRust").join("settings.json")) else {
        return;
    };
    match fs::write(&target, rename_plugin_files(&json)) {
        Ok(()) => log("Einstellungen von BusylightRust übernommen."),
        Err(e) => log(&format!("Einstellungen von BusylightRust konnten nicht übernommen werden ({e}).")),
    }
}

/// Abgeschaltete Module sind unter ihrem Dateinamen gespeichert, und der beginnt jetzt anders.
fn rename_plugin_files(json: &str) -> String {
    json.replace("\"busylight_", "\"rustybusylight_")
}

/// Speichert die Einstellungen (erst in eine Nachbardatei, dann umbenennen – so bleibt bei einem
/// Abbruch die alte Datei intakt).
pub fn save(settings: &Settings, log: &dyn Fn(&str)) {
    let target = path();
    let tmp = target.with_extension("json.tmp");
    let result = serde_json::to_string_pretty(&Stored::from(settings))
        .map_err(std::io::Error::other)
        .and_then(|json| fs::write(&tmp, json))
        .and_then(|()| fs::rename(&tmp, &target));
    if let Err(e) = result {
        log(&format!("Einstellungen konnten nicht gespeichert werden ({e})."));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn alte_einstellungen_behalten_abgeschaltete_module() {
        let old = r##"{"BusylightIdleColor": "#0000FF", "DisabledPlugins": ["busylight_micollab.dll"]}"##;
        let settings = serde_json::from_str::<Stored>(&rename_plugin_files(old)).unwrap().into_settings();
        assert_eq!(settings.disabled_plugins, ["rustybusylight_micollab.dll"]);
        assert_eq!(settings.config.idle_color.to_string(), "#0000FF");
        assert!(!settings.pause_media_on_call, "fremde Wiedergabe nur auf Wunsch anfassen");
    }

    #[test]
    fn medienpause_wird_gespeichert() {
        let settings = Settings { pause_media_on_call: true, ..Settings::default() };
        let json = serde_json::to_string(&Stored::from(&settings)).unwrap();
        assert!(json.contains(r#""MediaPauseOnCallEnabled":true"#), "{json}");
        assert!(serde_json::from_str::<Stored>(&json).unwrap().into_settings().pause_media_on_call);
    }
}
