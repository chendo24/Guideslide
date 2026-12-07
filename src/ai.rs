use crate::local_llm;
use crate::local_ocr::{self, ScreenshotAnalysis};
use crate::model::{truncate_str, AiConfig, BuiltInModelPreset, NormRect, Project, Step, StepKind};
use serde::{Deserialize, Serialize};
use std::fs::{self, File};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::time::Duration;

pub use crate::local_llm::CANCELLED_ERR;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AiPolishedStep {
    pub index: usize,
    #[serde(default)]
    pub step_id: String,
    pub title: String,
    pub description: String,
    #[serde(default)]
    pub tip: String,
    #[serde(default)]
    pub flagged_misclick: bool,
    #[serde(default)]
    pub check_note: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AiPolishResult {
    #[serde(default)]
    pub project_id: String,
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
    #[serde(default)]
    pub timed_out_steps: usize,
    #[serde(default)]
    pub used_llm: bool,
    #[serde(default)]
    pub llm_rewritten_steps: usize,
    #[serde(default)]
    pub tone_label: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AiTranslatedStep {
    pub index: usize,
    #[serde(default)]
    pub step_id: String,
    pub title: String,
    pub description: String,
    #[serde(default)]
    pub tip: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AiTranslateResult {
    #[serde(default)]
    pub project_id: String,
    pub target_lang: String,
    #[serde(default)]
    pub create_copy: bool,
    pub title: Option<String>,
    pub subtitle: Option<String>,
    pub introduction: Option<String>,
    pub steps: Vec<AiTranslatedStep>,
    #[serde(default)]
    pub translated_steps: usize,
    #[serde(default)]
    pub timed_out_steps: usize,
}

#[allow(dead_code)]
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
        .unwrap_or_else(|| std::env::temp_dir().join("Guideslide-LocalAI"))
}

pub fn builtin_model_path(preset: BuiltInModelPreset) -> PathBuf {
    local_ai_dir().join("models").join(preset.filename())
}

fn min_expected_model_bytes(preset: BuiltInModelPreset) -> u64 {
    match preset {
        BuiltInModelPreset::Qwen05B => 300_000_000,
        BuiltInModelPreset::Qwen15B => 800_000_000,
        BuiltInModelPreset::Qwen3B => 1_500_000_000,
    }
}

/// Checks that the local model file exists, meets its preset's minimum expected size,
/// and starts with a valid GGUF v2/v3 header (catches truncated or corrupt downloads).
pub fn is_builtin_ai_installed(preset: BuiltInModelPreset) -> bool {
    let path = builtin_model_path(preset);
    let Ok(meta) = fs::metadata(&path) else {
        return false;
    };
    if meta.len() < min_expected_model_bytes(preset) {
        return false;
    }
    let Ok(mut f) = File::open(&path) else {
        return false;
    };
    let mut header = [0u8; 8];
    if f.read_exact(&mut header).is_err() || &header[0..4] != b"GGUF" {
        return false;
    }
    let ver = u32::from_le_bytes([header[4], header[5], header[6], header[7]]);
    ver == 2 || ver == 3
}

pub fn shutdown_builtin_ai() {
    local_llm::request_cancel();
    local_llm::unload_local_llm_nonblocking();
}

pub fn cancel_active_ai_task() {
    local_llm::request_cancel();
}

pub fn reset_cancel_flag() {
    local_llm::reset_cancel_flag();
}

/// Deletes an installed local model file to reclaim disk space.
pub fn delete_builtin_ai(preset: BuiltInModelPreset) -> Result<(), String> {
    local_llm::unload_preset_if_loaded(preset);
    let path = builtin_model_path(preset);
    if path.exists() {
        fs::remove_file(&path)
            .map_err(|_| "Kon het taalmodel niet verwijderen. Probeer het opnieuw.".to_string())?;
    }
    let part = path.with_extension("gguf.part");
    if part.exists() {
        let _ = fs::remove_file(part);
    }
    Ok(())
}

/// Removes legacy v0.1–v0.3 external `local-ai\bin\` binaries and superseded slow Q4_0 1.5B/3B files
/// (in Candle 0.11, Q4_K_M unlocks repack_x86 AVX2/AVX-VNNI/AVX-512-VNNI kernels for 4-10x speed!).
pub fn cleanup_legacy_llama_binaries() {
    let legacy_bin = local_ai_dir().join("bin");
    if legacy_bin.exists() {
        let _ = fs::remove_dir_all(&legacy_bin);
    }
    let legacy_zip = local_ai_dir().join("llama-engine.zip");
    if legacy_zip.exists() {
        let _ = fs::remove_file(&legacy_zip);
    }
    let active_lower: Vec<String> = [
        BuiltInModelPreset::Qwen05B,
        BuiltInModelPreset::Qwen15B,
        BuiltInModelPreset::Qwen3B,
    ]
    .iter()
    .map(|p| p.filename().to_ascii_lowercase())
    .collect();

    let models_dir = local_ai_dir().join("models");
    for old in [
        "Qwen2.5-0.5B-Instruct-Q4_K_M.gguf",
        "qwen2.5-1.5b-instruct-q4_0.gguf",
        "qwen2.5-3b-instruct-q4_0.gguf",
    ] {
        // Windows NTFS is case-insensitive: NEVER delete any file matching an active preset!
        if active_lower.iter().any(|a| a == &old.to_ascii_lowercase()) {
            continue;
        }
        let p = models_dir.join(old);
        if p.exists() {
            let _ = fs::remove_file(p);
        }
    }
}

/// One-click downloader for the built-in local writing assistant.
/// Downloads only a single GGUF data file (never external `.exe`/`.dll`), validates `Content-Length`
/// and `"GGUF"` magic bytes, uses a 30s per-read stall timeout (never stalls 15 min on dropped Wi-Fi),
/// and supports instant cancel.
pub fn install_builtin_ai(
    preset: BuiltInModelPreset,
    mut on_progress: impl FnMut(f32, String),
) -> Result<(), String> {
    cleanup_legacy_llama_binaries();

    let models_dir = local_ai_dir().join("models");
    fs::create_dir_all(&models_dir).map_err(|_| {
        "Kon de map voor de schrijfhulp niet aanmaken op je computer.".to_string()
    })?;

    let model_dest = builtin_model_path(preset);
    if !is_builtin_ai_installed(preset) {
        local_llm::unload_preset_if_loaded(preset);
        let agent = build_http_agent();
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
        crate::export::atomic_replace_file(&tmp_dest, &model_dest)
            .map_err(|_| "Kon de gedownloade schrijfhulp niet opslaan.".to_string())?;
    }

    if !is_builtin_ai_installed(preset) {
        let _ = fs::remove_file(&model_dest);
        return Err("Het gedownloade taalbestand was onvolledig. Probeer het nog een keer.".to_string());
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
        .set("User-Agent", concat!("GuideSlide/", env!("CARGO_PKG_VERSION")))
        .call()
        .map_err(|_| {
            "Het downloaden is niet gelukt. Controleer even je internetverbinding en probeer het opnieuw."
                .to_string()
        })?;

    let total_bytes: Option<u64> = resp
        .header("Content-Length")
        .and_then(|s| s.parse::<u64>().ok())
        .filter(|&n| n > 0);

    let mut reader = resp.into_reader();
    let mut file = File::create(dest)
        .map_err(|_| "Kon het bestand niet opslaan op je computer.".to_string())?;

    let mut buf = [0u8; 64 * 1024];
    let mut downloaded: u64 = 0;
    let mut last_report: u64 = 0;
    let mut first_four = [0u8; 4];
    let mut first_four_len = 0usize;

    loop {
        if local_llm::is_cancelled() {
            return Err(CANCELLED_ERR.to_string());
        }
        let n = reader.read(&mut buf).map_err(|_| {
            "De download werd onderbroken (geen verbinding meer). Probeer het nog een keer."
                .to_string()
        })?;
        if n == 0 {
            break;
        }
        if first_four_len < 4 {
            let need = (4 - first_four_len).min(n);
            first_four[first_four_len..first_four_len + need].copy_from_slice(&buf[..need]);
            first_four_len += need;
        }
        file.write_all(&buf[..n]).map_err(|_| {
            "Kon niet verder opslaan — controleer of je genoeg schijfruimte hebt.".to_string()
        })?;
        downloaded += n as u64;

        if downloaded.saturating_sub(last_report) >= 512 * 1024 {
            last_report = downloaded;
            let mb = downloaded as f64 / (1024.0 * 1024.0);
            let (frac, msg) = if let Some(tot) = total_bytes {
                let tot_mb = tot as f64 / (1024.0 * 1024.0);
                let f = (downloaded as f32 / tot as f32).clamp(0.0, 1.0);
                (
                    p_start + f * (p_end - p_start),
                    format!("Schrijfhulp downloaden: {mb:.0} van {tot_mb:.0} MB"),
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

    if first_four_len < 4 || &first_four != b"GGUF" {
        return Err("Het gedownloade bestand is geen geldig taalmodel. Probeer het opnieuw.".to_string());
    }
    if let Some(expected) = total_bytes {
        if downloaded != expected {
            return Err(
                "De download stopte voortijdig voordat het hele bestand binnen was. Probeer het nog een keer."
                    .to_string(),
            );
        }
    }
    Ok(())
}

fn build_http_agent() -> ureq::Agent {
    // Use per-connect + per-read timeouts (NO hard total-request timeout so slow Wi-Fi can finish 2 GB,
    // while a dropped connection breaks cleanly within 30s!)
    let mut builder = ureq::AgentBuilder::new()
        .timeout_connect(Duration::from_secs(20))
        .timeout_read(Duration::from_secs(30));
    if let Ok(tls) = native_tls::TlsConnector::new() {
        builder = builder.tls_connector(std::sync::Arc::new(tls));
    }
    builder.build()
}

fn tone_instruction(tone_raw: &str) -> String {
    let t = tone_raw.trim();
    let low = t.to_lowercase();
    if low.contains("zakelijk") || low.contains("(u)") {
        "zakelijk, beleefd Nederlands met 'u'".to_string()
    } else if low.contains("kort") || low.contains("bondig") {
        "ultra-kort en bondig Nederlands zonder overbodige woorden".to_string()
    } else if low.is_empty() || low.contains("vriendelijk") || low.contains("je/jij") {
        "helder, vriendelijk Nederlands met 'je'".to_string()
    } else {
        truncate_str(t, 72)
    }
}

fn preserve_existing_tip(step: &Step) -> String {
    step.tip.trim().to_string()
}

fn is_taskbar_app_name(app: &str) -> bool {
    matches!(
        app.trim().to_lowercase().as_str(),
        "taakbalk"
            | "taskbar"
            | "taskleiste"
            | "barre des tâches"
            | "barra de tareas"
            | "barra de tarefas"
            | "barra delle applicazioni"
            | "pasek zadań"
    )
}

fn is_desktop_app_name(app: &str) -> bool {
    matches!(
        app.trim().to_lowercase().as_str(),
        "bureaublad" | "desktop" | "bureau" | "escritorio" | "área de trabalho" | "pulpit"
    )
}

fn is_explorer_app_name(app: &str) -> bool {
    matches!(
        app.trim().to_lowercase().as_str(),
        "windows verkenner"
            | "file explorer"
            | "explorer"
            | "datei-explorer"
            | "explorateur de fichiers"
            | "explorador de archivos"
            | "explorador de arquivos"
            | "esplora file"
            | "eksplorator plików"
    )
}

fn is_taskbar_click(step: &Step) -> bool {
    if is_taskbar_app_name(&step.ui_info.app_name) {
        return true;
    }
    // Backwards-compatibility for guides recorded before Shell_TrayWnd classification:
    // a click at the very bottom taskbar strip (ny >= 0.92) attributed to Explorer with no window title.
    if matches!(step.kind, StepKind::LeftClick | StepKind::RightClick | StepKind::DoubleClick)
        && is_explorer_app_name(&step.ui_info.app_name)
        && step.click_pos.is_some_and(|(_, ny)| ny >= 0.92)
    {
        let wt = step.ui_info.window_title.trim();
        if wt.is_empty()
            || wt.eq_ignore_ascii_case("Program Manager")
            || wt.eq_ignore_ascii_case("Taakbalk")
            || wt.eq_ignore_ascii_case("Taskbar")
        {
            return true;
        }
    }
    false
}

fn is_desktop_click(step: &Step) -> bool {
    if is_desktop_app_name(&step.ui_info.app_name) {
        return true;
    }
    is_explorer_app_name(&step.ui_info.app_name)
        && step.ui_info.window_title.trim().eq_ignore_ascii_case("Program Manager")
}

/// When the user clicks an icon on the Windows Taskbar or Desktop and neither UIA nor OCR captured
/// its label (e.g. icon-only pinned apps like Microsoft Edge), infers the launched application name
/// from the next step's window if it switched to a real application!
fn infer_launched_app_from_next(step: &Step, next_step: Option<&Step>) -> Option<String> {
    if !matches!(step.kind, StepKind::LeftClick | StepKind::DoubleClick) {
        return None;
    }
    let on_taskbar = is_taskbar_click(step);
    let on_desktop = is_desktop_click(step);
    if !on_taskbar && !on_desktop {
        return None;
    }
    let next = next_step?;
    let next_app = next.ui_info.app_name.trim();
    if next_app.is_empty() || is_taskbar_app_name(next_app) || is_desktop_app_name(next_app) {
        return None;
    }
    // If this was a legacy Explorer-attributed taskbar click, only infer if the next step switched
    // to a distinct app (or Explorer with an actual folder window title).
    if is_explorer_app_name(&step.ui_info.app_name) && is_explorer_app_name(next_app) {
        if next.ui_info.window_title.trim().is_empty()
            || next.ui_info.window_title.trim().eq_ignore_ascii_case("Program Manager")
        {
            return None;
        }
    }
    Some(truncate_str(next_app, 48))
}

fn format_app_location_nl(step: &Step, eff_label: &str) -> String {
    if is_taskbar_click(step) {
        return " op de taakbalk".to_string();
    }
    if is_desktop_click(step) {
        return " op het bureaublad".to_string();
    }
    let app = step.ui_info.app_name.trim();
    if app.is_empty() || (!eff_label.is_empty() && app.eq_ignore_ascii_case(eff_label)) {
        String::new()
    } else {
        format!(" in {app}")
    }
}

fn join_list_nl(items: &[String]) -> String {
    match items.len() {
        0 => String::new(),
        1 => items[0].clone(),
        2 => format!("{} en {}", items[0], items[1]),
        _ => format!(
            "{} en {}",
            items[..items.len() - 1].join(", "),
            items[items.len() - 1]
        ),
    }
}

/// Resolves the most accurate UI button/field label by combining Windows UI Automation with
/// real text read directly from the step's screenshot via Windows OCR, plus taskbar/desktop
/// launch inference from the following step when an icon-only button has no visible text.
/// Returns `(resolved_label, came_from_photo_ocr)`. Never leaks weak UIA container or icon OCR garbage!
fn resolve_effective_label(
    step: &Step,
    analysis: &ScreenshotAnalysis,
    next_step: Option<&Step>,
    lang: &str,
) -> (String, bool) {
    let raw_uia = step.ui_info.name.trim();
    let cleaned_uia = local_ocr::clean_ui_label(raw_uia);
    let effective_app = if is_taskbar_click(step) {
        "Taakbalk"
    } else if is_desktop_click(step) {
        "Bureaublad"
    } else {
        step.ui_info.app_name.trim()
    };
    let uia_weak = local_ocr::is_weak_or_noisy_ui_label_in_context(
        raw_uia,
        &step.ui_info.control_type,
        effective_app,
    );

    match step.kind {
        StepKind::TypeText => {
            if let Some(ref field_lbl) = analysis.input_field_label {
                let clean_ocr = local_ocr::clean_ui_label(field_lbl);
                if !clean_ocr.is_empty()
                    && !local_ocr::is_gibberish_or_icon_ocr(&clean_ocr)
                    && (uia_weak || cleaned_uia.is_empty())
                {
                    return (truncate_str(&clean_ocr, 48), true);
                }
            }
            if !cleaned_uia.is_empty() && !uia_weak {
                return (truncate_str(&cleaned_uia, 48), false);
            }
            if let Some(typed) = step.typed_text.as_deref().map(str::trim) {
                if typed.contains(".nl") || typed.contains(".com") || typed.contains("http") {
                    let lbl = if lang == "nl" { "adresbalk" } else { "address bar" };
                    return (lbl.to_string(), false);
                }
            }
            if analysis
                .screen_headings
                .iter()
                .any(|h| h.eq_ignore_ascii_case("Google"))
                || raw_uia.eq_ignore_ascii_case("Google")
            {
                let lbl = if lang == "nl" {
                    "zoekveld van Google"
                } else {
                    "Google search box"
                };
                return (lbl.to_string(), analysis.ocr_available);
            }
            (String::new(), false)
        }
        StepKind::LeftClick | StepKind::RightClick | StepKind::DoubleClick => {
            if let Some(ref ocr_lbl) = analysis.clicked_label {
                let clean_ocr = local_ocr::clean_ui_label(ocr_lbl);
                if !clean_ocr.is_empty()
                    && !local_ocr::is_gibberish_or_icon_ocr(&clean_ocr)
                    && clean_ocr.chars().count() <= 92
                {
                    if uia_weak
                        || cleaned_uia.is_empty()
                        || (analysis.clicked_label_exact
                            && !clean_ocr.eq_ignore_ascii_case(&cleaned_uia)
                            && cleaned_uia.chars().count() > 28)
                    {
                        return (truncate_str(&clean_ocr, 56), true);
                    }
                }
            }
            if !uia_weak && !cleaned_uia.is_empty() {
                return (truncate_str(&cleaned_uia, 56), false);
            }
            if let Some(launched) = infer_launched_app_from_next(step, next_step) {
                return (launched, false);
            }
            (String::new(), false)
        }
        _ => {
            if uia_weak {
                (String::new(), false)
            } else {
                (truncate_str(&cleaned_uia, 48), false)
            }
        }
    }
}

fn is_auto_generated_title(step: &Step) -> bool {
    let cur = step.title.trim();
    if cur.is_empty() {
        return true;
    }
    let (auto_title, _) = Step::build_auto_text_nl(
        step.kind,
        &step.ui_info,
        step.typed_text.as_deref(),
        step.mask_typed_text,
    );
    if cur.eq_ignore_ascii_case(auto_title.trim()) {
        return true;
    }
    let low = cur.to_lowercase();
    low.starts_with("klik op ")
        || low.starts_with("rechtsklik op ")
        || low.starts_with("dubbelklik op ")
        || low.starts_with("typ in ")
        || low.starts_with("vul ")
        || low.starts_with("druk op ")
        || low == "open het contextmenu"
        || low == "nieuwe afbeelding"
        || low == "notitie / uitleg"
        || low == "uitleg / notitie"
}

fn is_default_project_subtitle(sub: &str) -> bool {
    let t = sub.trim();
    Project::is_default_cover_subtitle(t)
        || t.starts_with("Stapsgewijze werkinstructie (")
}

fn is_default_project_intro(intro: &str) -> bool {
    Project::is_default_cover_intro(intro)
}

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
    low.starts_with("klik op '")
        && (low.ends_with("om door te gaan.") || low.ends_with("om deze actie uit te voeren."))
        || low.starts_with("klik op de gemarkeerde plek")
        || low.starts_with("typ '") && low.contains(" in het ")
        || low.starts_with("gebruik de sneltoets ")
        || low.starts_with("dubbelklik op '") && low.ends_with("om dit te openen.")
}

fn format_typed_for_prompt(step: &Step, lang: &str) -> Option<String> {
    let raw = step.typed_text.as_deref()?.trim();
    if raw.is_empty() {
        return None;
    }
    if step.mask_typed_text || step.ui_info.is_password {
        Some(if lang == "nl" {
            "[verborgen gegevens]".to_string()
        } else {
            "[hidden input]".to_string()
        })
    } else {
        Some(truncate_str(raw, 72))
    }
}

/// Instant built-in Dutch polisher + full local screenshot check (no LLM download needed).
pub fn smart_offline_polish(project: &Project, project_dir: &Path) -> AiPolishResult {
    smart_offline_polish_with_progress(project, project_dir, |_, _| {})
        .unwrap_or_else(|_| build_offline_polish_from_analyses(project, &[]))
}

/// Cancellable, progress-reporting offline polish + full screenshot check for background threads.
pub fn smart_offline_polish_with_progress(
    project: &Project,
    project_dir: &Path,
    mut on_progress: impl FnMut(f32, String),
) -> Result<AiPolishResult, String> {
    if project.steps.is_empty() {
        return Err("Voeg eerst minstens één dia toe.".to_string());
    }
    on_progress(0.05, "Foto's bekijken en controleren…".to_string());
    let analyses = local_ocr::analyze_project_screenshots(
        project,
        project_dir,
        |idx, tot| {
            let frac = 0.08 + 0.86 * (idx as f32 / tot.max(1) as f32);
            on_progress(
                frac,
                format!("Foto {} van {} controleren…", idx + 1, tot),
            );
        },
        local_llm::is_cancelled,
    );
    if local_llm::is_cancelled() {
        return Err(CANCELLED_ERR.to_string());
    }
    let res = build_offline_polish_from_analyses(project, &analyses);
    on_progress(1.0, "Foto's gecontroleerd en teksten bijgewerkt!".to_string());
    Ok(res)
}

pub fn build_offline_polish_from_analyses(
    project: &Project,
    analyses: &[ScreenshotAnalysis],
) -> AiPolishResult {
    let mut apps: Vec<String> = Vec::new();
    let mut non_shell_apps: Vec<String> = Vec::new();
    for s in &project.steps {
        let a = s.ui_info.app_name.trim();
        if !a.is_empty() && !apps.iter().any(|x| x.eq_ignore_ascii_case(a)) {
            apps.push(a.to_string());
        }
        if !a.is_empty()
            && !is_taskbar_click(s)
            && !is_desktop_click(s)
            && !non_shell_apps.iter().any(|x| x.eq_ignore_ascii_case(a))
        {
            non_shell_apps.push(a.to_string());
        }
    }
    let display_apps = if !non_shell_apps.is_empty() {
        &non_shell_apps
    } else {
        &apps
    };

    let primary_app = display_apps
        .first()
        .cloned()
        .unwrap_or_else(|| "het programma".to_string());

    let mut resolved_labels: Vec<(String, bool)> = Vec::with_capacity(project.steps.len());
    for (i, step) in project.steps.iter().enumerate() {
        let an = analyses.get(i).cloned().unwrap_or_default();
        resolved_labels.push(resolve_effective_label(
            step,
            &an,
            project.steps.get(i + 1),
            "nl",
        ));
    }

    let photos_checked = analyses.iter().filter(|a| a.photo_checked).count();
    let labels_from_photos = resolved_labels.iter().filter(|(_, from_ocr)| *from_ocr).count();
    let warnings_found = analyses
        .iter()
        .filter(|a| a.should_flag || !a.check_warning.is_empty())
        .count();

    let intro = if display_apps.len() > 1 {
        format!(
            "In deze handleiding doorloop je in {} duidelijke stappen het volledige proces in {}. Volg steeds de genummerde aanwijzingen op het scherm.",
            project.steps.len(),
            join_list_nl(display_apps)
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
        let cur_screen = resolve_step_screen_name(step, &an);
        let next_step = project.steps.get(i + 1);
        let next_heading = next_step
            .and_then(|ns| {
                let na = analyses.get(i + 1).cloned().unwrap_or_default();
                resolve_step_screen_name(ns, &na)
            })
            .filter(|nh| {
                cur_screen
                    .as_deref()
                    .is_none_or(|cur| !cur.eq_ignore_ascii_case(nh))
            });
        let (eff_label, from_photo) = &resolved_labels[i];

        let app_loc = format_app_location_nl(step, eff_label);
        let on_shell_launcher = is_taskbar_click(step) || is_desktop_click(step);
        let launches_next_app = on_shell_launcher
            && !eff_label.is_empty()
            && next_step.is_some_and(|ns| {
                let na = ns.ui_info.app_name.trim();
                !na.is_empty()
                    && (na.eq_ignore_ascii_case(eff_label)
                        || eff_label.to_lowercase().contains(&na.to_lowercase()))
            });
        let useful_next_heading = next_heading.as_deref().filter(|h| {
            !h.eq_ignore_ascii_case(eff_label) && !local_ocr::is_gibberish_or_icon_ocr(h)
        });
        let next_clause = useful_next_heading
            .map(|h| format!(" zodat '{h}' verschijnt"))
            .unwrap_or_else(|| " om naar de volgende stap te gaan".to_string());

        let (mut title, mut desc) = match step.kind {
            StepKind::LeftClick => {
                if launches_next_app {
                    (
                        format!("Open '{eff_label}'"),
                        format!("Klik op '{eff_label}'{app_loc} om {eff_label} te openen."),
                    )
                } else if !eff_label.is_empty() {
                    let t = format!("Klik op '{eff_label}'");
                    let d = format!("Klik op '{eff_label}'{app_loc}{next_clause}.");
                    (t, d)
                } else {
                    (
                        "Klik op het gemarkeerde punt".to_string(),
                        format!("Klik op de gemarkeerde plek op het scherm{app_loc}{next_clause}."),
                    )
                }
            }
            StepKind::DoubleClick => {
                if launches_next_app {
                    (
                        format!("Open '{eff_label}'"),
                        format!("Dubbelklik op '{eff_label}'{app_loc} om {eff_label} te openen."),
                    )
                } else if !eff_label.is_empty() {
                    (
                        format!("Open '{eff_label}'"),
                        format!("Dubbelklik op '{eff_label}'{app_loc} om dit te openen."),
                    )
                } else {
                    (
                        "Open het geselecteerde onderdeel".to_string(),
                        format!("Dubbelklik op de gemarkeerde plek{app_loc} om dit te openen."),
                    )
                }
            }
            StepKind::RightClick => {
                if !eff_label.is_empty() {
                    (
                        format!("Open het menu bij '{eff_label}'"),
                        format!(
                            "Klik met de rechtermuisknop op '{eff_label}'{app_loc} om de beschikbare opties te tonen."
                        ),
                    )
                } else {
                    (
                        "Open het contextmenu".to_string(),
                        format!(
                            "Klik met de rechtermuisknop op de gemarkeerde plek{app_loc} om het keuzemenu te openen."
                        ),
                    )
                }
            }
            StepKind::TypeText => {
                let typed = format_typed_for_prompt(step, "nl");
                let low_lbl = eff_label.to_lowercase();
                let field_phrase = if !eff_label.is_empty() {
                    if low_lbl.starts_with("adresbalk") {
                        format!("de {eff_label}")
                    } else if low_lbl.starts_with("zoekveld") {
                        format!("het {eff_label}")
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
                            "Vul je eigen gegevens in bij {field_phrase}{app_loc} en ga daarna verder."
                        ),
                    )
                } else if let Some(t) = typed {
                    let is_search_or_url = low_lbl.contains("zoek")
                        || low_lbl.contains("adresbalk")
                        || t.contains(".nl")
                        || t.contains(".com")
                        || t.contains("http");
                    let desc_text = if is_search_or_url || useful_next_heading.is_some() {
                        format!(
                            "Typ '{t}' in {field_phrase}{app_loc} en bevestig met Enter{next_clause}."
                        )
                    } else {
                        format!("Typ '{t}' in {field_phrase}{app_loc}.")
                    };
                    (
                        if low_lbl.contains("zoek") {
                            format!("Zoek op '{t}'")
                        } else if low_lbl.contains("adresbalk") {
                            format!("Ga naar '{t}'")
                        } else if !eff_label.is_empty() {
                            format!("Vul '{eff_label}' in")
                        } else {
                            format!("Typ '{t}'")
                        },
                        desc_text,
                    )
                } else {
                    (
                        format!("Vul {field_phrase} in"),
                        format!("Vul de gewenste gegevens in bij {field_phrase}{app_loc}."),
                    )
                }
            }
            StepKind::Shortcut => {
                let k = format_typed_for_prompt(step, "nl").unwrap_or_else(|| "de sneltoets".to_string());
                Step::build_shortcut_text_nl(
                    &k,
                    &step.ui_info,
                    step.clipboard_text.as_deref(),
                    step.mask_typed_text,
                )
            }
            StepKind::DragDrop => {
                let existing_t = step.title.trim();
                let existing_d = step.description.trim();
                if !existing_t.is_empty() && !existing_d.is_empty() {
                    (existing_t.to_string(), existing_d.to_string())
                } else if !eff_label.is_empty() {
                    (
                        format!("Sleep '{eff_label}'"),
                        format!("Sleep '{eff_label}'{app_loc} naar de aangegeven bestemming."),
                    )
                } else {
                    (
                        "Sleep het onderdeel".to_string(),
                        format!("Sleep het gemarkeerde onderdeel{app_loc} naar de aangegeven bestemming."),
                    )
                }
            }
            StepKind::ManualNote => (
                step.title.trim().to_string(),
                step.description.trim().to_string(),
            ),
        };

        // Always preserve custom user-written title & description (even when OCR spotted a label!)
        if !is_auto_generated_title(step) && !step.title.trim().is_empty() {
            title = step.title.trim().to_string();
        }
        if !is_auto_generated_description(step) && !step.description.trim().is_empty() {
            desc = step.description.trim().to_string();
        }
        let _ = from_photo;
        desc = ensure_sentence_end(desc);
        if let Some(first) = title.chars().next() {
            let rest: String = title.chars().skip(1).collect();
            title = format!("{}{}", first.to_uppercase(), rest);
        }

        polished.push(AiPolishedStep {
            index: i,
            step_id: step.id.clone(),
            title,
            description: desc,
            tip: preserve_existing_tip(step),
            flagged_misclick: an.should_flag,
            check_note: an.check_warning,
        });
    }

    AiPolishResult {
        project_id: project.id.clone(),
        title: if project.title.trim().is_empty()
            || Project::is_default_new_guide_title(&project.title)
            || Project::is_default_new_recording_title(&project.title)
        {
            Some(format!("Handleiding: werken met {primary_app}"))
        } else {
            None
        },
        subtitle: if is_default_project_subtitle(&project.subtitle) {
            Some(format!(
                "Stapsgewijze werkinstructie ({} stappen)",
                project.steps.len()
            ))
        } else {
            None
        },
        introduction: if is_default_project_intro(&project.introduction) {
            Some(intro)
        } else {
            None
        },
        steps: polished,
        photos_checked,
        labels_from_photos,
        warnings_found,
        timed_out_steps: 0,
        used_llm: false,
        llm_rewritten_steps: 0,
        tone_label: String::new(),
    }
}

/// Convenience wrapper without progress reporting.
#[allow(dead_code)]
pub fn polish_project_with_ai(
    project: &Project,
    project_dir: &Path,
    cfg: &AiConfig,
) -> Result<AiPolishResult, String> {
    polish_project_with_ai_with_progress(project, project_dir, cfg, "nl", |_, _| {})
}

/// Fast, resilient, screenshot-aware 100% local rewriting & visual quality audit (20 languages).
/// - Runs local OCR + visual checks on every photo (~0.1s/photo)
/// - Uses prefix KV-cache + Q4_K_M SIMD kernels
/// - NEVER crashes/aborts the whole manual if a single step times out — falls back cleanly per step!
pub fn polish_project_with_ai_with_progress(
    project: &Project,
    project_dir: &Path,
    cfg: &AiConfig,
    lang: &str,
    mut on_progress: impl FnMut(f32, String),
) -> Result<AiPolishResult, String> {
    if project.steps.is_empty() {
        return Err(
            "Voeg eerst minstens één dia toe voordat je de teksten laat verbeteren.".to_string(),
        );
    }

    cleanup_legacy_llama_binaries();
    if !is_builtin_ai_installed(cfg.builtin_preset) {
        return Err(
            "Download eerst eenmalig de schrijfhulp via 'Schrijfhulp' rechtsboven.".to_string(),
        );
    }

    // Phase 1: Inspect & check every screenshot locally (cancellable per step!)
    on_progress(0.03, "Foto's bekijken en controleren…".to_string());
    let analyses = local_ocr::analyze_project_screenshots(
        project,
        project_dir,
        |idx, tot| {
            let frac = 0.03 + 0.12 * (idx as f32 / tot.max(1) as f32);
            on_progress(
                frac,
                format!("Foto {} van {} bekijken en controleren…", idx + 1, tot),
            );
        },
        local_llm::is_cancelled,
    );
    if local_llm::is_cancelled() {
        return Err(CANCELLED_ERR.to_string());
    }

    polish_project_with_precomputed_analyses(project, cfg, lang, &analyses, None, on_progress)
}

/// Rewrites ONLY one single dia (~4s!) with local OCR + local LLM, keeping all other dia's and cover untouched.
pub fn polish_single_step_with_ai_with_progress(
    project: &Project,
    step_id: &str,
    project_dir: &Path,
    cfg: &AiConfig,
    lang: &str,
    mut on_progress: impl FnMut(f32, String),
) -> Result<AiPolishResult, String> {
    let Some(target_idx) = project.steps.iter().position(|s| s.id == step_id) else {
        return Err("De geselecteerde dia werd niet gevonden.".to_string());
    };

    cleanup_legacy_llama_binaries();
    if !is_builtin_ai_installed(cfg.builtin_preset) {
        return Err(
            "Download eerst eenmalig de schrijfhulp via 'Schrijfhulp' rechtsboven.".to_string(),
        );
    }

    on_progress(0.08, "Foto van deze dia bekijken…".to_string());
    let mut analyses = vec![ScreenshotAnalysis::default(); project.steps.len()];
    analyses[target_idx] = local_ocr::analyze_single_step_screenshot(project, target_idx, project_dir);
    if target_idx + 1 < project.steps.len() {
        analyses[target_idx + 1] =
            local_ocr::analyze_single_step_screenshot(project, target_idx + 1, project_dir);
    }
    if local_llm::is_cancelled() {
        return Err(CANCELLED_ERR.to_string());
    }

    polish_project_with_precomputed_analyses(
        project,
        cfg,
        lang,
        &analyses,
        Some(target_idx),
        on_progress,
    )
}

/// Core shared AI rewrite pipeline accepting precomputed OCR analyses (used by both Windows WinRT OCR
/// Runs photo-check + optional local AI rewrite (when `single_step_idx` is `Some(i)`, rewrites ONLY dia `i`!).
pub fn polish_project_with_precomputed_analyses(
    project: &Project,
    cfg: &AiConfig,
    lang: &str,
    analyses_in: &[ScreenshotAnalysis],
    single_step_idx: Option<usize>,
    mut on_progress: impl FnMut(f32, String),
) -> Result<AiPolishResult, String> {
    if project.steps.is_empty() {
        return Err(
            "Voeg eerst minstens één dia toe voordat je de teksten laat verbeteren.".to_string(),
        );
    }
    let model_path = builtin_model_path(cfg.builtin_preset);
    if !is_builtin_ai_installed(cfg.builtin_preset) {
        return Err(
            "Download eerst eenmalig de schrijfhulp via 'Schrijfhulp' rechtsboven.".to_string(),
        );
    }

    let mut analyses = analyses_in.to_vec();
    if analyses.len() < project.steps.len() {
        analyses.resize_with(project.steps.len(), ScreenshotAnalysis::default);
    }

    let total_steps = project.steps.len();
    on_progress(0.16, "Lokale schrijfhulp voorbereiden…".to_string());
    local_llm::ensure_model_loaded(cfg.builtin_preset, &model_path)?;
    if local_llm::is_cancelled() {
        return Err(CANCELLED_ERR.to_string());
    }

    let baseline = build_offline_polish_from_analyses(project, &analyses);
    let resolved_labels: Vec<(String, bool)> = project
        .steps
        .iter()
        .enumerate()
        .map(|(i, s)| resolve_effective_label(s, &analyses[i], project.steps.get(i + 1), lang))
        .collect();

    let step_sys = build_step_system_prompt(project, cfg, lang);
    let step_prefix = if lang == "nl" { "Titel:" } else { "Title:" };

    let target_indices: Vec<usize> = match single_step_idx {
        Some(i) if i < total_steps => vec![i],
        Some(_) => return Err("De geselecteerde dia werd niet gevonden.".to_string()),
        None => (0..total_steps).collect(),
    };
    let is_single = single_step_idx.is_some();

    let mut polished_steps: Vec<AiPolishedStep> = Vec::with_capacity(target_indices.len());
    let step_timeout = match cfg.builtin_preset {
        BuiltInModelPreset::Qwen3B => Duration::from_secs(120),
        BuiltInModelPreset::Qwen15B => Duration::from_secs(60),
        BuiltInModelPreset::Qwen05B => Duration::from_secs(35),
    };

    let mut timed_out_steps = 0usize;
    let mut consecutive_timeouts = 0usize;
    let mut llm_rewritten_steps = 0usize;

    for (pos, &i) in target_indices.iter().enumerate() {
        let step = &project.steps[i];
        if local_llm::is_cancelled() {
            return Err(CANCELLED_ERR.to_string());
        }

        let frac_start = if is_single {
            0.22
        } else {
            0.20 + 0.66 * (pos as f32 / target_indices.len().max(1) as f32)
        };
        let frac_span = if is_single {
            0.74
        } else {
            0.66 / target_indices.len().max(1) as f32
        };
        let label_msg = if is_single {
            format!("Tekst van dia {} herschrijven…", i + 1)
        } else {
            format!("Tekst van dia {} van {} herschrijven…", i + 1, total_steps)
        };
        on_progress(frac_start, label_msg.clone());

        let an = &analyses[i];
        let (eff_label, _from_photo) = &resolved_labels[i];
        // Never overwrite a non-Dutch guide with hardcoded Dutch fallback copy on timeout/failure!
        let fallback = if lang == "nl" {
            baseline.steps[i].clone()
        } else {
            AiPolishedStep {
                index: i,
                step_id: step.id.clone(),
                title: step.title.clone(),
                description: step.description.clone(),
                tip: step.tip.clone(),
                flagged_misclick: an.should_flag,
                check_note: an.check_warning.clone(),
            }
        };

        if consecutive_timeouts >= 2 {
            timed_out_steps += 1;
            polished_steps.push(fallback);
            continue;
        }

        let cur_screen = resolve_step_screen_name(step, an);
        let next_step = project.steps.get(i + 1);
        let next_screen = next_step
            .and_then(|ns| {
                analyses
                    .get(i + 1)
                    .and_then(|na| resolve_step_screen_name(ns, na))
            })
            .filter(|nh| {
                cur_screen
                    .as_deref()
                    .is_none_or(|cur| !cur.eq_ignore_ascii_case(nh))
                    && !nh.eq_ignore_ascii_case(eff_label)
            });
        let prev_title = if is_single {
            i.checked_sub(1)
                .and_then(|pi| project.steps.get(pi))
                .map(|s| s.title.as_str())
        } else {
            polished_steps.last().map(|ps| ps.title.as_str())
        };
        let typed_shown = format_typed_for_prompt(step, lang);

        let user_prompt = build_step_user_prompt(
            i,
            total_steps,
            step,
            eff_label,
            an,
            cur_screen.as_deref(),
            prev_title,
            next_screen.as_deref(),
            next_step,
            lang,
        );

        let outcome = match local_llm::run_inprocess_qwen_chat_streaming(
            cfg.builtin_preset,
            &model_path,
            &step_sys,
            &user_prompt,
            step_prefix,
            140,
            step_timeout,
            has_complete_polish_step_lines,
            |sub| {
                on_progress(
                    (frac_start + sub * frac_span).min(if is_single { 0.98 } else { 0.86 }),
                    label_msg.clone(),
                );
            },
        ) {
            Ok(out) => out,
            Err(e) if e == CANCELLED_ERR => return Err(e),
            Err(_) => {
                timed_out_steps += 1;
                consecutive_timeouts += 1;
                polished_steps.push(fallback);
                continue;
            }
        };

        if outcome.timed_out && !has_complete_polish_step_lines(&outcome.text) {
            timed_out_steps += 1;
            consecutive_timeouts += 1;
            polished_steps.push(fallback);
            continue;
        }
        consecutive_timeouts = 0;

        let (ai_title, ai_desc, _ai_tip) = parse_step_lines(&outcome.text);

        let min_title_chars = if matches!(lang, "zh" | "ja" | "ko") { 2 } else { 4 };
        let min_desc_chars = if matches!(lang, "zh" | "ja" | "ko") { 8 } else { 16 };

        let accepted_title = ai_title.filter(|t| {
            is_valid_output_for_lang(t, min_title_chars, lang)
                && t.chars().count() <= 68
                && !is_mostly_uppercase(t)
                && !t.eq_ignore_ascii_case(project.title.trim())
                && cur_screen
                    .as_deref()
                    .is_none_or(|scr| !t.eq_ignore_ascii_case(scr.trim()))
        });
        let action_hint_alt = if step.kind == StepKind::Shortcut && !step.mask_typed_text {
            step.clipboard_text
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
        } else {
            None
        };
        let clean_snippets: Vec<String> = an
            .context_snippets
            .iter()
            .filter(|s| !local_ocr::is_gibberish_or_icon_ocr(s))
            .cloned()
            .collect();
        let latin_lang = !matches!(lang, "zh" | "ja" | "ko" | "ar" | "ru" | "uk" | "el" | "hi");
        let accepted_desc = ai_desc.filter(|d| {
            is_valid_output_for_lang(d, min_desc_chars, lang)
                && (!latin_lang
                    || description_matches_action_or_context(
                        d,
                        eff_label,
                        typed_shown.as_deref(),
                        action_hint_alt,
                        &clean_snippets,
                    ))
        });
        if accepted_title.is_some() || accepted_desc.is_some() {
            llm_rewritten_steps += 1;
        }

        let final_title = accepted_title.unwrap_or_else(|| fallback.title.clone());
        let final_desc = ensure_sentence_end(
            accepted_desc.unwrap_or_else(|| fallback.description.clone()),
        );

        // AI polish leaves tips empty unless the author manually wrote a tip on this slide.
        let final_tip = preserve_existing_tip(step);

        polished_steps.push(AiPolishedStep {
            index: i,
            step_id: step.id.clone(),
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

    if is_single {
        on_progress(1.0, "Dia bijgewerkt met Schrijfhulp!".to_string());
        return Ok(AiPolishResult {
            project_id: project.id.clone(),
            title: None,
            subtitle: None,
            introduction: None,
            steps: polished_steps,
            photos_checked: usize::from(
                single_step_idx
                    .and_then(|idx| analyses.get(idx))
                    .is_some_and(|a| a.photo_checked),
            ),
            labels_from_photos: usize::from(
                single_step_idx
                    .and_then(|idx| resolved_labels.get(idx))
                    .is_some_and(|(_, from_ocr)| *from_ocr),
            ),
            warnings_found: usize::from(
                single_step_idx
                    .and_then(|idx| analyses.get(idx))
                    .is_some_and(|a| a.should_flag || !a.check_warning.is_empty()),
            ),
            timed_out_steps,
            used_llm: true,
            llm_rewritten_steps,
            tone_label: cfg.tone.clone(),
        });
    }

    // Phase 3: Cover summary (uses user's context, active language & global instructions!)
    let cover_label = "Voorblad en inleiding schrijven…".to_string();
    on_progress(0.88, cover_label.clone());

    let step_summary: String = polished_steps
        .iter()
        .take(10)
        .enumerate()
        .map(|(i, s)| format!("{}. {}", i + 1, truncate_str(&s.title, 48)))
        .collect::<Vec<_>>()
        .join("; ");

    let keep_existing_title = !project.title.trim().is_empty()
        && !Project::is_default_new_guide_title(&project.title)
        && !Project::is_default_new_recording_title(&project.title);
    let keep_existing_subtitle = !is_default_project_subtitle(&project.subtitle);
    let keep_existing_intro = !is_default_project_intro(&project.introduction);

    let tone_nl = tone_instruction(&cfg.tone);
    let style_en = if cfg.tone.to_lowercase().contains("zakelijk") {
        "formal and polite"
    } else if cfg.tone.to_lowercase().contains("kort") {
        "ultra-concise and direct"
    } else {
        "clear and friendly"
    };
    let mut cover_guidance = String::new();
    let global_instr = cfg.custom_instructions.trim();
    if !global_instr.is_empty() {
        cover_guidance.push_str(&format!(
            " {} {}",
            if lang == "nl" { "Volg deze schrijfinstructie:" } else { "Follow this writing instruction:" },
            truncate_str(global_instr, 220)
        ));
    }

    let (cover_sys, cover_prefix) = if lang == "nl" {
        if keep_existing_title {
            (
                format!(
                    "Nederlandse handleidingschrijver ({tone_nl}). Vat de gegeven stappen concreet samen zonder details te verzinnen.{cover_guidance} Geen HTML.\nOndertitel: max 7 woorden\nInleiding: 1 of 2 heldere zinnen die beginnen met 'In deze handleiding'."
                ),
                "Ondertitel:",
            )
        } else {
            (
                format!(
                    "Nederlandse handleidingschrijver ({tone_nl}). Vat de gegeven stappen concreet samen zonder details te verzinnen.{cover_guidance} Geen HTML.\nTitel: korte concrete titel\nOndertitel: max 7 woorden\nInleiding: 1 of 2 heldere zinnen die beginnen met 'In deze handleiding'."
                ),
                "Titel:",
            )
        }
    } else {
        let meta = crate::i18n::language_meta(lang);
        if keep_existing_title {
            (
                format!(
                    "Technical guide writer writing strictly in {} ({}) with a {style_en} tone. Summarize the steps concretely without inventing details.{cover_guidance} No HTML.\nSubtitle: max 7 words in {}\nIntroduction: 1 or 2 clear sentences in {}.",
                    meta.english_name, meta.native_name, meta.english_name, meta.english_name
                ),
                "Subtitle:",
            )
        } else {
            (
                format!(
                    "Technical guide writer writing strictly in {} ({}) with a {style_en} tone. Summarize the steps concretely without inventing details.{cover_guidance} No HTML.\nTitle: short concrete title in {}\nSubtitle: max 7 words in {}\nIntroduction: 1 or 2 clear sentences in {}.",
                    meta.english_name, meta.native_name, meta.english_name, meta.english_name, meta.english_name
                ),
                "Title:",
            )
        }
    };
    let mut cover_user = if lang == "nl" {
        format!(
            "Onderwerp: '{}'. Stappen: {}",
            truncate_str(project.title.trim(), 72),
            step_summary
        )
    } else {
        format!(
            "Topic: '{}'. Steps: {}",
            truncate_str(project.title.trim(), 72),
            step_summary
        )
    };
    let proj_ctx = project.ai_context.trim();
    if !proj_ctx.is_empty() {
        cover_user.push_str(&format!(
            "\n{}: {}",
            if lang == "nl" { "Context van auteur" } else { "Author context" },
            truncate_str(proj_ctx, 300)
        ));
    }

    let (cov_title, cov_sub, cov_intro) = if consecutive_timeouts >= 2 {
        (None, None, None)
    } else {
        match local_llm::run_inprocess_qwen_chat_streaming(
            cfg.builtin_preset,
            &model_path,
            &cover_sys,
            &cover_user,
            cover_prefix,
            150,
            step_timeout,
            has_complete_cover_lines,
            |sub| {
                on_progress((0.88 + sub * 0.11).min(0.99), cover_label.clone());
            },
        ) {
            Ok(out)
                if (!out.timed_out && !out.hit_token_limit)
                    || has_complete_cover_lines(&out.text) =>
            {
                parse_cover_lines(&out.text)
            }
            Err(e) if e == CANCELLED_ERR => return Err(e),
            _ => (None, None, None),
        }
    };

    let min_sub_len = if matches!(lang, "zh" | "ja" | "ko") { 3 } else { 6 };
    let min_intro_len = if matches!(lang, "zh" | "ja" | "ko") { 10 } else { 20 };
    let final_title = if keep_existing_title {
        None
    } else {
        let base_t = if lang == "nl" { baseline.title } else { None };
        cov_title
            .filter(|t| is_valid_output_for_lang(t, 3, lang) && t.chars().count() <= 72)
            .or(base_t)
    };
    let final_sub = if keep_existing_subtitle {
        None
    } else {
        cov_sub
            .filter(|s| {
                is_valid_output_for_lang(s, min_sub_len, lang)
                    && s.chars().count() <= 92
                    && !s.eq_ignore_ascii_case(project.title.trim())
            })
            .or_else(|| if lang == "nl" { baseline.subtitle } else { None })
    };
    let final_intro = if keep_existing_intro {
        None
    } else {
        cov_intro
            .filter(|s| is_valid_output_for_lang(s, min_intro_len, lang))
            .map(ensure_sentence_end)
            .or_else(|| if lang == "nl" { baseline.introduction } else { None })
    };

    on_progress(1.0, "Foto's gecontroleerd en teksten verbeterd!".to_string());

    Ok(AiPolishResult {
        project_id: project.id.clone(),
        title: final_title,
        subtitle: final_sub,
        introduction: final_intro,
        steps: polished_steps,
        photos_checked: baseline.photos_checked,
        labels_from_photos: baseline.labels_from_photos,
        warnings_found: baseline.warnings_found,
        timed_out_steps,
        used_llm: true,
        llm_rewritten_steps,
        tone_label: cfg.tone.clone(),
    })
}

fn build_translate_step_system_prompt(target_lang: &str, include_tip: bool) -> String {
    let meta = crate::i18n::language_meta(target_lang);
    if meta.code == "nl" {
        if include_tip {
            "Je bent een precieze vertaler van stapsgewijze softwarehandleidingen. \
Vertaal de gegeven titel, uitleg en tip naar natuurlijk, helder Nederlands in de gebiedende wijs. \
BELANGRIJK: behoud exacte schermnamen, knopnamen, menu-items, bestandsnamen, sneltoetsen en ingevoerde waarden tussen enkele aanhalingstekens ('...') letterlijk zodat ze overeenkomen met de screenshots. \
Verzin niets extra en gebruik geen HTML of Markdown. \
Geef exact drie regels:\n\
Titel: vertaalde korte actietitel zonder punt\n\
Uitleg: vertaalde uitleg in 1 of 2 heldere zinnen\n\
Tip: vertaalde tip"
                .to_string()
        } else {
            "Je bent een precieze vertaler van stapsgewijze softwarehandleidingen. \
Vertaal de gegeven titel en uitleg naar natuurlijk, helder Nederlands in de gebiedende wijs. \
BELANGRIJK: behoud exacte schermnamen, knopnamen, menu-items, bestandsnamen, sneltoetsen en ingevoerde waarden tussen enkele aanhalingstekens ('...') letterlijk zodat ze overeenkomen met de screenshots. \
Verzin niets extra, voeg geen tip toe en gebruik geen HTML of Markdown. \
Geef exact twee regels:\n\
Titel: vertaalde korte actietitel zonder punt\n\
Uitleg: vertaalde uitleg in 1 of 2 heldere zinnen"
                .to_string()
        }
    } else if include_tip {
        format!(
            "You are a precise translator of step-by-step software manuals. \
Translate the given title, description, and tip into natural, clear {} ({}) using concise imperative phrasing. \
IMPORTANT: keep exact single-quoted on-screen UI labels, menu items, filenames, shortcuts, and typed values ('...') verbatim so they still match the screenshots. \
Do not invent extra steps or details. No HTML or Markdown. \
Return exactly three lines using these exact key labels:\n\
Title: translated short action title in {} without trailing period\n\
Description: translated 1 or 2 clear sentences in {}\n\
Tip: translated tip in {}",
            meta.english_name, meta.native_name, meta.english_name, meta.english_name, meta.english_name
        )
    } else {
        format!(
            "You are a precise translator of step-by-step software manuals. \
Translate the given title and description into natural, clear {} ({}) using concise imperative phrasing. \
IMPORTANT: keep exact single-quoted on-screen UI labels, menu items, filenames, shortcuts, and typed values ('...') verbatim so they still match the screenshots. \
Do not invent extra steps, details, or tips. No HTML or Markdown. \
Return exactly two lines using these exact key labels:\n\
Title: translated short action title in {} without trailing period\n\
Description: translated 1 or 2 clear sentences in {}",
            meta.english_name, meta.native_name, meta.english_name, meta.english_name
        )
    }
}

fn build_translate_cover_system_prompt(target_lang: &str) -> String {
    let meta = crate::i18n::language_meta(target_lang);
    if meta.code == "nl" {
        "Je bent een precieze vertaler van softwarehandleidingen. \
Vertaal de gegeven titel, ondertitel en inleiding naar natuurlijk, helder Nederlands. \
Behoud merknamen en programmanamen. Geen HTML of Markdown. \
Geef exact deze regels:\n\
Titel: vertaalde titel\n\
Ondertitel: vertaalde ondertitel\n\
Inleiding: vertaalde inleiding"
            .to_string()
    } else {
        format!(
            "You are a precise translator of software manuals. \
Translate the given title, subtitle, and introduction into natural, clear {} ({}). \
Keep product and brand names intact. No HTML or Markdown. \
Return exactly these lines using these exact key labels:\n\
Title: translated title in {}\n\
Subtitle: translated subtitle in {}\n\
Introduction: translated introduction in {}",
            meta.english_name, meta.native_name, meta.english_name, meta.english_name, meta.english_name
        )
    }
}

/// 100% local in-process Candle Qwen 2.5 manual translator supporting all 20 languages.
/// Translates every slide (including custom ManualNotes & author tips) plus the cover page,
/// preserving quoted UI labels verbatim so instructions still match every screenshot!
pub fn translate_project_with_ai_with_progress(
    project: &Project,
    cfg: &AiConfig,
    target_lang: &str,
    create_copy: bool,
    mut on_progress: impl FnMut(f32, String),
) -> Result<AiTranslateResult, String> {
    let meta = crate::i18n::language_meta(target_lang);
    let lang = meta.code;

    cleanup_legacy_llama_binaries();
    let model_path = builtin_model_path(cfg.builtin_preset);
    if !is_builtin_ai_installed(cfg.builtin_preset) {
        return Err(
            "Download eerst eenmalig de lokale schrijfhulp via 'Schrijfhulp' rechtsboven (of kies 'Snel omzetten zonder AI')."
                .to_string(),
        );
    }

    on_progress(
        0.05,
        format!("Lokale vertaalhulp voorbereiden ({})…", meta.native_name),
    );
    local_llm::ensure_model_loaded(cfg.builtin_preset, &model_path)?;
    if local_llm::is_cancelled() {
        return Err(CANCELLED_ERR.to_string());
    }

    let step_sys_no_tip = build_translate_step_system_prompt(lang, false);
    let step_sys_with_tip = build_translate_step_system_prompt(lang, true);
    let step_prefix = if lang == "nl" { "Titel:" } else { "Title:" };
    let step_timeout = match cfg.builtin_preset {
        BuiltInModelPreset::Qwen3B => Duration::from_secs(120),
        BuiltInModelPreset::Qwen15B => Duration::from_secs(60),
        BuiltInModelPreset::Qwen05B => Duration::from_secs(35),
    };

    // Quick-converted clone acts as an instant localized fallback if any individual step times out
    let mut quick_fallback_proj = project.clone();
    quick_fallback_proj.convert_language_quick(lang, true);

    let total_steps = project.steps.len();
    let mut translated_steps_vec = Vec::with_capacity(total_steps);
    let mut translated_count = 0usize;
    let mut timed_out_steps = 0usize;
    let mut consecutive_timeouts = 0usize;

    let min_title_chars = if matches!(lang, "zh" | "ja" | "ko") { 2 } else { 3 };
    let min_desc_chars = if matches!(lang, "zh" | "ja" | "ko") { 4 } else { 8 };
    let min_tip_chars = if matches!(lang, "zh" | "ja" | "ko") { 4 } else { 6 };

    for (i, step) in project.steps.iter().enumerate() {
        if local_llm::is_cancelled() {
            return Err(CANCELLED_ERR.to_string());
        }
        let frac_start = 0.10 + 0.74 * (i as f32 / total_steps.max(1) as f32);
        let frac_span = 0.74 / total_steps.max(1) as f32;
        let label_msg = format!(
            "Dia {} van {} vertalen naar {}…",
            i + 1,
            total_steps,
            meta.native_name
        );
        on_progress(frac_start, label_msg.clone());

        let fb_step = &quick_fallback_proj.steps[i];
        let src_tip = step.tip.trim();
        let has_src_tip = !src_tip.is_empty();

        if consecutive_timeouts >= 2
            || (step.title.trim().is_empty() && step.description.trim().is_empty() && !has_src_tip)
        {
            if consecutive_timeouts >= 2 {
                timed_out_steps += 1;
            }
            translated_steps_vec.push(AiTranslatedStep {
                index: i,
                step_id: step.id.clone(),
                title: fb_step.title.clone(),
                description: fb_step.description.clone(),
                tip: step.tip.clone(),
            });
            continue;
        }

        let step_sys = if has_src_tip {
            &step_sys_with_tip
        } else {
            &step_sys_no_tip
        };
        let user_prompt = if lang == "nl" {
            if has_src_tip {
                format!(
                    "Titel: {}\nUitleg: {}\nTip: {}",
                    step.title.trim(),
                    step.description.trim(),
                    src_tip
                )
            } else {
                format!("Titel: {}\nUitleg: {}", step.title.trim(), step.description.trim())
            }
        } else if has_src_tip {
            format!(
                "Title: {}\nDescription: {}\nTip: {}",
                step.title.trim(),
                step.description.trim(),
                src_tip
            )
        } else {
            format!(
                "Title: {}\nDescription: {}",
                step.title.trim(),
                step.description.trim()
            )
        };
        let stop_fn: fn(&str) -> bool = if has_src_tip {
            has_complete_step_lines
        } else {
            has_complete_polish_step_lines
        };

        let outcome = match local_llm::run_inprocess_qwen_chat_streaming(
            cfg.builtin_preset,
            &model_path,
            step_sys,
            &user_prompt,
            step_prefix,
            if has_src_tip { 180 } else { 130 },
            step_timeout,
            stop_fn,
            |sub| {
                on_progress((frac_start + sub * frac_span).min(0.84), label_msg.clone());
            },
        ) {
            Ok(out) => out,
            Err(e) if e == CANCELLED_ERR => return Err(e),
            Err(_) => {
                timed_out_steps += 1;
                consecutive_timeouts += 1;
                translated_steps_vec.push(AiTranslatedStep {
                    index: i,
                    step_id: step.id.clone(),
                    title: fb_step.title.clone(),
                    description: fb_step.description.clone(),
                    tip: step.tip.clone(),
                });
                continue;
            }
        };

        if (outcome.timed_out || outcome.hit_token_limit) && !stop_fn(&outcome.text) {
            if outcome.timed_out {
                timed_out_steps += 1;
                consecutive_timeouts += 1;
            }
            translated_steps_vec.push(AiTranslatedStep {
                index: i,
                step_id: step.id.clone(),
                title: fb_step.title.clone(),
                description: fb_step.description.clone(),
                tip: step.tip.clone(),
            });
            continue;
        }
        consecutive_timeouts = 0;

        let (ai_title, ai_desc, ai_tip) = parse_step_lines(&outcome.text);
        let accepted_title = ai_title
            .filter(|t| is_valid_output_for_lang(t, min_title_chars, lang) && t.chars().count() <= 92);
        let accepted_desc = ai_desc
            .filter(|d| is_valid_output_for_lang(d, min_desc_chars, lang))
            .map(ensure_sentence_end);

        if accepted_title.is_some() || accepted_desc.is_some() {
            translated_count += 1;
        }

        let final_tip = if has_src_tip {
            ai_tip
                .map(|t| clean_tip_line(&t))
                .filter(|t| !is_empty_tip_sentinel(t) && is_valid_output_for_lang(t, min_tip_chars, lang))
                .map(ensure_sentence_end)
                .unwrap_or_else(|| src_tip.to_string())
        } else {
            String::new()
        };

        translated_steps_vec.push(AiTranslatedStep {
            index: i,
            step_id: step.id.clone(),
            title: accepted_title.unwrap_or_else(|| fb_step.title.clone()),
            description: accepted_desc.unwrap_or_else(|| fb_step.description.clone()),
            tip: final_tip,
        });
    }

    if local_llm::is_cancelled() {
        return Err(CANCELLED_ERR.to_string());
    }

    // Phase 2: Translate cover page (title, subtitle, introduction)
    let cover_msg = format!("Voorblad vertalen naar {}…", meta.native_name);
    on_progress(0.86, cover_msg.clone());

    let src_title = crate::library::strip_lang_tag_suffix(&project.title).trim();
    let src_sub = project.subtitle.trim();
    let src_intro = project.introduction.trim();

    let (cov_t, cov_s, cov_i) = if consecutive_timeouts >= 2
        || (src_title.is_empty() && src_sub.is_empty() && src_intro.is_empty())
    {
        (None, None, None)
    } else {
        let cover_sys = build_translate_cover_system_prompt(lang);
        let cover_prefix = if lang == "nl" { "Titel:" } else { "Title:" };
        let cover_user = if lang == "nl" {
            format!(
                "Titel: {}\nOndertitel: {}\nInleiding: {}",
                src_title, src_sub, src_intro
            )
        } else {
            format!(
                "Title: {}\nSubtitle: {}\nIntroduction: {}",
                src_title, src_sub, src_intro
            )
        };
        match local_llm::run_inprocess_qwen_chat_streaming(
            cfg.builtin_preset,
            &model_path,
            &cover_sys,
            &cover_user,
            cover_prefix,
            180,
            step_timeout,
            has_complete_cover_lines,
            |sub| {
                on_progress((0.86 + sub * 0.13).min(0.99), cover_msg.clone());
            },
        ) {
            Ok(out)
                if (!out.timed_out && !out.hit_token_limit)
                    || has_complete_cover_lines(&out.text) =>
            {
                parse_cover_lines(&out.text)
            }
            Err(e) if e == CANCELLED_ERR => return Err(e),
            _ => (None, None, None),
        }
    };

    let min_sub_len = if matches!(lang, "zh" | "ja" | "ko") { 2 } else { 4 };
    let min_intro_len = if matches!(lang, "zh" | "ja" | "ko") { 6 } else { 12 };

    let final_title = if src_title.is_empty() {
        None
    } else {
        cov_t
            .filter(|t| is_valid_output_for_lang(t, 2, lang) && t.chars().count() <= 92)
            .or_else(|| Some(quick_fallback_proj.title.clone()))
    };
    let final_sub = if src_sub.is_empty() {
        None
    } else {
        cov_s
            .filter(|s| is_valid_output_for_lang(s, min_sub_len, lang) && s.chars().count() <= 110)
            .or_else(|| Some(quick_fallback_proj.subtitle.clone()))
    };
    let final_intro = if src_intro.is_empty() {
        None
    } else {
        cov_i
            .filter(|s| is_valid_output_for_lang(s, min_intro_len, lang))
            .map(ensure_sentence_end)
            .or_else(|| Some(quick_fallback_proj.introduction.clone()))
    };

    on_progress(1.0, format!("Handleiding vertaald naar {}!", meta.native_name));

    Ok(AiTranslateResult {
        project_id: project.id.clone(),
        target_lang: lang.to_string(),
        create_copy,
        title: final_title,
        subtitle: final_sub,
        introduction: final_intro,
        steps: translated_steps_vec,
        translated_steps: translated_count,
        timed_out_steps,
    })
}

/// Applies a completed `AiTranslateResult` cleanly to `project`, localizing built-in Windows app
/// names and adding a ` (XX)` title tag when saved as a translated copy in the Library.
pub fn apply_ai_translation(project: &mut Project, res: &AiTranslateResult) {
    let lang = crate::i18n::language_meta(&res.target_lang).code;
    project.language = lang.to_string();

    if let Some(ref t) = res.title {
        let clean = crate::library::strip_lang_tag_suffix(t);
        project.title = if res.create_copy {
            crate::library::append_lang_tag_suffix(clean, lang)
        } else {
            clean.to_string()
        };
    } else if res.create_copy {
        project.title = crate::library::append_lang_tag_suffix(&project.title, lang);
    }

    if let Some(ref s) = res.subtitle {
        project.subtitle = s.clone();
    }
    if let Some(ref i) = res.introduction {
        project.introduction = i.clone();
    }

    for ts in &res.steps {
        let target = if !ts.step_id.is_empty() {
            project.steps.iter_mut().find(|s| s.id == ts.step_id)
        } else {
            project.steps.get_mut(ts.index)
        };
        if let Some(step) = target {
            if !ts.title.trim().is_empty() {
                step.title = ts.title.clone();
            }
            if !ts.description.trim().is_empty() {
                step.description = ts.description.clone();
            }
            if !step.tip.trim().is_empty() && !ts.tip.trim().is_empty() {
                step.tip = ts.tip.clone();
            }
            if !step.ui_info.app_name.trim().is_empty() {
                step.ui_info.app_name =
                    crate::model::localize_builtin_app_name(&step.ui_info.app_name, lang);
            }
        }
    }
}

/// Builds the KV-cached system prompt for all steps in a manual, injecting the manual's goal,
/// active UI language, user-provided steering context (`project.ai_context`), and global writing instructions.
fn build_step_system_prompt(project: &Project, cfg: &AiConfig, lang: &str) -> String {
    let mut sys = if lang == "nl" {
        let tone_nl = tone_instruction(&cfg.tone);
        format!(
            "Je bent een Nederlandse handleidingschrijver ({tone_nl}). \
Schrijf concreet, natuurlijk Nederlands in de gebiedende wijs (nooit 'Je zult', 'De gebruiker' of vage zinnen zoals 'om de actie te volgen'). \
Gebruik de context van de handleiding en de zichtbare schermtekst om duidelijk uit te leggen wat iemand doet en waarom, maar verzin niets wat niet op het scherm staat. Herhaal nooit het woord 'schermnaam' of losse veldlabels met dubbele punten. Geen HTML en geen tip-regel. \
Geef exact twee regels: eerst 'Titel:' met een korte concrete actietitel van 3 tot 6 woorden zonder punt (niet de schermnaam), \
en daarna 'Uitleg:' met 1 of 2 duidelijke Nederlandse zinnen met de exacte knop-, link- of veldnaam."
        )
    } else {
        let meta = crate::i18n::language_meta(lang);
        let style_en = if cfg.tone.to_lowercase().contains("zakelijk") {
            "formal and polite"
        } else if cfg.tone.to_lowercase().contains("kort") {
            "ultra-concise and direct"
        } else {
            "clear, friendly, imperative"
        };
        format!(
            "You are a technical guide writer writing strictly in {} ({}) with a {style_en} tone. \
Use the guide context and visible screen text to explain clearly what the user does and why, without inventing UI elements not shown on screen. No HTML and no tip line. \
Return exactly two lines using these exact key labels: \
first 'Title:' with a short concrete action title (3 to 6 words, no trailing period), \
and second 'Description:' with 1 or 2 clear sentences in {} mentioning the exact button, link, or field label.",
            meta.english_name, meta.native_name, meta.english_name
        )
    };

    let title = project.title.trim();
    if !title.is_empty()
        && !Project::is_default_new_guide_title(title)
        && !Project::is_default_new_recording_title(title)
    {
        sys.push_str(&format!(
            "\n{}: {}.",
            if lang == "nl" { "Onderwerp van de handleiding" } else { "Guide topic" },
            truncate_str(title, 80)
        ));
    }

    let ai_ctx = project.ai_context.trim();
    if !ai_ctx.is_empty() {
        sys.push_str(&format!(
            "\n{}: {}",
            if lang == "nl" { "Context en doel van de auteur" } else { "Author context and goal" },
            truncate_str(ai_ctx, 320)
        ));
    }

    let custom = cfg.custom_instructions.trim();
    if !custom.is_empty() {
        sys.push_str(&format!(
            "\n{}: {}",
            if lang == "nl" { "Vaste schrijfinstructies" } else { "Writing instructions" },
            truncate_str(custom, 260)
        ));
    }

    sys
}

/// Cleans browser/app suffixes from window titles (e.g. `"Reddit News - Brave"` -> `"Reddit News"`),
/// and ALWAYS prefers clean Win32 window titles over noisy top-of-screen OCR fragments!
fn resolve_step_screen_name(step: &Step, an: &ScreenshotAnalysis) -> Option<String> {
    // 1. Prefer real Win32 window title (stripped of browser profile / app suffixes)
    let wt = step.ui_info.window_title.trim();
    if !wt.is_empty() {
        let mut cleaned = wt;
        for _ in 0..2 {
            let Some((left, right)) = cleaned.rsplit_once(" - ") else {
                break;
            };
            let rlow = right.trim().to_lowercase();
            let is_browser_or_profile_suffix = rlow.contains("brave")
                || rlow.contains("chrome")
                || rlow.contains("edge")
                || rlow.contains("firefox")
                || rlow.contains("opera")
                || rlow.contains("vivaldi")
                || rlow.starts_with("work")
                || rlow.starts_with("personal")
                || rlow.starts_with("persoonlijk")
                || rlow.starts_with("werk")
                || rlow.starts_with("profile ")
                || rlow.starts_with("profiel ")
                || rlow.starts_with("and ")
                || rlow.starts_with("en ");
            if is_browser_or_profile_suffix && !left.trim().is_empty() {
                cleaned = left.trim();
            } else {
                break;
            }
        }
        let cleaned = cleaned.trim();
        let clow = cleaned.to_lowercase();
        let is_generic_title = cleaned.is_empty()
            || matches!(
                clow.as_str(),
                "program manager"
                    | "task switching"
                    | "taakbalk"
                    | "taskbar"
                    | "nieuw tabblad"
                    | "new tab"
                    | "start"
                    | "zoeken"
                    | "search"
                    | "windows verkenner"
                    | "file explorer"
            )
            || local_ocr::is_gibberish_or_icon_ocr(cleaned);
        if !is_generic_title {
            return Some(truncate_str(cleaned, 56));
        }
    }

    // 2. Fall back to clean OCR screen heading (strictly rejecting gibberish/icon noise like "C QI")
    for h in &an.screen_headings {
        let trimmed = h.trim();
        if trimmed.chars().count() >= 4
            && !local_ocr::is_gibberish_or_icon_ocr(trimmed)
            && !local_ocr::is_weak_or_noisy_ui_label(trimmed)
        {
            return Some(truncate_str(trimmed, 56));
        }
    }
    None
}

#[allow(clippy::too_many_arguments)]
fn build_step_user_prompt(
    step_idx: usize,
    total_steps: usize,
    step: &Step,
    eff_label: &str,
    an: &ScreenshotAnalysis,
    cur_screen: Option<&str>,
    prev_title: Option<&str>,
    next_screen: Option<&str>,
    next_step: Option<&Step>,
    lang: &str,
) -> String {
    let is_nl = lang == "nl";
    let on_taskbar = is_taskbar_click(step);
    let on_desktop = is_desktop_click(step);
    let launches_next_app = (on_taskbar || on_desktop)
        && !eff_label.is_empty()
        && next_step.is_some_and(|ns| {
            let na = ns.ui_info.app_name.trim();
            !na.is_empty()
                && (na.eq_ignore_ascii_case(eff_label)
                    || eff_label.to_lowercase().contains(&na.to_lowercase()))
        });
    let app = if on_taskbar {
        if is_nl { "Windows Taakbalk".to_string() } else { "Windows Taskbar".to_string() }
    } else if on_desktop {
        if is_nl { "Windows Bureaublad".to_string() } else { "Windows Desktop".to_string() }
    } else {
        truncate_str(step.ui_info.app_name.trim(), 40)
    };
    let typed_shown = format_typed_for_prompt(step, lang);
    let ctrl_nl = crate::model::control_type_to_nl(&step.ui_info.control_type);
    let ctrl_en = match step.ui_info.control_type.as_str() {
        "Button" => "the button",
        "Edit" => "the input field",
        "MenuItem" => "the menu item",
        "TabItem" => "the tab",
        "CheckBox" => "the checkbox",
        "RadioButton" => "the option",
        "ComboBox" => "the dropdown",
        "Hyperlink" => "the link",
        "ListItem" => "the list item",
        "TreeItem" => "the item",
        "SplitButton" => "the split button",
        "DataItem" => "the cell",
        "Document" => "the document",
        _ => "",
    };

    let mut lines: Vec<String> = Vec::with_capacity(8);
    if is_nl {
        lines.push(format!("Stap {} van {}", step_idx + 1, total_steps));
    } else {
        lines.push(format!("Step {} of {}", step_idx + 1, total_steps));
    }

    let action_fact = if is_nl {
        match step.kind {
            StepKind::LeftClick => {
                if launches_next_app {
                    let surface = if on_taskbar { "de taakbalk" } else { "het bureaublad" };
                    format!("Open '{eff_label}' via het icoon op {surface}")
                } else if !eff_label.is_empty() {
                    if !ctrl_nl.is_empty() {
                        format!("Klik op {ctrl_nl} '{eff_label}'")
                    } else {
                        format!("Klik op '{eff_label}'")
                    }
                } else if !ctrl_nl.is_empty() {
                    format!("Klik op {ctrl_nl} op de gemarkeerde plek")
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
                if launches_next_app {
                    let surface = if on_taskbar { "de taakbalk" } else { "het bureaublad" };
                    format!("Open '{eff_label}' door te dubbelklikken op {surface}")
                } else if !eff_label.is_empty() {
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
                let k_low = k.to_lowercase();
                let clip = if step.mask_typed_text || step.ui_info.is_password {
                    None
                } else {
                    step.clipboard_text
                        .as_deref()
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(|s| truncate_str(s, 64))
                };
                match (k_low.as_str(), clip) {
                    ("ctrl + c", Some(c)) => format!("Kopieer '{c}' met sneltoets {k}"),
                    ("ctrl + x", Some(c)) => format!("Knip '{c}' met sneltoets {k}"),
                    ("ctrl + v", Some(c)) if !eff_label.is_empty() => {
                        format!("Plak '{c}' in het veld '{eff_label}' met sneltoets {k}")
                    }
                    ("ctrl + v", Some(c)) => format!("Plak '{c}' met sneltoets {k}"),
                    _ => format!("Druk op sneltoets {k}"),
                }
            }
            StepKind::DragDrop => {
                if !step.description.trim().is_empty() {
                    truncate_str(step.description.trim(), 120)
                } else if !eff_label.is_empty() {
                    format!("Sleep '{eff_label}' naar de bestemming")
                } else {
                    "Sleep het gemarkeerde onderdeel naar de bestemming".to_string()
                }
            }
            StepKind::ManualNote => format!("Toelichting: {}", truncate_str(step.title.trim(), 64)),
        }
    } else {
        match step.kind {
            StepKind::LeftClick => {
                if launches_next_app {
                    let surface = if on_taskbar { "the Windows taskbar" } else { "the desktop" };
                    format!("Open '{eff_label}' by clicking its icon on {surface}")
                } else if !eff_label.is_empty() {
                    if !ctrl_en.is_empty() {
                        format!("Click {ctrl_en} '{eff_label}'")
                    } else {
                        format!("Click '{eff_label}'")
                    }
                } else if !ctrl_en.is_empty() {
                    format!("Click {ctrl_en} at the highlighted spot")
                } else {
                    "Click the highlighted area on screen".to_string()
                }
            }
            StepKind::RightClick => {
                if !eff_label.is_empty() {
                    format!("Right-click '{eff_label}'")
                } else {
                    "Right-click the highlighted area".to_string()
                }
            }
            StepKind::DoubleClick => {
                if launches_next_app {
                    let surface = if on_taskbar { "the Windows taskbar" } else { "the desktop" };
                    format!("Open '{eff_label}' by double-clicking its icon on {surface}")
                } else if !eff_label.is_empty() {
                    format!("Double-click '{eff_label}'")
                } else {
                    "Double-click the highlighted item".to_string()
                }
            }
            StepKind::TypeText => match (eff_label.is_empty(), typed_shown.as_deref()) {
                (false, Some(t)) => format!("Type '{t}' into the '{eff_label}' field"),
                (false, None) => format!("Fill in the '{eff_label}' field"),
                (true, Some(t)) => format!("Type '{t}' into the input field"),
                (true, None) => "Enter text in the input field".to_string(),
            },
            StepKind::Shortcut => {
                let k = typed_shown.as_deref().unwrap_or("the keyboard shortcut");
                let k_low = k.to_lowercase();
                let clip = if step.mask_typed_text || step.ui_info.is_password {
                    None
                } else {
                    step.clipboard_text
                        .as_deref()
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(|s| truncate_str(s, 64))
                };
                match (k_low.as_str(), clip) {
                    ("ctrl + c", Some(c)) => format!("Copy '{c}' using shortcut {k}"),
                    ("ctrl + x", Some(c)) => format!("Cut '{c}' using shortcut {k}"),
                    ("ctrl + v", Some(c)) if !eff_label.is_empty() => {
                        format!("Paste '{c}' into '{eff_label}' using shortcut {k}")
                    }
                    ("ctrl + v", Some(c)) => format!("Paste '{c}' using shortcut {k}"),
                    _ => format!("Press shortcut {k}"),
                }
            }
            StepKind::DragDrop => {
                if !step.description.trim().is_empty() {
                    truncate_str(step.description.trim(), 120)
                } else if !eff_label.is_empty() {
                    format!("Drag '{eff_label}' to the destination")
                } else {
                    "Drag the highlighted item to the destination".to_string()
                }
            }
            StepKind::ManualNote => format!("Note: {}", truncate_str(step.title.trim(), 64)),
        }
    };
    lines.push(format!(
        "{}: {action_fact}",
        if is_nl { "Actie" } else { "Action" }
    ));

    if !an.context_snippets.is_empty() {
        let nearby: Vec<String> = an
            .context_snippets
            .iter()
            .filter(|s| !local_ocr::is_gibberish_or_icon_ocr(s))
            .take(3)
            .map(|s| {
                let cleaned = s.trim().trim_end_matches([':', '|', ';']).trim();
                truncate_str(cleaned, 52)
            })
            .filter(|s| !s.is_empty())
            .collect();
        if !nearby.is_empty() {
            lines.push(format!(
                "{}: {}",
                if is_nl { "Zichtbaar rond klikpunt" } else { "Visible near click" },
                nearby.join(", ")
            ));
        }
    }

    match (cur_screen, app.is_empty()) {
        (Some(scr), false) if !scr.eq_ignore_ascii_case(&app) => {
            lines.push(format!(
                "{}: {scr} (in {app})",
                if is_nl { "Scherm" } else { "Screen" }
            ));
        }
        (Some(scr), _) => {
            lines.push(format!(
                "{}: {scr}",
                if is_nl { "Scherm" } else { "Screen" }
            ));
        }
        (None, false) => {
            lines.push(format!(
                "{}: {app}",
                if is_nl { "Programma" } else { "Application" }
            ));
        }
        (None, true) => {}
    }

    if let Some(prev) = prev_title.filter(|p| !p.trim().is_empty()) {
        lines.push(format!(
            "{}: {}",
            if is_nl { "Vorige stap" } else { "Previous step" },
            truncate_str(prev.trim(), 52)
        ));
    }

    if let Some(next_scr) = next_screen {
        lines.push(format!(
            "{}: '{}'",
            if is_nl { "Volgend scherm" } else { "Next screen" },
            truncate_str(next_scr, 56)
        ));
    }

    if !is_auto_generated_description(step) {
        lines.push(format!(
            "{}: {}",
            if is_nl { "Extra toelichting van auteur" } else { "Author note" },
            truncate_str(step.description.trim(), 160)
        ));
    }

    lines.join("\n")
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
    let ends_punct = s
        .chars()
        .last()
        .is_some_and(|c| matches!(c, '.' | '!' | '?' | '。' | '！' | '？' | '؟'));
    if !s.is_empty() && !ends_punct {
        s.push('.');
    }
    s
}

fn is_grounding_stopword(w: &str) -> bool {
    matches!(
        w,
        "de" | "het"
            | "een"
            | "van"
            | "voor"
            | "met"
            | "naar"
            | "aan"
            | "uit"
            | "op"
            | "in"
            | "en"
            | "of"
            | "om"
            | "te"
            | "deze"
            | "dit"
            | "die"
            | "dat"
            | "bij"
            | "als"
            | "klik"
            | "knop"
            | "veld"
            | "menu"
            | "the"
            | "and"
            | "for"
            | "with"
            | "from"
            | "that"
            | "this"
            | "into"
            | "your"
            | "click"
            | "button"
            | "field"
            | "der"
            | "das"
            | "und"
            | "für"
            | "mit"
            | "les"
            | "des"
            | "pour"
            | "avec"
            | "los"
            | "las"
            | "para"
            | "con"
    )
}

/// Ensures the rewritten description actually references this step's button/field, typed text,
/// or (when no explicit label/text exists) visible surrounding OCR context instead of drifting off-topic.
fn description_matches_action_or_context(
    desc: &str,
    eff_label: &str,
    typed: Option<&str>,
    alt_typed: Option<&str>,
    context_snippets: &[String],
) -> bool {
    if description_matches_action(desc, eff_label, typed) {
        return true;
    }
    if let Some(alt) = alt_typed.filter(|t| !t.trim().is_empty() && !t.starts_with('[')) {
        if description_matches_action(desc, "", Some(alt)) {
            return true;
        }
    }
    // Never let ambient OCR snippets override a real concrete button/field label!
    if !eff_label.trim().is_empty() {
        return false;
    }
    let low = desc.to_lowercase();
    context_snippets.iter().take(3).any(|snip| {
        snip.split(|c: char| !c.is_alphanumeric())
            .map(|w| w.to_lowercase())
            .filter(|w| w.chars().count() >= 4 && !is_grounding_stopword(w))
            .any(|w| low.contains(w.as_str()))
    })
}

fn description_matches_action(desc: &str, eff_label: &str, typed: Option<&str>) -> bool {
    let low = desc.to_lowercase();
    let check_words = |src: &str| -> bool {
        let all_words: Vec<String> = src
            .split(|c: char| !c.is_alphanumeric())
            .map(|w| w.to_lowercase())
            .filter(|w| w.chars().count() >= 3)
            .collect();
        let meaningful: Vec<&String> = all_words
            .iter()
            .filter(|w| !is_grounding_stopword(w.as_str()))
            .collect();
        if !meaningful.is_empty() {
            return meaningful.iter().any(|w| low.contains(w.as_str()));
        }
        if all_words.is_empty() {
            return true;
        }
        all_words.iter().any(|w| low.contains(w.as_str()))
    };

    let has_label = !eff_label.trim().is_empty();
    let active_typed = typed.filter(|t| !t.trim().is_empty() && !t.starts_with('['));

    match (has_label, active_typed) {
        (true, Some(t)) => check_words(eff_label) || check_words(t),
        (true, None) => check_words(eff_label),
        (false, Some(t)) => check_words(t),
        (false, None) => true,
    }
}

/// Rejects malformed dot runs (`..` or `....`) while allowing legitimate UI ellipses (`...`)
/// such as `'Extract All...'` or `'Opslaan als...'`.
fn has_broken_dot_run(s: &str) -> bool {
    let mut run = 0usize;
    for ch in s.chars() {
        if ch == '.' {
            run += 1;
        } else {
            if run == 2 || run >= 4 {
                return true;
            }
            run = 0;
        }
    }
    run == 2 || run >= 4
}

fn is_valid_output_for_lang(s: &str, min_len: usize, lang: &str) -> bool {
    let t = s.trim();
    if t.chars().count() < min_len || t.contains('\u{FFFD}') {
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
        || low.contains("de gebruiker wilt")
        || low.contains("je zult ")
        || low.contains("je typ ")
        || low.contains("factuurnotes")
        || low.contains("factuurtje")
        || low.contains("dit is een duidelijke stap")
        || low.contains("in dit artikel")
        || low.contains("om de actie te volgen")
        || low.contains("een nieuwe tabblad")
        || low.contains("de schermnaam toont")
        || low.starts_with("betreft de ")
        || low.ends_with(':')
        || t.contains('|')
        || has_broken_dot_run(t)
        || t.contains(" .")
        || low == "..."
    {
        return false;
    }
    // Reject stray CJK / Kana / Hangul characters in non-CJK languages (Qwen2.5 hallucination guard)
    if !matches!(lang, "zh" | "ja" | "ko")
        && t.chars().any(|c| {
            ('\u{3000}'..='\u{30FF}').contains(&c)
                || ('\u{4E00}'..='\u{9FFF}').contains(&c)
                || ('\u{AC00}'..='\u{D7AF}').contains(&c)
        })
    {
        return false;
    }
    true
}

#[cfg(test)]
fn is_valid_dutch_output(s: &str, min_len: usize) -> bool {
    is_valid_output_for_lang(s, min_len, "nl")
}

/// Strips accidental HTML tags, Markdown markers, and surrounding quotes (UTF-8 char-safe!).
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
    let cleaned = out.replace("**", "").replace("__", "").replace('`', "");
    let trimmed = cleaned
        .trim()
        .trim_start_matches(['-', '*', '•', '#'])
        .trim();
    // Safe UTF-8 quote stripping (never byte-slice multi-byte curly quotes '“'/'”'!)
    let unquoted = trimmed
        .strip_prefix('"')
        .and_then(|s| s.strip_suffix('"'))
        .or_else(|| trimmed.strip_prefix('\'').and_then(|s| s.strip_suffix('\'')))
        .or_else(|| trimmed.strip_prefix('“').and_then(|s| s.strip_suffix('”')))
        .or_else(|| trimmed.strip_prefix('„').and_then(|s| s.strip_suffix('”')))
        .map(str::trim)
        .unwrap_or(trimmed);
    unquoted.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn strip_key_prefix<'a>(line: &'a str, keys: &[&str]) -> Option<&'a str> {
    let trimmed = line.trim().trim_start_matches(['-', '*', '•', '#']).trim();
    let colon_idx = trimmed.find(':').or_else(|| trimmed.find('：'))?;
    let colon_len = trimmed[colon_idx..]
        .chars()
        .next()
        .map_or(1, char::len_utf8);
    let key_part = trimmed[..colon_idx].trim().to_lowercase();
    if keys.iter().any(|&k| key_part == k) {
        return Some(trimmed[colon_idx + colon_len..].trim());
    }
    None
}

fn clean_tip_line(raw: &str) -> String {
    let mut s = raw.trim();
    // Strip any accidental doubled "Tip: Tip: ..." prefix
    while let Some(rest) = strip_key_prefix(s, &["tip", "aandachtspunt", "let op"]) {
        s = rest.trim();
    }
    let clean = sanitize_plain_line(s);
    let mut chars = clean.chars();
    match chars.next() {
        Some(first) => format!("{}{}", first.to_uppercase(), chars.as_str()),
        None => String::new(),
    }
}

fn is_empty_tip_sentinel(raw: &str) -> bool {
    let low = raw
        .trim()
        .trim_end_matches(['.', '!', ':', '。', '！', '：'])
        .trim()
        .to_lowercase();
    low.is_empty()
        || matches!(
            low.as_str(),
            "geen"
                | "geen tip"
                | "geen tip nodig"
                | "n.v.t"
                | "nvt"
                | "niet nodig"
                | "niet van toepassing"
                | "none"
                | "no tip"
                | "no tip needed"
                | "not needed"
                | "not applicable"
                | "n/a"
                | "na"
                | "keine"
                | "kein tipp"
                | "aucun"
                | "aucune"
                | "ninguno"
                | "ninguna"
                | "无"
                | "没有"
                | "なし"
                | "없음"
                | "-"
                | "—"
        )
}

const TITLE_KEYS: &[&str] = &["titel", "title", "titre", "título", "titolo", "tytuł"];
const DESC_KEYS: &[&str] = &[
    "uitleg",
    "beschrijving",
    "description",
    "beschreibung",
    "explication",
    "descripción",
    "descrizione",
    "descrição",
    "opis",
];
const TIP_KEYS: &[&str] = &[
    "tip",
    "tipp",
    "aandachtspunt",
    "let op",
    "conseil",
    "consejo",
    "dica",
    "suggerimento",
    "wskazówka",
];
const SUBTITLE_KEYS: &[&str] = &[
    "ondertitel",
    "subtitle",
    "untertitel",
    "sous-titre",
    "subtítulo",
    "sottotitolo",
    "podtytuł",
];
const INTRO_KEYS: &[&str] = &[
    "inleiding",
    "introductie",
    "introduction",
    "einleitung",
    "introducción",
    "introduzione",
    "introdução",
    "wprowadzenie",
];

fn has_cjk_chars(s: &str) -> bool {
    s.chars().any(|c| {
        ('\u{3040}'..='\u{30FF}').contains(&c)
            || ('\u{4E00}'..='\u{9FFF}').contains(&c)
            || ('\u{AC00}'..='\u{D7AF}').contains(&c)
    })
}

fn has_complete_polish_step_lines(partial: &str) -> bool {
    let mut saw_title = false;
    let mut saw_desc = false;
    let mut after_desc_line = false;

    for line in partial.lines() {
        let t = line.trim();
        if t.is_empty() {
            if saw_title && saw_desc {
                return true;
            }
            continue;
        }
        if strip_key_prefix(t, TITLE_KEYS).is_some() {
            saw_title = true;
        } else if let Some(rest) = strip_key_prefix(t, DESC_KEYS) {
            let min_len = if has_cjk_chars(rest) { 8 } else { 16 };
            if rest.chars().count() >= min_len {
                saw_desc = true;
            }
        } else if saw_desc {
            after_desc_line = true;
        }
    }

    saw_title && saw_desc && (after_desc_line || partial.ends_with('\n'))
}

fn has_complete_step_lines(partial: &str) -> bool {
    let mut saw_title = false;
    let mut saw_desc = false;
    let mut saw_tip = false;
    let mut after_tip_line = false;

    for line in partial.lines() {
        let t = line.trim();
        if t.is_empty() {
            if saw_tip {
                return true;
            }
            continue;
        }
        if strip_key_prefix(t, TITLE_KEYS).is_some() {
            saw_title = true;
        } else if let Some(rest) = strip_key_prefix(t, DESC_KEYS) {
            let min_len = if has_cjk_chars(rest) { 8 } else { 18 };
            if rest.chars().count() >= min_len {
                saw_desc = true;
            }
        } else if let Some(rest) = strip_key_prefix(t, TIP_KEYS) {
            if !rest.trim().is_empty() {
                saw_tip = true;
            }
        } else if saw_tip {
            after_tip_line = true;
        }
    }

    saw_title && saw_desc && saw_tip && (after_tip_line || partial.ends_with('\n'))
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
        if let Some(rest) = strip_key_prefix(t, INTRO_KEYS) {
            let min_len = if has_cjk_chars(rest) { 10 } else { 20 };
            if rest.chars().count() >= min_len {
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
        if let Some(v) = strip_key_prefix(t, TITLE_KEYS) {
            let s = sanitize_plain_line(v);
            if !s.is_empty() && title.is_none() {
                title = Some(s);
            }
        } else if let Some(v) = strip_key_prefix(t, DESC_KEYS) {
            let s = sanitize_plain_line(v);
            if !s.is_empty() && desc.is_none() {
                desc = Some(s);
            }
        } else if let Some(v) = strip_key_prefix(t, TIP_KEYS) {
            let s = sanitize_plain_line(v);
            if !s.is_empty() && tip.is_none() {
                tip = Some(s);
            }
        } else {
            let s = sanitize_plain_line(t);
            let low = s.to_lowercase();
            let is_meta_echo = low.starts_with("actie:")
                || low.starts_with("action:")
                || low.starts_with("programma:")
                || low.starts_with("application:")
                || low.starts_with("scherm:")
                || low.starts_with("screen:")
                || low.starts_with("huidig scherm:")
                || low.starts_with("volgend scherm:")
                || low.starts_with("next screen:")
                || low.starts_with("gevolg op volgende foto:")
                || low.starts_with("extra toelichting:")
                || low.starts_with("author note:")
                || low.starts_with("handleiding:");
            if !s.is_empty() && !is_meta_echo {
                loose_lines.push(s);
            }
        }
    }

    let mut loose_iter = loose_lines.into_iter();
    if title.is_none() {
        title = loose_iter.next();
    }
    if desc.is_none() {
        desc = loose_iter.next();
    }

    if let Some(ref mut t) = title {
        let lower = t.to_lowercase();
        if lower.starts_with("stap ") || lower.starts_with("step ") {
            if let Some(colon) = t.find(':').or_else(|| t.find('：')) {
                let colon_len = t[colon..].chars().next().map_or(1, char::len_utf8);
                let after = t[colon + colon_len..].trim().to_string();
                if !after.is_empty() {
                    *t = after;
                }
            }
        }
        *t = t.trim_end_matches(['.', '。']).trim().to_string();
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
        if let Some(v) = strip_key_prefix(t, TITLE_KEYS) {
            let s = sanitize_plain_line(v);
            if !s.is_empty() && title.is_none() {
                title = Some(s);
            }
        } else if let Some(v) = strip_key_prefix(t, SUBTITLE_KEYS) {
            let s = sanitize_plain_line(v);
            if !s.is_empty() && sub.is_none() {
                sub = Some(s);
            }
        } else if let Some(v) = strip_key_prefix(t, INTRO_KEYS) {
            let s = sanitize_plain_line(v);
            if !s.is_empty() && intro.is_none() {
                intro = Some(s);
            }
        }
    }
    (title, sub, intro)
}

/// Reads the clicked button text 100% locally using Windows' built-in text recognition.
#[allow(dead_code)]
pub fn analyze_step_vision(
    step: &Step,
    project_dir: &Path,
) -> Result<AiStepVisionResult, String> {
    let Some(path) = Project::resolve_screenshot_path(project_dir, step) else {
        return Err("Deze dia heeft geen afbeelding.".to_string());
    };
    let raw_img = image::open(&path)
        .map_err(|_| "Kon de afbeelding van deze dia niet openen.".to_string())?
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
    fn parses_step_lines_and_handles_multibyte_curly_quotes_without_panic() {
        let raw = "Titel: “Stap 1: Start een nieuwe factuur”\nUitleg: “Klik op '+ Nieuwe factuur' om het factuurscherm te openen.”\n";
        let (t, d, _) = parse_step_lines(raw);
        assert_eq!(t.as_deref(), Some("Start een nieuwe factuur"));
        assert_eq!(
            d.as_deref(),
            Some("Klik op '+ Nieuwe factuur' om het factuurscherm te openen.")
        );
    }

    #[test]
    fn description_matches_action_rejects_unrelated_hallucinations() {
        assert!(description_matches_action(
            "Klik op de knop 'Opslaan' rechtsonder.",
            "Opslaan",
            None
        ));
        assert!(!description_matches_action(
            "Open het venster Instellingen voor meer opties.",
            "Opslaan",
            None
        ));
        assert!(description_matches_action(
            "Typ 'hyves' in de zoekbalk.",
            "",
            Some("hyves")
        ));
        assert!(!description_matches_action(
            "Klik op het menu Bestand.",
            "",
            Some("hyves")
        ));
    }

    #[test]
    fn cleanup_legacy_list_never_collides_case_insensitively_with_active_presets() {
        let legacy = [
            "Qwen2.5-0.5B-Instruct-Q4_K_M.gguf",
            "qwen2.5-1.5b-instruct-q4_0.gguf",
            "qwen2.5-3b-instruct-q4_0.gguf",
        ];
        for p in [
            BuiltInModelPreset::Qwen05B,
            BuiltInModelPreset::Qwen15B,
            BuiltInModelPreset::Qwen3B,
        ] {
            let active = p.filename().to_ascii_lowercase();
            for old in legacy {
                assert_ne!(
                    active,
                    old.to_ascii_lowercase(),
                    "Active preset {:?} collides with legacy cleanup entry {old} on case-insensitive Windows!",
                    p
                );
            }
        }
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
    fn steering_context_and_ocr_snippets_are_injected_into_prompts() {
        let mut proj = Project::new("Nieuws lezen op Reddit", crate::model::BrandingConfig::default());
        proj.ai_context = "Voor collega's: leg uit hoe je een nieuwsartikel opent en leest.".to_string();
        let cfg = AiConfig {
            builtin_preset: BuiltInModelPreset::Qwen3B,
            tone: "Vriendelijk (je/jij)".to_string(),
            custom_instructions: "Gebruik geen Engelse vaktermen.".to_string(),
        };

        let sys = build_step_system_prompt(&proj, &cfg, "nl");
        assert!(sys.contains("Nieuws lezen op Reddit"));
        assert!(sys.contains("Voor collega's: leg uit hoe je een nieuwsartikel opent en leest."));
        assert!(sys.contains("Gebruik geen Engelse vaktermen."));

        let sys_en = build_step_system_prompt(&proj, &cfg, "en");
        assert!(sys_en.contains("English"));
        assert!(is_valid_output_for_lang("点击保存按钮", 2, "zh"));
        assert!(!is_valid_output_for_lang("Klik op 点击", 4, "nl"));

        let mut step = Step::new_manual("Stap", "");
        step.kind = StepKind::LeftClick;
        step.ui_info.app_name = "Brave Browser".to_string();
        step.ui_info.window_title = "Reddit News - Brave".to_string();
        step.ui_info.control_type = "Hyperlink".to_string();
        let mut an = ScreenshotAnalysis::default();
        an.context_snippets = vec![
            "Michael Caine Dies: Oscar-Winning Star:".to_string(),
            "News".to_string(),
        ];
        let scr = resolve_step_screen_name(&step, &an);
        assert_eq!(scr.as_deref(), Some("Reddit News"));

        let user = build_step_user_prompt(
            3,
            5,
            &step,
            "",
            &an,
            scr.as_deref(),
            Some("Open Reddit News"),
            Some("Deadline Artikel"),
            None,
            "nl",
        );
        assert!(user.contains("Stap 4 van 5"));
        assert!(user.contains("Zichtbaar rond klikpunt: Michael Caine Dies: Oscar-Winning Star, News"));
        assert!(!user.contains(" | "));
        assert!(user.contains("Vorige stap: Open Reddit News"));
        assert!(user.contains("Volgend scherm: 'Deadline Artikel'"));
        assert!(!is_valid_dutch_output("De schermnaam toont iets | BTW.", 10));
        assert!(is_empty_tip_sentinel("geen"));
        assert!(is_empty_tip_sentinel("Geen tip nodig."));
        assert!(is_empty_tip_sentinel("No tip needed."));
        assert!(!is_empty_tip_sentinel("De inlogcode verloopt na 10 minuten."));

        // Verify copy/paste clipboard context flows into both automatic Dutch copy and LLM prompt
        let mut copy_step = Step::new_manual("Druk op Ctrl + C", "");
        copy_step.kind = StepKind::Shortcut;
        copy_step.typed_text = Some("Ctrl + C".to_string());
        copy_step.clipboard_text = Some("484039".to_string());
        copy_step.ui_info.app_name = "Brave Browser".to_string();
        let (ct, cd) = Step::build_shortcut_text_nl("Ctrl + C", &copy_step.ui_info, Some("484039"), false);
        assert!(ct.contains("484039"));
        assert!(cd.contains("484039") && cd.contains("Ctrl + C"));
        let copy_prompt = build_step_user_prompt(0, 2, &copy_step, "", &ScreenshotAnalysis::default(), None, None, None, None, "nl");
        assert!(copy_prompt.contains("Kopieer '484039'"));
    }

    #[test]
    fn translation_prompts_and_apply_ai_translation_handle_all_languages_and_copy_tags() {
        let sys_de_no_tip = build_translate_step_system_prompt("de", false);
        assert!(sys_de_no_tip.contains("German (Deutsch)"));
        assert!(sys_de_no_tip.contains("verbatim"));
        assert!(!sys_de_no_tip.contains("Tip:"));

        let sys_de_tip = build_translate_step_system_prompt("de", true);
        assert!(sys_de_tip.contains("Tip:"));

        let sys_ja = build_translate_step_system_prompt("ja", false);
        assert!(sys_ja.contains("Japanese (日本語)"));

        let sys_nl = build_translate_cover_system_prompt("nl");
        assert!(sys_nl.contains("Titel:") && sys_nl.contains("Inleiding:"));

        let mut proj = Project::new_localized("Factuur versturen", crate::model::BrandingConfig::default(), "nl");
        let mut s1 = Step::new_manual("Klik op 'Extract All...'", "Klik op 'Extract All...' in Windows Verkenner.");
        s1.kind = StepKind::LeftClick;
        s1.ui_info.app_name = "Windows Verkenner".to_string();
        s1.tip = "Controleer de doelmap.".to_string();
        let s1_id = s1.id.clone();
        proj.steps.push(s1);

        let res = AiTranslateResult {
            project_id: proj.id.clone(),
            target_lang: "en".to_string(),
            create_copy: true,
            title: Some("Send an invoice".to_string()),
            subtitle: Some("Step-by-step guide".to_string()),
            introduction: Some("Follow these steps to send an invoice.".to_string()),
            steps: vec![AiTranslatedStep {
                index: 0,
                step_id: s1_id,
                title: "Click 'Extract All...'".to_string(),
                description: "Click 'Extract All...' in File Explorer.".to_string(),
                tip: "Check the destination folder.".to_string(),
            }],
            translated_steps: 1,
            timed_out_steps: 0,
        };

        apply_ai_translation(&mut proj, &res);
        assert_eq!(proj.effective_language(), "en");
        assert_eq!(proj.title, "Send an invoice (EN)");
        assert_eq!(proj.subtitle, "Step-by-step guide");
        assert_eq!(proj.steps[0].title, "Click 'Extract All...'");
        assert_eq!(proj.steps[0].tip, "Check the destination folder.");
        assert_eq!(proj.steps[0].ui_info.app_name, "File Explorer");
    }

    #[test]
    fn ai_polish_and_translate_leave_empty_tips_empty_and_preserve_author_tips() {
        let mut proj = Project::new_localized("Handleiding testen", crate::model::BrandingConfig::default(), "nl");
        let mut s_type = Step::new_manual("Typ in 'Zoek'", "Typ 'github' in 'Zoek' in Microsoft Edge.");
        s_type.kind = StepKind::TypeText;
        s_type.typed_text = Some("github".to_string());
        s_type.ui_info.name = "Zoek".to_string();
        s_type.ui_info.app_name = "Microsoft Edge".to_string();
        s_type.tip.clear();

        let mut s_save = Step::new_manual("Klik op 'Opslaan'", "Klik op 'Opslaan'.");
        s_save.kind = StepKind::LeftClick;
        s_save.ui_info.name = "Opslaan".to_string();
        s_save.tip.clear();

        let mut s_dbl = Step::new_manual("Dubbelklik op 'Setup.exe'", "Dubbelklik op 'Setup.exe'.");
        s_dbl.kind = StepKind::DoubleClick;
        s_dbl.tip = "   ".to_string();

        let mut s_pw = Step::new_manual("Typ je wachtwoord", "Typ je wachtwoord.");
        s_pw.kind = StepKind::TypeText;
        s_pw.mask_typed_text = true;
        s_pw.ui_info.is_password = true;
        s_pw.tip.clear();

        let mut s_custom = Step::new_manual("Klik op 'Versturen'", "Klik op 'Versturen'.");
        s_custom.kind = StepKind::LeftClick;
        s_custom.tip = "Eigen tip van gebruiker.".to_string();

        let s_type_id = s_type.id.clone();
        proj.steps = vec![s_type, s_save, s_dbl, s_pw, s_custom];

        let cfg = AiConfig::default();
        let sys_nl = build_step_system_prompt(&proj, &cfg, "nl");
        assert!(sys_nl.contains("exact twee regels"));
        assert!(!sys_nl.contains("'Tip:'"));
        let sys_en = build_step_system_prompt(&proj, &cfg, "en");
        assert!(sys_en.contains("exactly two lines"));
        assert!(!sys_en.contains("'Tip:'"));

        assert!(has_complete_polish_step_lines(
            "Titel: Zoek op GitHub\nUitleg: Typ 'github' in het zoekveld van Microsoft Edge.\n"
        ));
        assert!(!has_complete_polish_step_lines("Titel: Zoek op GitHub\n"));

        let analyses = vec![ScreenshotAnalysis::default(); proj.steps.len()];
        let res = build_offline_polish_from_analyses(&proj, &analyses);
        assert_eq!(res.steps.len(), 5);
        assert!(res.steps[0].tip.is_empty(), "AI must leave TypeText tip empty, got: {}", res.steps[0].tip);
        assert!(res.steps[1].tip.is_empty(), "AI must leave Opslaan tip empty, got: {}", res.steps[1].tip);
        assert!(res.steps[2].tip.is_empty(), "AI must trim whitespace-only tip to empty, got: {}", res.steps[2].tip);
        assert!(res.steps[3].tip.is_empty(), "AI must leave password tip empty, got: {}", res.steps[3].tip);
        assert_eq!(res.steps[4].tip, "Eigen tip van gebruiker.");

        // Also ensure apply_ai_translation NEVER injects a tip onto an empty-tip step
        let tr = AiTranslateResult {
            project_id: proj.id.clone(),
            target_lang: "en".to_string(),
            create_copy: false,
            title: None,
            subtitle: None,
            introduction: None,
            steps: vec![AiTranslatedStep {
                index: 0,
                step_id: s_type_id,
                title: "Search GitHub".to_string(),
                description: "Type 'github' in 'Zoek' in Microsoft Edge.".to_string(),
                tip: "Hallucinated tip that must be ignored.".to_string(),
            }],
            translated_steps: 1,
            timed_out_steps: 0,
        };
        apply_ai_translation(&mut proj, &tr);
        assert!(proj.steps[0].tip.is_empty(), "Translation must never populate an empty tip!");
    }

    #[test]
    fn taskbar_edge_click_never_outputs_c_qi_and_infers_microsoft_edge() {
        // Case A: Modern taskbar capture with UIA name "Microsoft Edge" + noisy OCR "C QI" on step 2
        let mut proj = Project::new_localized("Nieuwe opname", crate::model::BrandingConfig::default(), "nl");
        let mut s1 = Step::new_manual("Klik op 'Microsoft Edge'", "Klik op 'Microsoft Edge' op de taakbalk.");
        s1.kind = StepKind::LeftClick;
        s1.click_pos = Some((0.18, 0.97));
        s1.ui_info.app_name = "Taakbalk".to_string();
        s1.ui_info.control_type = "Button".to_string();
        s1.ui_info.name = "Microsoft Edge".to_string();

        let mut s2 = Step::new_manual("Typ in adresbalk", "Typ 'github.com' in de adresbalk.");
        s2.kind = StepKind::TypeText;
        s2.ui_info.app_name = "Microsoft Edge".to_string();
        s2.ui_info.window_title = "Nieuw tabblad - Persoonlijk - Microsoft Edge".to_string();
        s2.typed_text = Some("github.com".to_string());

        proj.steps = vec![s1, s2];
        let mut an2 = ScreenshotAnalysis::default();
        an2.screen_headings = vec!["C QI".to_string()];
        let analyses = vec![ScreenshotAnalysis::default(), an2];

        let res = build_offline_polish_from_analyses(&proj, &analyses);
        assert!(
            res.steps[0].title.contains("Microsoft Edge"),
            "Expected 'Microsoft Edge' in title, got: {}",
            res.steps[0].title
        );
        assert!(
            res.steps[0].description.contains("Microsoft Edge")
                && res.steps[0].description.contains("taakbalk")
                && !res.steps[0].description.contains("C QI"),
            "Expected taskbar Microsoft Edge description without 'C QI', got: {}",
            res.steps[0].description
        );

        // Case B: Legacy saved guide where taskbar click was attributed to "Windows Verkenner" with empty UIA name
        let mut legacy = proj.clone();
        legacy.steps[0].ui_info.app_name = "Windows Verkenner".to_string();
        legacy.steps[0].ui_info.name.clear();
        legacy.steps[0].title = "Klik op het gemarkeerde punt".to_string();
        legacy.steps[0].description =
            "Klik op de gemarkeerde plek op het scherm in Windows Verkenner.".to_string();
        let res_legacy = build_offline_polish_from_analyses(&legacy, &analyses);
        assert_eq!(res_legacy.steps[0].title, "Open 'Microsoft Edge'");
        assert!(
            res_legacy.steps[0].description.contains("Microsoft Edge")
                && res_legacy.steps[0].description.contains("taakbalk")
                && !res_legacy.steps[0].description.contains("C QI")
                && !res_legacy.steps[0].description.contains("Windows Verkenner"),
            "Legacy taskbar click should still infer Microsoft Edge, got: {}",
            res_legacy.steps[0].description
        );
    }

    #[test]
    fn ai_validators_and_parsers_handle_ellipses_multilingual_keys_and_stopwords() {
        // Legitimate UI ellipses pass; broken double/quad dots fail; stray kana/hangul fail in NL/EN
        assert!(is_valid_output_for_lang("Click 'Extract All...' in File Explorer.", 10, "en"));
        assert!(is_valid_output_for_lang("Klik op 'Opslaan als...' in het menu.", 10, "nl"));
        assert!(!is_valid_output_for_lang("Klik op iets.. verkeerd.", 10, "nl"));
        assert!(!is_valid_output_for_lang("Klik op iets.... verkeerd.", 10, "nl"));
        assert!(!is_valid_output_for_lang("Klik op テスト knop.", 10, "nl"));
        assert!(!is_valid_output_for_lang("Klik op 테스트 knop.", 10, "nl"));

        // parse_step_lines recovers description even when LLM omits the Description: prefix
        let raw_missing_key = "Titel: Open Microsoft Edge\nKlik op het pictogram van Microsoft Edge op de taakbalk.\n";
        let (t, d, _) = parse_step_lines(raw_missing_key);
        assert_eq!(t.as_deref(), Some("Open Microsoft Edge"));
        assert_eq!(
            d.as_deref(),
            Some("Klik op het pictogram van Microsoft Edge op de taakbalk.")
        );

        // Multilingual accented keys match cleanly
        let raw_es = "Título: Abrir Microsoft Edge\nDescripción: Haz clic en el icono de Microsoft Edge en la barra de tareas.\n";
        let (t_es, d_es, _) = parse_step_lines(raw_es);
        assert_eq!(t_es.as_deref(), Some("Abrir Microsoft Edge"));
        assert_eq!(
            d_es.as_deref(),
            Some("Haz clic en el icono de Microsoft Edge en la barra de tareas.")
        );

        // Stopword overlap alone must NOT pass hallucinated descriptions, nor may OCR snippets override a real eff_label
        assert!(!description_matches_action_or_context(
            "Ga verder voor het opslaan van het scherm.",
            "Instellingen voor weergave",
            None,
            None,
            &["scherm".to_string()]
        ));
        assert!(description_matches_action_or_context(
            "Klik op 'Instellingen voor weergave' links in het menu.",
            "Instellingen voor weergave",
            None,
            None,
            &[]
        ));

        // Grammar helpers: Dutch list join and article for 'zoekveld'
        assert_eq!(
            join_list_nl(&["Edge".to_string(), "Excel".to_string(), "Word".to_string()]),
            "Edge, Excel en Word"
        );
    }

    #[test]
    #[ignore]
    fn e2e_local_ai_polish_and_cancel() {
        use std::time::Instant;
        let tmp = std::env::temp_dir().join("guideslide-e2e-ai-v0510");
        let _ = std::fs::remove_dir_all(&tmp);
        let mut proj =
            crate::sample::create_demo_project(&tmp, crate::model::BrandingConfig::default())
                .expect("demo project");
        proj.ai_context = "Handleiding voor nieuwe collega's op de financiële administratie: leg per stap kort uit wat er gebeurt en waarom.".to_string();
        proj.steps[0].title = "Klik op 'Page 2 content'".to_string();
        proj.steps[0].description =
            "Klik op 'Page 2 content' in FactuurPortaal om door te gaan.".to_string();
        proj.steps[0].ui_info.name = "Page 2 content".to_string();
        proj.steps[0].tip.clear();
        proj.steps[1].title = "Typ in het invoerveld".to_string();
        proj.steps[1].description =
            "Typ 'Bakkerij De Korenaar B.V.' in het invoerveld in FactuurPortaal.".to_string();
        proj.steps[1].ui_info.name.clear();
        proj.steps[1].tip.clear();
        proj.steps[2].title = "Klik op 'BTW 21% automatisch berekenen'".to_string();
        proj.steps[2].description =
            "Klik op 'BTW 21% automatisch berekenen' in FactuurPortaal om door te gaan.".to_string();
        proj.steps[2].tip.clear();
        proj.steps[3].title = "Klik op 'Definitief versturen'".to_string();
        proj.steps[3].description =
            "Klik op 'Definitief versturen' in FactuurPortaal om door te gaan.".to_string();
        proj.steps[3].tip.clear();

        for preset in [BuiltInModelPreset::Qwen15B, BuiltInModelPreset::Qwen3B] {
            println!("\n================ TESTING PRESET {:?} (Q4_K_M + KV-CACHE + STEERING) ================", preset);
            local_llm::reset_cancel_flag();
            install_builtin_ai(preset, |f, m| {
                if (f * 100.0) as u32 % 25 == 0 || f >= 1.0 {
                    println!("[DL {:3.0}%] {}", f * 100.0, m);
                }
            })
            .expect("install_builtin_ai failed");

            let cfg = AiConfig {
                builtin_preset: preset,
                tone: "Vriendelijk (je/jij)".to_string(),
                custom_instructions: "Noem de applicatie altijd het 'factuurportaal'.".to_string(),
            };

            let t0 = Instant::now();
            let mut last_pct = 0.0f32;
            let res = polish_project_with_ai_with_progress(&proj, &tmp, &cfg, "nl", |frac, text| {
                if frac > last_pct + 0.12 || frac >= 1.0 {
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
                "[E2E {:?} OK] Finished in {:.2}s | photos={} ocr_labels={} warnings={} timeouts={} llm_rewritten={}",
                preset,
                elapsed,
                res.photos_checked,
                res.labels_from_photos,
                res.warnings_found,
                res.timed_out_steps,
                res.llm_rewritten_steps
            );
            println!("  Subtitle: {:?}", res.subtitle);
            println!("  Intro:    {:?}", res.introduction);
            for s in &res.steps {
                println!(
                    "  Step {}: {}\n    Uitleg: {}\n    Tip:    {}",
                    s.index + 1,
                    s.title,
                    s.description,
                    s.tip
                );
                assert!(!s.title.contains('<'));
                assert!(!s.description.contains('<'));
                assert!(!s.description.contains('|'));
                assert!(!s.step_id.is_empty());
            }
            assert_eq!(res.steps.len(), proj.steps.len());
            assert_eq!(res.timed_out_steps, 0, "Expected 0 timeouts with fast Q4_K_M + prefix KV-cache!");
            assert!(res.llm_rewritten_steps >= 3, "Expected LLM to rewrite at least 3/4 steps!");
        }

        // Real mid-flight cancellation test on Qwen15B
        local_llm::reset_cancel_flag();
        let proj2 = proj.clone();
        let cfg2 = AiConfig {
            builtin_preset: BuiltInModelPreset::Qwen15B,
            tone: "Vriendelijk (je/jij)".to_string(),
            custom_instructions: String::new(),
        };
        let t_cancel_start = Instant::now();
        let cancel_handle = std::thread::spawn(|| {
            std::thread::sleep(Duration::from_millis(600));
            cancel_active_ai_task();
        });
        let cancel_res = polish_project_with_ai_with_progress(&proj2, &tmp, &cfg2, "nl", |_, _| {});
        cancel_handle.join().unwrap();
        let cancel_elapsed = t_cancel_start.elapsed().as_secs_f32();
        println!(
            "[CANCEL TEST Qwen15B] Returned in {:.2}s -> {:?}",
            cancel_elapsed,
            cancel_res.as_ref().err()
        );
        assert_eq!(cancel_res.err().as_deref(), Some(CANCELLED_ERR));
        assert!(cancel_elapsed < 3.5, "Cancellation took too long: {:.2}s", cancel_elapsed);

        let _ = std::fs::remove_dir_all(&tmp);
    }
}
