//! Wandelt Zeilen aus MiCollabs `UcaLog` in Anruf-Ereignisse um. MiCollab schreibt pro Anruf
//! viele wiederholte Update-Zeilen; der Parser entdoppelt: genau ein Started / Connected / Ended
//! pro Anruf. Rust-Portierung von CallMonitors `CallLogParser` (ohne Nummer und Name – das Licht
//! braucht sie nicht).
//!
//! Bewusst Textsuche statt JSON-Parser: Log-Zeilen können abgeschnitten oder verschachtelt sein.
//! Annahme (Softphone-typisch): genau ein aktiver Anruf zur Zeit.

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Event {
    /// Neuer Anruf: eingehendes Klingeln (`incoming`) oder ausgehendes Wählen.
    Started { incoming: bool },
    /// Angenommen / Medien verbunden.
    Connected,
    /// Aufgelegt (auch bei verpasstem Anruf).
    Ended,
}

#[derive(Default)]
pub struct Parser {
    /// `pspCallId` des laufenden Anrufs (`-1`, wenn die Zeile keine enthielt).
    active: Option<i64>,
    connected: bool,
}

impl Parser {
    /// Verarbeitet eine Log-Zeile; liefert ein Ereignis, wenn ein Übergang erkannt wurde.
    pub fn feed(&mut self, line: &str) -> Option<Event> {
        if line.contains("broadcastCallEvent(newCall)") {
            let id = call_id(line).unwrap_or(-1);
            if self.active == Some(id) {
                return None; // Wiederholung desselben Anrufs
            }
            self.active = Some(id);
            self.connected = false;
            return Some(Event::Started { incoming: is_incoming(line) });
        }

        if line.contains("Broadcasting change message: callEnded") {
            self.active.take()?;
            self.connected = false;
            return Some(Event::Ended);
        }

        if self.active.is_some() && !self.connected && is_active_state(line) {
            self.connected = true;
            return Some(Event::Connected);
        }

        None
    }
}

/// Die Textreste hinter jedem Vorkommen von `key`.
fn values<'a>(line: &'a str, key: &'a str) -> impl Iterator<Item = &'a str> {
    line.match_indices(key).map(move |(i, _)| &line[i + key.len()..])
}

/// `"pspCallId":<Ziffern>`
fn call_id(line: &str) -> Option<i64> {
    values(line, "\"pspCallId\":").find_map(|rest| {
        let digits = rest.bytes().take_while(u8::is_ascii_digit).count();
        rest[..digits].parse().ok()
    })
}

/// `"isOutgoing":false` – sonst `"direction":"INCOMING (…)"`. Ohne erkennbare Richtung gilt der
/// Anruf nicht als eingehend (es klingelt dann nichts).
fn is_incoming(line: &str) -> bool {
    let outgoing = values(line, "\"isOutgoing\":").find_map(|rest| {
        if rest.starts_with("true") {
            Some(true)
        } else if rest.starts_with("false") {
            Some(false)
        } else {
            None
        }
    });
    if let Some(outgoing) = outgoing {
        return !outgoing;
    }

    // Neuere MiCollab-Versionen schreiben "INCOMING (2)", ältere "INCOMING(2)".
    let direction = values(line, "\"direction\":\"").find_map(|rest| {
        let len = rest.bytes().take_while(u8::is_ascii_uppercase).count();
        (len > 0 && rest[len..].trim_start().starts_with('(')).then_some(&rest[..len])
    });
    direction == Some("INCOMING")
}

/// `"callState":"ACTIVE(4)"` bzw. neuer `"ACTIVE (4)"`.
fn is_active_state(line: &str) -> bool {
    values(line, "\"callState\":\"ACTIVE").any(|rest| rest.trim_start().starts_with("(4)\""))
}

#[cfg(test)]
mod tests {
    use super::*;

    const NEW_IN: &str = r#"[1234 2026-11-30 10:00:00.123] broadcastCallEvent(newCall) {"pspCallId":17,"isOutgoing":false,"pspDisplayNumber":"0123"}"#;
    const NEW_OUT: &str = r#"[1234 2026-11-30 10:00:00.123] broadcastCallEvent(newCall) {"pspCallId":18,"isOutgoing":true}"#;
    const ACTIVE: &str = r#"[1234 2026-11-30 10:00:05.000] update {"pspCallId":17,"callState":"ACTIVE (4)"}"#;
    const ENDED: &str = "[1234 2026-11-30 10:01:00.000] Broadcasting change message: callEnded";

    #[test]
    fn eingehender_anruf_einmal_je_uebergang() {
        let mut p = Parser::default();
        assert_eq!(p.feed(NEW_IN), Some(Event::Started { incoming: true }));
        assert_eq!(p.feed(NEW_IN), None, "Wiederholung");
        assert_eq!(p.feed(ACTIVE), Some(Event::Connected));
        assert_eq!(p.feed(ACTIVE), None, "Wiederholung");
        assert_eq!(p.feed(ENDED), Some(Event::Ended));
        assert_eq!(p.feed(ENDED), None, "kein Anruf mehr aktiv");
    }

    #[test]
    fn ausgehender_anruf() {
        let mut p = Parser::default();
        assert_eq!(p.feed(NEW_OUT), Some(Event::Started { incoming: false }));
        assert_eq!(p.feed(r#"x {"callState":"ACTIVE(4)"}"#), Some(Event::Connected));
        assert_eq!(p.feed(ENDED), Some(Event::Ended));
    }

    #[test]
    fn richtung_aus_direction_feld() {
        let line = |d: &str| format!(r#"broadcastCallEvent(newCall) {{"pspCallId":1,"direction":"{d}"}}"#);
        assert!(is_incoming(&line("INCOMING (2)")));
        assert!(is_incoming(&line("INCOMING(2)")));
        assert!(!is_incoming(&line("OUTGOING (1)")));
        assert!(!is_incoming("broadcastCallEvent(newCall) {}"));
    }

    #[test]
    fn zustand_ohne_laufenden_anruf_wird_ignoriert() {
        let mut p = Parser::default();
        assert_eq!(p.feed(ACTIVE), None);
        assert_eq!(p.feed(r#"x {"callState":"ACTIVE (40)"}"#), None);
        assert_eq!(p.feed("irgendeine andere Zeile"), None);
    }

    #[test]
    fn neuer_anruf_ohne_ende_des_alten() {
        let mut p = Parser::default();
        assert_eq!(p.feed(NEW_IN), Some(Event::Started { incoming: true }));
        assert_eq!(p.feed(ACTIVE), Some(Event::Connected));
        assert_eq!(p.feed(NEW_OUT), Some(Event::Started { incoming: false }));
        assert_eq!(p.feed(ACTIVE), Some(Event::Connected));
    }

    #[test]
    fn fehlende_call_id() {
        let mut p = Parser::default();
        let line = r#"broadcastCallEvent(newCall) {"pspCallId":null,"isOutgoing":false}"#;
        assert_eq!(p.feed(line), Some(Event::Started { incoming: true }));
        assert_eq!(p.feed(line), None);
        assert_eq!(call_id(NEW_IN), Some(17));
    }
}
