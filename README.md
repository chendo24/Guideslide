<p align="left">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="assets/guideslide-logo-dark.svg">
    <source media="(prefers-color-scheme: light)" srcset="assets/guideslide-logo.svg">
    <img alt="GuideSlide" src="assets/guideslide-logo.svg" height="44">
  </picture>
</p>

# GuideSlide (v0.6.0)

**Open-source, 100% lokale desktop-app (Windows x64 & macOS Apple Silicon M-series) om razendsnel duidelijke stap-voor-stap handleidingen te maken.**

Klik op **Nieuwe opname**, doorloop rustig je stappen en exporteer direct naar **Word (`.docx`)**, **PDF (`.pdf`)**, **bewerkbare PowerPoint (`.pptx`)**, **Video (`.mp4`)**, een losse **Webpagina (`.html`)** of een deelbaar **GuideSlide-bestand (`.guideslide`)** dat collega's op zowel **Windows als macOS** direct kunnen openen en verder bewerken. Alles draait 100% lokaal — zonder account, zonder cloud en zonder abonnement.

---

## Downloads (Windows & macOS Apple Silicon)

Download de nieuwste release direct vanaf [GitHub Releases](https://github.com/chendo24/Guideslide/releases/latest):

| Platform | Bestand | Omschrijving |
|---|---|---|
| **Windows 10/11 (x64)** | `GuideSlide-Setup-0.6.0.exe` | Aanbevolen installatieprogramma (geen admin nodig, `.guideslide`/`.gsconfig` dubbelklik, schone de-installatie & automatische OTA-updates). |
| **Windows 10/11 (x64) Portable** | `Guideslide.exe` | Losse single-file executable — geen installatie en geen losse `.dll`-bestanden. |
| **macOS 14+ Apple Silicon (M1/M2/M3/M4)** | `GuideSlide-0.6.0-macOS-arm64.dmg` | Native SwiftUI + Rust app met Metal GPU AI, ScreenCaptureKit, Apple Vision OCR en hardware H.264-video. |

> **Let op bij eerste keer openen op macOS (ongetekende open-source build):** open de `.dmg`, sleep **GuideSlide** naar **Programma's**, klik eenmalig met **Rechtsklik → Open** (of sta de app toe onder *Systeeminstellingen → Privacy en beveiliging*).

---

## Belangrijkste functies

- **100% Cross-Platform Uitwisselbaarheid (Windows ↔ macOS)**:
  - **`.guideslide`**: Deel een volledige, bewerkbare handleiding (alle dia's, screenshots, blur-vlakken, klikpunten, kaders en tips) tussen Windows en macOS — dubbelklik of sleep in het venster om direct verder te werken.
  - **`.gsconfig`**: Deel sjablonen, huisstijlkleuren, bedrijfslogo's en Word/PowerPoint-templates in één bestand tussen collega's op Windows en Mac.
- **Automatische Systeemtaal & 20 Talen**: Detecteert automatisch de taal van Windows of macOS (`Nederlands`, `English`, `Deutsch`, `Français`, `Español`, `Português`, `Italiano`, `Polski`, `Türkçe`, `Русский`, `Українська`, `العربية` met RTL, `हिन्दी`, `简体中文`, `日本語`, `한국어`, `Bahasa Indonesia`, `Tiếng Việt`, `Svenska`, `Dansk`) en stuurt zowel de interface als de lokale schrijfhulp aan.
- **Lokale Schrijfhulp (100% offline, geen cloud)**:
  - Ingebouwde **Qwen 2.5** taalmodellen (0.5B / 1.5B / 3B) in pure Rust (`candle`): **AVX2/SIMD** op Windows en **Apple Silicon Metal GPU** op macOS.
  - Automatische foto-herkenning en privacy-controle (IBAN / e-mail) via **Windows OCR** (Windows) en **Apple Vision Neural Engine** (macOS).
  - Herschrijf de hele handleiding, **alleen de huidige dia (~2–4 sec)**, of voer direct een foto-controle uit.
- **6 Lokale Exports (geen Office of FFmpeg nodig)**:
  1. **Word (`.docx`)** — Met eigen huisstijl-sjabloon (`.dotx`/`.docx`) of strakke standaardopmaak.
  2. **PDF (`.pdf`)** — Print- en mailklaar A4-document met voorblad, logo, tip-blokken en paginanummers.
  3. **PowerPoint (`.pptx`)** — 16:9 presentatie met bewerkbare klik-cirkels, knop-kaders (`Kader`) en tekstvakken.
  4. **Video (`.mp4`)** — Hardware-versnelde H.264 walkthrough (**Media Foundation** op Windows, **AVFoundation / Apple Media Engine** op macOS) in 720p, 1080p of 1440p.
  5. **Webpagina (`.html`)** — Zelfstandig bestand met Slide- & Lijstweergave, donkere modus en printstijl.
  6. **GuideSlide (`.guideslide`)** — Bewerkbaar bronpakket voor samenwerking tussen Windows en macOS.
- **Slimme Editor**: Dia- & Document-weergave, Smart Zoom, Focus/Klikpunt/Kader/Privacy-vervaging, foto vervangen of direct plakken vanaf klembord (`Ctrl+V` / `Cmd+Shift+V`), en slepen-en-neerzetten van bestanden.
- **Open-Source OTA-Updates**: Automatische SHA-256 geverifieerde updates rechtstreeks vanaf GitHub Releases op `chendo24/Guideslide`.

---

## Architectuur (Rust + Swift)

```
Guideslide/
├── src/                    # Gedeelde Rust core-library (`guideslide_core`) + Windows binary
│   ├── lib.rs / ffi.rs     # C-ABI bridge (`libguideslide_core.a`) voor macOS SwiftUI
│   ├── render.rs           # Parallelle pixel-renderer, Smart Zoom, blur, cirkels & kaders
│   ├── export/             # DOCX, PDF, PPTX, HTML & cross-platform MP4 frame-generator
│   ├── manual_bundle.rs    # Cross-platform `.guideslide` formaat (Windows <-> macOS)
│   ├── settings_bundle.rs  # Cross-platform `.gsconfig` sjabloonpakket
│   ├── local_llm.rs / ai.rs# Lokale Qwen 2.5 engine (SIMD CPU op Windows, Metal GPU op macOS)
│   ├── i18n.rs             # Automatische OS-taaldetectie + gedeelde 20-talen woordenlijst
│   ├── updater.rs          # Open-source SHA-256 geverifieerde OTA-updater
│   ├── capture/            # Windows UI Automation, hooks & DPI-aware screen capture
│   └── ui/                 # Windows WebView2 + Craft-geïnspireerde Studio UI
├── macos/                  # Native macOS 14+ Apple Silicon SwiftUI-app (SwiftPM)
│   ├── Package.swift       # Linkt direct met `libguideslide_core.a` + Apple frameworks
│   ├── Sources/CGuideSlide/# C-header & modulemap voor Rust FFI
│   ├── Sources/GuideSlideApp/ # SwiftUI Studio, ScreenCaptureKit, Vision OCR, AVAssetWriter
│   └── scripts/package_dmg.sh # Bouwt & verpakt `GuideSlide-<ver>-macOS-arm64.dmg`
└── installer/              # Windows Inno Setup 6 installer (`GuideSlide.iss`)
```

---

## Zelf bouwen vanuit broncode

### Windows (x64)

```powershell
# Unit tests uitvoeren
cargo test

# Geoptimaliseerde Windows-app bouwen
cargo build --release

# End-to-end export self-test (PDF, DOCX, PPTX, HTML, MP4)
.\target\release\guideslide.exe --test-exports .\voorbeeld-exports
```

### macOS Apple Silicon (M1/M2/M3/M4, macOS 14+)

Vereist Xcode Command Line Tools (`swift`) en Rust (`rustup target add aarch64-apple-darwin`).

```bash
# Rust core unit tests
cargo test --lib

# Bouw Rust core (met Metal GPU) + native SwiftUI GuideSlide.app + DMG
chmod +x macos/scripts/package_dmg.sh
./macos/scripts/package_dmg.sh
# Output: target/macos-dist/GuideSlide-0.6.0-macOS-arm64.dmg
```

---

## Licentie

Uitgebracht onder de [MIT-licentie](LICENSE).
