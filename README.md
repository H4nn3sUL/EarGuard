<div align="center">

# EarGuard

**Lokaler Audio-Monitor und sanfter Pegelwächter für Windows**

WASAPI-Loopback · Echtzeitmessung · optionales Audio-Routing · keine Cloud

[Funktionen](#funktionen) · [Schnellstart](#schnellstart) · [Messgrenzen](#messgrenzen-und-gehörschutz) · [Entwicklung](#entwicklung)

</div>

---

EarGuard zeigt den Pegel eines Windows-Ausgabegeräts an und warnt bei hohen Spitzen. Im Monitor-Modus bleibt das Audiosignal unverändert. Eine optionale Regelung nutzt die Windows-Gerätelautstärke. Für tatsächliche Sample-Verarbeitung steht ein eigener WASAPI-Routingpfad zu einem zweiten Ausgabegerät bereit.

> **Wichtig:** EarGuard misst digitale Audiosignale, keinen Schalldruck am Ohr. Der SPL-Wert ist ohne Messung und Kopfhörer-Kalibrierung nur eine grobe Schätzung und kein verlässlicher Gehörschutz.

## Funktionen

- **Lokaler Betrieb:** keine Anmeldung, keine Cloud, keine Telemetrie und keine Audioaufzeichnung.
- **WASAPI Loopback:** aktive Windows-Ausgabegeräte auswählen, einschließlich Voicemeeter-Geräten.
- **Live-Messung:** K-bewertete Kurzzeit-Lautheit, RMS und 4-fach oversampelter True-Peak-Schätzwert.
- **Warnungen:** ruhige, grenzwertige und hohe Pegel sowie plötzliche Impulse unterscheiden.
- **Drei Betriebsarten:** Monitor Only, Peak Guard und Smart Auto-Gain.
- **Profile:** Gaming, Film/Voice, Musik und Nachtmodus mit lokal gespeicherten Einstellungen.
- **Kontext-Hinweise:** optionale, kleine Signalheuristiken für Stille, Sprache, Musik und Impulse.
- **Tray:** das Fenster kann im Infobereich weiterlaufen.

## Schnellstart

### Fertige Anwendung

Auf der [Releases-Seite](https://github.com/H4nn3sUL/EarGuard/releases) die Windows-Datei herunterladen und starten. EarGuard erfordert Windows 10 oder 11.

### Aus dem Quellcode

Benötigt werden Rust mit MSVC-Toolchain, Visual Studio Build Tools und ein Windows SDK.

```powershell
git clone https://github.com/H4nn3sUL/EarGuard.git
cd EarGuard
cargo build --release
.\target\release\earguard.exe
```

EarGuard öffnet standardmäßig den Monitor. In der Geräteliste lässt sich eine andere aktive Ausgabe wählen. Das X schickt EarGuard in den Tray. Rechtsklick auf das Tray-Symbol bietet **Öffnen** und **Beenden**.

### Kommandozeile

```powershell
# Geräte und Indizes anzeigen
.\target\release\earguard.exe --list

# Sicherer Monitor, beendet sich nach zehn Sekunden
.\target\release\earguard.exe --cli --source 0 --seconds 10

# Synthetische Signalprüfung
.\target\release\earguard.exe --simulate

# DSP-Tests und Simulation ausführen
.\test.ps1
```

Der Monitor ist der Standard. Die Windows-Lautstärke-Regelung muss ausdrücklich mit `--endpoint-control` aktiviert werden:

```powershell
.\target\release\earguard.exe --cli --source 0 --endpoint-control --smart
```

Für den CLI-Peak-Guard `--smart` weglassen. Die Auswahl der Geräte erfolgt über den Index aus `--list`. Windows kann Indizes zwischen Neustarts verändern.

## Modus und Signalweg

### Monitor Only

Misst und zeichnet den Pegel auf. Der Audioweg wird nicht verändert.

### Peak Guard und Smart Auto-Gain ohne Routing

Diese Modi regeln die **Windows-Lautstärke des ausgewählten Geräts**. Damit ändert sich der Pegel für alle Anwendungen dieses Geräts. Die Reaktion folgt den gemessenen 100-ms-Werten. Dadurch können sehr kurze Spitzen die Regelung bereits passiert haben. Der Fallback senkt die Gerätelautstärke, hebt sie höchstens bis zum beim Start erfassten Wert an und stellt den Startwert beim normalen Beenden wieder her. Wird die Lautstärke währenddessen anderweitig verändert, beendet EarGuard die Regelung und lässt die manuelle Einstellung bestehen.

### Sample-Verarbeitung mit Routing

Für eine Signalbearbeitung Quelle und separates Ziel angeben. Beispielindizes müssen mit `--list` geprüft werden.

```powershell
.\target\release\earguard.exe --source 4 --route 0
.\target\release\earguard.exe --cli --source 4 --route 0 --smart
```

Die Anwendung muss auf das Quellgerät ausgeben. Das Ziel muss Float32 mit gleicher Abtastrate und Kanalbelegung akzeptieren. Für Voicemeeter die Anwendung auf ein passendes Voicemeeter-Wiedergabegerät routen und den direkten doppelten Wiedergabepfad vermeiden. Eine Schleife zwischen Quelle und Ziel erzeugt Rückkopplung.

Die Routing-Funktion verwendet getrennte WASAPI-Aufnahme und -Wiedergabe. Sie hat einen kurzen internen Vorausblick, kann aber wegen unterschiedlicher Geräteuhren und Windows-Puffer Latenz, Unterläufe oder verworfene Frames aufweisen. Es gibt keinen Resampler und keine Driftkorrektur. Das ist kein virtueller Treiber und keine geräteübergreifende Systemeffekt-Installation.

## Messgrenzen und Gehörschutz

Die Lautheitsmessung verwendet K-Gewichtung und ein gleitendes 3-Sekunden-Fenster nach EBU R128 / ITU-R BS.1770. Während der ersten drei Sekunden ist der Kurzzeitwert noch nicht gefüllt. RMS und True-Peak-Schätzung werden ungefähr alle 100 ms gemeldet. Die Implementierung ist nicht als normkonformes Messgerät zertifiziert.

Der angezeigte True Peak basiert auf vier interpolierten Phasen und ist eine Schätzung. Der Soft-Limiter begrenzt Ausgangssamples und garantiert keinen True-Peak-Ceiling nach der Rekonstruktion.

**Ein echter dB-SPL-Wert ist ohne Kopfhörer-Kalibrierung nicht bestimmbar.** Empfindlichkeit, Impedanz, Verstärker, Lautstärkeeinstellung und Sitz am Ohr verändern den tatsächlichen Pegel. Der Offset-Regler ist nur für eine manuell ermittelte Korrektur gedacht. Die relative Digitaldosis ist ein grober Verlaufsindikator auf Basis digitaler Lautheit. Sie ist keine medizinische Expositionsmessung und kein Ersatz für Pausen oder ein kalibriertes Messgerät.

Die Sprach-/Musik-Erkennung arbeitet mit einfachen Signalmerkmalen. Sie kann Inhalte verwechseln und ist kein Sprachmodell. Ihre Schätzungen sollten keine sicherheitskritische Entscheidung auslösen.

## Profile und Einstellungen

`profiles.json` enthält die mitgelieferten Profile. Änderungen im Fenster werden als `earguard-settings.json` im aktuellen Arbeitsverzeichnis gespeichert und beim nächsten Start geladen. Die lokale Einstellungsdatei wird nicht versioniert.

| Profil | Ziel | Ceiling | Einsatz |
|---|---:|---:|---|
| Gaming | −18 LUFS | −1,5 dB | allgemeiner Startwert |
| Film/Voice | −19 LUFS | −2 dB | Dialog-orientiert |
| Musik | −22 LUFS | −1 dB | Musik mit mehr Dynamik |
| Nachtmodus | −24 LUFS | −4 dB | geringere digitale Spitzen |

Die Werte sind Startpunkte für den digitalen Signalweg. Sie geben keinen sicheren Ohrpegel an.

## Entwicklung

```powershell
cargo fmt -- --check
cargo test --offline
cargo build --release
.\test.ps1
```

GitHub Actions prüft Formatierung, Tests und Release-Builds unter Windows. Ein Release-Tag erstellt einen **Entwurf**, der vor der Veröffentlichung kontrolliert werden kann.

### Projektübersicht

```text
src/
  audio.rs       WASAPI-Geräte, Loopback und optionales Routing
  config.rs      Profile und lokale Einstellungen
  dsp.rs         Lautheit, Peak, Kontextmerkmale und Verarbeitung
  main.rs        CLI, Startlogik und Simulation
  ui.rs          Windows-Oberfläche, Pegelkurve und Tray
profiles.json    mitgelieferte Standardprofile
test.ps1         lokale DSP-Tests und Signal-Simulation
.github/workflows/
  ci.yml         Windows-Format-, Test- und Build-Prüfung
  release.yml    Windows-Artefakt und Release-Entwurf bei Tag
```

Die Oberfläche läuft auf einem eigenen Thread. Der Audio-Worker übergibt Messwerte mit einem begrenzten lockfreien Ringpuffer. Audiopuffer und DSP-Speicher werden vor der Verarbeitung bereitgestellt. Windows-Lautstärke-Aufrufe erfolgen außerhalb des erworbenen WASAPI-Aufnahmepuffers.

## Lizenz

EarGuard wird unter der MIT-Lizenz bereitgestellt. Details stehen in [LICENSE](LICENSE).

