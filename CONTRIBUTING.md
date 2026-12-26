# Mitwirken

Fehlerberichte und Vorschläge sind willkommen. Bitte keine privaten Audioaufnahmen oder persönlichen Daten in öffentlichen Issues anhängen.

## Änderung vorbereiten

1. Einen Branch für die Änderung erstellen.
2. Die Änderung mit einem konkreten Grund beschreiben.
3. Vor dem Push ausführen:

```powershell
cargo fmt -- --check
cargo test --locked
cargo build --release --locked
.\test.ps1
```

Änderungen an DSP oder Pegelregelung sollten die Messgrenzen in der README beachten und nach Möglichkeit durch deterministische Tests abgedeckt sein.

## Pull Requests

Bitte den Umfang, das beobachtete Ergebnis und noch offene Einschränkungen nennen. Audio-Routing ist geräteabhängig und lässt sich in CI nicht vollständig abdecken.
