//! 100% local, zero-download Windows screenshot inspection & step-text refinement.
//!
//! Uses only Windows UI Automation metadata captured during recording plus Windows' built-in
//! `Windows.Media.Ocr` engine (`crate::local_ocr`) — zero LLM models, zero downloads, instant
//! startup, and full privacy.

use crate::local_ocr::{self, ScreenshotAnalysis};
use crate::model::{truncate_str, NormRect, Project, Step, StepKind};
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

pub const CANCELLED_ERR: &str = "__CANCELLED__";

static ACTIVE_TASK_CANCEL: AtomicBool = AtomicBool::new(false);

pub fn cancel_active_ai_task() {
    ACTIVE_TASK_CANCEL.store(true, Ordering::SeqCst);
}

pub fn reset_cancel_flag() {
    ACTIVE_TASK_CANCEL.store(false, Ordering::SeqCst);
}

pub fn is_cancelled() -> bool {
    ACTIVE_TASK_CANCEL.load(Ordering::SeqCst)
}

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
    #[serde(default)]
    pub auto_blur_rects: Vec<NormRect>,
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
}

#[derive(Debug, Clone, Serialize, Deserialize)]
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

fn legacy_local_ai_dir() -> PathBuf {
    directories::ProjectDirs::from("nl", "Guideslide", "Guideslide")
        .map(|d| d.data_local_dir().join("local-ai"))
        .unwrap_or_else(|| PathBuf::from("local-ai"))
}

/// Removes the legacy `%LOCALAPPDATA%\Guideslide\Guideslide\data\local-ai` directory left behind
/// by v0.8.x or earlier (reclaiming gigabytes of old `.gguf` models and binaries automatically).
pub fn cleanup_legacy_llama_binaries() {
    let dir = legacy_local_ai_dir();
    if dir.exists() {
        let _ = fs::remove_dir_all(&dir);
    }
}

fn preserve_existing_tip(step: &Step) -> String {
    step.tip.trim().to_string()
}

fn ensure_sentence_end(mut s: String) -> String {
    let trimmed = s.trim().to_string();
    if trimmed.is_empty() {
        return trimmed;
    }
    s = trimmed;
    if !matches!(s.chars().last(), Some('.' | '!' | '?' | '…')) {
        s.push('.');
    }
    s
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
    if matches!(
        step.kind,
        StepKind::LeftClick | StepKind::RightClick | StepKind::DoubleClick
    ) && is_explorer_app_name(&step.ui_info.app_name)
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
        && step
            .ui_info
            .window_title
            .trim()
            .eq_ignore_ascii_case("Program Manager")
}

/// When the user clicks an icon on the Windows Taskbar or Desktop and neither UIA nor OCR captured
/// its label (e.g. icon-only pinned apps like Microsoft Edge), infers the launched application name
/// from the next step's window if it switched to a real application.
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
    if is_explorer_app_name(&step.ui_info.app_name) && is_explorer_app_name(next_app) {
        if next.ui_info.window_title.trim().is_empty()
            || next
                .ui_info
                .window_title
                .trim()
                .eq_ignore_ascii_case("Program Manager")
        {
            return None;
        }
    }
    Some(truncate_str(next_app, 48))
}

fn format_app_location(step: &Step, eff_label: &str, is_nl: bool) -> String {
    if is_taskbar_click(step) {
        return if is_nl {
            " op de taakbalk".to_string()
        } else {
            " on the taskbar".to_string()
        };
    }
    if is_desktop_click(step) {
        return if is_nl {
            " op het bureaublad".to_string()
        } else {
            " on the desktop".to_string()
        };
    }
    let app = step.ui_info.app_name.trim();
    if app.is_empty() || (!eff_label.is_empty() && app.eq_ignore_ascii_case(eff_label)) {
        String::new()
    } else {
        format!(" in {app}")
    }
}

fn join_list(items: &[String], conj: &str) -> String {
    match items.len() {
        0 => String::new(),
        1 => items[0].clone(),
        2 => format!("{} {conj} {}", items[0], items[1]),
        _ => format!(
            "{} {conj} {}",
            items[..items.len() - 1].join(", "),
            items[items.len() - 1]
        ),
    }
}

/// Resolves the most accurate UI button/field label by combining Windows UI Automation with
/// real text read directly from the step's screenshot via Windows OCR, plus taskbar/desktop
/// launch inference from the following step when an icon-only button has no visible text.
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
    let is_nl = lang.eq_ignore_ascii_case("nl") || lang.to_ascii_lowercase().starts_with("nl");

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
                    let lbl = if is_nl { "adresbalk" } else { "address bar" };
                    return (lbl.to_string(), false);
                }
            }
            if analysis
                .screen_headings
                .iter()
                .any(|h| h.eq_ignore_ascii_case("Google"))
                || raw_uia.eq_ignore_ascii_case("Google")
            {
                let lbl = if is_nl {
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

/// Cleans browser/app suffixes from window titles (e.g. `"Reddit News - Brave"` -> `"Reddit News"`),
/// and ALWAYS prefers clean Win32 window titles over noisy top-of-screen OCR fragments.
fn resolve_step_screen_name(step: &Step, an: &ScreenshotAnalysis) -> Option<String> {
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

fn is_auto_generated_title(step: &Step, lang: &str) -> bool {
    let cur = step.title.trim();
    if cur.is_empty() {
        return true;
    }
    let (auto_title_lang, _) = Step::build_auto_text_localized(
        lang,
        step.kind,
        &step.ui_info,
        step.typed_text.as_deref(),
        step.mask_typed_text,
    );
    if cur.eq_ignore_ascii_case(auto_title_lang.trim()) {
        return true;
    }
    let (auto_title_nl, _) = Step::build_auto_text_nl(
        step.kind,
        &step.ui_info,
        step.typed_text.as_deref(),
        step.mask_typed_text,
    );
    if cur.eq_ignore_ascii_case(auto_title_nl.trim()) {
        return true;
    }
    let low = cur.to_lowercase();
    low.starts_with("klik op ")
        || low.starts_with("rechtsklik op ")
        || low.starts_with("dubbelklik op ")
        || low.starts_with("typ in ")
        || low.starts_with("vul ")
        || low.starts_with("druk op ")
        || low.starts_with("click ")
        || low.starts_with("right-click ")
        || low.starts_with("double-click ")
        || low.starts_with("type in ")
        || low.starts_with("press ")
        || low == "open het contextmenu"
        || low == "open context menu"
        || low == "nieuwe afbeelding"
        || low == "new screenshot"
        || low == "notitie / uitleg"
        || low == "uitleg / notitie"
        || low == "note / explanation"
}

fn is_default_project_subtitle(sub: &str) -> bool {
    let t = sub.trim();
    Project::is_default_cover_subtitle(t)
        || t.starts_with("Stapsgewijze werkinstructie (")
        || t.starts_with("Step-by-step guide (")
}

fn is_default_project_intro(intro: &str) -> bool {
    Project::is_default_cover_intro(intro)
}

fn is_auto_generated_description(step: &Step, lang: &str) -> bool {
    let cur = step.description.trim();
    if cur.is_empty() {
        return true;
    }
    let (_, auto_desc_lang) = Step::build_auto_text_localized(
        lang,
        step.kind,
        &step.ui_info,
        step.typed_text.as_deref(),
        step.mask_typed_text,
    );
    if cur.eq_ignore_ascii_case(auto_desc_lang.trim()) {
        return true;
    }
    let (_, auto_desc_nl) = Step::build_auto_text_nl(
        step.kind,
        &step.ui_info,
        step.typed_text.as_deref(),
        step.mask_typed_text,
    );
    if cur.eq_ignore_ascii_case(auto_desc_nl.trim()) {
        return true;
    }
    let low = cur.to_lowercase();
    (low.starts_with("klik op '")
        && (low.ends_with("om door te gaan.") || low.ends_with("om deze actie uit te voeren.")))
        || low.starts_with("klik op de gemarkeerde plek")
        || (low.starts_with("typ '") && low.contains(" in het "))
        || low.starts_with("gebruik de sneltoets ")
        || (low.starts_with("dubbelklik op '") && low.ends_with("om dit te openen."))
        || low.starts_with("click the highlighted area")
        || (low.starts_with("click '") && low.ends_with("to continue."))
        || low.starts_with("press the shortcut ")
}

fn format_typed_for_text(step: &Step, is_nl: bool) -> Option<String> {
    let raw = step.typed_text.as_deref()?.trim();
    if raw.is_empty() {
        return None;
    }
    if step.mask_typed_text || step.ui_info.is_password {
        Some(if is_nl {
            "[verborgen gegevens]".to_string()
        } else {
            "[hidden input]".to_string()
        })
    } else {
        Some(truncate_str(raw, 72))
    }
}

/// Instant 100% local Windows screenshot inspection + step-text check (zero AI models).
pub fn smart_offline_polish(project: &Project, project_dir: &Path) -> AiPolishResult {
    smart_offline_polish_with_progress(project, project_dir, |_, _| {})
        .unwrap_or_else(|_| build_offline_polish_from_analyses(project, &[]))
}

/// Cancellable, progress-reporting local screenshot inspection + Windows OCR check.
pub fn smart_offline_polish_with_progress(
    project: &Project,
    project_dir: &Path,
    mut on_progress: impl FnMut(f32, String),
) -> Result<AiPolishResult, String> {
    let lang = project.effective_language();
    let is_nl = lang.eq_ignore_ascii_case("nl") || lang.to_ascii_lowercase().starts_with("nl");
    if project.steps.is_empty() {
        return Err(if is_nl {
            "Voeg eerst minstens één dia toe.".to_string()
        } else {
            "Add at least one slide first.".to_string()
        });
    }
    on_progress(
        0.05,
        if is_nl {
            "Foto's bekijken en controleren…".to_string()
        } else {
            "Inspecting screenshots…".to_string()
        },
    );
    let analyses = local_ocr::analyze_project_screenshots(
        project,
        project_dir,
        |idx, tot| {
            let frac = 0.08 + 0.86 * (idx as f32 / tot.max(1) as f32);
            on_progress(
                frac,
                if is_nl {
                    format!("Foto {} van {} controleren…", idx + 1, tot)
                } else {
                    format!("Checking screenshot {} of {}…", idx + 1, tot)
                },
            );
        },
        is_cancelled,
    );
    if is_cancelled() {
        return Err(CANCELLED_ERR.to_string());
    }
    let res = build_offline_polish_from_analyses(project, &analyses);
    on_progress(
        1.0,
        if is_nl {
            "Foto's gecontroleerd en teksten bijgewerkt!".to_string()
        } else {
            "Screenshots checked and step labels updated!".to_string()
        },
    );
    Ok(res)
}

pub fn build_offline_polish_from_analyses(
    project: &Project,
    analyses: &[ScreenshotAnalysis],
) -> AiPolishResult {
    let lang = project.effective_language();
    let is_nl = lang.eq_ignore_ascii_case("nl") || lang.to_ascii_lowercase().starts_with("nl");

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

    let primary_app = display_apps.first().cloned().unwrap_or_else(|| {
        if is_nl {
            "het programma".to_string()
        } else {
            "the application".to_string()
        }
    });

    let mut resolved_labels: Vec<(String, bool)> = Vec::with_capacity(project.steps.len());
    for (i, step) in project.steps.iter().enumerate() {
        let an = analyses.get(i).cloned().unwrap_or_default();
        resolved_labels.push(resolve_effective_label(
            step,
            &an,
            project.steps.get(i + 1),
            lang,
        ));
    }

    let photos_checked = analyses.iter().filter(|a| a.photo_checked).count();
    let labels_from_photos = resolved_labels.iter().filter(|(_, from_ocr)| *from_ocr).count();
    let warnings_found = analyses
        .iter()
        .filter(|a| a.should_flag || !a.check_warning.is_empty())
        .count();

    let intro = if is_nl {
        if display_apps.len() > 1 {
            format!(
                "In deze handleiding doorloop je in {} duidelijke stappen het volledige proces in {}. Volg steeds de genummerde aanwijzingen op het scherm.",
                project.steps.len(),
                join_list(display_apps, "en")
            )
        } else {
            format!(
                "In deze handleiding zie je in {} overzichtelijke stappen hoe je deze taak stap voor stap uitvoert in {}. Volg de aanwijzingen bij elke afbeelding.",
                project.steps.len(),
                primary_app
            )
        }
    } else if display_apps.len() > 1 {
        format!(
            "This guide walks you through the full workflow in {} clear steps across {}. Follow the numbered markers on each screenshot.",
            project.steps.len(),
            join_list(display_apps, "and")
        )
    } else {
        format!(
            "This guide shows how to complete this task in {} clear steps in {}. Follow the markers on each screenshot.",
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
        let (eff_label, _from_photo) = &resolved_labels[i];

        let app_loc = format_app_location(step, eff_label, is_nl);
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

        let (mut title, mut desc) = if is_nl {
            let next_clause = useful_next_heading
                .map(|h| format!(" zodat '{h}' verschijnt"))
                .unwrap_or_else(|| " om naar de volgende stap te gaan".to_string());
            match step.kind {
                StepKind::LeftClick => {
                    if launches_next_app {
                        (
                            format!("Open '{eff_label}'"),
                            format!("Klik op '{eff_label}'{app_loc} om {eff_label} te openen."),
                        )
                    } else if !eff_label.is_empty() {
                        (
                            format!("Klik op '{eff_label}'"),
                            format!("Klik op '{eff_label}'{app_loc}{next_clause}."),
                        )
                    } else {
                        (
                            "Klik op het gemarkeerde punt".to_string(),
                            format!(
                                "Klik op de gemarkeerde plek op het scherm{app_loc}{next_clause}."
                            ),
                        )
                    }
                }
                StepKind::DoubleClick => {
                    if launches_next_app {
                        (
                            format!("Open '{eff_label}'"),
                            format!(
                                "Dubbelklik op '{eff_label}'{app_loc} om {eff_label} te openen."
                            ),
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
                    let typed = format_typed_for_text(step, true);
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
                    let k = format_typed_for_text(step, true)
                        .unwrap_or_else(|| "de sneltoets".to_string());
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
                            format!(
                                "Sleep het gemarkeerde onderdeel{app_loc} naar de aangegeven bestemming."
                            ),
                        )
                    }
                }
                StepKind::ManualNote => (
                    step.title.trim().to_string(),
                    step.description.trim().to_string(),
                ),
            }
        } else {
            // Non-Dutch guides: build cleanly localized text using the enriched UI/OCR label!
            let mut ui_enriched = step.ui_info.clone();
            if !eff_label.is_empty() {
                ui_enriched.name = eff_label.clone();
            }
            match step.kind {
                StepKind::ManualNote => (
                    step.title.trim().to_string(),
                    step.description.trim().to_string(),
                ),
                StepKind::DragDrop => {
                    let existing_t = step.title.trim();
                    let existing_d = step.description.trim();
                    if !existing_t.is_empty() && !existing_d.is_empty() {
                        (existing_t.to_string(), existing_d.to_string())
                    } else {
                        Step::build_drag_text_localized(
                            lang,
                            eff_label,
                            "",
                            "",
                            &step.ui_info.app_name,
                        )
                    }
                }
                StepKind::Shortcut => {
                    let k = format_typed_for_text(step, false)
                        .unwrap_or_else(|| "Ctrl + C".to_string());
                    Step::build_shortcut_text_localized(
                        lang,
                        &k,
                        &ui_enriched,
                        step.clipboard_text.as_deref(),
                        step.mask_typed_text,
                    )
                }
                StepKind::LeftClick | StepKind::DoubleClick if launches_next_app => (
                    format!("Open '{eff_label}'"),
                    format!("Click '{eff_label}'{app_loc} to open {eff_label}."),
                ),
                _ => Step::build_auto_text_localized(
                    lang,
                    step.kind,
                    &ui_enriched,
                    step.typed_text.as_deref(),
                    step.mask_typed_text,
                ),
            }
        };

        // Always preserve custom user-written title & description (even when OCR spotted a label!)
        if !is_auto_generated_title(step, lang) && !step.title.trim().is_empty() {
            title = step.title.trim().to_string();
        }
        if !is_auto_generated_description(step, lang) && !step.description.trim().is_empty() {
            desc = step.description.trim().to_string();
        }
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
            auto_blur_rects: an.auto_blur_rects,
        });
    }

    AiPolishResult {
        project_id: project.id.clone(),
        title: if project.title.trim().is_empty()
            || Project::is_default_new_guide_title(&project.title)
            || Project::is_default_new_recording_title(&project.title)
        {
            Some(if is_nl {
                format!("Handleiding: werken met {primary_app}")
            } else {
                format!("Guide: working with {primary_app}")
            })
        } else {
            None
        },
        subtitle: if is_default_project_subtitle(&project.subtitle) {
            Some(if is_nl {
                format!("Stapsgewijze werkinstructie ({} stappen)", project.steps.len())
            } else {
                format!("Step-by-step guide ({} steps)", project.steps.len())
            })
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
    }
}

/// Reads the clicked button text 100% locally using Windows' built-in `Windows.Media.Ocr`.
pub fn analyze_step_vision_for_lang(
    step: &Step,
    project_dir: &Path,
    lang: &str,
) -> Result<AiStepVisionResult, String> {
    let is_nl = lang.eq_ignore_ascii_case("nl") || lang.to_ascii_lowercase().starts_with("nl");
    let Some(path) = Project::resolve_screenshot_path(project_dir, step) else {
        return Err(if is_nl {
            "Deze dia heeft geen afbeelding.".to_string()
        } else {
            "This slide has no screenshot.".to_string()
        });
    };
    let raw_img = image::open(&path)
        .map_err(|_| {
            if is_nl {
                "Kon de afbeelding van deze dia niet openen.".to_string()
            } else {
                "Could not open the screenshot for this slide.".to_string()
            }
        })?
        .to_rgba8();

    let ocr = local_ocr::recognize_clicked_button_local_for_lang(&raw_img, step, lang)?;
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
    fn offline_photo_check_leaves_empty_tips_empty_and_preserves_author_tips() {
        let mut proj =
            Project::new_localized("Handleiding testen", crate::model::BrandingConfig::default(), "nl");
        let mut s_type = Step::new_manual("Typ in 'Zoek'", "Typ 'github' in 'Zoek' in Microsoft Edge.");
        s_type.kind = StepKind::TypeText;
        s_type.typed_text = Some("github".to_string());
        s_type.ui_info.name = "Zoek".to_string();
        s_type.ui_info.app_name = "Microsoft Edge".to_string();
        s_type.tip.clear();

        let mut s_save = Step::new_manual("Klik op 'Opslaan'", "Klik op 'Opslaan'.");
        s_save.kind = StepKind::LeftClick;
        s_save.ui_info.name = "Opslaan".to_string();
        s_save.tip = "   ".to_string();

        let mut s_custom = Step::new_manual("Klik op 'Versturen'", "Klik op 'Versturen'.");
        s_custom.kind = StepKind::LeftClick;
        s_custom.tip = "Eigen tip van gebruiker.".to_string();

        proj.steps = vec![s_type, s_save, s_custom];
        let analyses = vec![ScreenshotAnalysis::default(); proj.steps.len()];
        let res = build_offline_polish_from_analyses(&proj, &analyses);
        assert_eq!(res.steps.len(), 3);
        assert!(res.steps[0].tip.is_empty());
        assert!(res.steps[1].tip.is_empty());
        assert_eq!(res.steps[2].tip, "Eigen tip van gebruiker.");
    }

    #[test]
    fn taskbar_edge_click_never_outputs_c_qi_and_infers_microsoft_edge() {
        let mut proj =
            Project::new_localized("Nieuwe opname", crate::model::BrandingConfig::default(), "nl");
        let mut s1 = Step::new_manual(
            "Klik op 'Microsoft Edge'",
            "Klik op 'Microsoft Edge' op de taakbalk.",
        );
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
        assert!(res.steps[0].title.contains("Microsoft Edge"));
        assert!(
            res.steps[0].description.contains("Microsoft Edge")
                && res.steps[0].description.contains("taakbalk")
                && !res.steps[0].description.contains("C QI")
        );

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
        );
    }

    #[test]
    fn offline_polish_respects_english_guide_language_and_strips_browser_suffix() {
        let mut proj =
            Project::new_localized("New recording", crate::model::BrandingConfig::default(), "en");
        let mut s1 = Step::new_manual("Click the highlighted area", "Click the highlighted area.");
        s1.kind = StepKind::LeftClick;
        s1.ui_info.app_name = "Microsoft Edge".to_string();
        s1.ui_info.window_title = "Settings - Work - Microsoft Edge".to_string();
        proj.steps = vec![s1];

        let mut an = ScreenshotAnalysis::default();
        an.clicked_label = Some("Save changes".to_string());
        an.clicked_label_exact = true;
        an.photo_checked = true;

        assert_eq!(
            resolve_step_screen_name(&proj.steps[0], &an).as_deref(),
            Some("Settings")
        );

        let res = build_offline_polish_from_analyses(&proj, &[an]);
        assert_eq!(res.steps[0].title, "Click 'Save changes'");
        assert!(res.steps[0].description.contains("Save changes"));
        assert_eq!(res.title.as_deref(), Some("Guide: working with Microsoft Edge"));
        assert_eq!(res.labels_from_photos, 1);
        assert_eq!(res.photos_checked, 1);
    }

    #[test]
    fn cancel_flag_roundtrips_cleanly() {
        reset_cancel_flag();
        assert!(!is_cancelled());
        cancel_active_ai_task();
        assert!(is_cancelled());
        reset_cancel_flag();
        assert!(!is_cancelled());
    }
}
