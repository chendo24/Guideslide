<p align="left">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="assets/guideslide-logo-dark.svg">
    <source media="(prefers-color-scheme: light)" srcset="assets/guideslide-logo.svg">
    <img alt="GuideSlide" src="assets/guideslide-logo.svg" height="44">
  </picture>
</p>

# GuideSlide (v0.9.1)

**Open-source, 100% lokale Windows 10/11 desktop-app (Microsoft Store MSIX & Standalone) om razendsnel verzorgde stap-voor-stap handleidingen te maken.**

Klik op **Nieuwe opname**, doorloop direct je stappen en exporteer naar **Word (`.docx`)**, **PDF (`.pdf`)**, **bewerkbare PowerPoint (`.pptx`)**, **Video (`.mp4`)**, een moderne **Webpagina (`.html`)** of een deelbaar **GuideSlide-bestand (`.guideslide`)**. Volledig lokaal op je pc — direct klaar na installatie, zonder account, zonder cloud en zonder abonnement.

<p align="center">
  <img src="docs/screenshots/01-editor-licht.png" alt="GuideSlide Dia-editor (lichte modus)" width="100%">
</p>

<details>
<summary><strong>Meer schermafbeeldingen bekijken (donkere modus & interactieve HTML-export)</strong></summary>
<br>
<p align="center">
  <img src="docs/screenshots/03-editor-donker.png" alt="GuideSlide Dia-editor (donkere modus)" width="100%">
</p>
<p align="center">
  <img src="docs/screenshots/05-html-export-licht.png" alt="GuideSlide interactieve HTML-export met bedrijfslogo" width="100%">
</p>
</details>

---

## Downloads (Windows 10/11 x64)

Installeer via de [Microsoft Store](https://apps.microsoft.com/detail/9PMJ09Q3B839) of download de nieuwste release direct vanaf [GitHub Releases](https://github.com/chendo24/Guideslide/releases/latest):

| Variant | Bestand | Omschrijving |
|---|---|---|
| **Microsoft Store (MSIX)** | `GuideSlide-0.9.1-x64.msix` | Officieel Windows MSIX-pakket (voor Microsoft Store / Partner Center & Intune — automatisch ondertekend door Microsoft, zonder SmartScreen-melding). |
| **Windows Installer** | `GuideSlide-Setup-0.9.1.exe` | Installatieprogramma zonder adminrechten, `.guideslide`/`.gsconfig` dubbelklik, schone de-installatie & automatische updates. |
| **Windows Portable** | `Guideslide.exe` | Losse single-file executable — geen installatie en geen losse `.dll`-bestanden. |

---

## Belangrijkste functies

- **Snelle Klik- & Windows-opname (100% lokaal)**:
  - Start met één klik een opname; GuideSlide leest kliklocaties, vensters, knopnamen en invoervelden rechtstreeks uit Windows UI Automation + DXGI/GDI `FrameRing`.
  - Optionele **klik-only modus**: schakel typen/sneltoetsen uit in Instellingen om alleen muisklikken vast te leggen.
  - Wachtwoordvelden worden altijd automatisch overgeslagen en nooit opgeslagen; buiten een actieve opname kijkt GuideSlide nooit mee.
- **Ingebouwde Windows OCR & Foto-controle**:
  - **1-klik Foto-controle**: herkent gemiste knopteksten via de ingebouwde Windows OCR-engine, detecteert dubbele klikken en waarschuwt bij zichtbare IBAN's of e-mailadressen.
  - **Knop herkennen per dia**: lees met 1 klik de knoptekst rond het klikpunt op de huidige screenshot (met volledige `Ctrl+Z` ondersteuning).
- **6 Lokale Exports met volledig sjabloon & bedrijfslogo (geen Office of FFmpeg nodig)**:
  1. **Word (`.docx`)** — Met eigen huisstijl-sjabloon (`.dotx`/`.docx`) en slim bijgesneden logo, of strakke standaardopmaak.
  2. **PDF (`.pdf`)** — Print- en mailklaar A4-document met voorblad, contrast-veilig bedrijfslogo, tip-blokken en paginanummers.
  3. **PowerPoint (`.pptx`)** — 16:9 presentatie met bewerkbare klik-cirkels, knop-kaders (`Kader`), tekstvakken en logo op voorblad, dia's en afsluiting.
  4. **Video (`.mp4`)** — Hardware-versnelde H.264 walkthrough (**Windows Media Foundation**) in 720p, 1080p of 1440p met professioneel logo-badge op intro, dia-balk en outro.
  5. **Webpagina (`.html`)** — Zelfstandig modern Craft-ontwerp met dia-overzicht, klik-om-te-zoomen lightbox, zoekfilter, donkere/lichte modus, adaptief logo, printstijl en een rotsvaste zwevende navigatiebalk die niet verspringt.
  6. **GuideSlide (`.guideslide`)** — Bewerkbaar bronpakket om met collega's verder te werken (en `.gsconfig` om sjablonen & huisstijl te delen).
- **Automatische Systeemtaal & 20 Talen**:
  - Detecteert automatisch de Windows-taal en zet opgenomen handleidingen direct om tussen 20 talen (`Nederlands`, `English`, `Deutsch`, `Français`, `Español`, `Português`, `Italiano`, `Polski`, `Türkçe`, `Русский`, `Українська`, `العربية` met RTL, `हिन्दी`, `简体中文`, `日本語`, `한국어`, `Bahasa Indonesia`, `Tiếng Việt`, `Svenska`, `Dansk`).
- **Microsoft Store (MSIX) Ready**:
  - Detecteert automatisch of de app via MSIX / Microsoft Store draait (`GetCurrentPackageFullName`), gebruikt veilige `%LOCALAPPDATA%`-opslag voor WebView2 & instellingen, en laat updates volledig over aan de Microsoft Store (Store Policy 10.2.5 compliant).
  - Bevat alle officiële Windows 11-schaal- en taakbalkiconen (`resources.pri`) én `.guideslide`/`.gsconfig`-bestandskoppelingen.

---

## Publiceren naar Microsoft Store (MSIX)

GitHub Actions bouwt bij elke `v*`-release automatisch een Microsoft Store-klare `.msix` via `MakePri.exe` + `MakeAppx.exe` met de gekoppelde Partner Center-identiteit (`Chendo.GuideSlide` / `Chendo`, Store ID `9PMJ09Q3B839`, [Microsoft Store](https://apps.microsoft.com/detail/9PMJ09Q3B839)).

- Optioneel te overschrijven via GitHub **Repository Variables** (`MSIX_IDENTITY_NAME`, `MSIX_PUBLISHER`, `MSIX_PUBLISHER_DISPLAY_NAME`).
- Privacybeleid voor Microsoft Store: [PRIVACY.md](PRIVACY.md).
- Upload `GuideSlide-<versie>-x64.msix` direct bij **Partner Center → Packages** (Microsoft ondertekent het pakket automatisch bij certificering).

---

## Architectuur

```
Guideslide/
├── src/                    # Rust core + Windows desktop binary (`guideslide`)
│   ├── capture/            # Windows UI Automation, hooks & DPI-aware screen capture
│   ├── export/             # DOCX, PDF, PPTX, HTML & Windows Media Foundation MP4
│   ├── ui/                 # Windows WebView2 Studio UI
│   ├── ai.rs               # Lokale foto-controle, taakbalk-afleiding & OCR-filters
│   ├── local_ocr.rs        # Windows OCR (knopherkenning & privacy-controle)
│   ├── manual_bundle.rs    # Deelbaar `.guideslide` formaat
│   ├── settings_bundle.rs  # Deelbaar `.gsconfig` sjabloonpakket
│   ├── i18n.rs             # Automatische Windows-taaldetectie + 20-talen woordenlijst
│   └── updater.rs          # MSIX Store-detectie + OTA-updater voor standalone versies
├── docs/screenshots/       # Actuele v0.9.1 UI- & exportvoorbeelden voor README
├── msix/                   # Microsoft Store MSIX manifest, visual assets & build-script
│   ├── AppxManifest.xml    # Win32 `runFullTrust` manifest + `.guideslide`/`.gsconfig` FTA
│   ├── Assets/             # 49 officiële Windows 11 Store/taakbalk-iconen
│   └── build-msix.ps1      # Bouwt & verifieert `GuideSlide-<ver>-x64.msix` (MakePri + MakeAppx)
└── installer/              # Windows Inno Setup 6 installer (`GuideSlide.iss`)
```

---

## Zelf bouwen vanuit broncode (Windows x64)

```powershell
# Unit tests uitvoeren
cargo test

# Geoptimaliseerde Windows-app bouwen
cargo build --release

# Microsoft Store MSIX bouwen (vereist Windows 10/11 SDK)
.\msix\build-msix.ps1 -ExePath .\target\release\guideslide.exe

# Of lokale test-MSIX bouwen om direct op Windows 11 te testen (Add-AppxPackage -AllowUnsigned)
.\msix\build-msix.ps1 -ExePath .\target\release\guideslide.exe -LocalUnsignedTest

# End-to-end export self-test (PDF, DOCX, PPTX, HTML, MP4)
.\target\release\guideslide.exe --test-exports .\voorbeeld-exports
```

---

## Licentie

Uitgebracht onder de [MIT-licentie](LICENSE).
