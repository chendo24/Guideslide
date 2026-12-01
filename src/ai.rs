use crate::local_llm;
use crate::local_ocr::{self, ScreenshotAnalysis};
use crate::model::{AiConfig, BuiltInModelPreset, NormRect, Project, Step, StepKind};
use serde::Deserialize;
use std::fs::{self, File};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::time::Duration;

pub use crate::local_llm::CANCELLED_ERR;

#[derive(Debug, Clone, Deserialize)]
pub struct AiPolishedStep {
    pub index: usize,
    pub title: String,
    pub description: String,
    #[serde(default)]
    pub tip: String,
    #[serde(default)]
    pub flagged_misclick: bool,
    #[serde(default)]
    pub check_note: String,
}

#[derive(Debug, Clone, Deserialize)]
pub struct AiPolishResult {
    pub title: Option<String>,
    pub subtitle: Option<String>,
    pub introduction: Option<String>,
    pub steps: Vec<AiPolishedStep>,
    #[serde(default)]
    pub photos_checked: usize,
    #[serde(default)]
    pub labels_from_photos: usize,
    #[serde(default)]
    pub warnings_found: usize,
}

#[derive(Debug, Clone, Deserialize)]
pub struct AiStepVisionResult {
    pub title: String,
    pub description: String,
    #[serde(default)]
    pub tip: String,
    #[serde(default)]
    pub detected_label: Option<String>,
    #[serde(default)]
    pub detected_rect: Option<NormRect>,
}

pub fn local_ai_dir() -> PathBuf {
    directories::ProjectDirs::from("nl", "Guideslide", "Guideslide")
        .map(|d| d.data_local_dir().join("local-ai"))
        .unwrap_or_else(|| PathBuf::from("local-ai"))
}

pub fn builtin_model_path(preset: BuiltInModelPreset) -> PathBuf {
    local_ai_dir().join("models").join(preset.filename())
}

/// Pure-Rust in-process writing assistant needs ONLY the single local language data file.
pub fn is_builtin_ai_installed(preset: BuiltInModelPreset) -> bool {
    builtin_model_path(preset).exists()
}

pub fn shutdown_builtin_ai() {
    local_llm::request_cancel();
    local_llm::unload_local_llm();
}

pub fn cancel_active_ai_task() {
    local_llm::request_cancel();
}

/// Removes any legacy v0.1–v0.3 external `local-ai\bin\` executables/DLLs and old slow Q4_K_M
/// model files so disk space stays clean and Windows Security never complains.
pub fn cleanup_legacy_llama_binaries() {
    let legacy_bin = local_ai_dir().join("bin");
    if legacy_bin.exists() {
        let _ = fs::remove_dir_all(&legacy_bin);
    }
    let legacy_zip = local_ai_dir().join("llama-engine.zip");
    if legacy_zip.exists() {
        let _ = fs::remove_file(&legacy_zip);
    }
    let models_dir = local_ai_dir().join("models");
    for old in [
        "Qwen2.5-0.5B-Instruct-Q4_K_M.gguf",
        "Qwen2.5-1.5B-Instruct-Q4_K_M.gguf",
    ] {
        let p = models_dir.join(old);
        if p.exists() {
            let _ = fs::remove_file(p);
        }
    }
}

/// One-click downloader for the built-in local writing assistant.
/// Downloads only a single data file (never external `.exe` or `.dll` files) and supports instant cancel.
pub fn install_builtin_ai(
    preset: BuiltInModelPreset,
    mut on_progress: impl FnMut(f32, String),
) -> Result<(), String> {
    local_llm::reset_cancel_flag();
    cleanup_legacy_llama_binaries();

    let models_dir = local_ai_dir().join("models");
    fs::create_dir_all(&models_dir).map_err(|_| {
        "Kon de map voor de schrijfhulp niet aanmaken op je computer.".to_string()
    })?;

    let model_dest = builtin_model_path(preset);
    if !model_dest.exists() {
        let agent = build_http_agent(Duration::from_secs(900));
        let tmp_dest = model_dest.with_extension("gguf.part");
        let res = download_file_with_progress(
            &agent,
            preset.download_url(),
            &tmp_dest,
            0.02,
            0.98,
            &mut on_progress,
        );
        if let Err(e) = res {
            let _ = fs::remove_file(&tmp_dest);
            return Err(e);
        }
        fs::rename(&tmp_dest, &model_dest)
            .map_err(|_| "Kon de gedownloade schrijfhulp niet opslaan.".to_string())?;
    }

    on_progress(
        1.0,
        "De schrijfhulp is gedownload en klaar voor gebruik!".to_string(),
    );
    Ok(())
}

fn download_file_with_progress(
    agent: &ureq::Agent,
    url: &str,
    dest: &Path,
    p_start: f32,
    p_end: f32,
    on_progress: &mut impl FnMut(f32, String),
) -> Result<(), String> {
    if local_llm::is_cancelled() {
        return Err(CANCELLED_ERR.to_string());
    }

    let resp = agent
        .get(url)
        .set("User-Agent", "GuideSlide/0.5")
        .call()
        .map_err(|_| {
            "Het downloaden is niet gelukt. Controleer even je internetverbinding en probeer het opnieuw."
                .to_string()
        })?;

    let total_bytes: Option<u64> = resp
        .header("Content-Length")
        .and_then(|s| s.parse::<u64>().ok());

    let mut reader = resp.into_reader();
    let mut file = File::create(dest)
        .map_err(|_| "Kon het bestand niet opslaan op je computer.".to_string())?;

    let mut buf = [0u8; 64 * 1024];
    let mut downloaded: u64 = 0;
    let mut last_report: u64 = 0;

    loop {
        if local_llm::is_cancelled() {
            return Err(CANCELLED_ERR.to_string());
        }
        let n = reader.read(&mut buf).map_err(|_| {
            "De download werd onderbroken. Probeer het nog een keer.".to_string()
        })?;
        if n == 0 {
            break;
        }
        file.write_all(&buf[..n]).map_err(|_| {
            "Kon niet verder opslaan — controleer of je genoeg schijfruimte hebt.".to_string()
        })?;
        downloaded += n as u64;

        if downloaded.saturating_sub(last_report) >= 512 * 1024 {
            last_report = downloaded;
            let mb = downloaded as f64 / (1024.0 * 1024.0);
            let (frac, msg) = if let Some(tot) = total_bytes.filter(|&t| t > 0) {
                let tot_mb = tot as f64 / (1024.0 * 1024.0);
                let f = (downloaded as f32 / tot as f32).clamp(0.0, 1.0);
                (
                    p_start + f * (p_end - p_start),
                    format!(
                        "Schrijfhulp downloaden: {mb:.0} van {tot_mb:.0} MB ({:.0}%)",
                        f * 100.0
                    ),
                )
            } else {
                (
                    (p_start + p_end) * 0.5,
                    format!("Schrijfhulp downloaden: {mb:.0} MB…"),
                )
            };
            on_progress(frac, msg);
        }
    }

    file.flush().map_err(|e| e.to_string())?;
    Ok(())
}

fn build_http_agent(timeout: Duration) -> ureq::Agent {
    let mut builder = ureq::AgentBuilder::new().timeout(timeout);
    if let Ok(tls) = native_tls::TlsConnector::new() {
        builder = builder.tls_connector(std::sync::Arc::new(tls));
    }
    builder.build()
}

fn smart_contextual_tip(step: &Step, eff_label: &str) -> String {
    if !step.tip.trim().is_empty() {
        return step.tip.trim().to_string();
    }
    let lbl_low = eff_label.to_lowercase();
    if step.ui_info.is_password || step.mask_typed_text {
        "Vul hier je eigen gegevens in; de invoer is om privacyredenen verborgen.".to_string()
    } else if step.kind == StepKind::DoubleClick {
        "Klik twee keer snel achter elkaar met de linkermuisknop.".to_string()
    } else if step.kind == StepKind::RightClick {
        "Gebruik de rechtermuisknop om het keuzemenu te openen.".to_string()
    } else if step.kind == StepKind::TypeText {
        if lbl_low.contains("zoek") {
            "Druk na het typen op Enter of kies direct een suggestie uit de lijst.".to_string()
        } else if lbl_low.contains("adresbalk") {
            "Druk na het typen op Enter om direct naar de website te gaan.".to_string()
        } else {
            "Controleer je invoer en druk op Enter of ga door naar het volgende veld.".to_string()
        }
    } else if step.kind == StepKind::LeftClick && step.ui_info.control_type == "CheckBox" {
        "Controleer of het vinkje aanstaat voordat je verdergaat.".to_string()
    } else if step.kind == StepKind::LeftClick
        && (lbl_low.contains("versturen")
            || lbl_low.contains("verzenden")
            || lbl_low.contains("opslaan")
            || lbl_low.contains("bevestigen")
            || lbl_low.contains("verwijderen")
            || lbl_low.contains("betalen"))
    {
        "Controleer eerst even of alle ingevulde gegevens kloppen voordat je bevestigt.".to_string()
    } else {
        String::new()
    }
}

/// Resolves the most accurate UI button/field label by combining Windows UI Automation with
/// real text read directly from the step's screenshot via Windows OCR.
/// Returns `(resolved_label, came_from_photo_ocr)`.
fn resolve_effective_label(step: &Step, analysis: &ScreenshotAnalysis) -> (String, bool) {
    let raw_uia = step.ui_info.name.trim();
    let cleaned_uia = local_ocr::clean_ui_label(raw_uia);
    let uia_weak = local_ocr::is_weak_or_noisy_ui_label(raw_uia);

    match step.kind {
        StepKind::TypeText => {
            if let Some(ref field_lbl) = analysis.input_field_label {
                let clean_ocr = local_ocr::clean_ui_label(field_lbl);
                if !clean_ocr.is_empty() && (uia_weak || cleaned_uia.is_empty()) {
                    return (clean_ocr, true);
                }
            }
            if !cleaned_uia.is_empty() && !uia_weak {
                return (cleaned_uia, false);
            }
            // Helpful browser address/search bar recognition when UIA said "Google" or empty
            if let Some(typed) = step.typed_text.as_deref().map(str::trim) {
                if typed.contains(".nl") || typed.contains(".com") || typed.contains("http") {
                    return ("adresbalk".to_string(), false);
                }
            }
            if analysis
                .screen_headings
                .iter()
                .any(|h| h.eq_ignore_ascii_case("Google"))
                || raw_uia.eq_ignore_ascii_case("Google")
            {
                return ("zoekveld van Google".to_string(), analysis.ocr_available);
            }
            (cleaned_uia, false)
        }
        StepKind::LeftClick | StepKind::RightClick | StepKind::DoubleClick => {
            if let Some(ref ocr_lbl) = analysis.clicked_label {
                let clean_ocr = local_ocr::clean_ui_label(ocr_lbl);
                if !clean_ocr.is_empty() && clean_ocr.chars().count() <= 46 {
                    // Prefer screenshot OCR when UIA was empty/noisy OR when OCR directly hit the click point
                    if uia_weak
                        || cleaned_uia.is_empty()
                        || (analysis.clicked_label_exact
                            && !clean_ocr.eq_ignore_ascii_case(&cleaned_uia)
                            && cleaned_uia.chars().count() > 28)
                    {
                        return (clean_ocr, true);
                    }
                }
            }
            (cleaned_uia, false)
        }
        _ => (cleaned_uia, false),
    }
}

/// Checks whether the step's current description is still GuideSlide's default auto-generated
/// template (so we do NOT feed boilerplate back into the LLM for it to parrot).
fn is_auto_generated_description(step: &Step) -> bool {
    let cur = step.description.trim();
    if cur.is_empty() {
        return true;
    }
    let (_, auto_desc) = Step::build_auto_text_nl(
        step.kind,
        &step.ui_info,
        step.typed_text.as_deref(),
        step.mask_typed_text,
    );
    if cur.eq_ignore_ascii_case(auto_desc.trim()) {
        return true;
    }
    let low = cur.to_lowercase();
    low.starts_with("klik op '") && (low.ends_with("om door te gaan.") || low.ends_with("om deze actie uit te voeren."))
        || low.starts_with("klik op de gemarkeerde plek")
        || low.starts_with("typ '") && low.contains(" in het ")
        || low.starts_with("gebruik de sneltoets ")
        || low.starts_with("dubbelklik op '") && low.ends_with("om dit te openen.")
}

fn format_typed_for_prompt(step: &Step) -> Option<String> {
    let raw = step.typed_text.as_deref()?.trim();
    if raw.is_empty() {
        return None;
    }
    if step.mask_typed_text || step.ui_info.is_password {
        Some("[verborgen gegevens]".to_string())
    } else {
        Some(raw.to_string())
    }
}

/// Instant built-in Dutch polisher + full local screenshot check — works immediately without any download.
pub fn smart_offline_polish(project: &Project, project_dir: &Path) -> AiPolishResult {
    let analyses = local_ocr::analyze_project_screenshots(project, project_dir, |_, _| {});
    build_offline_polish_from_analyses(project, &analyses)
}

fn build_offline_polish_from_analyses(
    project: &Project,
    analyses: &[ScreenshotAnalysis],
) -> AiPolishResult {
    let mut apps: Vec<String> = Vec::new();
    for s in &project.steps {
        let a = s.ui_info.app_name.trim();
        if !a.is_empty() && !apps.iter().any(|x| x.eq_ignore_ascii_case(a)) {
            apps.push(a.to_string());
        }
    }

    let primary_app = apps
        .first()
        .cloned()
        .unwrap_or_else(|| "het programma".to_string());

    let mut resolved_labels: Vec<(String, bool)> = Vec::with_capacity(project.steps.len());
    for (i, step) in project.steps.iter().enumerate() {
        let an = analyses.get(i).cloned().unwrap_or_default();
        resolved_labels.push(resolve_effective_label(step, &an));
    }

    let photos_checked = analyses.iter().filter(|a| a.photo_checked).count();
    let labels_from_photos = resolved_labels.iter().filter(|(_, from_ocr)| *from_ocr).count();
    let warnings_found = analyses
        .iter()
        .filter(|a| a.should_flag || !a.check_warning.is_empty())
        .count();

    let intro = if apps.len() > 1 {
        format!(
            "In deze handleiding doorloop je in {} duidelijke stappen het volledige proces in {}. Volg steeds de genummerde aanwijzingen op het scherm.",
            project.steps.len(),
            apps.join(" en ")
        )
    } else {
        format!(
            "In deze handleiding zie je in {} overzichtelijke stappen hoe je deze taak stap voor stap uitvoert in {}. Volg de aanwijzingen bij elke afbeelding.",
            project.steps.len(),
            primary_app
        )
    };

    let mut polished = Vec::with_capacity(project.steps.len());
    for (i, step) in project.steps.iter().enumerate() {
        let an = analyses.get(i).cloned().unwrap_or_default();
        let next_heading = analyses
            .get(i + 1)
            .and_then(|na| na.screen_headings.first())
            .filter(|nh| {
                an.screen_headings
                    .first()
                    .map_or(true, |cur| !cur.eq_ignore_ascii_case(nh))
            })
            .cloned();
        let (eff_label, from_photo) = &resolved_labels[i];

        let app_in = if step.ui_info.app_name.trim().is_empty() {
            String::new()
        } else {
            format!(" in {}", step.ui_info.app_name.trim())
        };
        let next_clause = next_heading
            .as_deref()
            .map(|h| format!(" zodat '{h}' verschijnt"))
            .unwrap_or_else(|| " om naar de volgende stap te gaan".to_string());

        let (mut title, mut desc) = match step.kind {
            StepKind::LeftClick => {
                if !eff_label.is_empty() {
                    let t = format!("Klik op '{eff_label}'");
                    let d = format!(
                        "Klik op '{eff_label}'{app_in}{next_clause}."
                    );
                    (t, d)
                } else {
                    (
                        step.title.trim().to_string(),
                        format!(
                            "Klik op de gemarkeerde plek op het scherm{app_in}{next_clause}."
                        ),
                    )
                }
            }
            StepKind::DoubleClick => {
                if !eff_label.is_empty() {
                    (
                        format!("Open '{eff_label}'"),
                        format!("Dubbelklik op '{eff_label}'{app_in} om dit te openen."),
                    )
                } else {
                    (
                        "Open het geselecteerde onderdeel".to_string(),
                        format!("Dubbelklik op de gemarkeerde plek{app_in} om dit te openen."),
                    )
                }
            }
            StepKind::RightClick => {
                if !eff_label.is_empty() {
                    (
                        format!("Open het menu bij '{eff_label}'"),
                        format!(
                            "Klik met de rechtermuisknop op '{eff_label}'{app_in} om de beschikbare opties te tonen."
                        ),
                    )
                } else {
                    (
                        "Open het contextmenu".to_string(),
                        format!(
                            "Klik met de rechtermuisknop op de gemarkeerde plek{app_in} om het keuzemenu te openen."
                        ),
                    )
                }
            }
            StepKind::TypeText => {
                let typed = format_typed_for_prompt(step);
                let field_phrase = if !eff_label.is_empty() {
                    if eff_label.to_lowercase().starts_with("adresbalk")
                        || eff_label.to_lowercase().starts_with("zoekveld")
                    {
                        format!("de {eff_label}")
                    } else {
                        format!("het veld '{eff_label}'")
                    }
                } else {
                    "het invoerveld".to_string()
                };
                if step.mask_typed_text || step.ui_info.is_password {
                    (
                        format!(
                            "Vul {} in",
                            if !eff_label.is_empty() {
                                format!("'{eff_label}'")
                            } else {
                                "je gegevens".to_string()
                            }
                        ),
                        format!(
                            "Vul je eigen gegevens in bij {field_phrase}{app_in} en ga daarna verder."
                        ),
                    )
                } else if let Some(t) = typed {
                    (
                        if eff_label.to_lowercase().contains("zoek") {
                            format!("Zoek op '{t}'")
                        } else if eff_label.to_lowercase().contains("adresbalk") {
                            format!("Ga naar '{t}'")
                        } else if !eff_label.is_empty() {
                            format!("Vul '{eff_label}' in")
                        } else {
                            format!("Typ '{t}'")
                        },
                        format!(
                            "Typ '{t}' in {field_phrase}{app_in} en bevestig met Enter{next_clause}."
                        ),
                    )
                } else {
                    (
                        format!("Vul {field_phrase} in"),
                        format!("Vul de gewenste gegevens in bij {field_phrase}{app_in}."),
                    )
                }
            }
            StepKind::Shortcut => {
                let k = format_typed_for_prompt(step).unwrap_or_else(|| "de sneltoets".to_string());
                (
                    format!("Gebruik {k}"),
                    format!("Druk op {k} op je toetsenbord{app_in}{next_clause}."),
                )
            }
            StepKind::ManualNote => (step.title.trim().to_string(), step.description.trim().to_string()),
        };

        // Keep genuine user-written prose when the label wasn't newly rescued from OCR
        if !from_photo && !is_auto_generated_description(step) && !step.description.trim().is_empty() {
            desc = step.description.trim().to_string();
        }
        if !desc.ends_with('.') && !desc.ends_with('!') && !desc.ends_with('?') && !desc.is_empty() {
            desc.push('.');
        }
        if let Some(first) = title.chars().next() {
            let rest: String = title.chars().skip(1).collect();
            title = format!("{}{}", first.to_uppercase(), rest);
        }

        polished.push(AiPolishedStep {
            index: i,
            title,
            description: desc,
            tip: smart_contextual_tip(step, eff_label),
            flagged_misclick: an.should_flag,
            check_note: an.check_warning,
        });
    }

    AiPolishResult {
        title: if project.title.trim().is_empty()
            || project.title == "Nieuwe handleiding"
            || project.title == "Nieuwe opname"
        {
            Some(format!("Handleiding: werken met {primary_app}"))
        } else {
            None
        },
        subtitle: Some(format!(
            "Stapsgewijze werkinstructie ({} stappen)",
            project.steps.len()
        )),
        introduction: Some(intro),
        steps: polished,
        photos_checked,
        labels_from_photos,
        warnings_found,
    }
}

/// Convenience wrapper without progress reporting.
#[allow(dead_code)]
pub fn polish_project_with_ai(
    project: &Project,
    project_dir: &Path,
    cfg: &AiConfig,
) -> Result<AiPolishResult, String> {
    polish_project_with_ai_with_progress(project, project_dir, cfg, |_, _| {})
}

/// Screenshot-aware, story-aware, 100% local Dutch rewriting & visual quality audit.
/// 1. Reads and checks EVERY screenshot via Windows OCR + pixel verification (~0.1s/photo).
/// 2. Feeds the local LLM the real visible text, screen headings, previous step, and next screen
///    — WITHOUT feeding boilerplate auto-text to parrot — so titles, explanations, and tips are
///    genuinely rewritten, specific, and helpful.
pub fn polish_project_with_ai_with_progress(
    project: &Project,
    project_dir: &Path,
    cfg: &AiConfig,
    mut on_progress: impl FnMut(f32, String),
) -> Result<AiPolishResult, String> {
    if project.steps.is_empty() {
        return Err(
            "Voeg eerst minstens één stap toe voordat je de teksten laat verbeteren.".to_string(),
        );
    }

    local_llm::reset_cancel_flag();
    cleanup_legacy_llama_binaries();
    let model_path = builtin_model_path(cfg.builtin_preset);
    if !model_path.exists() {
        return Err(
            "Download eerst eenmalig de schrijfhulp via 'Schrijfhulp' rechtsboven.".to_string(),
        );
    }

    // Phase 1: Inspect & check every screenshot locally (OCR + visual quality checks)
    let total_steps = project.steps.len();
    on_progress(0.03, "Foto's bekijken en controleren…".to_string());
    let analyses = local_ocr::analyze_project_screenshots(project, project_dir, |idx, tot| {
        let frac = 0.03 + 0.13 * (idx as f32 / tot.max(1) as f32);
        on_progress(
            frac,
            format!("Foto {} van {} bekijken en controleren…", idx + 1, tot),
        );
    });
    if local_llm::is_cancelled() {
        return Err(CANCELLED_ERR.to_string());
    }

    on_progress(0.17, "Lokale schrijfhulp opstarten…".to_string());
    local_llm::ensure_model_loaded(cfg.builtin_preset, &model_path)?;
    if local_llm::is_cancelled() {
        return Err(CANCELLED_ERR.to_string());
    }

    let baseline = build_offline_polish_from_analyses(project, &analyses);

    let resolved_labels: Vec<(String, bool)> = project
        .steps
        .iter()
        .enumerate()
        .map(|(i, s)| resolve_effective_label(s, &analyses[i]))
        .collect();

    let step_sys = format!(
        "Je bent een Nederlandse handleidingschrijver ({}). \
Herschrijf de stap in vlot, foutloos Nederlands (gebiedende wijs zoals 'Open...', 'Vul ... in', nooit 'Je zult' of 'De gebruiker'). \
- Titel: korte actieve titel van 3 tot 6 woorden over de actie (niet alleen de schermnaam, geen punt, geen hoofdletters). \
- Uitleg: 1 tot 2 duidelijke zinnen over wat je doet en wat er gebeurt. Gebruik de exacte knop- of veldnaam. Verzin niets. Geen HTML. \
Antwoord alleen met:\nTitel: ...\nUitleg: ...",
        cfg.tone.trim()
    );

    let mut polished_steps = Vec::with_capacity(total_steps);
    let step_timeout = match cfg.builtin_preset {
        BuiltInModelPreset::Qwen3B => Duration::from_secs(75),
        BuiltInModelPreset::Qwen15B => Duration::from_secs(40),
        BuiltInModelPreset::Qwen05B => Duration::from_secs(28),
    };

    for (i, step) in project.steps.iter().enumerate() {
        if local_llm::is_cancelled() {
            return Err(CANCELLED_ERR.to_string());
        }

        let frac_start = 0.20 + 0.66 * (i as f32 / total_steps as f32);
        let frac_span = 0.66 / total_steps as f32;
        let label_msg = format!("Stap {} van {} herschrijven…", i + 1, total_steps);
        on_progress(frac_start, label_msg.clone());

        let an = &analyses[i];
        let (eff_label, _from_photo) = &resolved_labels[i];
        let app = step.ui_info.app_name.trim();
        let typed_shown = format_typed_for_prompt(step);

        // Put the concrete ACTION first so small models derive Titel from the ACTION (never copying a repeated screen heading!)
        let mut lines: Vec<String> = Vec::with_capacity(5);
        let cur_screen = an
            .screen_headings
            .first()
            .cloned()
            .or_else(|| {
                let wt = step.ui_info.window_title.trim();
                (!wt.is_empty()).then(|| wt.to_string())
            });

        let action_fact = match step.kind {
            StepKind::LeftClick => {
                if !eff_label.is_empty() {
                    format!("Klik op '{eff_label}'")
                } else {
                    "Klik op de gemarkeerde plek op het scherm".to_string()
                }
            }
            StepKind::RightClick => {
                if !eff_label.is_empty() {
                    format!("Klik met de rechtermuisknop op '{eff_label}'")
                } else {
                    "Klik met de rechtermuisknop op de gemarkeerde plek".to_string()
                }
            }
            StepKind::DoubleClick => {
                if !eff_label.is_empty() {
                    format!("Dubbelklik op '{eff_label}'")
                } else {
                    "Dubbelklik op de gemarkeerde plek".to_string()
                }
            }
            StepKind::TypeText => match (eff_label.is_empty(), typed_shown.as_deref()) {
                (false, Some(t)) => format!("Typ '{t}' in het veld '{eff_label}'"),
                (false, None) => format!("Vul het veld '{eff_label}' in"),
                (true, Some(t)) => format!("Typ '{t}' in het invoerveld"),
                (true, None) => "Vul tekst in het invoerveld in".to_string(),
            },
            StepKind::Shortcut => {
                let k = typed_shown.as_deref().unwrap_or("een sneltoets");
                format!("Druk op sneltoets {k}")
            }
            StepKind::ManualNote => format!("Toelichting: {}", step.title.trim()),
        };
        lines.push(format!("Actie: {action_fact}"));

        match (cur_screen.as_deref(), app.is_empty()) {
            (Some(scr), false) if !scr.eq_ignore_ascii_case(app) => {
                lines.push(format!("Huidig scherm: {scr} (in {app})"));
            }
            (Some(scr), _) => {
                lines.push(format!("Huidig scherm: {scr}"));
            }
            (None, false) => {
                lines.push(format!("Programma: {app}"));
            }
            (None, true) => {}
        }

        // Only mention the next screen heading if the screen actually transitioned to a NEW page/dialog
        if let Some(next_scr) = analyses
            .get(i + 1)
            .and_then(|na| na.screen_headings.first())
            .filter(|nh| cur_screen.as_deref().map_or(true, |cur| !cur.eq_ignore_ascii_case(nh)))
        {
            lines.push(format!("Gevolg op volgende foto: het scherm '{next_scr}' opent"));
        }

        if !is_auto_generated_description(step) {
            lines.push(format!("Extra toelichting: {}", step.description.trim()));
        }

        let user_prompt = lines.join("\n");

        let raw_step = local_llm::run_inprocess_qwen_chat_streaming(
            cfg.builtin_preset,
            &model_path,
            &step_sys,
            &user_prompt,
            "Titel:",
            90,
            step_timeout,
            has_complete_step_lines,
            |sub| {
                on_progress((frac_start + sub * frac_span).min(0.86), label_msg.clone());
            },
        )?;

        let (ai_title, ai_desc, ai_tip) = parse_step_lines(&raw_step);
        let fallback = &baseline.steps[i];

        let final_title = ai_title
            .filter(|t| {
                is_valid_dutch_output(t, 4)
                    && t.chars().count() <= 68
                    && !is_mostly_uppercase(t)
                    && !t.eq_ignore_ascii_case(project.title.trim())
                    && cur_screen
                        .as_deref()
                        .map_or(true, |scr| !t.eq_ignore_ascii_case(scr.trim()))
            })
            .unwrap_or_else(|| fallback.title.clone());
        let mut final_desc = ai_desc
            .filter(|d| {
                is_valid_dutch_output(d, 18)
                    && description_matches_action(d, eff_label, typed_shown.as_deref())
            })
            .unwrap_or_else(|| fallback.description.clone());
        if !final_desc.is_empty()
            && !final_desc.ends_with('.')
            && !final_desc.ends_with('!')
            && !final_desc.ends_with('?')
        {
            final_desc.push('.');
        }

        let final_tip = if !step.tip.trim().is_empty() {
            step.tip.trim().to_string()
        } else if cfg.builtin_preset == BuiltInModelPreset::Qwen3B {
            ai_tip
                .filter(|t| is_valid_tip_output(t, &final_desc))
                .map(ensure_sentence_end)
                .unwrap_or_else(|| smart_contextual_tip(step, eff_label))
        } else {
            smart_contextual_tip(step, eff_label)
        };

        polished_steps.push(AiPolishedStep {
            index: i,
            title: final_title,
            description: final_desc,
            tip: final_tip,
            flagged_misclick: an.should_flag,
            check_note: an.check_warning.clone(),
        });
    }

    if local_llm::is_cancelled() {
        return Err(CANCELLED_ERR.to_string());
    }

    // Phase 3: Cover summary strictly grounded in the rewritten steps (zero fiction)
    let cover_label = "Voorblad en inleiding schrijven…".to_string();
    on_progress(0.88, cover_label.clone());

    let step_summary: String = polished_steps
        .iter()
        .take(10)
        .enumerate()
        .map(|(i, s)| format!("{}. {}", i + 1, s.title))
        .collect::<Vec<_>>()
        .join("; ");

    let keep_existing_title = !project.title.trim().is_empty()
        && project.title.trim() != "Nieuwe handleiding"
        && project.title.trim() != "Nieuwe opname";

    let (cover_sys, cover_prefix) = if keep_existing_title {
        (
            "Je bent een Nederlandse handleidingschrijver. Vat uitsluitend het onderwerp en de gegeven stappen samen zonder nieuwe details of aantallen te verzinnen. Geen HTML. Geef alleen deze twee regels:\nOndertitel: korte ondertitel (max 6 woorden)\nInleiding: één heldere Nederlandse zin die begint met 'In deze handleiding'.",
            "Ondertitel:",
        )
    } else {
        (
            "Je bent een Nederlandse handleidingschrijver. Vat uitsluitend de gegeven stappen samen zonder nieuwe details te verzinnen. Geen HTML. Geef alleen deze drie regels:\nTitel: korte titel\nOndertitel: korte ondertitel (max 6 woorden)\nInleiding: één heldere Nederlandse zin die begint met 'In deze handleiding'.",
            "Titel:",
        )
    };
    let cover_user = format!(
        "Onderwerp: '{}'. Stappen: {}",
        project.title.trim(),
        step_summary
    );

    let cover_raw = local_llm::run_inprocess_qwen_chat_streaming(
        cfg.builtin_preset,
        &model_path,
        cover_sys,
        &cover_user,
        cover_prefix,
        74,
        step_timeout,
        has_complete_cover_lines,
        |sub| {
            on_progress((0.88 + sub * 0.11).min(0.99), cover_label.clone());
        },
    )?;

    let (cov_title, cov_sub, cov_intro) = parse_cover_lines(&cover_raw);

    let final_title = if keep_existing_title {
        None
    } else {
        cov_title
            .filter(|t| is_valid_dutch_output(t, 4) && t.chars().count() <= 72)
            .or(baseline.title)
    };
    let final_sub = cov_sub
        .filter(|s| {
            is_valid_dutch_output(s, 6)
                && s.chars().count() <= 92
                && !s.eq_ignore_ascii_case(project.title.trim())
        })
        .or(baseline.subtitle);
    let final_intro = cov_intro
        .filter(|s| is_valid_dutch_output(s, 20) && !s.contains("'+ "))
        .map(ensure_sentence_end)
        .or(baseline.introduction);

    on_progress(1.0, "Foto's gecontroleerd en teksten verbeterd!".to_string());

    Ok(AiPolishResult {
        title: final_title,
        subtitle: final_sub,
        introduction: final_intro,
        steps: polished_steps,
        photos_checked: baseline.photos_checked,
        labels_from_photos: baseline.labels_from_photos,
        warnings_found: baseline.warnings_found,
    })
}

fn is_mostly_uppercase(s: &str) -> bool {
    let letters: Vec<char> = s.chars().filter(|c| c.is_alphabetic()).collect();
    if letters.len() < 5 {
        return false;
    }
    let upper = letters.iter().filter(|c| c.is_uppercase()).count();
    upper * 10 >= letters.len() * 7
}

fn ensure_sentence_end(mut s: String) -> String {
    let t = s.trim().to_string();
    s = t;
    if !s.is_empty() && !s.ends_with('.') && !s.ends_with('!') && !s.ends_with('?') {
        s.push('.');
    }
    s
}

/// Ensures the rewritten description actually stays grounded on this step's button/field or typed text
/// instead of hallucinating or drifting off-topic on tiny 0.5B/1.5B models.
fn description_matches_action(desc: &str, eff_label: &str, typed: Option<&str>) -> bool {
    let low = desc.to_lowercase();
    if eff_label.is_empty() && typed.is_none() {
        return true;
    }
    let check_words = |src: &str| -> bool {
        let words: Vec<String> = src
            .split(|c: char| !c.is_alphanumeric())
            .map(|w| w.to_lowercase())
            .filter(|w| w.chars().count() >= 3)
            .collect();
        if words.is_empty() {
            return true;
        }
        words.iter().any(|w| low.contains(w.as_str()))
    };
    let label_ok = eff_label.is_empty() || check_words(eff_label);
    let typed_ok = typed.map_or(true, |t| t.starts_with('[') || check_words(t));
    label_ok || typed_ok
}

/// Rejects copied prompt instructions, third-person meta chatter, or CJK/non-Latin leaks.
fn is_valid_dutch_output(s: &str, min_len: usize) -> bool {
    let t = s.trim();
    if t.chars().count() < min_len {
        return false;
    }
    let low = t.to_lowercase();
    if low.contains("sla het bestand op")
        || low.contains("in excel om je wijzigingen")
        || low.contains("handleiding voor excel")
        || low.contains("korte actietitel")
        || low.contains("korte actieve titel")
        || low.contains("heldere nederlandse zin")
        || low.contains("bestaande omschrijving")
        || low.contains("één korte, nuttige praktijktip")
        || low.contains("de gebruiker wilt")
        || low.contains("je zult ")
        || low.contains("je typ ")
        || low.contains("factuurnotes")
        || low.contains("factuurtje")
        || low.contains("dit is een duidelijke stap")
        || low.contains("in dit artikel")
        || low.starts_with("betreft de ")
        || low.ends_with(':')
        || low == "..."
    {
        return false;
    }
    if t.chars().any(|c| ('\u{4E00}'..='\u{9FFF}').contains(&c)) {
        return false;
    }
    true
}

fn is_valid_tip_output(tip: &str, desc: &str) -> bool {
    let t = tip.trim();
    if !is_valid_dutch_output(t, 12) || t.chars().count() > 210 {
        return false;
    }
    let low = t.to_lowercase();
    let trimmed_punct = low.trim_end_matches(['.', '!', '?']).trim();
    if trimmed_punct == "geen"
        || trimmed_punct == "geen tip"
        || trimmed_punct == "geen tip nodig"
        || trimmed_punct == "n.v.t"
        || trimmed_punct == "nvt"
        || trimmed_punct == "nee"
        || trimmed_punct == "niet van toepassing"
        || trimmed_punct == "none"
        || trimmed_punct.starts_with("geen ")
    {
        return false;
    }
    if low == desc.trim().to_lowercase() {
        return false;
    }
    true
}

/// Strips accidental HTML tags, Markdown markers, and surrounding quotes from local LLM lines.
fn sanitize_plain_line(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut in_tag = false;
    for ch in raw.chars() {
        match ch {
            '<' => in_tag = true,
            '>' => in_tag = false,
            _ if !in_tag => out.push(ch),
            _ => {}
        }
    }
    let cleaned = out
        .replace("**", "")
        .replace("__", "")
        .replace('`', "");
    let trimmed = cleaned
        .trim()
        .trim_start_matches(['-', '*', '•', '#'])
        .trim();
    let unquoted = if (trimmed.starts_with('"') && trimmed.ends_with('"') && trimmed.len() >= 2)
        || (trimmed.starts_with('\'') && trimmed.ends_with('\'') && trimmed.len() >= 2)
        || (trimmed.starts_with('“') && trimmed.ends_with('”') && trimmed.len() >= 2)
    {
        trimmed[1..trimmed.len() - 1].trim()
    } else {
        trimmed
    };
    unquoted.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn strip_key_prefix<'a>(line: &'a str, keys: &[&str]) -> Option<&'a str> {
    let trimmed = line.trim().trim_start_matches(['-', '*', '•', '#']).trim();
    let lower = trimmed.to_lowercase();
    for &k in keys {
        if lower.starts_with(k) {
            let rest = &trimmed[k.len()..];
            if let Some(after_colon) = rest.trim_start().strip_prefix(':') {
                return Some(after_colon.trim());
            }
        }
    }
    None
}

fn has_complete_step_lines(partial: &str) -> bool {
    let mut saw_title = false;
    let mut saw_desc = false;
    let mut after_desc_line = false;

    for line in partial.lines() {
        let t = line.trim();
        if t.is_empty() {
            if saw_desc {
                return true;
            }
            continue;
        }
        if strip_key_prefix(t, &["titel", "title"]).is_some() {
            saw_title = true;
        } else if let Some(rest) = strip_key_prefix(t, &["uitleg", "beschrijving", "description"]) {
            if rest.chars().count() >= 18 {
                saw_desc = true;
            }
        } else if saw_desc {
            after_desc_line = true;
        }
    }

    saw_title && saw_desc && (after_desc_line || partial.ends_with('\n'))
}

fn has_complete_cover_lines(partial: &str) -> bool {
    let mut saw_intro = false;
    let mut extra_line = false;
    for line in partial.lines() {
        let t = line.trim();
        if t.is_empty() {
            if saw_intro {
                return true;
            }
            continue;
        }
        if let Some(rest) = strip_key_prefix(t, &["inleiding", "introductie", "introduction"]) {
            if rest.chars().count() >= 20 {
                saw_intro = true;
            }
        } else if saw_intro {
            extra_line = true;
        }
    }
    saw_intro && (extra_line || partial.ends_with('\n'))
}

fn parse_step_lines(raw: &str) -> (Option<String>, Option<String>, Option<String>) {
    let mut title: Option<String> = None;
    let mut desc: Option<String> = None;
    let mut tip: Option<String> = None;
    let mut loose_lines: Vec<String> = Vec::new();

    for line in raw.lines() {
        let t = line.trim();
        if t.is_empty() {
            continue;
        }
        if let Some(v) = strip_key_prefix(t, &["titel", "title"]) {
            let s = sanitize_plain_line(v);
            if !s.is_empty() && title.is_none() {
                title = Some(s);
            }
        } else if let Some(v) = strip_key_prefix(t, &["uitleg", "beschrijving", "description"]) {
            let s = sanitize_plain_line(v);
            if !s.is_empty() && desc.is_none() {
                desc = Some(s);
            }
        } else if let Some(v) = strip_key_prefix(t, &["tip", "aandachtspunt", "let op"]) {
            let s = sanitize_plain_line(v);
            if !s.is_empty() && tip.is_none() {
                tip = Some(s);
            }
        } else {
            let s = sanitize_plain_line(t);
            let low = s.to_lowercase();
            let is_meta_echo = low.starts_with("actie:")
                || low.starts_with("programma:")
                || low.starts_with("zichtbaar op")
                || low.starts_with("vorige stap:")
                || low.starts_with("daarna:")
                || low.starts_with("handleiding:")
                || low.starts_with("eigen notitie");
            if !s.is_empty() && !is_meta_echo {
                loose_lines.push(s);
            }
        }
    }

    if title.is_none() {
        if let Some(first) = loose_lines.first() {
            title = Some(first.clone());
        }
    }
    if desc.is_none() {
        if let Some(second) = loose_lines.get(1) {
            desc = Some(second.clone());
        }
    }

    // Strip redundant "Stap 1:" prefix and trailing period on concise step titles
    if let Some(ref mut t) = title {
        let lower = t.to_lowercase();
        if lower.starts_with("stap ") {
            if let Some(colon) = t.find(':') {
                let after = t[colon + 1..].trim().to_string();
                if !after.is_empty() {
                    *t = after;
                }
            }
        }
        *t = t.trim_end_matches('.').trim().to_string();
    }

    (title, desc, tip)
}

fn parse_cover_lines(raw: &str) -> (Option<String>, Option<String>, Option<String>) {
    let mut title = None;
    let mut sub = None;
    let mut intro = None;

    for line in raw.lines() {
        let t = line.trim();
        if t.is_empty() {
            continue;
        }
        if let Some(v) = strip_key_prefix(t, &["titel", "title"]) {
            let s = sanitize_plain_line(v);
            if !s.is_empty() && title.is_none() {
                title = Some(s);
            }
        } else if let Some(v) = strip_key_prefix(t, &["ondertitel", "subtitle"]) {
            let s = sanitize_plain_line(v);
            if !s.is_empty() && sub.is_none() {
                sub = Some(s);
            }
        } else if let Some(v) = strip_key_prefix(t, &["inleiding", "introductie", "introduction"]) {
            let s = sanitize_plain_line(v);
            if !s.is_empty() && intro.is_none() {
                intro = Some(s);
            }
        }
    }
    (title, sub, intro)
}

/// Reads the clicked button text 100% locally using Windows' built-in text recognition.
pub fn analyze_step_vision(
    step: &Step,
    project_dir: &Path,
) -> Result<AiStepVisionResult, String> {
    let Some(path) = Project::resolve_screenshot_path(project_dir, step) else {
        return Err("Deze stap heeft geen afbeelding.".to_string());
    };
    let raw_img = image::open(&path)
        .map_err(|_| "Kon de afbeelding van deze stap niet openen.".to_string())?
        .to_rgba8();

    let ocr = local_ocr::recognize_clicked_button_local(&raw_img, step)?;
    Ok(AiStepVisionResult {
        title: ocr.title,
        description: ocr.description,
        tip: ocr.tip,
        detected_label: Some(ocr.detected_label),
        detected_rect: ocr.detected_rect,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_step_lines_with_tip_and_strips_html_and_markdown() {
        let raw = "Titel: **<p>Stap 1: Start een nieuwe factuur</p>**\nUitleg: <p>Klik op '+ Nieuwe factuur' om het factuurscherm te openen.</p>\nTip: Controleer vooraf of de juiste klant al bestaat.\n";
        let (t, d, tip) = parse_step_lines(raw);
        assert_eq!(t.as_deref(), Some("Start een nieuwe factuur"));
        assert_eq!(
            d.as_deref(),
            Some("Klik op '+ Nieuwe factuur' om het factuurscherm te openen.")
        );
        assert_eq!(
            tip.as_deref(),
            Some("Controleer vooraf of de juiste klant al bestaat.")
        );
        assert!(is_valid_tip_output(tip.as_deref().unwrap(), d.as_deref().unwrap()));
        assert!(!is_valid_tip_output("geen", d.as_deref().unwrap()));
        assert!(!is_valid_tip_output("Geen tip nodig.", d.as_deref().unwrap()));
    }

    #[test]
    fn parses_cover_lines_cleanly() {
        let raw = "Titel: Factuur versturen\nOndertitel: Werkinstructie in 4 stappen\nInleiding: In deze handleiding maak en verstuur je een nieuwe verkoopfactuur.\n";
        let (t, s, i) = parse_cover_lines(raw);
        assert_eq!(t.as_deref(), Some("Factuur versturen"));
        assert_eq!(s.as_deref(), Some("Werkinstructie in 4 stappen"));
        assert_eq!(
            i.as_deref(),
            Some("In deze handleiding maak en verstuur je een nieuwe verkoopfactuur.")
        );
    }

    #[test]
    fn legacy_settings_with_cloud_or_ollama_fields_still_parse_cleanly() {
        let legacy_json = r#"{"provider":"OllamaLocal","builtin_preset":"Qwen15B","endpoint_url":"http://localhost:11434","api_key":"old","model_name":"gemma3","tone":"Helder Nederlands"}"#;
        let parsed: AiConfig = serde_json::from_str(legacy_json).unwrap();
        assert_eq!(parsed.builtin_preset, BuiltInModelPreset::Qwen15B);
        assert_eq!(parsed.tone, "Helder Nederlands");
    }

    #[test]
    #[ignore]
    fn e2e_local_ai_polish_and_cancel() {
        use std::time::Instant;
        let tmp = std::env::temp_dir().join("guideslide-e2e-ai-v057");
        let _ = std::fs::remove_dir_all(&tmp);
        let mut proj =
            crate::sample::create_demo_project(&tmp, crate::model::BrandingConfig::default())
                .expect("demo project");
        // Make Step 1 intentionally vague ("Page 2 content" / robotic auto-text) so we verify
        // the screenshot reader rescues the real button label from the photo and LLM rewrites it!
        proj.steps[0].title = "Klik op 'Page 2 content'".to_string();
        proj.steps[0].description = "Klik op 'Page 2 content' in FactuurPortaal om door te gaan.".to_string();
        proj.steps[0].ui_info.name = "Page 2 content".to_string();
        proj.steps[0].tip.clear();
        // Clear auto tips on step 2 & 3 too so we observe real LLM-written tips & prose!
        proj.steps[1].title = "Typ in het invoerveld".to_string();
        proj.steps[1].description = "Typ 'Bakkerij De Korenaar B.V.' in het invoerveld in FactuurPortaal.".to_string();
        proj.steps[1].ui_info.name.clear();
        proj.steps[1].tip.clear();
        proj.steps[2].title = "Klik op 'BTW 21% automatisch berekenen'".to_string();
        proj.steps[2].description = "Klik op 'BTW 21% automatisch berekenen' in FactuurPortaal om door te gaan.".to_string();
        proj.steps[2].tip.clear();
        proj.steps[3].title = "Klik op 'Definitief versturen'".to_string();
        proj.steps[3].description = "Klik op 'Definitief versturen' in FactuurPortaal om door te gaan.".to_string();
        proj.steps[3].tip.clear();

        for preset in [BuiltInModelPreset::Qwen15B, BuiltInModelPreset::Qwen3B] {
            println!("\n================ TESTING PRESET {:?} ================", preset);
            install_builtin_ai(preset, |f, m| {
                if (f * 100.0) as u32 % 25 == 0 || f >= 1.0 {
                    println!("[DL {:3.0}%] {}", f * 100.0, m);
                }
            })
            .expect("install_builtin_ai failed");

            let cfg = AiConfig {
                builtin_preset: preset,
                tone: "Helder, vriendelijk en stap-voor-stap Nederlands".to_string(),
            };

            let t0 = Instant::now();
            let mut progress_ticks = 0usize;
            let mut last_pct = 0.0f32;
            let res = polish_project_with_ai_with_progress(&proj, &tmp, &cfg, |frac, text| {
                progress_ticks += 1;
                if frac > last_pct + 0.10 || frac >= 1.0 {
                    println!(
                        "[PROGRESS {:3.0}% @ {:4.1}s] {}",
                        frac * 100.0,
                        t0.elapsed().as_secs_f32(),
                        text
                    );
                    last_pct = frac;
                }
            })
            .expect("polish_project_with_ai_with_progress failed");

            let elapsed = t0.elapsed().as_secs_f32();
            println!(
                "[E2E {:?} OK] Finished in {:.2}s ({} ticks) | photos_checked={} labels_from_photos={} warnings={}",
                preset, elapsed, progress_ticks, res.photos_checked, res.labels_from_photos, res.warnings_found
            );
            println!("  Title: {:?}", res.title);
            println!("  Subtitle: {:?}", res.subtitle);
            println!("  Intro: {:?}", res.introduction);
            for s in &res.steps {
                println!(
                    "  Step {}: {}\n    Uitleg: {}\n    Tip:    {}\n    Check:  flag={} note={:?}",
                    s.index + 1,
                    s.title,
                    s.description,
                    s.tip,
                    s.flagged_misclick,
                    s.check_note
                );
                assert!(!s.title.contains('<'), "HTML tag leaked into title: {}", s.title);
                assert!(!s.description.contains('<'), "HTML tag leaked into desc: {}", s.description);
                assert!(!s.title.is_empty());
                assert!(!s.description.is_empty());
            }
            assert_eq!(res.steps.len(), proj.steps.len(), "Must preserve exact step count");
            assert_eq!(res.photos_checked, proj.steps.len(), "Must inspect all screenshots");
        }

        // Real mid-flight cancellation test on Qwen15B (must cancel within <3.5s!)
        let proj2 = proj.clone();
        let cfg2 = AiConfig {
            builtin_preset: BuiltInModelPreset::Qwen15B,
            tone: "Helder, vriendelijk en stap-voor-stap Nederlands".to_string(),
        };
        let t_cancel_start = Instant::now();
        let cancel_handle = std::thread::spawn(|| {
            std::thread::sleep(Duration::from_millis(900));
            cancel_active_ai_task();
        });
        let cancel_res = polish_project_with_ai_with_progress(&proj2, &tmp, &cfg2, |_, _| {});
        cancel_handle.join().unwrap();
        let cancel_elapsed = t_cancel_start.elapsed().as_secs_f32();
        println!(
            "[CANCEL TEST Qwen15B] Returned in {:.2}s -> {:?}",
            cancel_elapsed,
            cancel_res.as_ref().err()
        );
        assert_eq!(cancel_res.err().as_deref(), Some(CANCELLED_ERR));
        assert!(
            cancel_elapsed < 3.5,
            "Cancellation took too long: {:.2}s",
            cancel_elapsed
        );

        let _ = std::fs::remove_dir_all(&tmp);
    }
}
