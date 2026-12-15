//! Kleines Testprogramm für die RustyBusylight-Bibliothek.

use std::io::{self, BufRead};
use std::process::ExitCode;
use std::time::Duration;

use rustybusylight::{epos, palette, ringtone, Busylight, CancelToken, Model, Rgb, Sound};

const USAGE: &str = "\
Verwendung:
  rustybusylight list                        angeschlossene Busylights anzeigen
  rustybusylight color <farbe>               Dauerlicht (z. B. rot, #FF8000)
  rustybusylight ring [ton-id] [lautstärke]  Klingelton + Rosa (Lautstärke: Kuando 0–7, EPOS 0–3)
  rustybusylight blink <farbe>               weiches Fade-Blinken
  rustybusylight police                      Blau/Rot-Wechsel
  rustybusylight cycle [farbe]               Farbkreis-Selbsttest, endet auf <farbe>
  rustybusylight off                         Licht und Ton aus
  rustybusylight colors | tones              Farbnamen bzw. Klingeltöne auflisten

Licht-Kommandos laufen bis zur Eingabetaste (das Gerät braucht ein laufendes Keep-Alive).";

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let arg = |i: usize| args.get(i).map(String::as_str);

    match run(arg(0), arg(1), arg(2)) {
        Ok(()) => ExitCode::SUCCESS,
        Err(msg) => {
            eprintln!("{msg}");
            ExitCode::FAILURE
        }
    }
}

fn run(cmd: Option<&str>, a1: Option<&str>, a2: Option<&str>) -> Result<(), String> {
    match cmd {
        Some("list") => {
            let devices = rustybusylight::list_devices().map_err(|e| format!("HID-Fehler: {e}"))?;
            if devices.is_empty() {
                println!("Kein Kuando- oder EPOS-Busylight angeschlossen.");
            }
            devices.iter().for_each(|d| println!("{d}"));
        }
        Some("colors") => palette::COLORS.iter().for_each(|(name, c)| println!("{c}  {name}")),
        Some("tones") => {
            for (title, model) in [("Kuando:", Model::Kuando), ("EPOS:", Model::Epos)] {
                println!("{title}");
                ringtone::all(model).iter().for_each(|(name, id)| println!("{id:>2}  {name}"));
            }
        }
        Some("color") => {
            let color = parse_color(a1.ok_or(USAGE)?)?;
            let light = connect()?;
            light.set_solid(color, Sound::Silent);
            wait_for_enter(&format!("Dauerlicht {}", palette::name_of(color)));
        }
        Some("ring") => {
            let light = connect()?;
            let model = light.model().unwrap_or(Model::Kuando);
            let (default_tone, default_volume, max_tone) = match model {
                Model::Kuando => (ringtone::DEFAULT_ID, ringtone::DEFAULT_VOLUME, 15),
                Model::Epos => (epos::DEFAULT_TONE, epos::DEFAULT_VOLUME, epos::MAX_TONE),
            };
            let tone = parse_num(a1, default_tone, "Ton-ID")?.min(max_tone);
            let volume = parse_num(a2, default_volume, "Lautstärke")?.min(ringtone::max_volume(model));
            light.set_solid(Rgb::new(255, 20, 147), Sound::ring(tone, volume).with_epos(epos::Tone::new(tone, volume)));
            wait_for_enter(&format!("Klingelton {} (Lautstärke {volume})", ringtone::name_of(model, tone)));
        }
        Some("blink") => {
            let color = parse_color(a1.ok_or(USAGE)?)?;
            let light = connect()?;
            animate(&format!("Fade-Blinken {}", palette::name_of(color)), |cancel| blink_loop(&light, color, cancel));
        }
        Some("police") => {
            let light = connect()?;
            animate("Polizei-Modus", |cancel| police_loop(&light, cancel));
        }
        Some("cycle") => {
            let color = a1.map(parse_color).transpose()?.unwrap_or(Rgb::new(0, 255, 0));
            let light = connect()?;
            light.play_color_cycle(color, &CancelToken::new());
            wait_for_enter(&format!("Farbtest beendet, Dauerlicht {}", palette::name_of(color)));
        }
        Some("off") => connect()?.off(),
        _ => return Err(USAGE.to_string()),
    }
    Ok(())
}

fn connect() -> Result<Busylight, String> {
    let light = Busylight::new(|msg| eprintln!("{msg}"));
    if light.is_connected() {
        Ok(light)
    } else {
        Err("Kein Busylight verbunden.".to_string())
    }
}

fn parse_color(s: &str) -> Result<Rgb, String> {
    palette::by_name(s)
        .or_else(|| Rgb::parse(s))
        .ok_or_else(|| format!("Unbekannte Farbe „{s}\" (Name aus `rustybusylight colors` oder #RRGGBB)."))
}

fn parse_num(s: Option<&str>, default: u8, what: &str) -> Result<u8, String> {
    s.map_or(Ok(default), |s| s.parse().map_err(|_| format!("Ungültige {what}: „{s}\".")))
}

fn wait_for_enter(what: &str) {
    println!("{what} – Eingabetaste beendet.");
    let _ = io::stdin().lock().read_line(&mut String::new());
}

/// Lässt `effect` auf einem eigenen Thread laufen, bis die Eingabetaste gedrückt wird.
fn animate(what: &str, effect: impl FnOnce(&CancelToken) + Send) {
    let cancel = CancelToken::new();
    std::thread::scope(|scope| {
        scope.spawn(|| effect(&cancel));
        wait_for_enter(what);
        cancel.cancel();
    });
}

/// Fade-Blinken wie in CallMonitor: 200 ms voll, in 500 ms über 7 Schritte abdimmen, 500 ms dunkel.
fn blink_loop(light: &Busylight, color: Rgb, cancel: &CancelToken) {
    const FADE_STEPS: u32 = 7;
    let fade_step = Duration::from_millis(500) / FADE_STEPS;
    let mut sound = Sound::Silent; // nur der erste Schritt setzt den Ton-Zustand

    loop {
        light.set_solid(color, sound);
        sound = Sound::KeepCurrent;
        if cancel.wait(Duration::from_millis(200)) {
            return;
        }
        for step in (0..FADE_STEPS).rev() {
            light.set_solid(color.dim(f64::from(step) / f64::from(FADE_STEPS)), Sound::KeepCurrent);
            if cancel.wait(fade_step) {
                return;
            }
        }
        if cancel.wait(Duration::from_millis(500)) {
            return;
        }
    }
}

/// Polizei-Effekt wie in CallMonitor: Blau/Rot im 400-ms-Wechsel, immer Dauerlicht.
fn police_loop(light: &Busylight, cancel: &CancelToken) {
    let mut sound = Sound::Silent;
    for color in [Rgb::new(0, 0, 255), Rgb::new(255, 0, 0)].into_iter().cycle() {
        light.set_solid(color, sound);
        sound = Sound::KeepCurrent;
        if cancel.wait(Duration::from_millis(400)) {
            return;
        }
    }
}
