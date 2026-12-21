# RustyBusylight

Steuert ein **Kuando Busylight** oder ein **EPOS UI 20 BL** direkt über USB-HID, ohne die
Software des Herstellers. Das Programm sitzt im Infobereich von Windows und zeigt am Licht, ob
gerade ein Anruf klingelt, ein Gespräch läuft oder Medien wiedergegeben werden.

Dies ist ein unabhängiges Projekt. Es steht in keiner Verbindung zu Plenom (Kuando), EPOS,
Microsoft oder Mitel. Genannte Produktnamen sind Marken ihrer Inhaber.

## Geräte

| Gerät | USB-Kennung | Stand |
|---|---|---|
| Kuando Busylight Omega | `27BB:3BCD` | getestet |
| Kuando Busylight Omega (neuere Revision) | `27BB:3BCF` | gleiches Protokoll, nicht getestet |
| Kuando Busylight Alpha | `27BB:3BCA` | gleiches Protokoll, nicht getestet |
| EPOS UI 20 BL USB | `1395:0074` | getestet |

Sind ein Kuando und ein EPOS angeschlossen, wird das Kuando benutzt. Das Gerät darf jederzeit
ab- und wieder angesteckt werden.

## Zustände

Melden mehrere Quellen gleichzeitig etwas, gewinnt der Zustand, der hier weiter oben steht:

| Zustand | Standardanzeige |
|---|---|
| Im Gespräch | Rot, blinkend |
| Eingehender Anruf | Rosa, blinkend, mit Klingelton |
| Medienwiedergabe | Gelb |
| Bereit/Frei | Grün |

Über das Menü des Tray-Symbols lassen sich einstellen:

- die Farbe je Zustand, das Blinken und für eingehende Anrufe ein Blau/Rot-Wechsel („Polizei“)
- Klingelton und Lautstärke
- Licht und Ton aus, solange der PC gesperrt ist oder über Remotedesktop bedient wird
- Medienwiedergabe bei einem Anruf pausieren (nur bei aktivem Modul „Medien“)
- ein Zustand von Hand
- welche Module laufen

## Module

Woher die Zustände kommen, bestimmen Module: DLLs im Ordner `plugins` neben dem Programm. Jedes
lässt sich im Menü einzeln abschalten.

| Modul | Erkennt | Wie |
|---|---|---|
| Teams | Anrufe und Meetings im neuen Teams-Client | liest dessen Logdatei mit |
| MiCollab | Anrufe im Mitel-MiCollab-Client | liest dessen Logdatei mit |
| Medien | laufende Wiedergabe (Browser, Spotify, Mediaplayer …) | fragt die Windows-Mediensteuerung ab |
| Mikrofon | Gespräche im Browser: gilt als „Im Gespräch“, solange er das Mikrofon benutzt | fragt die Windows-Audiositzungen ab |
| Externe Programme | Zustände, die andere Programme selbst melden | Named Pipe, siehe unten |

Das Modul „Mikrofon“ zählt nur Browser: Chrome, Edge, Firefox, Brave, Opera, Vivaldi, Arc,
Chromium, LibreWolf, Waterfox und Zen. Andere Programme, die das Mikrofon benutzen, ändern das Licht
nicht. Was im Browser aufnimmt, unterscheidet es nicht; auch ein Diktat auf einer Webseite gilt als
Gespräch. Das Modul nimmt selbst nichts auf. Welcher Browser das Mikrofon benutzt, steht im Log.

Läuft das Modul „Medien“, gibt es im Menü den Schalter „Medien bei Anruf pausieren“ (anfangs aus).
Er pausiert laufende Wiedergabe, sobald es klingelt oder ein Gespräch beginnt, egal welches Modul das
meldet oder ob der Zustand von Hand gewählt ist. Danach läuft genau das weiter, was er pausiert hat.
Was während des Gesprächs gestartet wird, bleibt unberührt. Programme, die sich nicht über die
Windows-Mediensteuerung bedienen lassen, kann er nicht anhalten.

Die Module für Teams und MiCollab lesen nur. Ändert der Hersteller sein Logformat, kann die
Erkennung ausfallen. Liegen die Logs an einem anderen Ort, hilft die Umgebungsvariable
`RUSTYBUSYLIGHT_TEAMS_LOG_DIR` bzw. `RUSTYBUSYLIGHT_MICOLLAB_LOG_DIR`.

## Installieren

Am einfachsten geht es mit `RustyBusylight-<Version>-windows-x64-setup.exe` aus dem neuesten
[Release](https://github.com/EvilKnievel89/RustyBusylight/releases). Der Installer braucht keine
Adminrechte und installiert nur für den angemeldeten Benutzer, vorgeschlagen wird
`%LOCALAPPDATA%\Programs\RustyBusylight`. Module und der Start mit Windows sind wählbar. Er ist nicht
signiert, deshalb kann Windows beim Start warnen. Nochmals ausgeführt, ändert er die Auswahl oder
aktualisiert das Programm; ein laufendes beendet er vorher. Entfernt wird es unter „Installierte Apps“,
Einstellungen und Log bleiben dabei erhalten.

Ohne Installer: das Archiv `RustyBusylight-<Version>-windows-x64.zip` in einen eigenen Ordner
entpacken und `rustybusylight-tray.exe` starten. Es enthält:

| Datei | Zweck |
|---|---|
| `rustybusylight-tray.exe` | das Tray-Programm |
| `rustybusylight.exe` | Kommandozeilenprogramm zum Testen des Geräts |
| `plugins\*.dll` | die Module |

Soll das entpackte Programm mit Windows starten, genügt eine Verknüpfung zu `rustybusylight-tray.exe` im
Autostart-Ordner (`Win+R`, dann `shell:startup`).

„Nach Updates suchen“ im Menü fragt bei GitHub nach einer neueren Version, ersetzt auf Wunsch
Programm und Module und startet neu; läuft gerade ein Anruf, erst danach. Aktualisiert werden nur
Module, die schon im Ordner `plugins` liegen: Gelöschte kommen nicht zurück, neu hinzugekommene holst
du dir bei Bedarf aus dem Archiv oder über den Installer. Von selbst sucht das Programm nicht. Der
Ordner muss dafür beschreibbar sein, liegt also besser nicht unter `C:\Programme`. „Installierte Apps“
zeigt danach weiter die Version, die der Installer eingerichtet hat.

Einstellungen (`settings.json`) und Log (`rustybusylight.log`) liegen unter
`%APPDATA%\RustyBusylight`.

## Kommandozeile

```
rustybusylight list                        angeschlossene Busylights anzeigen
rustybusylight color <farbe>               Dauerlicht (z. B. rot, #FF8000)
rustybusylight ring [ton-id] [lautstärke]  Klingelton + Rosa (Lautstärke: Kuando 0–7, EPOS 0–3)
rustybusylight blink <farbe>               weiches Fade-Blinken
rustybusylight police                      Blau/Rot-Wechsel
rustybusylight cycle [farbe]               Farbkreis-Selbsttest, endet auf <farbe>
rustybusylight off                         Licht und Ton aus
rustybusylight colors | tones              Farbnamen bzw. Klingeltöne auflisten
```

Das Tray-Programm sollte dabei beendet sein, sonst überschreiben sich beide gegenseitig.

## Zustand aus eigenen Programmen melden

Das Modul „Externe Programme“ nimmt Textzeilen (UTF-8, mit `\n` abgeschlossen) über die Named Pipe
`\\.\pipe\RustyBusylight` entgegen. Das Softphone
[miphone](https://github.com/EvilKnievel89/miphone) meldet seine Anrufe auf diesem Weg.

| Zeile | Bedeutung |
|---|---|
| `ringing` | eingehender Anruf klingelt |
| `incall` | Gespräch läuft |
| `media` | Medienwiedergabe läuft |
| `idle` | nichts los |
| `name <Text>` | Name des Programms im Log (freiwillig) |

Der Zustand gilt nur, solange die Verbindung steht. Beispiel in PowerShell:

```powershell
$pipe = [IO.Pipes.NamedPipeClientStream]::new('.', 'RustyBusylight', 'Out')
$pipe.Connect(1000)
$out = [IO.StreamWriter]::new($pipe)
$out.AutoFlush = $true
$out.Write("name Mein Skript`nincall`n")
Start-Sleep 10      # so lange zeigt das Licht „Im Gespräch“
$out.Dispose()
```

## Eigene Module

Ein Modul exportiert vier C-Funktionen (eine fünfte ist freiwillig) und kann deshalb in jeder Sprache geschrieben sein, die eine
DLL erzeugt. Die Schnittstelle beschreibt
[`plugin-api/rustybusylight_plugin.h`](plugin-api/rustybusylight_plugin.h). Für Rust nimmt die
Crate [`plugin-api`](plugin-api/src/lib.rs) die FFI-Arbeit ab; ein Beispiel steht dort am Anfang.

Module laufen im Prozess des Programms und mit dessen Rechten. Lege nur DLLs in den Ordner, denen
du vertraust.

## Bauen

Nötig ist eine aktuelle Rust-Toolchain für Windows (MSVC).

```powershell
.\build.ps1               # baut alles nach dist
cargo test --workspace    # braucht kein Gerät
makensis installer.nsi    # Installer aus dist, braucht NSIS 3
```

Selbst gebaute Programme suchen nicht nach Updates.

`release.ps1` erhöht die Version, baut, committet und legt den Tag an. Mit `--push` geht beides zu
GitHub; dort baut der Workflow [`release.yml`](.github/workflows/release.yml) das Release.

```powershell
.\release.ps1 --push          # fragt nach der Version
.\release.ps1 0.2.0 --push    # ohne Rückfrage
.\release.ps1 -Pre --push     # Vorabversion
```

## Dank

Das Lichtprotokoll des EPOS UI 20 BL stammt aus dem Reverse Engineering von
[Sennheiser-EPOS-USB-BusyLight-Control](https://github.com/EthyMoney/Sennheiser-EPOS-USB-BusyLight-Control)
(MIT).

## Lizenz

MIT, siehe [`LICENSE`](LICENSE).
