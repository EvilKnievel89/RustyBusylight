//! Das Zeilenprotokoll der Pipe und das Mischen der Zustände mehrerer Clients.

use rustybusylight_plugin_api::State;

/// Eine Zeile des Clients.
#[derive(Debug, PartialEq, Eq)]
pub enum Line<'a> {
    /// `idle`, `ringing`, `incall` oder `media`.
    State(State),
    /// `name <Text>` – wie sich der Client im Log nennt.
    Name(&'a str),
    /// Leerzeile oder unbekanntes Wort: wird übergangen, damit das Protokoll wachsen kann.
    Unknown,
}

pub fn parse(line: &str) -> Line<'_> {
    let line = line.trim();
    match line.to_ascii_lowercase().as_str() {
        "idle" => return Line::State(State::Idle),
        "ringing" => return Line::State(State::Ringing),
        "incall" => return Line::State(State::InCall),
        "media" => return Line::State(State::Media),
        _ => {}
    }
    match line.split_once(char::is_whitespace) {
        Some((word, name)) if word.eq_ignore_ascii_case("name") && !name.trim().is_empty() => {
            Line::Name(name.trim())
        }
        _ => Line::Unknown,
    }
}

/// Der höchstrangige Zustand – dieselbe Reihenfolge, in der der Host die Module mischt.
pub fn highest(states: impl Iterator<Item = State>) -> State {
    let rank = |state: &State| match state {
        State::InCall => 3,
        State::Ringing => 2,
        State::Media => 1,
        State::Idle => 0,
    };
    states.max_by_key(rank).unwrap_or(State::Idle)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn zeilen() {
        assert_eq!(parse("ringing"), Line::State(State::Ringing));
        assert_eq!(parse("  InCall\r"), Line::State(State::InCall));
        assert_eq!(parse("idle"), Line::State(State::Idle));
        assert_eq!(parse("media"), Line::State(State::Media));
        assert_eq!(parse("name  miphone 0.5 "), Line::Name("miphone 0.5"));
        assert_eq!(parse("name"), Line::Unknown);
        assert_eq!(parse(""), Line::Unknown);
        assert_eq!(parse("pause now"), Line::Unknown);
    }

    #[test]
    fn mischung() {
        assert_eq!(highest([].into_iter()), State::Idle);
        assert_eq!(highest([State::Media, State::Ringing].into_iter()), State::Ringing);
        assert_eq!(highest([State::Ringing, State::InCall, State::Idle].into_iter()), State::InCall);
    }
}
