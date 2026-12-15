//! RustyBusylight-Modul „Externe Programme": andere Programme melden ihren Zustand selbst, über die
//! Named Pipe `\\.\pipe\RustyBusylight`. Gedacht für Programme, die ihren Zustand aus erster Hand
//! kennen (z. B. ein Softphone) – ohne dass dafür eine eigene Modul-DLL nötig wäre.
//!
//! # Protokoll
//!
//! Der Client öffnet die Pipe zum Schreiben (wie eine Datei) und schickt UTF-8-Textzeilen, jede
//! mit `\n` abgeschlossen:
//!
//! | Zeile | Bedeutung |
//! |---|---|
//! | `ringing` | eingehender Anruf klingelt |
//! | `incall` | Gespräch läuft |
//! | `media` | Medienwiedergabe läuft |
//! | `idle` | nichts los |
//! | `name <Text>` | wie der Client im Log heißt (freiwillig) |
//!
//! Unbekannte Zeilen werden übergangen. **Der Zustand gilt nur, solange die Verbindung steht:**
//! Schließt der Client die Pipe oder stürzt er ab, gilt er als `idle`. Mehrere Clients
//! gleichzeitig sind möglich; es zählt der höchstrangige Zustand.
//!
//! Meldet Windows beim Öffnen „Pipe besetzt" (Fehler 231, `ERROR_PIPE_BUSY`), hat sich im selben
//! Augenblick ein anderer Client verbunden – dann nach ein paar Millisekunden erneut öffnen.
//!
//! Schreiben dürfen nur Prozesse desselben Benutzers (Standard-Zugriffsrechte der Pipe), und nur
//! lokale.
#![cfg(windows)]

mod protocol;

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use rustybusylight_plugin_api::{export_plugin, HostHandle, Plugin, State};
use protocol::Line;
use windows_sys::Win32::Foundation::{
    CloseHandle, GetLastError, ERROR_OPERATION_ABORTED, ERROR_PIPE_CONNECTED, HANDLE, INVALID_HANDLE_VALUE,
};
use windows_sys::Win32::Storage::FileSystem::{ReadFile, FILE_FLAG_FIRST_PIPE_INSTANCE, PIPE_ACCESS_INBOUND};
use windows_sys::Win32::System::Pipes::{
    ConnectNamedPipe, CreateNamedPipeW, DisconnectNamedPipe, PIPE_READMODE_BYTE, PIPE_REJECT_REMOTE_CLIENTS,
    PIPE_TYPE_BYTE, PIPE_UNLIMITED_INSTANCES, PIPE_WAIT,
};
use windows_sys::Win32::System::IO::CancelIoEx;

const PIPE_NAME: &str = r"\\.\pipe\RustyBusylight";

/// Längere Zeilen sind kein gültiges Protokoll und werden verworfen.
const MAX_LINE: usize = 256;

/// Ein Pipe-Handle, das zwischen Threads wandern darf.
#[derive(Clone, Copy, PartialEq, Eq)]
struct Pipe(usize);

impl Pipe {
    const NONE: Pipe = Pipe(0);

    fn raw(self) -> HANDLE {
        self.0 as HANDLE
    }

    /// Bricht eine Ein-/Ausgabe ab, in der irgendein Thread auf diesem Handle gerade wartet.
    fn cancel_io(self) {
        // SAFETY: Aufrufer halten das Handle offen; ein Fehlschlag („nichts abzubrechen") ist egal.
        unsafe { CancelIoEx(self.raw(), std::ptr::null()) };
    }

    fn close(self) {
        // SAFETY: Jedes Handle wird genau einmal geschlossen (siehe Aufrufer).
        unsafe { CloseHandle(self.raw()) };
    }
}

/// Legt eine weitere Instanz der Pipe an, an der sich ein Client anmelden kann.
fn create_instance(first: bool) -> Result<Pipe, u32> {
    let name: Vec<u16> = PIPE_NAME.encode_utf16().chain([0]).collect();
    // Nur lesen: Clients können über die Pipe nichts erfahren. „Erste Instanz" verhindert, dass
    // wir uns an eine Pipe hängen, die ein fremder Prozess unter unserem Namen angelegt hat.
    let open_mode = PIPE_ACCESS_INBOUND | if first { FILE_FLAG_FIRST_PIPE_INSTANCE } else { 0 };
    // SAFETY: `name` ist nullterminiert und lebt über den Aufruf; ohne Sicherheitsattribute gelten
    // die Standardrechte (Schreiben nur für denselben Benutzer, Administratoren und SYSTEM).
    let handle = unsafe {
        CreateNamedPipeW(
            name.as_ptr(),
            open_mode,
            PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT | PIPE_REJECT_REMOTE_CLIENTS,
            PIPE_UNLIMITED_INSTANCES,
            0,
            512,
            0,
            std::ptr::null(),
        )
    };
    if handle == INVALID_HANDLE_VALUE {
        // SAFETY: liest nur den Fehlercode des aufrufenden Threads.
        Err(unsafe { GetLastError() })
    } else {
        Ok(Pipe(handle as usize))
    }
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|e| e.into_inner())
}

struct Shared {
    host: HostHandle,
    stop: AtomicBool,
    /// Die Instanz, an der der Annahme-Thread gerade auf einen Client wartet. Nur unter der
    /// Sperre gesetzt, gelöscht und abgebrochen – so trifft ein Abbruch nie ein totes Handle.
    listening: Mutex<Pipe>,
    book: Mutex<Book>,
}

/// Die Zustände der verbundenen Clients und was dem Host zuletzt gemeldet wurde.
struct Book {
    next_id: u64,
    clients: Vec<(u64, State)>,
    reported: State,
}

impl Shared {
    fn add_client(&self) -> u64 {
        let mut book = lock(&self.book);
        book.next_id += 1;
        let id = book.next_id;
        book.clients.push((id, State::Idle));
        id
    }

    /// Setzt (`Some`) oder entfernt (`None`) den Zustand eines Clients und meldet dem Host die
    /// Mischung, wenn sie sich dadurch ändert.
    fn set_client(&self, id: u64, state: Option<State>) {
        let mut book = lock(&self.book);
        match state {
            Some(state) => {
                if let Some(entry) = book.clients.iter_mut().find(|(client, _)| *client == id) {
                    entry.1 = state;
                }
            }
            None => book.clients.retain(|(client, _)| *client != id),
        }
        let mixed = protocol::highest(book.clients.iter().map(|(_, state)| *state));
        if mixed != book.reported {
            book.reported = mixed;
            // Unter der Sperre, damit Meldungen den Host in der richtigen Reihenfolge erreichen.
            self.host.set_state(mixed);
        }
    }
}

struct PipeServer {
    shared: Arc<Shared>,
    acceptor: JoinHandle<Vec<Client>>,
}

/// Ein verbundener Client: sein Handle bleibt offen, bis sein Thread beendet und abgeholt ist.
struct Client {
    pipe: Pipe,
    thread: JoinHandle<()>,
}

impl Plugin for PipeServer {
    const NAME: &'static std::ffi::CStr = c"Externe Programme";

    fn start(host: HostHandle) -> Result<Self, String> {
        let first = create_instance(true)
            .map_err(|code| format!("Pipe {PIPE_NAME} konnte nicht angelegt werden (Fehler {code})"))?;
        host.log(&format!("wartet auf Programme an {PIPE_NAME}"));

        let shared = Arc::new(Shared {
            host,
            stop: AtomicBool::new(false),
            listening: Mutex::new(Pipe::NONE),
            book: Mutex::new(Book { next_id: 0, clients: Vec::new(), reported: State::Idle }),
        });
        let thread_shared = Arc::clone(&shared);
        let acceptor = thread::Builder::new()
            .name("rustybusylight-pipe".into())
            .spawn(move || accept_loop(&thread_shared, first))
            .map_err(|e| {
                first.close();
                format!("Thread konnte nicht starten: {e}")
            })?;
        Ok(Self { shared, acceptor })
    }

    fn stop(self) {
        self.shared.stop.store(true, Ordering::SeqCst);

        // Der Annahme-Thread wartet blockierend auf den nächsten Client. Wiederholt abbrechen,
        // bis er wirklich fertig ist – ein einzelner Abbruch könnte knapp vor dem Warten kommen.
        while !self.acceptor.is_finished() {
            let listening = lock(&self.shared.listening);
            if *listening != Pipe::NONE {
                listening.cancel_io();
            }
            drop(listening);
            thread::sleep(Duration::from_millis(10));
        }
        let clients = self.acceptor.join().unwrap_or_default();

        // Dasselbe für die Lese-Threads; deren Handles sind bis hierher garantiert offen.
        for client in clients {
            while !client.thread.is_finished() {
                client.pipe.cancel_io();
                thread::sleep(Duration::from_millis(10));
            }
            let _ = client.thread.join();
            client.pipe.close();
        }
    }
}

export_plugin!(PipeServer);

/// Nimmt Clients an, bis gestoppt wird; liefert die dann noch laufenden zurück.
fn accept_loop(shared: &Arc<Shared>, first: Pipe) -> Vec<Client> {
    let mut clients: Vec<Client> = Vec::new();
    let mut next = Some(first);
    let mut logged_failure = false;

    while !shared.stop.load(Ordering::SeqCst) {
        let pipe = match next.take().map_or_else(|| create_instance(false), Ok) {
            Ok(pipe) => {
                logged_failure = false;
                pipe
            }
            Err(code) => {
                if !logged_failure {
                    shared.host.log(&format!("WARNUNG: Pipe-Instanz nicht anlegbar (Fehler {code}) – neuer Versuch."));
                    logged_failure = true;
                }
                thread::sleep(Duration::from_millis(200));
                continue;
            }
        };

        *lock(&shared.listening) = pipe;
        // SAFETY: `pipe` ist ein offenes Pipe-Handle; ohne OVERLAPPED blockiert der Aufruf, bis
        // sich ein Client anmeldet oder `stop` ihn abbricht.
        let connected = unsafe { ConnectNamedPipe(pipe.raw(), std::ptr::null_mut()) != 0 }
            // Der Client war schneller als unser Aufruf – ebenfalls verbunden.
            || unsafe { GetLastError() } == ERROR_PIPE_CONNECTED;
        let error = if connected { 0 } else { unsafe { GetLastError() } };
        *lock(&shared.listening) = Pipe::NONE;

        if shared.stop.load(Ordering::SeqCst) {
            pipe.close();
            break;
        }
        if !connected {
            if error != ERROR_OPERATION_ABORTED {
                shared.host.log(&format!("WARNUNG: Verbindungsannahme fehlgeschlagen (Fehler {error})."));
            }
            pipe.close();
            thread::sleep(Duration::from_millis(200));
            continue;
        }

        let client_shared = Arc::clone(shared);
        match thread::Builder::new().name("rustybusylight-pipe-client".into()).spawn(move || serve(&client_shared, pipe)) {
            Ok(thread) => clients.push(Client { pipe, thread }),
            Err(e) => {
                shared.host.log(&format!("WARNUNG: Client-Thread konnte nicht starten: {e}"));
                pipe.close();
            }
        }

        // Beendete Clients abholen und ihre Handles schließen.
        let (finished, running): (Vec<_>, Vec<_>) = clients.into_iter().partition(|c| c.thread.is_finished());
        clients = running;
        for client in finished {
            let _ = client.thread.join();
            client.pipe.close();
        }
    }
    clients
}

/// Liest die Zeilen eines Clients, bis er die Verbindung schließt oder gestoppt wird.
fn serve(shared: &Shared, pipe: Pipe) {
    let id = shared.add_client();
    // Die Verbindung wird erst mit der ersten Zeile vermerkt – dann meist schon mit dem Namen,
    // den der Client sich gibt. Ohne Namen steht dort die laufende Nummer der Verbindung.
    let mut name = format!("Programm {id}");
    let mut announced = false;

    let mut pending: Vec<u8> = Vec::new();
    let mut buf = [0u8; 512];
    loop {
        let mut read = 0u32;
        // SAFETY: `buf` ist für `buf.len()` Bytes beschreibbar; das Handle bleibt offen, bis
        // dieser Thread abgeholt ist. Blockiert, bis Daten kommen, der Client schließt oder
        // `stop` abbricht.
        let ok = unsafe { ReadFile(pipe.raw(), buf.as_mut_ptr(), buf.len() as u32, &mut read, std::ptr::null_mut()) };
        if ok == 0 || read == 0 || shared.stop.load(Ordering::SeqCst) {
            break;
        }
        pending.extend_from_slice(&buf[..read as usize]);

        while let Some(end) = pending.iter().position(|&b| b == b'\n') {
            let line: Vec<u8> = pending.drain(..=end).collect();
            let parsed = String::from_utf8_lossy(&line);
            let parsed = protocol::parse(&parsed);
            if let Line::Name(new) = parsed {
                let new: String = new.chars().filter(|c| !c.is_control()).take(40).collect();
                if announced && new != name {
                    shared.host.log(&format!("{name} nennt sich jetzt „{new}“."));
                }
                name = new;
            }
            if !announced && parsed != Line::Unknown {
                shared.host.log(&format!("{name} verbunden."));
                announced = true;
            }
            if let Line::State(state) = parsed {
                shared.set_client(id, Some(state));
            }
        }
        if pending.len() > MAX_LINE {
            pending.clear();
        }
    }

    // Verbindung weg → dieser Client trägt nichts mehr bei.
    shared.set_client(id, None);
    // SAFETY: trennt nur die Serverseite dieser Instanz; das Handle schließt, wer den Thread abholt.
    unsafe { DisconnectNamedPipe(pipe.raw()) };
    if announced {
        shared.host.log(&format!("{name} getrennt."));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rustybusylight_plugin_api::{Host, ABI_VERSION};
    use std::ffi::c_void;
    use std::io::Write;
    use std::sync::atomic::AtomicU32;
    use std::time::Instant;

    static STATE: AtomicU32 = AtomicU32::new(0);

    unsafe extern "C" fn set_state(_: *mut c_void, state: u32) {
        STATE.store(state, Ordering::SeqCst);
    }

    unsafe extern "C" fn log(_: *mut c_void, _: *const u8, _: usize) {}

    fn wait_for(state: State) {
        let deadline = Instant::now() + Duration::from_secs(5);
        while STATE.load(Ordering::SeqCst) != state as u32 {
            assert!(Instant::now() < deadline, "Zustand {state:?} kam nicht an");
            thread::sleep(Duration::from_millis(10));
        }
    }

    /// Ein Test für alles, weil der Pipe-Name fest ist und nur einmal vergeben werden kann.
    /// Läuft das RustyBusylight-Programm gerade, ist der Name belegt – dann wird der Test übersprungen.
    #[test]
    fn clients_melden_zustand_und_stop_kehrt_zurueck() {
        let host = Host {
            abi_version: ABI_VERSION,
            ctx: std::ptr::null_mut(),
            set_state,
            log,
            data_dir: std::ptr::null(),
            data_dir_len: 0,
        };
        if unsafe { rustybusylight_plugin_start(&host) } != 0 {
            eprintln!("Pipe belegt – Test übersprungen.");
            return;
        }
        // Wie ein echter Client: „besetzt" kurz danach noch einmal versuchen.
        let connect = || loop {
            match std::fs::OpenOptions::new().write(true).open(PIPE_NAME) {
                Ok(pipe) => break pipe,
                Err(e) if e.raw_os_error() == Some(231) => thread::sleep(Duration::from_millis(5)),
                Err(e) => panic!("Verbinden fehlgeschlagen: {e}"),
            }
        };

        // Zustand kommt an; Verbindungsende ohne „idle" gilt als frei.
        let mut first = connect();
        first.write_all(b"name test\nincall\n").unwrap();
        wait_for(State::InCall);
        drop(first);
        wait_for(State::Idle);

        // Zwei Clients: es zählt der höhere Zustand.
        let mut ringing = connect();
        let mut media = connect();
        media.write_all(b"media\n").unwrap();
        wait_for(State::Media);
        ringing.write_all(b"rin").unwrap();
        ringing.write_all(b"ging\n").unwrap();
        wait_for(State::Ringing);

        // Stoppen mit verbundenen Clients kehrt zurück und hinterlässt keinen Zustand.
        rustybusylight_plugin_stop();
        wait_for(State::Idle);
        drop((ringing, media));

        // Nach dem Stoppen ist der Name wieder frei: erneut starten und ohne Client stoppen.
        assert_eq!(unsafe { rustybusylight_plugin_start(&host) }, 0);
        let mut again = connect();
        again.write_all(b"incall\n").unwrap();
        wait_for(State::InCall);
        drop(again);
        wait_for(State::Idle);
        rustybusylight_plugin_stop();
    }
}
