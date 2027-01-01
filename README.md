<div align="center">

# EarGuard

**Lokaler Audio-Monitor und sanfter Pegelwächter für Windows**

WASAPI-Loopback · Live-Pegel · Profile · Verlauf · keine Cloud

[Download](https://github.com/H4nn3sUL/EarGuard/releases/latest) · [Funktionen](#funktionen) · [Grenzen](#messgrenzen) · [Entwicklung](#entwicklung)

</div>

---

EarGuard zeigt den Pegel eines Windows-Ausgabegeräts und warnt, wenn es digital zu laut wird. Im Monitor bleibt das Signal unangetastet. Peak Guard und Smart können die Windows-Lautstärke dieses Geräts senken. Echte Sample-Bearbeitung gibt es nur über einen separaten Routing-Ausgang.

> EarGuard misst digitale Audiosignale, keinen Schalldruck am Ohr. Ohne Messung und Kopfhörer-Kalibrierung ist jeder SPL-Wert eine grobe Schätzung und kein Gehörschutz.

## Download

Windows 10 oder 11, 64-bit. Kein Installer.

1. [EarGuard 1.0.0](https://github.com/H4nn3sUL/EarGuard/releases/latest) herunterladen.
2. Das ZIP entpacken und `earguard.exe` starten.
3. Windows SmartScreen kann warnen, weil die Datei nicht signiert ist. **Weitere Informationen**, dann **Trotzdem ausführen**.

Einstellungen liegen in `%APPDATA%\EarGuard\`. Eine alte `earguard-settings.json` im Programmordner wird einmal übernommen.

## Funktionen

- **Lokal.** Keine Anmeldung, keine Cloud, keine Telemetrie, keine Audioaufnahme.
- **WASAPI-Loopback** auf dem gewählten Ausgabegerät, inklusive Voicemeeter.
- **Live-Messung.** K-bewertete Kurzzeit-Lautheit, RMS und ein 4-fach oversampelter True-Peak-Schätzwert.
- **Drei Modi.** Monitor, Peak Guard, Smart Auto-Gain. Die Systemlautstärke wird nur nach Rückfrage angefasst und startet nie von selbst, außer du schaltest **Modus merken** bewusst ein.
- **Sechs Profile.** Gaming, Film/Voice, Musik, Nachtmodus, Podcast, Studio. Kopieren, zurücksetzen, eigene Profile löschen.
- **Mehr Einstellungen.** Warnschwelle, Ceiling, Ziel-Lautheit, Anzeige-Offset, Kontext-Erkennung, Warnblinken mit Abstand, Peak-Hold, immer im Vordergrund, Start im Tray, Gerät merken, Nachtfenster.
- **Verlauf.** Ausschläge über der Warnschwelle bleiben lokal in `verlauf.tsv`, mit Zeit, LUFS, Peak, RMS und Profil.
- **Sitzung.** Zeit über der Schwelle, relative Digitaldosis, Pause, Geräte neu lesen.
- **Tray.** Schließen legt das Fenster in den Infobereich. Rechtsklick: Öffnen, Pause, Beenden.

## Oberfläche

| Taste | Aktion |
|---|---|
| Leertaste | Pause / Weiter |
| 1 2 3 | Monitor, Peak Guard, Smart |
| F5 | Geräte neu lesen |
| Esc | In den Tray |

Drei Seiten: **Monitor**, **Einstellungen**, **Verlauf**.

Der Offset ändert nur die grobe Anzeige `100 + RMS + Offset`. Er ändert das Audiosignal nicht.

## Kommandozeile

```powershell
earguard.exe --list
earguard.exe --cli --source 0 --seconds 10
earguard.exe --cli --source 0 --endpoint-control --smart
earguard.exe --simulate
earguard.exe --version
```

`--route INDEX` schickt bearbeitete Samples an ein **anderes** Ausgabegerät. Quelle und Ziel müssen dieselbe Abtastrate, Kanalzahl und eine Float32-Wiedergabe am Ziel haben. Es gibt keinen Resampler und keine Driftkorrektur. Eine Schleife zwischen Quelle und Ziel erzeugt Rückkopplung.

## Messgrenzen

Die Kurzzeit-Lautheit nutzt K-Gewichtung und ein 3-Sekunden-Fenster nach EBU R128 / ITU-R BS.1770. In den ersten drei Sekunden ist das Fenster noch nicht voll, der Wert bleibt dann bei −100. RMS und True Peak kommen ungefähr alle 100 ms. Das ist kein zertifiziertes Messgerät.

Der True Peak ist eine Schätzung aus vier interpolierten Phasen. Der Soft-Limiter im Routing-Pfad begrenzt Samples und garantiert keinen True-Peak-Ceiling nach der Rekonstruktion.

Die relative Digitaldosis ist ein Verlaufsindikator aus digitaler Lautheit. Sie ist keine Lärmdosis und kein Ersatz für Pausen.

Die Kontextanzeige (Stille, Sprache?, Musik?, Impuls) nutzt einfache Signalmerkmale. Sie verwechselt Inhalte und darf nichts Sicherheitskritisches auslösen.

Peak Guard ohne Routing senkt die **Windows-Gerätelautstärke**. Davon sind alle Programme auf diesem Gerät betroffen. Die Reaktion folgt 100-ms-Werten, sehr kurze Spitzen können schon durch sein. Beim Beenden wird der Startwert wiederhergestellt, außer die Lautstärke wurde inzwischen von außen geändert. Dann lässt EarGuard die manuelle Einstellung stehen und beendet die Regelung.

## Profile

Startwerte für den digitalen Weg, kein sicherer Ohrpegel.

| Profil | Ziel | Ceiling | Warnung |
|---|---:|---:|---:|
| Gaming | −18 LUFS | −1,5 dB | −3 dBTP |
| Film/Voice | −19 LUFS | −2 dB | −4 dBTP |
| Musik | −22 LUFS | −1 dB | −3 dBTP |
| Nachtmodus | −24 LUFS | −4 dB | −7 dBTP |
| Podcast | −16 LUFS | −1 dB | −2 dBTP |
| Studio | −23 LUFS | −1 dB | −6 dBTP |

## Entwicklung

Rust mit MSVC, Visual Studio Build Tools, Windows SDK.

```powershell
git clone https://github.com/H4nn3sUL/EarGuard.git
cd EarGuard
cargo build --release
.\target\release\earguard.exe
```

```powershell
cargo fmt --all -- --check
cargo test --locked
cargo build --release --locked
.\test.ps1
```

```text
src/audio.rs    WASAPI-Geräte, Loopback, optionales Routing, Lautstärke-Fallback
src/config.rs   Profile, App-Einstellungen, Verlaufsdatei
src/dsp.rs      Lautheit, Peak, Kontext, Look-ahead-Limiter
src/main.rs     Start, CLI, Simulation
src/ui.rs       Fenster, Tray, drei Seiten
```

Der Audio-Thread und die Oberfläche teilen sich Messwerte über einen begrenzten Ringpuffer. Windows-Lautstärke-Aufrufe laufen außerhalb des gehaltenen WASAPI-Puffers.

## Lizenz

MIT. Siehe [LICENSE](LICENSE).
