use crate::local_llm;
use crate::local_ocr;
use crate::model::{AiConfig, BuiltInModelPreset, NormRect, Project, Step, StepKind};
use serde::{Deserialize, Serialize};
use std::fs::{self, File};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::time::Duration;

#[derive(Debug, Clone, Deserialize)]
pub struct AiPolishedStep {
    pub index: usize,
    pub title: String,
    pub description: String,
    #[serde(default)]
    pub tip: String,
    #[serde(default)]
    pub flagged_misclick: bool,
}

#[derive(Debug, Clone, Deserialize)]
pub struct AiPolishResult {
    pub title: Option<String>,
    pub subtitle: Option<String>,
    pub introduction: Option<String>,
    pub steps: Vec<AiPolishedStep>,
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

#[derive(Serialize)]
struct StepInputForAi<'a> {
    index: usize,
    action: &'a str,
    app: &'a str,
    window: &'a str,
    element_name: &'a str,
    element_type: &'a str,
    typed_text: Option<&'a str>,
    current_title: &'a str,
    current_description: &'a str,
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
    local_llm::unload_local_llm();
}

/// Removes any legacy v0.1–v0.3 external `local-ai\bin\` executables/DLLs so Windows Security
/// never complains about leftover files.
pub fn cleanup_legacy_llama_binaries() {
    let legacy_bin = local_ai_dir().join("bin");
    if legacy_bin.exists() {
        let _ = fs::remove_dir_all(&legacy_bin);
    }
    let legacy_zip = local_ai_dir().join("llama-engine.zip");
    if legacy_zip.exists() {
        let _ = fs::remove_file(&legacy_zip);
    }
}

/// One-click downloader for the built-in local writing assistant.
/// Downloads only a single data file (never external `.exe` or `.dll` files).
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
    if !model_dest.exists() {
        let agent = build_http_agent(Duration::from_secs(600));
        let tmp_dest = model_dest.with_extension("gguf.part");
        download_file_with_progress(
            &agent,
            preset.download_url(),
            &tmp_dest,
            0.02,
            0.98,
            &mut on_progress,
        )?;
        fs::rename(&tmp_dest, &model_dest)
            .map_err(|_| "Kon de gedownloade schrijfhulp niet opslaan.".to_string())?;
    }

    on_progress(1.0, "De schrijfhulp is gedownload en klaar voor gebruik!".to_string());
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
    let resp = agent
        .get(url)
        .set("User-Agent", "GuideSlide/0.4")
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

/// Instant built-in Dutch polisher — works immediately without any download.
pub fn smart_offline_polish(project: &Project) -> AiPolishResult {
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
    let intro = if apps.len() > 1 {
        format!(
            "In deze handleiding doorloop je {} stappen in {}. Volg de genummerde markeringen op elk scherm.",
            project.steps.len(),
            apps.join(" en ")
        )
    } else {
        format!(
            "In deze handleiding zie je in {} overzichtelijke stappen hoe je deze taak uitvoert in {}. Volg steeds de genummerde cirkel op het scherm.",
            project.steps.len(),
            primary_app
        )
    };

    let mut polished = Vec::with_capacity(project.steps.len());
    for (i, step) in project.steps.iter().enumerate() {
        let mut title = step.title.trim().to_string();
        let mut desc = step.description.trim().to_string();
        let mut tip = step.tip.trim().to_string();

        let mut flagged = false;
        if i > 0 {
            let prev = &project.steps[i - 1];
            if prev.kind == step.kind && prev.kind == StepKind::LeftClick {
                if let (Some((ax, ay)), Some((bx, by))) = (prev.click_pos, step.click_pos) {
                    let dist = ((ax - bx).powi(2) + (ay - by).powi(2)).sqrt();
                    let dt = (step.timestamp - prev.timestamp).num_milliseconds().abs();
                    if dist < 0.015 && dt < 2000 {
                        flagged = true;
                    }
                }
            }
        }

        if desc.is_empty() || desc.starts_with("Klik op de gemarkeerde plek") {
            let name = step.ui_info.name.trim();
            if !name.is_empty() {
                desc = format!(
                    "Klik op '{}' in {} om verder te gaan naar de volgende stap.",
                    name,
                    if step.ui_info.app_name.is_empty() {
                        "het scherm"
                    } else {
                        &step.ui_info.app_name
                    }
                );
            }
        }
        if !desc.ends_with('.') && !desc.ends_with('!') && !desc.ends_with('?') && !desc.is_empty() {
            desc.push('.');
        }

        if let Some(first) = title.chars().next() {
            let rest: String = title.chars().skip(1).collect();
            title = format!("{}{}", first.to_uppercase(), rest);
        }

        if tip.is_empty() {
            if step.ui_info.is_password || step.mask_typed_text {
                tip = "Let op: vul hier je eigen gegevens in (de invoer is onleesbaar gemaakt)."
                    .to_string();
            } else if step.kind == StepKind::DoubleClick {
                tip = "Klik twee keer snel achter elkaar met de linkermuisknop.".to_string();
            } else if step.kind == StepKind::RightClick {
                tip = "Gebruik de rechtermuisknop om het menu te openen.".to_string();
            } else if step.kind == StepKind::TypeText && step.ui_info.control_type == "Edit" {
                tip = "Druk na het typen op Enter of klik door naar het volgende veld.".to_string();
            }
        }

        polished.push(AiPolishedStep {
            index: i,
            title,
            description: desc,
            tip,
            flagged_misclick: flagged,
        });
    }

    AiPolishResult {
        title: if project.title.trim().is_empty() || project.title == "Nieuwe handleiding" {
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
    }
}

/// Rewrites all guide steps 100% locally inside GuideSlide (zero cloud, zero external servers).
pub fn polish_project_with_ai(
    project: &Project,
    cfg: &AiConfig,
) -> Result<AiPolishResult, String> {
    if project.steps.is_empty() {
        return Err("Voeg eerst minstens één stap toe voordat je de teksten laat verbeteren.".to_string());
    }

    cleanup_legacy_llama_binaries();
    let model_path = builtin_model_path(cfg.builtin_preset);

    let inputs: Vec<StepInputForAi> = project
        .steps
        .iter()
        .enumerate()
        .map(|(i, s)| StepInputForAi {
            index: i,
            action: s.kind.label_nl(),
            app: &s.ui_info.app_name,
            window: &s.ui_info.window_title,
            element_name: &s.ui_info.name,
            element_type: &s.ui_info.control_type,
            typed_text: if s.mask_typed_text {
                Some("[verborgen]")
            } else {
                s.typed_text.as_deref()
            },
            current_title: &s.title,
            current_description: &s.description,
        })
        .collect();

    let steps_json = serde_json::to_string(&inputs).map_err(|e| e.to_string())?;
    let system_prompt = format!(
        "Je bent een technisch schrijver voor softwarehandleidingen. \
Schrijf in {}. \
Zet ruwe klik- en typ-stappen om naar een duidelijke stap-voor-stap handleiding. \
Antwoord ALLEEN met geldig JSON zonder extra tekst:\n\
{{\"title\":\"Korte titel\",\"subtitle\":\"Korte ondertitel\",\"introduction\":\"1-2 zinnen inleiding\",\"steps\":[{{\"index\":0,\"title\":\"Korte actietitel\",\"description\":\"Duidelijke uitleg in 1-2 zinnen.\",\"tip\":\"\",\"flagged_misclick\":false}}]}}",
        cfg.tone
    );

    let user_prompt = format!(
        "Huidige titel: {}\nRuwe stappen:\n{}",
        project.title, steps_json
    );

    let max_tokens = (220 + project.steps.len() * 110).clamp(320, 1400);
    let raw = local_llm::run_inprocess_qwen_chat(
        cfg.builtin_preset,
        &model_path,
        &system_prompt,
        &user_prompt,
        max_tokens,
    )?;
    let cleaned = extract_json_block(&raw);
    serde_json::from_str::<AiPolishResult>(&cleaned).map_err(|_| {
        "De schrijfhulp kon het antwoord niet goed verwerken. Probeer het nog een keer of klik op het toverstafje om de teksten direct netjes te maken."
            .to_string()
    })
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

fn extract_json_block(raw: &str) -> String {
    let trimmed = raw.trim();
    if let Some(start) = trimmed.find("```json") {
        let rest = &trimmed[start + 7..];
        if let Some(end) = rest.find("```") {
            return rest[..end].trim().to_string();
        }
    }
    if let Some(start) = trimmed.find("```") {
        let rest = &trimmed[start + 3..];
        if let Some(end) = rest.find("```") {
            return rest[..end].trim().to_string();
        }
    }
    if let (Some(a), Some(b)) = (trimmed.find('{'), trimmed.rfind('}')) {
        if b >= a {
            return trimmed[a..=b].to_string();
        }
    }
    trimmed.to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extracts_fenced_json() {
        let raw = "Hier is het resultaat:\n```json\n{\"title\":\"Test\",\"steps\":[]}\n```\n";
        assert_eq!(extract_json_block(raw), r#"{"title":"Test","steps":[]}"#);
    }

    #[test]
    fn legacy_settings_with_cloud_or_ollama_fields_still_parse_cleanly() {
        let legacy_json = r#"{"provider":"OllamaLocal","builtin_preset":"Qwen15B","endpoint_url":"http://localhost:11434","api_key":"old","model_name":"gemma3","tone":"Helder Nederlands"}"#;
        let parsed: AiConfig = serde_json::from_str(legacy_json).unwrap();
        assert_eq!(parsed.builtin_preset, BuiltInModelPreset::Qwen15B);
        assert_eq!(parsed.tone, "Helder Nederlands");
    }
}
