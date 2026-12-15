//! Einfache Log-Datei `%APPDATA%\RustyBusylight\rustybusylight.log`.

use std::fs::{self, File, OpenOptions};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use windows_sys::Win32::System::SystemInformation::GetLocalTime;

/// Größer wird die Log-Datei nie.
const MAX_SIZE: u64 = 1024 * 1024;

/// Längere Meldungen werden abgeschnitten, damit eine einzelne Zeile die Grenze nicht sprengt.
const MAX_MESSAGE: usize = 8 * 1024;

/// Datenordner der Anwendung (`%APPDATA%\RustyBusylight`); wird bei Bedarf angelegt.
pub fn app_dir() -> PathBuf {
    let base = std::env::var_os("APPDATA").map(PathBuf::from).unwrap_or_else(std::env::temp_dir);
    let dir = base.join("RustyBusylight");
    let _ = fs::create_dir_all(&dir);
    dir
}

pub struct LogFile(Mutex<Option<Writer>>);

impl LogFile {
    /// Öffnet die Log-Datei zum Anhängen. Lässt sie sich nicht öffnen, wird stillschweigend
    /// nicht geloggt.
    pub fn open() -> Self {
        Self(Mutex::new(Writer::open(&app_dir().join("rustybusylight.log"), MAX_SIZE)))
    }

    pub fn log(&self, msg: &str) {
        let mut guard = self.0.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(writer) = guard.as_mut() {
            // SAFETY: GetLocalTime füllt die übergebene, gültige SYSTEMTIME-Struktur.
            let t = unsafe {
                let mut t = std::mem::zeroed();
                GetLocalTime(&mut t);
                t
            };
            let mut end = msg.len().min(MAX_MESSAGE);
            while !msg.is_char_boundary(end) {
                end -= 1;
            }
            writer.write_line(&format!(
                "{:04}-{:02}-{:02} {:02}:{:02}:{:02}.{:03}  {}\n",
                t.wYear,
                t.wMonth,
                t.wDay,
                t.wHour,
                t.wMinute,
                t.wSecond,
                t.wMilliseconds,
                &msg[..end]
            ));
        }
    }
}

/// Schreibt Zeilen ans Ende einer Datei und hält sie unter einer Höchstgröße: Würde die nächste
/// Zeile sie überschreiten, bleibt nur die jüngere Hälfte stehen, der ältere Teil wird verworfen.
struct Writer {
    file: File,
    size: u64,
    max: u64,
}

impl Writer {
    fn open(path: &Path, max: u64) -> Option<Self> {
        let file = OpenOptions::new().create(true).truncate(false).read(true).write(true).open(path).ok()?;
        let size = file.metadata().ok()?.len();
        Some(Self { file, size, max })
    }

    fn write_line(&mut self, line: &str) {
        if self.size + line.len() as u64 > self.max {
            self.trim();
        }
        let written = self.file.seek(SeekFrom::End(0)).and_then(|_| self.file.write_all(line.as_bytes()));
        if written.is_ok() {
            self.size += line.len() as u64;
        }
    }

    /// Behält die jüngere Hälfte (ab einem Zeilenanfang). Geht dabei etwas schief, wird die
    /// Datei geleert – die Grenze gilt in jedem Fall.
    fn trim(&mut self) {
        let keep = (self.max / 2).min(self.size);
        let mut tail = Vec::new();
        let read = self.file.seek(SeekFrom::Start(self.size - keep)).and_then(|_| self.file.read_to_end(&mut tail));
        // Die erste, meist angeschnittene Zeile fällt weg.
        let tail = match (read, tail.iter().position(|&b| b == b'\n')) {
            (Ok(_), Some(newline)) => &tail[newline + 1..],
            _ => &[][..],
        };
        let rewritten = self
            .file
            .set_len(0)
            .and_then(|()| self.file.seek(SeekFrom::Start(0)))
            .and_then(|_| self.file.write_all(tail));
        self.size = match rewritten {
            Ok(()) => tail.len() as u64,
            Err(_) => {
                let _ = self.file.set_len(0);
                0
            }
        };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn datei_bleibt_unter_der_grenze_und_behaelt_das_neueste() {
        let path = std::env::temp_dir().join(format!("rustybusylight-logtest-{}.log", std::process::id()));
        let _ = fs::remove_file(&path);
        // Eine schon zu große Datei aus einer früheren Version.
        fs::write(&path, "alt\n".repeat(100)).unwrap();

        const MAX: u64 = 200;
        let mut writer = Writer::open(&path, MAX).unwrap();
        for i in 0..50 {
            writer.write_line(&format!("Zeile {i:02}\n"));
            let len = fs::metadata(&path).unwrap().len();
            assert!(len <= MAX, "Datei ist {len} Bytes groß");
            assert_eq!(len, writer.size);
        }
        drop(writer);

        let text = fs::read_to_string(&path).unwrap();
        let _ = fs::remove_file(&path);
        assert!(text.ends_with("Zeile 48\nZeile 49\n"), "{text}");
        assert!(!text.contains("alt"));
        assert!(text.lines().all(|line| line.len() == 8), "angeschnittene Zeile in: {text}");
    }
}
