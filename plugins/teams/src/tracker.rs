//! Auswertung der Teams-Logzeilen.
//!
//! Der neue Teams-Client protokolliert Anrufe über seine Windows-VoIP-Anbindung (Komponenten
//! `HfpVoipCallCoordinatorImpl` / `TeamsCallTracker`). Meetings laufen über dieselben Signale.
//! Ausgewertete Signaturen (`<guid>` = callId):
//!
//! - `HfpVoipCallCoordinatorImpl: reportIncomingCall for callId: <guid>` → klingelt
//! - `TeamsCallTracker: CallActive fired: <guid>` bzw.
//!   `HfpVoipCallCoordinatorImpl: NotifyCallActive callId: <guid>` (ältere Clients) → im Gespräch
//! - `TeamsCallTracker: CallEnded fired: <guid>`,
//!   `HfpVoipCallCoordinatorImpl: NotifyCallEnded callId: <guid>` bzw.
//!   `HfpVoipCallCoordinatorImpl: reportCallEnded for callId: <guid>` → beendet
//!
//! Mehrere gleichwertige Signaturen je Ereignis, damit ein einzelnes weggefallenes Log-Muster
//! nicht dazu führt, dass ein Anruf nie beginnt oder endet.

use std::collections::HashSet;

use rustybusylight_plugin_api::State;

const COORDINATOR: &str = "HfpVoipCallCoordinatorImpl:";
const TRACKER: &str = "TeamsCallTracker:";

const RING: &[(&str, &str)] = &[(COORDINATOR, "reportIncomingCall for callId:")];
const ACTIVE: &[(&str, &str)] = &[(TRACKER, "CallActive fired:"), (COORDINATOR, "NotifyCallActive callId:")];
const END: &[(&str, &str)] = &[
    (TRACKER, "CallEnded fired:"),
    (COORDINATOR, "NotifyCallEnded callId:"),
    (COORDINATOR, "reportCallEnded for callId:"),
];

/// Verfolgt die laufenden callIds und bildet sie auf einen einzigen Zustand ab.
#[derive(Default)]
pub struct CallTracker {
    ringing: HashSet<String>,
    active: HashSet<String>,
}

impl CallTracker {
    /// Wertet eine Logzeile aus. Liefert `true`, wenn sie ein Anruf-Ereignis war.
    pub fn process_line(&mut self, line: &str) -> bool {
        // Schnellfilter: nur Zeilen der Koordinator-/Tracker-Komponenten sind relevant.
        if !line.contains("CallCoordinatorImpl") && !line.contains("TeamsCallTracker") {
            return false;
        }

        if let Some(id) = find_call_id(line, RING) {
            self.ringing.insert(id);
        } else if let Some(id) = find_call_id(line, ACTIVE) {
            self.ringing.remove(&id);
            self.active.insert(id);
        } else if let Some(id) = find_call_id(line, END) {
            self.ringing.remove(&id);
            self.active.remove(&id);
        } else {
            return false; // andere Koordinator-Zeile (Init/Mute/…)
        }
        true
    }

    /// Priorität: im Gespräch > klingelt > frei (ein laufendes Gespräch/Meeting hat Vorrang
    /// vor einem gleichzeitig klingelnden weiteren Anruf).
    pub fn state(&self) -> State {
        if !self.active.is_empty() {
            State::InCall
        } else if !self.ringing.is_empty() {
            State::Ringing
        } else {
            State::Idle
        }
    }

    pub fn clear(&mut self) {
        self.ringing.clear();
        self.active.clear();
    }
}

/// Sucht `<Komponente> <Phrase> <guid>` (Leerraum dazwischen beliebig) und liefert die callId
/// in Kleinbuchstaben.
fn find_call_id(line: &str, signatures: &[(&str, &str)]) -> Option<String> {
    signatures.iter().find_map(|(component, phrase)| {
        line.match_indices(component).find_map(|(at, _)| {
            let rest = line[at + component.len()..].trim_start();
            parse_guid(rest.strip_prefix(phrase)?.trim_start())
        })
    })
}

/// Liest eine GUID am Anfang von `s`. Exakt 36 Zeichen: In manchen Zeilen klebt direkt dahinter
/// ohne Trennzeichen das nächste Feld (`…callId: <guid>causeId: …`).
fn parse_guid(s: &str) -> Option<String> {
    let bytes = s.as_bytes().get(..36)?;
    let valid = bytes.iter().enumerate().all(|(i, b)| match i {
        8 | 13 | 18 | 23 => *b == b'-',
        _ => b.is_ascii_hexdigit(),
    });
    // Nur ASCII geprüft → der Schnitt bei 36 liegt sicher auf einer Zeichengrenze.
    valid.then(|| s[..36].to_ascii_lowercase())
}

#[cfg(test)]
mod tests {
    use super::*;

    const A: &str = "3f2b8c1e-0a4d-4e5f-9a6b-7c8d9e0f1a2b";
    const B: &str = "AAAAAAAA-BBBB-CCCC-DDDD-EEEEEEEEEEEE";

    fn feed(tracker: &mut CallTracker, line: String) -> State {
        tracker.process_line(&line);
        tracker.state()
    }

    #[test]
    fn incoming_call_rings_connects_and_ends() {
        let mut t = CallTracker::default();
        let ring = format!("2026-11-30T10:00:00 Inf HfpVoipCallCoordinatorImpl: reportIncomingCall for callId: {A}");
        assert_eq!(feed(&mut t, ring), State::Ringing);
        assert_eq!(feed(&mut t, format!("x TeamsCallTracker: CallActive fired: {A}")), State::InCall);
        assert_eq!(feed(&mut t, format!("x TeamsCallTracker: CallEnded fired: {A}")), State::Idle);
    }

    #[test]
    fn legacy_and_alternative_signatures() {
        let mut t = CallTracker::default();
        assert_eq!(feed(&mut t, format!("HfpVoipCallCoordinatorImpl: NotifyCallActive callId: {A}")), State::InCall);
        assert_eq!(feed(&mut t, format!("HfpVoipCallCoordinatorImpl: NotifyCallEnded callId: {A}")), State::Idle);
        assert_eq!(feed(&mut t, format!("HfpVoipCallCoordinatorImpl: NotifyCallActive callId: {A}")), State::InCall);
        assert_eq!(feed(&mut t, format!("HfpVoipCallCoordinatorImpl: reportCallEnded for callId: {A}")), State::Idle);
    }

    #[test]
    fn call_id_glued_to_next_field() {
        let mut t = CallTracker::default();
        let line = format!("HfpVoipCallCoordinatorImpl: NotifyCallActive callId: {A}causeId: 12");
        assert_eq!(feed(&mut t, line), State::InCall);
        // Ende mit anderer Groß-/Kleinschreibung derselben ID muss denselben Anruf treffen.
        let end = format!("TeamsCallTracker: CallEnded fired: {}", A.to_uppercase());
        assert_eq!(feed(&mut t, end), State::Idle);
    }

    #[test]
    fn active_call_outranks_second_ringing_call() {
        let mut t = CallTracker::default();
        feed(&mut t, format!("TeamsCallTracker: CallActive fired: {A}"));
        let ring = format!("HfpVoipCallCoordinatorImpl: reportIncomingCall for callId: {B}");
        assert_eq!(feed(&mut t, ring), State::InCall);
        // Gespräch endet, der zweite Anruf klingelt noch.
        assert_eq!(feed(&mut t, format!("TeamsCallTracker: CallEnded fired: {A}")), State::Ringing);
        assert_eq!(feed(&mut t, format!("TeamsCallTracker: CallEnded fired: {B}")), State::Idle);
    }

    #[test]
    fn irrelevant_lines_are_ignored() {
        let mut t = CallTracker::default();
        assert!(!t.process_line("irgendeine andere Zeile"));
        assert!(!t.process_line("HfpVoipCallCoordinatorImpl: Init done"));
        assert!(!t.process_line("TeamsCallTracker: CallActive fired: keine-guid"));
        assert!(!t.process_line(&format!("TeamsCallTracker: CallActive fired: {}", &A[..35])));
        assert!(!t.process_line("TeamsCallTracker: CallActive fired: äöüäöüäöüäöüäöüäöüäöüäöüäöüäöüäöüäöü"));
        assert_eq!(t.state(), State::Idle);
    }
}
