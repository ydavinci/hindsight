<p align="center">
  <img src="assets/hindsight.svg" width="104" alt="Hindsight – Echo">
</p>

<h1 align="center">Hindsight</h1>

<p align="center">
  Speichere die letzten Sekunden deines Spiels mit einem Tastendruck.<br>
  Schneide den Clip zu und regle Spiel, Mikrofon und Discord getrennt.
</p>

<p align="center">
  <a href="../../releases"><img src="https://img.shields.io/badge/Download-GitHub%20Releases-955ffa" alt="GitHub Releases"></a>
  <a href="#arch-linux"><img src="https://img.shields.io/badge/Arch%20Linux-x86__64-1793d1?logo=archlinux&amp;logoColor=white" alt="Arch Linux x86_64"></a>
  <img src="https://img.shields.io/badge/UI-GTK%204-ff769d" alt="GTK 4">
  <a href="LICENSE"><img src="https://img.shields.io/badge/Lizenz-GPL--3.0-522ac5" alt="GPL-3.0-only"></a>
</p>

| Clip-Bibliothek | Editor mit getrennten Tonspuren |
|:---:|:---:|
| [![Bibliothek mit sechs Beispielclips](docs/screenshots/library.png)](docs/screenshots/library.png) | [![Clip zuschneiden und Lautstärke für Spiel und Discord regeln](docs/screenshots/editor.png)](docs/screenshots/editor.png) |

## Arch Linux

Lade unter [**Releases**](../../releases) das Paket und die Prüfsummen derselben Version herunter.

| Datei | Verwendung |
|---|---|
| `hindsight-<Version>-<Revision>-x86_64.pkg.tar.zst` | Installationspaket für Pacman |
| `SHA256SUMS.txt` | SHA-256-Prüfsumme für das Paket |

Öffne ein Terminal im Downloadordner. Ersetze den Dateinamen im Beispiel durch die heruntergeladene Version.

```bash
sha256sum --check SHA256SUMS.txt
sudo pacman -U ./hindsight-0.1.0-1-x86_64.pkg.tar.zst
```

Pacman installiert die Abhängigkeiten aus den eingerichteten Paketquellen. Für Updates installierst du das neue Paket mit demselben Befehl. Mit `sudo pacman -R hindsight` entfernst du das Paket.

> **Wechsel von `./install.sh`** · Schließe das Fenster und führe im Quellordner zuerst `./install.sh --remove` aus. Sonst kann der lokale Menüeintrag weiterhin die alte Version öffnen. Clips und Einstellungen bleiben erhalten. Aktiviere den Autostart anschließend bei Bedarf erneut.

## Erster Clip

1. Starte **Hindsight** aus dem App-Menü und schalte oben links den Puffer ein.
2. Richte die [Clip-Taste](#clip-taste) für deinen Desktop ein. Standardmäßig schlägt Hindsight **F8** vor.
3. Drücke die Taste im Spiel. Der Puffer reicht standardmäßig bis zu **60 Sekunden** zurück.
4. Öffne den Clip in der Bibliothek, setze Anfang und Ende und wähle die Tonspuren für den Export. Das Original bleibt erhalten.

## Funktionen

- **Replay-Puffer** mit GPU Screen Recorder, wahlweise im Arbeitsspeicher oder auf der Festplatte
- **Tonspuren** für einzelne Programme, Mikrofon und Gesamtmix
- **Bibliothek** mit Vorschaubildern, Suche und Spielfilter
- **Qualität** mit Profilen und eigenen Werten für Auflösung, Bildrate, Codec und Bitrate
- **Export** ohne Neukodierung, mit exaktem Schnitt oder mit einer Zielgröße unter 10 MB

## Aufnahmequalität

Unter **Einstellungen → Qualität** wählst du den Encoder getrennt vom Codec. NVIDIA NVENC nutzt die GPU für H.264, HEVC oder AV1, sofern die Karte den Codec unterstützt. Der CPU-Encoder x264 unterstützt in GPU Screen Recorder nur H.264. Beim Zurückwechseln zur GPU bleibt die vorherige Codec-Auswahl erhalten.

- **Feste Bitrate (CBR)** bleibt die Voreinstellung. Der Speicherbedarf des Replay-Puffers lässt sich damit abschätzen.
- **Konstante Qualität** nutzt bei NVIDIA die Zielqualität CQ und bei x264 den Qualitätsfaktor CRF. Starte zum Ausprobieren mit 23. Kleinere Werte erhöhen die Qualität und meist auch den Speicherbedarf. Die Werte verschiedener Encoder sind nicht direkt vergleichbar. Bei schnellen Bewegungen kann die Bitrate stark steigen.

Die Auswahl betrifft die Aufnahme. Der Editor hat eigene Exporteinstellungen.

## Tray und Hintergrunddienst

Das Fenster lässt sich schließen, während der Dienst weiter aufnimmt. In einer Leiste mit StatusNotifierItem-Unterstützung zeigt das Echo-Symbol den Zustand des Puffers.

| Anzeige | Zustand |
|---|---|
| 🔴 Roter Kreis | Aufnahme läuft |
| ⏸ Graue Pause | Puffer ausgeschaltet |
| 🔵 Blaue Punkte | Aufnahme startet |
| 🟡 Gelbes Ausrufezeichen | Aufnahmefehler |

Ein Klick öffnet Hindsight. Im Kontextmenü siehst du die gepufferte Zeit und kannst einen Clip speichern, den Puffer umschalten oder den Dienst beenden. Ohne Tray kannst du die Oberfläche oder das Terminal verwenden.

| Befehl | Funktion |
|---|---|
| `hindsight-gui` | Bibliothek öffnen |
| `hindsight daemon` | Dienst im Vordergrund starten |
| `hindsight status` | Pufferfüllstand und Fehler anzeigen |
| `hindsight save 30` | Die letzten 30 Sekunden speichern |
| `hindsight start` / `hindsight stop` | Puffer im laufenden Dienst umschalten |
| `hindsight quit` | Dienst beenden |

Die Einstellungen liegen in `~/.config/hindsight/config.toml`. Änderungen werden sofort gespeichert. Der laufende Dienst übernimmt sie beim Schließen des Einstellungsfensters.

## Clip-Taste

**Hyprland** meldet die Taste zur Laufzeit an. Die Hyprland-Konfiguration bleibt unberührt.

**Niri** benötigt eine Version mit optionalen Includes (getestet mit 26.04). Einmalig diese Zeile ganz oben in `~/.config/niri/config.kdl` einfügen und den Hindsight-Dienst starten oder neu starten. Bei abweichendem Pfad muss der Dienst `NIRI_CONFIG` kennen.

```kdl
include optional=true "hindsight-clip.kdl"
```

Eine freie Taste in Hindsight auswählen. Nach dem Schließen der Einstellungen aktualisiert der Dienst die separate Datei neben der Niri-Konfiguration. Niri lädt sie automatisch. Beim regulären Beenden des Dienstes wird die Datei entfernt. Die Hauptdatei bearbeitet Hindsight selbst nie. Zum Deaktivieren die Include-Zeile entfernen.

**KDE Plasma und GNOME** verwenden das [Global-Shortcuts-Portal](https://flatpak.github.io/xdg-desktop-portal/docs/doc-org.freedesktop.portal.GlobalShortcuts.html). Dafür muss der Desktop das Portal bereitstellen (KDE mit `xdg-desktop-portal-kde` bzw. [GNOME ab 48](https://release.gnome.org/48/developers/index.html) mit `xdg-desktop-portal-gnome`). Beim ersten Start des Dienstes die Clip-Taste im Systemdialog bestätigen. Hindsight schlägt die konfigurierte Taste vor. Der Desktop verwaltet die tatsächliche Belegung.

Bei laufendem Dienst öffnet **Einstellungen → Allgemein → Clip-Taste** den Systemdialog, sofern das Portal diese Funktion unterstützt. Sonst die Belegung in den Systemeinstellungen ändern. Die Taste funktioniert auch bei geschlossenem Hindsight-Fenster. Clips landen unter KDE und GNOME im Unterordner `Desktop`, da Hindsight dort keine Fenstertitel abfragt.

**Andere Desktops** können eine eigene Tastenkombination für `hindsight save` verwenden. `hindsight save 30` speichert nur die letzten 30 Sekunden.

## Aus dem Quellcode installieren

Du brauchst Rust mit Cargo, GPU Screen Recorder ab 6.2, FFmpeg mit ffprobe, mpv mit libmpv, EGL, GTK 4 und libadwaita sowie die zugehörigen Entwicklungsdateien. Für Benachrichtigungen verwendet Hindsight `notify-send`.

```bash
./install.sh           # Installation unter ~/.local
./install.sh --remove  # Benutzerinstallation entfernen
```

## Entwicklung und Releases

`cargo test --locked` testet unter anderem den Export mit echten FFmpeg-Dateien. Die GTK-Tests benötigen eine grafische Sitzung oder Xvfb.

Auf Arch Linux mit installiertem `base-devel` kannst du das Paket aus dem aktuellen Checkout bauen.

```bash
cd packaging/arch
makepkg -s
```

Der [Release-Workflow](.github/workflows/release.yml) baut das Paket als unprivilegierter Benutzer in einem Arch-Linux-Container, führt die Tests aus und installiert das Ergebnis zur Kontrolle. Ein manueller Lauf unter **Actions → Arch Linux release** liefert Paket und Prüfsumme als Artefakt.

Für ein öffentliches Release die Version in `Cargo.toml` und `Cargo.lock` aktualisieren, die Änderungen committen und einen passenden Tag im Format `vX.Y.Z` pushen. Nur dieser Tag-Push veröffentlicht die Dateien auf GitHub Releases.

## Lizenz

[GPL-3.0-only](LICENSE)
