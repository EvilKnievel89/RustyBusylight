//! Update über die GitHub-Releases: sucht auf Knopfdruck nach einer neueren Version, fragt nach
//! und setzt sie an die Stelle der laufenden. Vorbild ist `update.rs` aus miphone.
//!
//! Gesucht wird in dem Repository, in dem das Programm gebaut wurde: Der Release-Workflow läuft
//! auf GitHub, und dort steht es in `GITHUB_REPOSITORY`. Ein woanders gebautes Programm hat keine
//! Releases, in denen es suchen könnte; der Menüeintrag ist dann ausgegraut.

use std::ffi::OsString;
use std::io::{Cursor, Read};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::Arc;
use std::thread;
use std::time::Duration;

use serde::Deserialize;
use sha2::{Digest, Sha256};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    IDYES, MB_ICONERROR, MB_ICONINFORMATION, MB_ICONQUESTION, MB_SETFOREGROUND, MB_TOPMOST, MB_YESNO,
};

use crate::tray::{message_box, LogFn, WakeFn, APP_NAME};

/// `besitzer/name` des Repositorys mit den Releases; `None` bei einem woanders gebauten Programm.
const REPOSITORY: Option<&str> = option_env!("GITHUB_REPOSITORY");
/// Version des laufenden Programms.
const CURRENT: &str = env!("CARGO_PKG_VERSION");

/// So endet der Name des Archivs, das ein Release für dieses System enthält (siehe `release.yml`).
const ARCHIVE_SUFFIX: &str = "-windows-x64.zip";
const TRAY_PROGRAM: &str = "rustybusylight-tray.exe";
const CONSOLE_PROGRAM: &str = "rustybusylight.exe";
const PLUGIN_FOLDER: &str = "plugins";
/// Größeres wird weder heruntergeladen noch entpackt.
const MAX_SIZE: u64 = 100 * 1024 * 1024;

// ----- Ablauf -----

/// Wie weit das Update gerade ist.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Phase {
    Idle,
    Checking,
    /// Der Nutzer wird gefragt, ob er diese Version möchte.
    Offered(String),
    Installing(String),
    /// Die Dateien sind ausgetauscht; dieses Programm ist neu zu starten.
    Installed(PathBuf),
}

/// Führt das Update in einem eigenen Thread aus, einschließlich der Dialoge: Ein offener Dialog im
/// UI-Thread hielte sonst Icon, Klingel-Timeout und die Prüfung auf eine gesperrte Sitzung an.
pub struct Updater {
    phase: Phase,
    sender: Sender<Phase>,
    receiver: Receiver<Phase>,
    log: LogFn,
    wake: WakeFn,
}

impl Updater {
    pub fn new(log: LogFn, wake: WakeFn) -> Self {
        let (sender, receiver) = mpsc::channel();
        Self { phase: Phase::Idle, sender, receiver, log, wake }
    }

    /// Text des Menüeintrags und ob er anklickbar ist.
    pub fn menu_entry(&self) -> (String, bool) {
        match &self.phase {
            _ if REPOSITORY.is_none() => ("Nach Updates suchen (nur in Release-Versionen)".into(), false),
            Phase::Idle => ("Nach Updates suchen".into(), true),
            Phase::Checking => ("Suche nach Updates …".into(), false),
            Phase::Offered(version) => (format!("Update {version} verfügbar"), false),
            Phase::Installing(version) => (format!("Update {version} wird installiert …"), false),
            Phase::Installed(_) => ("Update installiert – jetzt neu starten".into(), true),
        }
    }

    /// Das neu zu startende Programm, sobald ein Update installiert ist.
    pub fn installed(&self) -> Option<&Path> {
        match &self.phase {
            Phase::Installed(program) => Some(program),
            _ => None,
        }
    }

    /// Sucht nach einem Update, falls nicht schon etwas läuft.
    pub fn start(&mut self) {
        let Some(repository) = REPOSITORY.filter(|_| self.phase == Phase::Idle) else { return };
        let (sender, log, wake) = (self.sender.clone(), Arc::clone(&self.log), Arc::clone(&self.wake));
        let report = move |phase| {
            let _ = sender.send(phase);
            wake();
        };
        match thread::Builder::new().name("rustybusylight-update".into()).spawn(move || run(repository, &*log, &report)) {
            Ok(_) => self.phase = Phase::Checking,
            Err(e) => (self.log)(&format!("Update: Thread konnte nicht starten ({e}).")),
        }
    }

    /// Übernimmt, was der Update-Thread gemeldet hat. `true`, wenn sich etwas geändert hat.
    pub fn poll(&mut self) -> bool {
        let Some(phase) = self.receiver.try_iter().last() else { return false };
        self.phase = phase;
        true
    }
}

fn run(repository: &str, log: &dyn Fn(&str), report: &dyn Fn(Phase)) {
    let show = |text: &str, flags| message_box(text, flags | MB_SETFOREGROUND | MB_TOPMOST);

    let release = match check(repository) {
        Ok(Some(release)) => release,
        Ok(None) => {
            log(&format!("Update: {CURRENT} ist aktuell."));
            report(Phase::Idle);
            show(&format!("{APP_NAME} {CURRENT} ist aktuell."), MB_ICONINFORMATION);
            return;
        }
        Err(e) => {
            log(&format!("Update: Suche fehlgeschlagen ({e})."));
            report(Phase::Idle);
            show(&format!("Die Suche nach Updates ist fehlgeschlagen:\n{e}"), MB_ICONERROR);
            return;
        }
    };

    let version = &release.version;
    log(&format!("Update: {version} ist verfügbar (installiert: {CURRENT})."));
    report(Phase::Offered(version.clone()));
    let question = format!(
        "{APP_NAME} {version} ist verfügbar, installiert ist {CURRENT}.\n\n\
         Jetzt herunterladen und installieren? {APP_NAME} startet danach neu."
    );
    if show(&question, MB_YESNO | MB_ICONQUESTION) != IDYES {
        report(Phase::Idle);
        return;
    }

    report(Phase::Installing(version.clone()));
    match install(&release) {
        Ok(program) => {
            log(&format!("Update: {version} ist installiert."));
            report(Phase::Installed(program));
        }
        Err(e) => {
            log(&format!("Update: Installation von {version} fehlgeschlagen ({e})."));
            report(Phase::Idle);
            show(
                &format!("Das Update konnte nicht installiert werden:\n{e}\n\nVon Hand herunterladen:\n{}", release.page),
                MB_ICONERROR,
            );
        }
    }
}

// ----- Suche -----

/// Ein Release, das neuer ist als das laufende Programm.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Release {
    /// Ohne das `v` des Tags.
    version: String,
    /// Webseite des Releases.
    page: String,
    archive: String,
    /// SHA-256 des Archivs laut GitHub, hexadezimal.
    sha256: Option<String>,
}

/// `1.2.3` oder `1.2.3-pre.4`; eine Vorabversion kommt vor der fertigen.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
struct Version {
    numbers: [u64; 3],
    release: bool,
    pre: u64,
}

impl Version {
    fn parse(text: &str) -> Option<Self> {
        let text = text.strip_prefix('v').unwrap_or(text);
        let (core, suffix) = match text.split_once('-') {
            Some((core, suffix)) => (core, Some(suffix)),
            None => (text, None),
        };
        let mut parts = core.split('.').map(|part| part.parse().ok());
        let numbers = [parts.next()??, parts.next()??, parts.next()??];
        if parts.next().is_some() {
            return None;
        }
        let pre = suffix.and_then(|s| s.rsplit('.').next()?.parse().ok()).unwrap_or(0);
        Some(Self { numbers, release: suffix.is_none(), pre })
    }
}

#[derive(Deserialize)]
struct Published {
    tag_name: String,
    html_url: String,
    #[serde(default)]
    draft: bool,
    #[serde(default)]
    prerelease: bool,
    #[serde(default)]
    assets: Vec<Asset>,
}

#[derive(Deserialize)]
struct Asset {
    name: String,
    browser_download_url: String,
    digest: Option<String>,
}

fn check(repository: &str) -> Result<Option<Release>, String> {
    let url = format!("https://api.github.com/repos/{repository}/releases?per_page=30");
    let json = get(&url, Duration::from_secs(30)).map_err(|e| match e {
        // So antwortet GitHub auch, wenn das Repository privat ist.
        ureq::Error::StatusCode(404) => format!("Das Repository {repository} ist nicht öffentlich zugänglich."),
        e => e.to_string(),
    })?;
    let published = serde_json::from_slice(&json).map_err(|e| format!("Unerwartete Antwort von GitHub: {e}"))?;
    Ok(choose(published, repository, CURRENT))
}

/// Das neueste Release, das neuer als `current` ist. Vorabversionen bekommt nur angeboten, wer
/// selbst eine benutzt. Adressen außerhalb des Repositorys werden nicht befolgt.
fn choose(published: Vec<Published>, repository: &str, current: &str) -> Option<Release> {
    let current = Version::parse(current)?;
    let home = format!("https://github.com/{repository}/releases/");
    let downloads = format!("{home}download/");
    published
        .into_iter()
        .filter(|p| !p.draft && p.html_url.starts_with(&home))
        .filter_map(|p| {
            let version = Version::parse(&p.tag_name)?;
            let pre = p.prerelease || !version.release;
            if version <= current || (pre && current.release) {
                return None;
            }
            let asset = p
                .assets
                .into_iter()
                .find(|a| a.name.ends_with(ARCHIVE_SUFFIX) && a.browser_download_url.starts_with(&downloads))?;
            let release = Release {
                version: p.tag_name.trim_start_matches('v').to_string(),
                page: p.html_url,
                archive: asset.browser_download_url,
                sha256: asset.digest.as_deref().and_then(|d| d.strip_prefix("sha256:")).map(str::to_ascii_lowercase),
            };
            Some((version, release))
        })
        .max_by_key(|(version, _)| *version)
        .map(|(_, release)| release)
}

/// Lädt den Inhalt einer Adresse. TLS und Zertifikate kommen von Windows.
fn get(url: &str, timeout: Duration) -> Result<Vec<u8>, ureq::Error> {
    use ureq::tls::{RootCerts, TlsConfig, TlsProvider};
    let tls = TlsConfig::builder().provider(TlsProvider::NativeTls).root_certs(RootCerts::PlatformVerifier).build();
    let agent = ureq::Agent::new_with_config(
        ureq::Agent::config_builder()
            .tls_config(tls)
            .https_only(true)
            .user_agent(concat!("RustyBusylight/", env!("CARGO_PKG_VERSION")))
            .timeout_connect(Some(Duration::from_secs(15)))
            .timeout_global(Some(timeout))
            .build(),
    );
    agent.get(url).call()?.body_mut().with_config().limit(MAX_SIZE).read_to_vec()
}

// ----- Installation -----

/// Lädt das Release und tauscht die Programmdateien aus. Liefert das neu zu startende Programm;
/// das laufende arbeitet bis dahin normal weiter.
fn install(release: &Release) -> Result<PathBuf, String> {
    let program = std::env::current_exe().map_err(|e| format!("Programmpfad unbekannt: {e}"))?;
    replace(&program, &download(release)?)?;
    Ok(program)
}

fn download(release: &Release) -> Result<Vec<u8>, String> {
    let expected = release.sha256.as_deref().ok_or("GitHub nennt keine Prüfsumme für den Download.")?;
    let archive = get(&release.archive, Duration::from_secs(600)).map_err(|e| format!("Download fehlgeschlagen: {e}"))?;
    let found: String = Sha256::digest(&archive).iter().map(|byte| format!("{byte:02x}")).collect();
    if found != expected {
        return Err("Die Prüfsumme des Downloads stimmt nicht.".into());
    }
    Ok(archive)
}

/// Ersetzt `program` sowie das Kommandozeilenprogramm und die Module, soweit sie vorhanden sind, durch
/// die Dateien aus dem Archiv. Entweder werden alle ausgetauscht oder keine: Programm und Module
/// müssen zueinander passen.
fn replace(program: &Path, archive: &[u8]) -> Result<(), String> {
    let files = unpack(program, archive)?;

    // Erst alles danebenschreiben …
    let written = files.iter().try_for_each(|(place, data)| {
        std::fs::write(beside(place, "new"), data)
            .map_err(|e| format!("{} kann nicht geschrieben werden: {e}", place.display()))
    });

    // … dann austauschen, und beim ersten Fehler alles zurück.
    let mut swapped: Vec<&Path> = Vec::new();
    let result = written.and_then(|()| {
        files.iter().try_for_each(|(place, _)| {
            swap(place).map_err(|e| format!("{} kann nicht ersetzt werden: {e}", place.display()))?;
            swapped.push(place);
            Ok(())
        })
    });
    if result.is_err() {
        for place in swapped {
            restore(place);
        }
        for (place, _) in &files {
            let _ = std::fs::remove_file(beside(place, "new"));
        }
    }
    result
}

/// Sucht die Programmdateien im Archiv (in welchem Ordner auch immer) und ordnet ihnen ihren Platz zu.
/// Was der Nutzer nicht (mehr) hat, kommt durch ein Update nicht dazu: Wer ein Modul gelöscht hat,
/// will es nicht zurück.
fn unpack(program: &Path, archive: &[u8]) -> Result<Vec<(PathBuf, Vec<u8>)>, String> {
    let broken = |e: &dyn std::fmt::Display| format!("Das Archiv ist nicht lesbar: {e}");
    let folder = program.parent().ok_or("Programmordner unbekannt.")?;

    let mut zip = zip::ZipArchive::new(Cursor::new(archive)).map_err(|e| broken(&e))?;
    let mut files = Vec::new();
    for index in 0..zip.len() {
        let file = zip.by_index(index).map_err(|e| broken(&e))?;
        let Some(path) = file.enclosed_name().filter(|_| file.is_file()) else { continue };
        let Some(name) = path.file_name() else { continue };
        let is_plugin = path.extension().is_some_and(|ext| ext == "dll")
            && path.parent().and_then(Path::file_name).is_some_and(|dir| dir == PLUGIN_FOLDER);
        let place = if name == TRAY_PROGRAM {
            program.to_path_buf() // der Nutzer kann es umbenannt haben
        } else if name == CONSOLE_PROGRAM {
            folder.join(CONSOLE_PROGRAM)
        } else if is_plugin {
            folder.join(PLUGIN_FOLDER).join(name)
        } else {
            continue;
        };
        if place != program && !place.is_file() {
            continue;
        }
        let mut data = Vec::new();
        file.take(MAX_SIZE + 1).read_to_end(&mut data).map_err(|e| broken(&e))?;
        if data.len() as u64 > MAX_SIZE {
            return Err(format!("{} im Archiv ist zu groß.", path.display()));
        }
        files.push((place, data));
    }
    if !files.iter().any(|(place, _)| place == program) {
        return Err(format!("Im Archiv fehlt {TRAY_PROGRAM}."));
    }
    Ok(files)
}

/// `path` mit `.suffix` hinter dem Namen.
fn beside(path: &Path, suffix: &str) -> PathBuf {
    let mut name = OsString::from(path);
    name.push(".");
    name.push(suffix);
    name.into()
}

/// Setzt `<place>.new` an die Stelle von `place`. Eine laufende EXE oder geladene DLL lässt sich
/// nicht überschreiben, aber umbenennen: Sie bleibt als `.old` liegen, bis [`clean_up`] sie löscht.
fn swap(place: &Path) -> std::io::Result<()> {
    let old = beside(place, "old");
    let _ = std::fs::remove_file(&old);
    if place.exists() {
        std::fs::rename(place, &old)?;
    }
    std::fs::rename(beside(place, "new"), place).inspect_err(|_| restore(place))
}

/// Macht [`swap`] rückgängig.
fn restore(place: &Path) {
    let _ = std::fs::remove_file(place);
    let _ = std::fs::rename(beside(place, "old"), place);
}

/// Löscht, was ein Update neben den Programmdateien hinterlassen hat.
pub fn clean_up() {
    let Ok(program) = std::env::current_exe() else { return };
    let Some(folder) = program.parent() else { return };
    let mut places = vec![program.clone(), folder.join(CONSOLE_PROGRAM)];
    if let Ok(entries) = std::fs::read_dir(folder.join(PLUGIN_FOLDER)) {
        places.extend(entries.flatten().map(|e| e.path()).filter(|p| p.extension().is_some_and(|ext| ext == "dll")));
    }
    for place in places {
        for suffix in ["old", "new"] {
            let _ = std::fs::remove_file(beside(&place, suffix));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::io::Write;

    const REPO: &str = "jemand/RustyBusylight";

    fn published(tag: &str, prerelease: bool) -> Published {
        let file = format!("RustyBusylight-{tag}{ARCHIVE_SUFFIX}");
        serde_json::from_value(serde_json::json!({
            "tag_name": tag,
            "html_url": format!("https://github.com/{REPO}/releases/tag/{tag}"),
            "prerelease": prerelease,
            "assets": [{
                "name": file,
                "browser_download_url": format!("https://github.com/{REPO}/releases/download/{tag}/{file}"),
                "digest": "sha256:ABCDEF",
            }],
        }))
        .unwrap()
    }

    #[test]
    fn versionen_sind_geordnet() {
        let v = |text: &str| Version::parse(text).unwrap();
        assert!(v("0.1.9") < v("0.1.10") && v("0.1.10") < v("0.2.0") && v("0.9.9") < v("v1.0.0"));
        assert!(v("0.2.1") < v("0.2.2-pre.4") && v("0.2.2-pre.4") < v("0.2.2-pre.10") && v("0.2.2-pre.10") < v("0.2.2"));
        for bad in ["", "1.2", "1.2.3.4", "eins.2.3", "v"] {
            assert_eq!(Version::parse(bad), None, "{bad}");
        }
    }

    #[test]
    fn neuestes_release_wird_angeboten() {
        let all = || vec![published("v0.2.0", false), published("v0.3.0-pre.2", true), published("v0.2.1", false)];
        let found = choose(all(), REPO, "0.2.0").unwrap();
        assert_eq!((found.version.as_str(), found.sha256.as_deref()), ("0.2.1", Some("abcdef")));
        assert_eq!(choose(all(), REPO, "0.2.1"), None);
        // Vorabversionen nur für den, der schon eine hat.
        assert_eq!(choose(all(), REPO, "0.2.1-pre.1").unwrap().version, "0.3.0-pre.2");
    }

    #[test]
    fn unbrauchbare_releases_werden_uebergangen() {
        let mut draft = published("v9.0.0", false);
        draft.draft = true;
        let mut empty = published("v9.0.1", false);
        empty.assets.clear();
        let mut elsewhere = published("v9.0.2", false);
        elsewhere.assets[0].browser_download_url = format!("https://example.org/x{ARCHIVE_SUFFIX}");
        assert_eq!(choose(vec![draft, empty, elsewhere], REPO, "0.1.0"), None);
        assert_eq!(choose(vec![published("v9.0.3", false)], "jemand/anderes", "0.1.0"), None);
    }

    fn archive(files: &[(&str, &str)]) -> Vec<u8> {
        let mut zip = zip::ZipWriter::new(Cursor::new(Vec::new()));
        for (name, data) in files {
            zip.start_file(*name, zip::write::SimpleFileOptions::default()).unwrap();
            zip.write_all(data.as_bytes()).unwrap();
        }
        zip.finish().unwrap().into_inner()
    }

    /// Leerer Ordner für einen Test.
    fn folder(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("rustybusylight-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join(PLUGIN_FOLDER)).unwrap();
        dir
    }

    #[test]
    fn nur_vorhandenes_wird_ersetzt() {
        let dir = folder("update");
        let read = |name: &str| fs::read_to_string(dir.join(name)).ok();
        let program = dir.join("Licht.exe"); // umbenannt; das Kommandozeilenprogramm fehlt
        fs::write(&program, "alt").unwrap();
        fs::write(dir.join("plugins/a.dll"), "alt").unwrap();
        fs::write(dir.join("plugins/fremd.dll"), "fremd").unwrap();
        let new = archive(&[
            ("R-v9/README.md", "neu"),
            ("R-v9/rustybusylight-tray.exe", "neu"),
            ("R-v9/rustybusylight.exe", "neu"),
            ("R-v9/plugins/a.dll", "neu"),
            ("R-v9/plugins/b.dll", "neu"),
        ]);

        replace(&program, &new).unwrap();

        for name in ["Licht.exe", "plugins/a.dll"] {
            assert_eq!(read(name).as_deref(), Some("neu"), "{name}");
            assert_eq!(read(&format!("{name}.new")), None, "{name}");
        }
        assert_eq!(read("Licht.exe.old").as_deref(), Some("alt"));
        assert_eq!(read("plugins/fremd.dll").as_deref(), Some("fremd"));
        for name in ["plugins/b.dll", "plugins/b.dll.new", "rustybusylight.exe", "README.md"] {
            assert_eq!(read(name), None, "{name}");
        }
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn ohne_modulordner_wird_nur_das_programm_ersetzt() {
        let dir = folder("update-ohne-module");
        fs::remove_dir(dir.join(PLUGIN_FOLDER)).unwrap();
        let program = dir.join(TRAY_PROGRAM);
        fs::write(&program, "alt").unwrap();

        replace(&program, &archive(&[(TRAY_PROGRAM, "neu"), ("plugins/a.dll", "neu")])).unwrap();

        assert_eq!(fs::read_to_string(&program).unwrap(), "neu");
        assert!(!dir.join(PLUGIN_FOLDER).exists());
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn fehlschlag_laesst_alles_beim_alten() {
        let dir = folder("update-fehler");
        let program = dir.join(TRAY_PROGRAM);
        fs::write(&program, "alt").unwrap();
        fs::write(dir.join("plugins/a.dll"), "alt").unwrap();
        // Ein nicht leerer Ordner auf dem Platz der `.old`-Datei: Das Modul lässt sich nicht wegräumen.
        fs::write(dir.join("plugins/b.dll"), "alt").unwrap();
        fs::create_dir_all(dir.join("plugins/b.dll.old/x")).unwrap();
        let new = archive(&[(TRAY_PROGRAM, "neu"), ("plugins/a.dll", "neu"), ("plugins/b.dll", "neu")]);

        assert!(replace(&program, &new).is_err());
        assert!(replace(&program, &archive(&[("plugins/a.dll", "neu")])).is_err(), "ohne Programm");
        assert!(replace(&program, b"kein Archiv").is_err());

        assert_eq!(fs::read_to_string(&program).unwrap(), "alt");
        for name in ["plugins/a.dll", "plugins/b.dll"] {
            assert_eq!(fs::read_to_string(dir.join(name)).unwrap(), "alt", "{name}");
            assert!(!dir.join(format!("{name}.new")).exists(), "{name}");
        }
        fs::remove_dir_all(&dir).unwrap();
    }

    /// Fragt GitHub und lädt das neueste Release; braucht Netz, läuft daher nur auf Wunsch:
    /// `RUSTYBUSYLIGHT_TEST_REPOSITORY=besitzer/name cargo test echtes_release -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn echtes_release_laden() {
        let repository = std::env::var("RUSTYBUSYLIGHT_TEST_REPOSITORY").expect("RUSTYBUSYLIGHT_TEST_REPOSITORY");
        let release = check(&repository).unwrap().expect("ein neueres Release");
        println!("{release:?}");
        println!("{} Bytes", download(&release).unwrap().len());
    }
}
