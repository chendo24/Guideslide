<p align="left">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="assets/guideslide-logo-dark.svg">
    <source media="(prefers-color-scheme: light)" srcset="assets/guideslide-logo.svg">
    <img alt="GuideSlide" src="assets/guideslide-logo.svg" height="44">
  </picture>
</p>

# GuideSlide (v0.9.1)

**Open-source, 100% lokale Windows 10/11 desktop-app (Microsoft Store MSIX & Standalone) om razendsnel duidelijke stap-voor-stap handleidingen te maken.**

Klik op **Nieuwe opname**, doorloop direct je stappen en exporteer naar **Word (`.docx`)**, **PDF (`.pdf`)**, **bewerkbare PowerPoint (`.pptx`)**, **Video (`.mp4`)**, een moderne **Webpagina (`.html`)** of een deelbaar **GuideSlide-bestand (`.guideslide`)**. Volledig zonder zware AI-downloads, zonder account, zonder cloud en zonder abonnement.

---

## Downloads (Windows 10/11 x64)

Download de nieuwste release direct vanaf [GitHub Releases](https://github.com/chendo24/Guideslide/releases/latest):

| Variant | Bestand | Omschrijving |
|---|---|---|
| **Microsoft Store (MSIX)** | `GuideSlide-0.9.1-x64.msix` | Officieel Windows MSIX-pakket (voor Microsoft Store / Partner Center & Intune — Microsoft ondertekent het pakket automatisch, geen SmartScreen-melding). |
| **Windows Installer** | `GuideSlide-Setup-0.9.1.exe` | Installatieprogramma zonder adminrechten, `.guideslide`/`.gsconfig` dubbelklik, schone de-installatie & automatische OTA-updates. |
| **Windows Portable** | `Guideslide.exe` | Losse single-file executable — geen installatie en geen losse `.dll`-bestanden. |

---

## Belangrijkste functies

- **Directe Klik- & Windows-opname (100% lokaal, zonder downloads)**:
  - Start direct met opnemen zonder extra toestemmingspopup; leest klikken, vensters, knopnamen en invoervelden rechtstreeks uit Windows UI Automation + DXGI/GDI `FrameRing`.
  - Optionele **klik-only modus**: zet typen/sneltoetsen uit in Instellingen om alleen muisklikken vast te leggen.
  - Wachtwoordvelden worden altijd automatisch overgeslagen en nooit opgeslagen; buiten een actieve opname kijkt GuideSlide nooit mee.
- **Ingebouwde Windows OCR & Foto-controle (0 MB downloads)**:
  - **1-klik Foto-controle**: herkent gemiste knopteksten via de ingebouwde Windows OCR-engine, detecteert dubbele klikken en waarschuwt bij zichtbare IBAN's of e-mailadressen.
  - **Knop herkennen per dia**: lees met 1 klik de knoptekst rond het klikpunt op de huidige screenshot (met volledige `Ctrl+Z` ondersteuning).
- **Microsoft Store (MSIX) Ready**:
  - Detecteert automatisch of de app via MSIX / Microsoft Store draait (`GetCurrentPackageFullName`), gebruikt veilige `%LOCALAPPDATA%`-opslag voor WebView2 & instellingen, en laat updates volledig over aan de Microsoft Store (Store Policy 10.2.5 compliant).
  - Bevat alle officiële Windows 11-schaal- en taakbalkiconen (`resources.pri`) én `.guideslide`/`.gsconfig`-bestandskoppelingen.
- **Automatische Systeemtaal & 20 Talen**: Detecteert automatisch de Windows-taal en zet opgenomen handleidingen direct om tussen 20 talen (`Nederlands`, `English`, `Deutsch`, `Français`, `Español`, `Português`, `Italiano`, `Polski`, `Türkçe`, `Русский`, `Українська`, `العربية` met RTL, `हिन्दी`, `简体中文`, `日本語`, `한국어`, `Bahasa Indonesia`, `Tiếng Việt`, `Svenska`, `Dansk`).
- **6 Lokale Exports met volledig sjabloon & bedrijfslogo (geen Office of FFmpeg nodig)**:
  1. **Word (`.docx`)** — Met eigen huisstijl-sjabloon (`.dotx`/`.docx`) en logo, of strakke standaardopmaak.
  2. **PDF (`.pdf`)** — Print- en mailklaar A4-document met voorblad, contrast-veilig bedrijfslogo, tip-blokken en paginanummers.
  3. **PowerPoint (`.pptx`)** — 16:9 presentatie met bewerkbare klik-cirkels, knop-kaders (`Kader`), tekstvakken en logo op voorblad, dia's en afsluiting.
  4. **Video (`.mp4`)** — Hardware-versnelde H.264 walkthrough (**Windows Media Foundation**) in 720p, 1080p of 1440p met professioneel logo-badge op intro, dia-balk en outro.
  5. **Webpagina (`.html`)** — Zelfstandig modern Craft-ontwerp met Slide- & Documentweergave, klik-om-te-zoomen lightbox, zoekfilter, donkere/lichte modus, adaptief logo en printstijl.
  6. **GuideSlide (`.guideslide`)** — Bewerkbaar bronpakket om met collega's verder te werken (en `.gsconfig` om sjablonen & huisstijl te delen).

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
