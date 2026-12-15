//! RustyBusylight-Modul „Mikrofon": fragt jede Sekunde die Audiositzungen aller Aufnahmegeräte ab
//! und meldet „Im Gespräch", solange irgendein Programm aufnimmt. Das Modul nimmt selbst nichts
//! auf und öffnet das Mikrofon nicht.
//!
//! Abfragen statt Ereignisse: Geräte kommen und gehen, und stürzt ein Programm ab, verschwindet
//! seine Sitzung von selbst.
#![cfg(windows)]

use std::path::Path;
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use rustybusylight_plugin_api::{export_plugin, HostHandle, Plugin, State};
use windows::core::{Interface, Result as WinResult, PWSTR};
use windows::Win32::Foundation::CloseHandle;
use windows::Win32::Media::Audio::{
    eCapture, AudioSessionStateActive, IAudioSessionControl2, IAudioSessionManager2, IMMDevice, IMMDeviceEnumerator,
    MMDeviceEnumerator, DEVICE_STATE_ACTIVE,
};
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CoUninitialize, CLSCTX_ALL, COINIT_MULTITHREADED,
};
use windows::Win32::System::Threading::{
    OpenProcess, QueryFullProcessImageNameW, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION,
};

const POLL: Duration = Duration::from_secs(1);

struct Microphone {
    stop: Sender<()>,
    thread: JoinHandle<()>,
}

impl Plugin for Microphone {
    const NAME: &'static std::ffi::CStr = c"Mikrofon";

    fn start(host: HostHandle) -> Result<Self, String> {
        let (stop, stop_rx) = mpsc::channel();
        let thread = thread::Builder::new()
            .name("rustybusylight-microphone".into())
            .spawn(move || run(&host, &stop_rx))
            .map_err(|e| format!("Thread konnte nicht starten: {e}"))?;
        Ok(Self { stop, thread })
    }

    fn stop(self) {
        drop(self.stop); // weckt den Abfrage-Thread sofort
        let _ = self.thread.join();
    }
}

export_plugin!(Microphone);

fn run(host: &HostHandle, stop: &Receiver<()>) {
    let _com = match Com::init() {
        Ok(com) => com,
        Err(e) => {
            host.log(&format!("FEHLER: COM nicht verfügbar, das Mikrofon wird nicht überwacht: {e}"));
            return;
        }
    };
    let mut reported = false;
    // Dauerfehler (z. B. Windows-Audiodienst beendet) nur einmal melden.
    let mut logged_failure = false;

    loop {
        let user = match recording_process() {
            Ok(user) => {
                logged_failure = false;
                user
            }
            Err(e) => {
                if !logged_failure {
                    host.log(&format!(
                        "WARNUNG: Mikrofon-Abfrage fehlgeschlagen (weitere gleichartige Meldungen unterdrückt): {e}"
                    ));
                    logged_failure = true;
                }
                None // im Zweifel „nicht benutzt"
            }
        };

        if user.is_some() != reported {
            reported = user.is_some();
            if let Some(pid) = user {
                // Hilft, wenn das Licht unerwartet auf „Im Gespräch" steht.
                host.log(&format!("wird benutzt von {}", process_name(pid)));
            }
            host.set_state(if reported { State::InCall } else { State::Idle });
        }

        // Timeout = weiter abfragen; Signal oder abgehängter Sender = stoppen.
        if !matches!(stop.recv_timeout(POLL), Err(RecvTimeoutError::Timeout)) {
            break;
        }
    }

    // Beim Stoppen keinen Zustand zurücklassen.
    if reported {
        host.set_state(State::Idle);
    }
}

/// COM für den aktuellen Thread, bis zum Drop.
struct Com;

impl Com {
    fn init() -> WinResult<Self> {
        // SAFETY: Der Thread gehört diesem Modul; jedes erfolgreiche Init wird im Drop ausgeglichen.
        unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) }.ok()?;
        Ok(Self)
    }
}

impl Drop for Com {
    fn drop(&mut self) {
        // SAFETY: Gegenstück zu `init`; alle COM-Objekte leben nur innerhalb von `recording_process`.
        unsafe { CoUninitialize() };
    }
}

/// Prozess-ID eines Programms, das gerade von irgendeinem Aufnahmegerät aufnimmt.
/// Setzt initialisiertes COM voraus.
fn recording_process() -> WinResult<Option<u32>> {
    // SAFETY: Gewöhnliche COM-Aufrufe auf gültigen, von `windows` verwalteten Schnittstellen.
    unsafe {
        let enumerator: IMMDeviceEnumerator = CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)?;
        let devices = enumerator.EnumAudioEndpoints(eCapture, DEVICE_STATE_ACTIVE)?;
        for index in 0..devices.GetCount()? {
            // Ein einzelnes Gerät, das gerade verschwindet, soll die Abfrage nicht scheitern lassen.
            let user = devices.Item(index).and_then(|device| recording_process_on(&device));
            if let Ok(Some(pid)) = user {
                return Ok(Some(pid));
            }
        }
    }
    Ok(None)
}

/// # Safety
/// COM muss auf diesem Thread initialisiert sein.
unsafe fn recording_process_on(device: &IMMDevice) -> WinResult<Option<u32>> {
    let sessions = device.Activate::<IAudioSessionManager2>(CLSCTX_ALL, None)?.GetSessionEnumerator()?;
    for index in 0..sessions.GetCount()? {
        let Ok(session) = sessions.GetSession(index) else { continue };
        // „Active" heißt: Es läuft ein Aufnahmestrom. Nur geöffnet oder angehalten zählt nicht.
        if session.GetState() == Ok(AudioSessionStateActive) {
            let pid = session.cast::<IAudioSessionControl2>().and_then(|s| s.GetProcessId());
            return Ok(Some(pid.unwrap_or(0)));
        }
    }
    Ok(None)
}

/// Dateiname des Programms, ersatzweise die Prozess-ID.
fn process_name(pid: u32) -> String {
    let mut buffer = [0u16; 1024];
    let mut len = buffer.len() as u32;
    // SAFETY: `buffer` und `len` beschreiben einen gültigen Puffer; das Handle wird hier geschlossen.
    let path = unsafe {
        OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).and_then(|process| {
            let result = QueryFullProcessImageNameW(process, PROCESS_NAME_WIN32, PWSTR(buffer.as_mut_ptr()), &mut len);
            let _ = CloseHandle(process);
            result
        })
    }
    .map(|()| String::from_utf16_lossy(&buffer[..len as usize]));
    path.ok()
        .and_then(|path| Some(Path::new(&path).file_name()?.to_string_lossy().into_owned()))
        .unwrap_or_else(|| format!("Prozess {pid}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::Win32::Media::Audio::{eConsole, IAudioClient, AUDCLNT_SHAREMODE_SHARED};
    use windows::Win32::System::Com::CoTaskMemFree;

    #[test]
    fn prozessname() {
        let own = std::env::current_exe().unwrap();
        assert_eq!(process_name(std::process::id()), own.file_name().unwrap().to_string_lossy());
        assert_eq!(process_name(0), "Prozess 0");
    }

    /// Öffnet kurz das Standardmikrofon (die Aufnahme wird verworfen). Braucht ein Mikrofon, das
    /// gerade niemand benutzt: `cargo test -p rustybusylight-microphone -- --ignored`
    #[test]
    #[ignore = "braucht ein Mikrofon"]
    fn erkennt_laufende_aufnahme() {
        let _com = Com::init().unwrap();
        assert_eq!(recording_process().unwrap(), None, "das Mikrofon ist schon in Benutzung");
        // SAFETY: Gewöhnliche COM-Aufrufe; `format` stammt von GetMixFormat und wird einmal freigegeben.
        unsafe {
            let enumerator: IMMDeviceEnumerator = CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL).unwrap();
            let device = enumerator.GetDefaultAudioEndpoint(eCapture, eConsole).unwrap();
            let client: IAudioClient = device.Activate(CLSCTX_ALL, None).unwrap();
            let format = client.GetMixFormat().unwrap();
            client.Initialize(AUDCLNT_SHAREMODE_SHARED, 0, 10_000_000, 0, format, None).unwrap();
            CoTaskMemFree(Some(format.cast()));

            assert_eq!(recording_process().unwrap(), None, "nur geöffnet");
            client.Start().unwrap();
            thread::sleep(Duration::from_millis(300));
            assert_eq!(recording_process().unwrap(), Some(std::process::id()));
            client.Stop().unwrap();
            thread::sleep(Duration::from_millis(300));
            assert_eq!(recording_process().unwrap(), None, "angehalten");
        }
    }
}
