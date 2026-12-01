<p align="left">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="assets/guideslide-logo-dark.svg">
    <source media="(prefers-color-scheme: light)" srcset="assets/guideslide-logo.svg">
    <img alt="GuideSlide" src="assets/guideslide-logo.svg" height="44">
  </picture>
</p>

# GuideSlide (v0.5.8)

**Eenvoudige, 100% lokale Windows-app om snel duidelijke handleidingen te maken.**

Klik op **Nieuwe opname**, voer je gewone stappen uit in elk Windows-programma en exporteer direct naar **Word (.docx)**, **PDF**, **bewerkbare PowerPoint (.pptx)**, **Video (.mp4)** of een losse **Webpagina (.html)**. Alles blijft op jouw eigen computer — zonder account, zonder cloud en zonder losse `.dll`-bestanden.

---

## Belangrijkste functies

- **Document-eerst werkruimte (Licht & Donker)**: Geïnspireerd op Craft — werk direct op de rustige witte pagina zelf met inline bewerkbare titels, uitleg en tips, een inklapbare warme zijbalk, schakelen tussen **Stap**- en **Document**-weergave, en een uitschuifbaar **Opties**-paneel zonder drukke formulierkolommen.
- **Compacte opnamebalk bovenaan het scherm (onzichtbaar op screenshots)**: Blijft tijdens het opnemen altijd zichtbaar voor jouw ogen bovenaan je scherm met live stapteller, pauze en stop, terwijl Windows de balk automatisch uit alle screenshots weglaat zodat de tabbladen en adresbalk erachter altijd volledig zichtbaar blijven.
- **Ingebouwde Bibliotheek**: Al je handleidingen worden automatisch bewaard in `Documenten\Guideslide-Projecten\`.
- **Ingebouwde Schrijfhulp met foto-lezer & foto-controle (100% op je eigen computer)**:
  - Bekijkt en controleert automatisch elke schermafbeelding via lokale Windows-tekstherkenning (~0,1 s per foto, 0 MB extra download): leest echte knop- en veldnamen direct van de foto en controleert op dubbele schermen, lege kliks, ontbrekende invoer en onvervaagde privacygevoelige gegevens (zoals IBAN of e-mailadressen).
  - Kies met één klik voor **Snel & licht (~400 MB)**, **Aanbevolen · Mooi Nederlands (~1 GB)** of **Extra slim & grondig (~1,9 GB)** — draait volledig binnen GuideSlide zelf (geen losse servers, geen account, geen Windows-beveiligingsmeldingen).
  - **Foto's controleren & snel netjes maken** werkt direct zonder iets te downloaden.
- **Huisstijl & Sjabloon Importeren**:
  - Importeer direct vanuit een **Word-sjabloon (`.dotx`, `.dotm`, `.docx`, `.docm`)**, **PowerPoint-sjabloon (`.potx`, `.potm`, `.pptx`, `.pptm`)**, **Office-thema (`.thmx`)**, **PDF** of **logo (`.png`, `.jpg`)**.
  - Haalt automatisch je **accentkleur, lettertype en bedrijfslogo** op, en laat je een actieve huisstijl met één klik weer verwijderen vanuit **Exporteren** of **Instellingen**.
  - Bij een **Word-sjabloon (`.dotx` / `.dotm` / `.docx`)** zet Guideslide het pakket netjes om naar een 100% ECMA-376 geldig `.docx`-bestand (zonder macro-conflicten) met behoud van jouw koptekst, voettekst, marges en briefpapier.
  - Bij een **PowerPoint-sjabloon (`.potx` / `.potm` / `.pptx`)** neemt Guideslide het thema (`theme1.xml`), de huisstijlkleuren, het lettertype en het logo automatisch mee in je `.pptx`-presentatie.
- **5 Lokale Exports met Kwaliteitskeuze (geen Office of FFmpeg nodig)**:
  1. **Word Document (`.docx`)** — Bewerkbaar Word-document (standaard of direct in jouw eigen `.docx` sjabloon).
  2. **PDF (`.pdf`)** — Strakke A4-handleiding met voorblad, geïmporteerd bedrijfslogo, tip-blokken en paginanummers.
  3. **PowerPoint (`.pptx`)** — ECMA-376 spec-compliant 16:9 presentatie met bewerkbare vormen voor klik-cirkels, knop-kaders en tekstvakken.
  4. **MP4 Video (`.mp4`)** — Native Windows Media Foundation H.264 walkthrough met keuze uit **720p HD**, **1080p Full HD (10 Mbps)**, **1080p Ultra 60fps (16 Mbps)** en **1440p 2K Haarscherp (20 Mbps)**.
  5. **Web Handleiding (`.html`)** — Zelfstandig deelbaar bestand met Slide-weergave, Alle-stappen overzicht, licht/donker thema en Print-modus.

---

## Direct gebruiken (Windows x64 Release)

- **Aanbevolen — Installatieprogramma (`GuideSlide-Setup-0.5.8.exe`)**: Installeert GuideSlide netjes in één map (standaard `%LOCALAPPDATA%\Programs\GuideSlide`, zonder beheerdersrechten), maakt snelkoppelingen aan en voegt GuideSlide toe aan **Windows Instellingen → Apps**. Bij het verwijderen ruimt GuideSlide automatisch alle overige bestanden op (instellingen, WebView2-cache, huisstijl-sjablonen en gedownloade AI-modellen) en geeft je de duidelijke keuze om je opgeslagen handleidingen in `Documenten\Guideslide-Projecten\` te **bewaren** of **ook te verwijderen**.
- **Portable (`Guideslide.exe`)**: Wil je niets installeren? Download dan de losse `Guideslide.exe` en dubbelklik om direct te starten — geen `.zip` en geen losse `.dll`-bestanden nodig.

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
