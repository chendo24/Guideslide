<p align="left">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="assets/guideslide-logo-dark.svg">
    <source media="(prefers-color-scheme: light)" srcset="assets/guideslide-logo.svg">
    <img alt="GuideSlide" src="assets/guideslide-logo.svg" height="44">
  </picture>
</p>

# GuideSlide (v0.7.4)

**Open-source, 100% lokale Windows 10/11 desktop-app (Microsoft Store MSIX & Standalone) om razendsnel duidelijke stap-voor-stap handleidingen te maken.**

Klik op **Nieuwe opname**, geef eenmalig toestemming, doorloop rustig je stappen en exporteer direct naar **Word (`.docx`)**, **PDF (`.pdf`)**, **bewerkbare PowerPoint (`.pptx`)**, **Video (`.mp4`)**, een losse **Webpagina (`.html`)** of een deelbaar **GuideSlide-bestand (`.guideslide`)**. Alles draait 100% lokaal op je eigen pc — zonder account, zonder cloud en zonder abonnement.

---

## Downloads (Windows 10/11 x64)

Download de nieuwste release direct vanaf [GitHub Releases](https://github.com/chendo24/Guideslide/releases/latest):

| Variant | Bestand | Omschrijving |
|---|---|---|
| **Microsoft Store (MSIX)** | `GuideSlide-0.7.4-x64.msix` | Officieel Windows MSIX-pakket (voor Microsoft Store / Partner Center & Intune — Microsoft ondertekent het pakket automatisch, geen SmartScreen-melding). |
| **Windows Installer** | `GuideSlide-Setup-0.7.4.exe` | Installatieprogramma zonder adminrechten, `.guideslide`/`.gsconfig` dubbelklik, schone de-installatie & automatische OTA-updates. |
| **Windows Portable** | `Guideslide.exe` | Losse single-file executable — geen installatie en geen losse `.dll`-bestanden. |

---

## Belangrijkste functies

- **Privacy & Expliciete Toestemming**:
  - Vraagt altijd eerst om uitdrukkelijke toestemming voordat scherm- of klikopname mag starten (opgeslagen lokaal en op elk moment intrekbaar in Instellingen).
  - Optionele **klik-only modus**: zet typen/sneltoetsen uit om helemaal geen toetsenbord-hook te gebruiken.
  - Wachtwoordvelden worden altijd automatisch overgeslagen en nooit opgeslagen; buiten een actieve opname kijkt GuideSlide nooit mee.
- **Microsoft Store (MSIX) Ready**:
  - Detecteert automatisch of de app via MSIX / Microsoft Store draait (`GetCurrentPackageFullName`), gebruikt veilige `%LOCALAPPDATA%`-opslag voor WebView2 & instellingen, en laat updates volledig over aan de Microsoft Store (Store Policy 10.2.5 compliant).
  - Bevat alle officiële Windows 11-schaal- en taakbalkiconen (`resources.pri`) én `.guideslide`/`.gsconfig`-bestandskoppelingen.
- **Automatische Systeemtaal & 20 Talen**: Detecteert automatisch de Windows-taal (`Nederlands`, `English`, `Deutsch`, `Français`, `Español`, `Português`, `Italiano`, `Polski`, `Türkçe`, `Русский`, `Українська`, `العربية` met RTL, `हिन्दी`, `简体中文`, `日本語`, `한국어`, `Bahasa Indonesia`, `Tiếng Việt`, `Svenska`, `Dansk`).
- **Lokale Schrijfhulp (100% offline, geen cloud)**:
  - Ingebouwde **Qwen 2.5** taalmodellen (0.5B / 1.5B / 3B) in pure Rust (`candle`, AVX2/SIMD CPU).
  - Automatische foto-herkenning en privacy-controle (IBAN / e-mail) via **Windows OCR**.
  - Herschrijf de hele handleiding, **alleen de huidige dia (~4 sec)**, of voer direct een foto-controle uit.
- **6 Lokale Exports (geen Office of FFmpeg nodig)**:
  1. **Word (`.docx`)** — Met eigen huisstijl-sjabloon (`.dotx`/`.docx`) of strakke standaardopmaak.
  2. **PDF (`.pdf`)** — Print- en mailklaar A4-document met voorblad, logo, tip-blokken en paginanummers.
  3. **PowerPoint (`.pptx`)** — 16:9 presentatie met bewerkbare klik-cirkels, knop-kaders (`Kader`) en tekstvakken.
  4. **Video (`.mp4`)** — Hardware-versnelde H.264 walkthrough (**Windows Media Foundation**) in 720p, 1080p of 1440p.
  5. **Webpagina (`.html`)** — Zelfstandig bestand met Slide- & Lijstweergave, donkere modus en printstijl.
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
│   ├── local_llm.rs / ai.rs# Lokale Qwen 2.5 engine (pure Rust SIMD)
│   ├── local_ocr.rs        # Windows OCR & privacy-controle
│   ├── manual_bundle.rs    # Deelbaar `.guideslide` formaat
│   ├── settings_bundle.rs  # Deelbaar `.gsconfig` sjabloonpakket
│   ├── i18n.rs             # Automatische Windows-taaldetectie + 20-talen woordenlijst
│   └── updater.rs          # MSIX Store-detectie + OTA-updater voor standalone versies
├── msix/                   # Microsoft Store MSIX manifest, visual assets & build-script
│   ├── AppxManifest.xml    # Win32 `runFullTrust` manifest + `.guideslide`/`.gsconfig` FTA
│   ├── Assets/             # 21 officiële Windows 11 Store/taakbalk-iconen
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
