use crate::local_llm;
use crate::local_ocr;
use crate::model::{AiConfig, AiProvider, BuiltInModelPreset, NormRect, Project, Step, StepKind};
use crate::render::{draw_filled_circle_aa, draw_ring_aa};
use base64::{engine::general_purpose::STANDARD as B64, Engine};
use image::{codecs::jpeg::JpegEncoder, imageops, Rgba};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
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
    #[serde(default)]
    pub engine_used: String,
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

/// Pure-Rust in-process inference needs ONLY the `.gguf` data file — zero external `.exe` or `.dll`!
pub fn is_builtin_ai_installed(preset: BuiltInModelPreset) -> bool {
    builtin_model_path(preset).exists()
}

pub fn shutdown_builtin_ai() {
    local_llm::unload_local_llm();
}

/// Removes any legacy v0.1–v0.3 external `local-ai\bin\` (`llama-server.exe` / `ggml-*.dll`)
/// so Windows Smart App Control never encounters unsigned external binaries.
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

/// One-click downloader for the built-in 100% pure-Rust local AI model (`.gguf` data file ONLY).
/// Never downloads or executes external `.exe` or `.dll` binaries.
pub fn install_builtin_ai(
    preset: BuiltInModelPreset,
    mut on_progress: impl FnMut(f32, String),
) -> Result<(), String> {
    cleanup_legacy_llama_binaries();

    let models_dir = local_ai_dir().join("models");
    fs::create_dir_all(&models_dir).map_err(|e| e.to_string())?;

    let model_dest = builtin_model_path(preset);
    if !model_dest.exists() {
        let agent = build_http_agent(Duration::from_secs(600));
        let tmp_dest = model_dest.with_extension("gguf.part");
        download_file_with_progress(
            &agent,
            preset.download_url(),
            &tmp_dest,
            preset.filename(),
            0.02,
            0.98,
            &mut on_progress,
        )?;
        fs::rename(&tmp_dest, &model_dest)
            .map_err(|e| format!("Kon gedownload model niet opslaan: {e}"))?;
    }

    on_progress(
        1.0,
        "Lokaal AI-model opgeslagen — draait 100% binnen GuideSlide (zonder externe .exe/.dll)!"
            .to_string(),
    );
    Ok(())
}

fn download_file_with_progress(
    agent: &ureq::Agent,
    url: &str,
    dest: &Path,
    label: &str,
    p_start: f32,
    p_end: f32,
    on_progress: &mut impl FnMut(f32, String),
) -> Result<(), String> {
    let resp = agent
        .get(url)
        .set("User-Agent", "GuideSlide/0.4")
        .call()
        .map_err(|e| format!("Download fout ({label}): {e}"))?;

    let total_bytes: Option<u64> = resp
        .header("Content-Length")
        .and_then(|s| s.parse::<u64>().ok());

    let mut reader = resp.into_reader();
    let mut file = File::create(dest).map_err(|e| format!("Bestand maken mislukt: {e}"))?;

    let mut buf = [0u8; 64 * 1024];
    let mut downloaded: u64 = 0;
    let mut last_report: u64 = 0;

    loop {
        let n = reader
            .read(&mut buf)
            .map_err(|e| format!("Leesfout tijdens download ({label}): {e}"))?;
        if n == 0 {
            break;
        }
        file.write_all(&buf[..n])
            .map_err(|e| format!("Schrijffout ({label}): {e}"))?;
        downloaded += n as u64;

        if downloaded.saturating_sub(last_report) >= 512 * 1024 {
            last_report = downloaded;
            let mb = downloaded as f64 / (1024.0 * 1024.0);
            let (frac, msg) = if let Some(tot) = total_bytes.filter(|&t| t > 0) {
                let tot_mb = tot as f64 / (1024.0 * 1024.0);
                let f = (downloaded as f32 / tot as f32).clamp(0.0, 1.0);
                (
                    p_start + f * (p_end - p_start),
                    format!("Downloaden {label}: {mb:.1} / {tot_mb:.0} MB ({:.0}%)", f * 100.0),
                )
            } else {
                ((p_start + p_end) * 0.5, format!("Downloaden {label}: {mb:.1} MB..."))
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

/// Strictly validates that an Ollama endpoint points to localhost / loopback (100% local-only).
fn validate_local_ollama_url(raw: &str) -> Result<String, String> {
    let trimmed = raw.trim().trim_end_matches('/');
    let base = if trimmed.is_empty() {
        "http://localhost:11434".to_string()
    } else {
        trimmed.to_string()
    };
    let lower = base.to_lowercase();
    let is_local = lower.starts_with("http://localhost")
        || lower.starts_with("https://localhost")
        || lower.starts_with("http://127.0.0.1")
        || lower.starts_with("https://127.0.0.1")
        || lower.starts_with("http://[::1]");
    if !is_local {
        return Err(
            "GuideSlide werkt 100% lokaal: Ollama-adres moet op localhost of 127.0.0.1 draaien."
                .to_string(),
        );
    }
    Ok(base)
}

/// Instant 0-MB offline Dutch manual polisher — works out of the box with zero downloads!
/// Cleans phrasing, detects duplicate accidental clicks, adds helpful tips, and crafts a crisp intro.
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
        .unwrap_or_else(|| "de applicatie".to_string());
    let intro = if apps.len() > 1 {
        format!(
            "In deze stapsgewijze handleiding doorloop je {} stappen in {}. Volg de genummerde markeringen op elk scherm.",
            project.steps.len(),
            apps.join(" en ")
        )
    } else {
        format!(
            "In deze stapsgewijze handleiding leer je in {} overzichtelijke stappen hoe je deze taak uitvoert in {}. Volg steeds de genummerde cirkel op het scherm.",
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
                tip = "Let op: gebruik hier je eigen persoonlijke gegevens (invoer is afgeschermd)."
                    .to_string();
            } else if step.kind == StepKind::DoubleClick {
                tip = "Klik twee keer snel achter elkaar met de linkermuisknop.".to_string();
            } else if step.kind == StepKind::RightClick {
                tip = "Gebruik de rechtermuisknop om het snelmenu te openen.".to_string();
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

/// Tests connectivity to local Ollama (localhost only) and returns available model names.
pub fn list_ollama_models(endpoint: &str) -> Result<Vec<String>, String> {
    let base = validate_local_ollama_url(endpoint)?;
    let url = format!("{base}/api/tags");
    let agent = build_http_agent(Duration::from_secs(10));
    let resp = agent
        .get(&url)
        .call()
        .map_err(|e| format!("Kan lokale Ollama niet bereiken op {url}: {e}"))?;
    let val: Value = resp
        .into_json()
        .map_err(|e| format!("Ongeldig Ollama-antwoord: {e}"))?;
    let models = val["models"]
        .as_array()
        .map(|arr| {
            arr.iter()
                .filter_map(|m| m["name"].as_str().map(String::from))
                .collect()
        })
        .unwrap_or_default();
    Ok(models)
}

/// Polishes all guide steps 100% locally using either:
/// - In-process pure-Rust Qwen 2.5 GGUF (`candle`, zero external binaries)
/// - Local Ollama (`localhost:11434`)
pub fn polish_project_with_ai(
    project: &Project,
    cfg: &AiConfig,
) -> Result<AiPolishResult, String> {
    if project.steps.is_empty() {
        return Err(
            "Voeg eerst minstens één stap toe voordat AI de handleiding verbetert.".to_string(),
        );
    }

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
    let raw = call_local_llm(cfg, &system_prompt, &user_prompt, None, max_tokens)?;
    let cleaned = extract_json_block(&raw);
    serde_json::from_str::<AiPolishResult>(&cleaned).map_err(|e| {
        format!("Lokale AI gaf geen geldig JSON terug ({e}). Probeer eventueel het grotere 1.5B model of 'Snel opschonen'.\nAntwoord:\n{cleaned}")
    })
}

/// 100% Local step button/label recognition (zero cloud APIs):
/// - BuiltInLocal: uses Microsoft's built-in signed Windows OCR (`Windows.Media.Ocr`, ~30 ms, 0 MB download).
/// - OllamaLocal: tries local Ollama Vision on `localhost` first, falling back smoothly to local Windows OCR.
pub fn analyze_step_vision(
    step: &Step,
    project_dir: &Path,
    cfg: &AiConfig,
) -> Result<AiStepVisionResult, String> {
    let Some(path) = Project::resolve_screenshot_path(project_dir, step) else {
        return Err("Deze stap heeft geen screenshot.".to_string());
    };
    let raw_img = image::open(&path)
        .map_err(|e| format!("Kon screenshot niet openen: {e}"))?
        .to_rgba8();

    // If user explicitly chose local Ollama, try local Ollama Vision first (100% localhost)
    if cfg.provider == AiProvider::OllamaLocal {
        if let Ok(mut res) = analyze_step_with_local_ollama_vision(&raw_img, step, cfg) {
            res.engine_used = format!("Lokale Ollama ({})", cfg.model_name);
            return Ok(res);
        }
    }

    // Default (and instant fallback): 100% local built-in Windows OS OCR!
    let ocr = local_ocr::recognize_clicked_button_local(&raw_img, step)?;
    Ok(AiStepVisionResult {
        title: ocr.title,
        description: ocr.description,
        tip: ocr.tip,
        detected_label: Some(ocr.detected_label),
        detected_rect: ocr.detected_rect,
        engine_used: "Windows Lokale OCR".to_string(),
    })
}

fn analyze_step_with_local_ollama_vision(
    raw_img: &image::RgbaImage,
    step: &Step,
    cfg: &AiConfig,
) -> Result<AiStepVisionResult, String> {
    let mut img = raw_img.clone();
    let (w, h) = (img.width(), img.height());
    let (cx_n, cy_n) = step.click_pos.unwrap_or((0.5, 0.5));

    let px = cx_n * w as f32;
    let py = cy_n * h as f32;
    draw_ring_aa(&mut img, px, py, 20.0, 4.0, Rgba([239, 68, 68, 255]));
    draw_filled_circle_aa(&mut img, px, py, 4.0, Rgba([239, 68, 68, 255]));

    let cw = 640u32.min(w);
    let ch = 420u32.min(h);
    let x0 = (px as i32 - (cw as i32) / 2).clamp(0, (w - cw) as i32) as u32;
    let y0 = (py as i32 - (ch as i32) / 2).clamp(0, (h - ch) as i32) as u32;
    let cropped = imageops::crop_imm(&img, x0, y0, cw, ch).to_image();

    let rgb = image::DynamicImage::ImageRgba8(cropped).to_rgb8();
    let mut jpeg_bytes = Vec::new();
    let mut enc = JpegEncoder::new_with_quality(&mut jpeg_bytes, 82);
    enc.encode_image(&rgb)
        .map_err(|e| format!("JPEG encoding fout: {e}"))?;
    let b64 = B64.encode(&jpeg_bytes);

    let system_prompt = format!(
        "Je bent een assistent voor softwarehandleidingen ({}). \
Je krijgt een screenshot met een RODE CIRKEL precies op de klikplek. \
Beschrijf precies op welke knop, icoon of invoerveld wordt geklikt. \
Antwoord ALLEEN met geldig JSON:\n\
{{\"title\":\"Korte actietitel\",\"description\":\"Duidelijke uitleg in 1-2 zinnen\",\"tip\":\"\"}}",
        cfg.tone
    );
    let user_prompt = format!(
        "App: {} | Venster: {} | Actie: {} | Bestaande naam: {}",
        step.ui_info.app_name,
        step.ui_info.window_title,
        step.kind.label_nl(),
        step.ui_info.name
    );

    let raw = call_local_llm(cfg, &system_prompt, &user_prompt, Some(&b64), 260)?;
    let cleaned = extract_json_block(&raw);
    serde_json::from_str::<AiStepVisionResult>(&cleaned)
        .map_err(|e| format!("Lokale Ollama Vision gaf geen geldig JSON terug ({e})."))
}

fn call_local_llm(
    cfg: &AiConfig,
    system_prompt: &str,
    user_prompt: &str,
    jpeg_base64: Option<&str>,
    max_new_tokens: usize,
) -> Result<String, String> {
    match cfg.provider {
        AiProvider::BuiltInLocal => {
            cleanup_legacy_llama_binaries();
            let model_path = builtin_model_path(cfg.builtin_preset);
            local_llm::run_inprocess_qwen_chat(
                cfg.builtin_preset,
                &model_path,
                system_prompt,
                user_prompt,
                max_new_tokens,
            )
        }
        AiProvider::OllamaLocal => {
            let base = validate_local_ollama_url(&cfg.endpoint_url)?;
            let url = format!("{base}/api/chat");
            let agent = build_http_agent(Duration::from_secs(120));
            let mut user_msg = json!({
                "role": "user",
                "content": user_prompt,
            });
            if let Some(img) = jpeg_base64 {
                user_msg["images"] = json!([img]);
            }
            let body = json!({
                "model": cfg.model_name,
                "stream": false,
                "format": "json",
                "messages": [
                    { "role": "system", "content": system_prompt },
                    user_msg
                ]
            });

            let resp = agent.post(&url).send_json(body).map_err(|e| {
                format!(
                    "Lokale Ollama fout ({url}): {e}\nTip: draait Ollama lokaal en is model '{}' gedownload?",
                    cfg.model_name
                )
            })?;
            let val: Value = resp.into_json().map_err(|e| e.to_string())?;
            val["message"]["content"]
                .as_str()
                .map(String::from)
                .ok_or_else(|| format!("Onverwacht Ollama-antwoord: {val}"))
        }
    }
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
    fn rejects_non_local_ollama_endpoint() {
        assert!(validate_local_ollama_url("http://localhost:11434").is_ok());
        assert!(validate_local_ollama_url("http://127.0.0.1:11434").is_ok());
        assert!(validate_local_ollama_url("https://api.openai.com").is_err());
    }

    #[test]
    fn legacy_cloud_provider_deserializes_as_builtin_local() {
        let legacy_json = r#"{"provider":"GeminiApi","endpoint_url":"","api_key":"secret","model_name":"gemini","tone":"NL"}"#;
        let parsed: AiConfig = serde_json::from_str(legacy_json).unwrap();
        assert_eq!(parsed.provider, AiProvider::BuiltInLocal);
    }
}
