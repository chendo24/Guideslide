<p align="left">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="assets/guideslide-logo-dark.svg">
    <source media="(prefers-color-scheme: light)" srcset="assets/guideslide-logo.svg">
    <img alt="GuideSlide" src="assets/guideslide-logo.svg" height="44">
  </picture>
</p>

# GuideSlide (v0.4.0)

**100% lokale, supersnelle Windows handleiding-studio in Rust + native WebView2 UI.**

Maak strakke, stapsgewijze handleidingen door op **Opnemen** te klikken en je normale stappen uit te voeren in elke Windows-app (browser, Excel, ERP, desktop-software). GuideSlide legt kliks, typen en sneltoetsen automatisch vast met **Windows UI Automation**, slaat al je handleidingen op in een ingebouwde **Bibliotheek**, en exporteert volledig lokaal naar **Word (.docx)**, **PDF**, **bewerkbare PowerPoint (.pptx)**, **1080p/1440p H.264 MP4** en **Web Handleiding (.html)**.

---

## Belangrijkste functies

- **Craft-geïnspireerde Responsive Studio UI (Lichte & Donkere modus)**: Warme papier-en-inkt uitstraling, directe **Licht / Donker** schakelaar, werkt strak op elk schermformaat (van smal half-scherm tot 4K), drag-and-drop stappenlijst, 60fps interactief canvas (klikpunt verplaatsen & privacy blur tekenen) en **Alles wissen**.
- **Zwevende Opnamebalk Bovenaan het Scherm**: Verandert tijdens het opnemen in een compacte, altijd-zichtbare opnamebalk bovenaan het scherm (DPI-bestendig, versleepbaar, negeert kliks op zichzelf).
- **Ingebouwde Handleidingen Bibliotheek**: Alle handleidingen worden automatisch lokaal opgeslagen in `Documenten\Guideslide-Projecten\`.
- **100% Lokale AI & Lokale OCR (geen cloud-API's, geen externe .exe/.dll)**:
  - **Ingebouwde pure-Rust AI (`candle`)**: Draait **Qwen 2.5 0.5B (~398 MB)** of **Qwen 2.5 1.5B (~986 MB)** rechtstreeks binnen `Guideslide.exe` op één los `.gguf`-databestand — zonder losse `llama-server.exe` of `.dll`-bestanden en dus zonder Windows Smart App Control meldingen.
  - **Lokale Windows OCR (0 MB)**: Herkent knopteksten direct vanaf het screenshot met de ingebouwde Windows OCR-engine.
  - **Snel opschonen (0 MB offline)** werkt direct zonder download, en eigen lokale **Ollama (`localhost`)** wordt optioneel ondersteund.
- **Huisstijl & Sjabloon Importeren**:
  - Importeer direct vanuit een bestaand **Word (.docx)**, **PowerPoint (.pptx)**, **PDF (.pdf)** of **logo (.png/.jpg)**.
  - Haalt automatisch je **accentkleur, lettertype en bedrijfslogo** op.
  - Bij het importeren van een **Word-sjabloon (.docx)** injecteert Guideslide bij Word-export jouw volledige handleiding rechtstreeks in dat sjabloon — met 100% behoud van jouw eigen koptekst, voettekst, marges en briefpapier.
- **5 Lokale Exports met Kwaliteitskeuze (geen Office of FFmpeg nodig)**:
  1. **Word Document (`.docx`)** — Bewerkbaar Word-document (standaard of direct in jouw eigen `.docx` sjabloon).
  2. **PDF (`.pdf`)** — Strakke A4-handleiding met voorblad, geïmporteerd bedrijfslogo, tip-blokken en paginanummers.
  3. **PowerPoint (`.pptx`)** — ECMA-376 spec-compliant 16:9 presentatie met bewerkbare vormen voor klik-cirkels, knop-kaders en tekstvakken.
  4. **MP4 Video (`.mp4`)** — Native Windows Media Foundation H.264 walkthrough met keuze uit **720p HD**, **1080p Full HD (10 Mbps)**, **1080p Ultra 60fps (16 Mbps)** en **1440p 2K Haarscherp (20 Mbps)**.
  5. **Web Handleiding (`.html`)** — Zelfstandig deelbaar bestand met Slide-weergave, Alle-stappen overzicht, licht/donker thema en Print-modus.

---

## Direct gebruiken (Windows x64 Release)

Download **`Guideslide.exe`** onder **Releases** en dubbelklik om direct te starten — alles zit ingebouwd in één los bestand (geen `.zip` en geen losse `.dll`-bestanden nodig).

> Vereist Windows 10/11 (x64) met Microsoft Edge WebView2 Runtime (standaard aanwezig op Windows 11 en up-to-date Windows 10). Het optionele lokale AI-model (~398 MB) download je desgewenst met één klik vanuit de app zelf.

---

## Zelf bouwen vanuit broncode

Vereist Rust (`stable-x86_64-pc-windows-gnullvm` + LLVM-MinGW, of MSVC toolchain).

```powershell
# Start de geoptimaliseerde Windows-app
.\start-guideslide.ps1

# Of rechtstreeks bouwen (build.rs kopieert WebView2Loader.dll automatisch mee)
cargo build --release
# Output: target\release\guideslide.exe + target\release\WebView2Loader.dll

# Alle unit tests + end-to-end export self-test (PDF, DOCX, PPTX, MP4 1080p, HTML)
cargo test
.\target\release\guideslide.exe --test-exports .\voorbeeld-exports
```
