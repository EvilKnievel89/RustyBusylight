//! Verfolgt die zuletzt geschriebene Logdatei eines Ordners live („tail -f") und liefert jede
//! vollständige Zeile an einen Rückruf. Gemeinsamer Baustein der Module, die fremde Logdateien
//! mitlesen (Teams, MiCollab). Liest nur; unter Windows öffnet `std` mit
//! `FILE_SHARE_READ|WRITE|DELETE`, das schreibende Programm wird also nicht behindert.
//!
//! Abgedeckt sind:
//! - **Start:** Es zählen nur Zeilen, die nach dem ersten Öffnen geschrieben werden.
//! - **Rotation auf eine neue Datei:** Erst wird der Rest der alten Datei gelesen, dann die neue
//!   ab Anfang.
//! - **Rotation unter gleichem Namen** (Datei an Ort und Stelle geleert oder ersetzt, wie
//!   MiCollabs `UcaLog0`): erkannt an der frischen Dateigröße am Pfad, die unter die Leseposition
//!   fällt.
//! - **Lesefehler:** Die Datei wird beim nächsten Durchlauf neu geöffnet und an derselben Stelle
//!   fortgesetzt.

use std::fs::{self, File};
use std::io::{self, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};

pub struct LogTail {
    dir: PathBuf,
    matches: fn(&str) -> bool,
    file: Option<File>,
    path: Option<PathBuf>,
    pos: u64,
    /// Noch nicht mit einem Zeilenende abgeschlossene Bytes.
    partial: Vec<u8>,
    first_open: bool,
}

impl LogTail {
    /// `matches` entscheidet anhand des Dateinamens, welche Dateien in `dir` in Frage kommen;
    /// verfolgt wird davon die zuletzt geschriebene.
    pub fn new(dir: PathBuf, matches: fn(&str) -> bool) -> Self {
        Self { dir, matches, file: None, path: None, pos: 0, partial: Vec::new(), first_open: true }
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    /// Ein Durchlauf: ruft `on_line` für jede seit dem letzten Durchlauf vollständig geschriebene
    /// Zeile auf (ohne Zeilenende). `Ok(false)`, wenn es (noch) keine passende Datei gibt.
    /// `log` erhält Hinweise zu Rotationen.
    pub fn poll(&mut self, log: &dyn Fn(&str), on_line: &mut dyn FnMut(&str)) -> io::Result<bool> {
        let result = self.poll_inner(log, on_line);
        if result.is_err() {
            // Pfad und Position bleiben, damit dieselbe Datei fortgesetzt wird.
            self.file = None;
        }
        result
    }

    fn poll_inner(&mut self, log: &dyn Fn(&str), on_line: &mut dyn FnMut(&str)) -> io::Result<bool> {
        let Some(newest) = self.newest() else {
            self.file = None;
            self.path = None;
            return Ok(false);
        };

        if self.file.is_none() || self.path.as_deref() != Some(newest.as_path()) {
            let rotation = self.path.as_deref().is_some_and(|p| p != newest);

            // Bei Rotation zuerst den Rest der ALTEN Datei lesen – sonst geht z. B. ein kurz
            // vor der Rotation geschriebenes Anruf-Ende verloren und das Licht bliebe hängen.
            if rotation && self.file.is_some() {
                if let Err(e) = self.read_delta(on_line) {
                    log(&format!("WARNUNG: alte Logdatei vor Rotation nicht leerbar: {e}"));
                }
            }

            let file = File::open(&newest)?;
            let len = file.metadata()?.len();
            if self.first_open {
                self.pos = len; // beim Start nur neue Ereignisse
                self.first_open = false;
            } else if rotation {
                self.pos = 0; // neue Datei ab Anfang lesen
                log(&format!("Log-Rotation erkannt → {}", newest.display()));
            }
            // sonst: dieselbe Datei nach einem Lesefehler erneut geöffnet → Position beibehalten
            if self.pos > len {
                self.pos = 0; // zwischenzeitlich gekürzt
            }
            self.file = Some(file);
            self.path = Some(newest.clone());
            self.partial.clear();
        }

        // Rotation unter gleichem Namen: Die frische Größe am Pfad (unabhängig vom offenen
        // Handle, der einer umbenannten Datei gefolgt sein könnte) fällt unter die Leseposition.
        if fs::metadata(&newest).is_ok_and(|meta| meta.len() < self.pos) {
            let reopened = File::open(&newest)?;
            // Gegenprobe über den frischen Handle: Verzeichnis-Metadaten können (z. B. auf
            // Netzlaufwerken) hinterherhinken – dann nichts zurücksetzen, sonst würde die ganze
            // Datei erneut eingelesen.
            if reopened.metadata()?.len() < self.pos {
                // Wurde die Datei ersetzt, hält der alte Handle noch den ungelesenen Schwanz der
                // Vorgängerin; wurde sie an Ort und Stelle geleert, liest das nichts.
                if let Err(e) = self.read_delta(on_line) {
                    log(&format!("WARNUNG: Log-Schwanz vor dem Neuöffnen nicht lesbar: {e}"));
                }
                log("Logdatei wurde geleert/ersetzt → lese neu ab Anfang.");
                self.file = Some(reopened);
                self.pos = 0;
                self.partial.clear();
            }
        }

        self.read_delta(on_line)?;
        Ok(true)
    }

    /// Liest alles ab `pos` bis zum aktuellen Dateiende und liefert die vollständigen Zeilen.
    fn read_delta(&mut self, on_line: &mut dyn FnMut(&str)) -> io::Result<()> {
        let Some(file) = self.file.as_mut() else { return Ok(()) };
        let len = file.metadata()?.len();
        if len <= self.pos {
            return Ok(());
        }

        file.seek(SeekFrom::Start(self.pos))?;
        let read = file.take(len - self.pos).read_to_end(&mut self.partial)?;
        self.pos += read as u64;

        let Some(last_newline) = self.partial.iter().rposition(|&b| b == b'\n') else {
            return Ok(());
        };
        let complete: Vec<u8> = self.partial.drain(..=last_newline).collect();
        for line in complete[..last_newline].split(|&b| b == b'\n') {
            let line = line.strip_suffix(b"\r").unwrap_or(line);
            on_line(&String::from_utf8_lossy(line));
        }
        Ok(())
    }

    fn newest(&self) -> Option<PathBuf> {
        fs::read_dir(&self.dir)
            .ok()?
            .flatten()
            .filter(|entry| (self.matches)(&entry.file_name().to_string_lossy()))
            .filter_map(|entry| {
                let meta = entry.metadata().ok()?;
                meta.is_file().then_some((meta.modified().ok()?, entry.path()))
            })
            .max_by_key(|(modified, _)| *modified)
            .map(|(_, path)| path)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    use std::sync::atomic::{AtomicU32, Ordering};
    use std::time::{Duration, SystemTime};

    static COUNTER: AtomicU32 = AtomicU32::new(0);

    struct TempDir(PathBuf);

    impl TempDir {
        fn new() -> Self {
            let dir = std::env::temp_dir().join(format!(
                "rustybusylight-logtail-{}-{}",
                std::process::id(),
                COUNTER.fetch_add(1, Ordering::Relaxed)
            ));
            fs::create_dir_all(&dir).unwrap();
            Self(dir)
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn append(path: &Path, text: &str) {
        fs::OpenOptions::new().create(true).append(true).open(path).unwrap().write_all(text.as_bytes()).unwrap();
    }

    fn poll(tail: &mut LogTail) -> (bool, Vec<String>) {
        let mut lines = Vec::new();
        let found = tail.poll(&|_| {}, &mut |line| lines.push(line.to_owned())).unwrap();
        (found, lines)
    }

    fn is_log(name: &str) -> bool {
        name.starts_with("Log")
    }

    #[test]
    fn kein_log_dann_nur_neue_zeilen() {
        let dir = TempDir::new();
        let mut tail = LogTail::new(dir.0.clone(), is_log);
        assert_eq!(poll(&mut tail), (false, vec![]));

        let file = dir.0.join("Log0");
        append(&file, "alt\n");
        append(&dir.0.join("anderes.txt"), "ignoriert\n");
        assert_eq!(poll(&mut tail), (true, vec![]));

        append(&file, "eins\r\nzwei\nhal");
        assert_eq!(poll(&mut tail).1, ["eins", "zwei"]);
        append(&file, "b\n");
        assert_eq!(poll(&mut tail).1, ["halb"]);
    }

    #[test]
    fn leeren_an_ort_und_stelle_liest_ab_anfang() {
        let dir = TempDir::new();
        let file = dir.0.join("Log0");
        append(&file, "ein längerer alter Inhalt\n");
        let mut tail = LogTail::new(dir.0.clone(), is_log);
        poll(&mut tail);

        fs::write(&file, "neu\n").unwrap();
        assert_eq!(poll(&mut tail).1, ["neu"]);
    }

    #[test]
    fn rotation_liest_rest_der_alten_und_neue_datei() {
        let dir = TempDir::new();
        let old = dir.0.join("Log_a");
        append(&old, "start\n");
        let mut tail = LogTail::new(dir.0.clone(), is_log);
        poll(&mut tail);

        append(&old, "ende alt\n");
        let new = dir.0.join("Log_b");
        append(&new, "anfang neu\n");
        // Zeitstempel eindeutig machen, unabhängig von der Auflösung des Dateisystems.
        let later = SystemTime::now() + Duration::from_secs(10);
        File::options().write(true).open(&new).unwrap().set_modified(later).unwrap();

        assert_eq!(poll(&mut tail).1, ["ende alt", "anfang neu"]);
    }
}
