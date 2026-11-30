use crate::model::{AiConfig, AiProvider, BuiltInModelPreset, Project, Step, StepKind};
use crate::render::{draw_filled_circle_aa, draw_ring_aa};
use base64::{engine::general_purpose::STANDARD as B64, Engine};
use image::{codecs::jpeg::JpegEncoder, imageops, Rgba};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::fs::{self, File};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

#[cfg(windows)]
use std::os::windows::process::CommandExt;

const BUILTIN_AI_PORT: u16 = 18434;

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

struct ManagedServer {
    child: Child,
    preset: BuiltInModelPreset,
}

static BUILTIN_SERVER: OnceLock<Mutex<Option<ManagedServer>>> = OnceLock::new();

pub fn local_ai_dir() -> PathBuf {
    directories::ProjectDirs::from("nl", "Guideslide", "Guideslide")
        .map(|d| d.data_local_dir().join("local-ai"))
        .unwrap_or_else(|| PathBuf::from("local-ai"))
}

pub fn builtin_server_exe() -> PathBuf {
    local_ai_dir().join("bin").join("llama-server.exe")
}

pub fn builtin_model_path(preset: BuiltInModelPreset) -> PathBuf {
    local_ai_dir().join("models").join(preset.filename())
}

pub fn is_builtin_ai_installed(preset: BuiltInModelPreset) -> bool {
    builtin_server_exe().exists() && builtin_model_path(preset).exists()
}

pub fn shutdown_builtin_ai() {
    if let Some(lock) = BUILTIN_SERVER.get() {
        if let Ok(mut guard) = lock.lock() {
            if let Some(mut srv) = guard.take() {
                let _ = srv.child.kill();
                let _ = srv.child.wait();
            }
        }
    }
}

/// One-click installer for the built-in tiny local AI (llama-server + Qwen2.5 GGUF).
/// Reports `(progress_0_to_1, status_message)` smoothly during download & extraction.
pub fn install_builtin_ai(
    preset: BuiltInModelPreset,
    mut on_progress: impl FnMut(f32, String),
) -> Result<(), String> {
    let base = local_ai_dir();
    let bin_dir = base.join("bin");
    let models_dir = base.join("models");
    fs::create_dir_all(&bin_dir).map_err(|e| e.to_string())?;
    fs::create_dir_all(&models_dir).map_err(|e| e.to_string())?;

    let agent = build_http_agent(Duration::from_secs(600));

    // 1. Download llama-server.exe (official ggml-org/llama.cpp Windows CPU x64 release) if missing
    if !builtin_server_exe().exists() {
        on_progress(0.02, "Lokale AI-engine zoeken (llama.cpp Windows x64)...".to_string());
        let asset_url = find_llama_win_cpu_url(&agent);

        let zip_path = base.join("llama-engine.zip");
        download_file_with_progress(
            &agent,
            &asset_url,
            &zip_path,
            "AI-engine",
            0.03,
            0.22,
            &mut on_progress,
        )?;

        on_progress(0.23, "AI-engine uitpakken...".to_string());
        extract_llama_server_zip(&zip_path, &bin_dir)?;
        let _ = fs::remove_file(&zip_path);

        if !builtin_server_exe().exists() {
            return Err("llama-server.exe niet gevonden in het gedownloade archief.".to_string());
        }
    }

    // 2. Download the tiny Qwen2.5 GGUF model if missing
    let model_dest = builtin_model_path(preset);
    if !model_dest.exists() {
        let tmp_dest = model_dest.with_extension("gguf.part");
        download_file_with_progress(
            &agent,
            preset.download_url(),
            &tmp_dest,
            preset.filename(),
            0.25,
            0.98,
            &mut on_progress,
        )?;
        fs::rename(&tmp_dest, &model_dest)
            .map_err(|e| format!("Kon gedownload model niet opslaan: {e}"))?;
    }

    on_progress(1.0, "Ingebouwde lokale AI is geïnstalleerd en direct klaar!".to_string());
    Ok(())
}

/// Scans the latest 20 releases of ggml-org/llama.cpp for a real Windows x64 CPU zip,
/// with a verified direct fallback URL if GitHub API is rate-limited.
fn find_llama_win_cpu_url(agent: &ureq::Agent) -> String {
    const VERIFIED_FALLBACK: &str =
        "https://github.com/ggml-org/llama.cpp/releases/download/b12870/llama-b12870-bin-win-cpu-x64.zip";

    let Ok(resp) = agent
        .get("https://api.github.com/repos/ggml-org/llama.cpp/releases?per_page=20")
        .set("User-Agent", "Guideslide/0.2")
        .call()
    else {
        return VERIFIED_FALLBACK.to_string();
    };
    let Ok(rels) = resp.into_json::<Value>() else {
        return VERIFIED_FALLBACK.to_string();
    };
    let Some(arr) = rels.as_array() else {
        return VERIFIED_FALLBACK.to_string();
    };

    for rel in arr {
        let Some(assets) = rel["assets"].as_array() else {
            continue;
        };
        if let Some(url) = assets.iter().find_map(|a| {
            let name = a["name"].as_str()?.to_lowercase();
            let u = a["browser_download_url"].as_str()?;
            if name.ends_with(".zip")
                && name.contains("win")
                && name.contains("cpu")
                && name.contains("x64")
                && !name.contains("arm")
            {
                Some(u.to_string())
            } else {
                None
            }
        }) {
            return url;
        }
    }

    VERIFIED_FALLBACK.to_string()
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
        .set("User-Agent", "Guideslide/0.2")
        .call()
        .map_err(|e| format!("Download fout ({label}): {e}"))?;

    let total_bytes: Option<u64> = resp
        .header("Content-Length")
        .and_then(|s| s.parse::<u64>().ok());

    let mut reader = resp.into_reader();
    let mut file = File::create(dest).map_err(|e| format!("Bestand maken mislukt: {e}"))?;
    let mut buf = [0u8; 64 * 1024];
    let mut downloaded = 0u64;
    let mut last_report = Instant::now();
    let started = Instant::now();

    on_progress(p_start, format!("Download starten: {label}..."));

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

        if last_report.elapsed() >= Duration::from_millis(220) {
            let mb = downloaded as f64 / (1024.0 * 1024.0);
            let secs = started.elapsed().as_secs_f64().max(0.1);
            let speed = mb / secs;
            if let Some(tot) = total_bytes {
                let tot_mb = tot as f64 / (1024.0 * 1024.0);
                let frac = (downloaded as f64 / tot.max(1) as f64).clamp(0.0, 1.0) as f32;
                let mapped = p_start + (p_end - p_start) * frac;
                on_progress(
                    mapped,
                    format!(
                        "{label}: {mb:.1} / {tot_mb:.1} MB ({:.0}% • {speed:.1} MB/s)",
                        frac * 100.0
                    ),
                );
            } else {
                on_progress(
                    (p_start + p_end) * 0.5,
                    format!("{label}: {mb:.1} MB ({speed:.1} MB/s)..."),
                );
            }
            last_report = Instant::now();
        }
    }
    file.flush().map_err(|e| e.to_string())?;
    Ok(())
}

fn extract_llama_server_zip(zip_path: &Path, bin_dir: &Path) -> Result<(), String> {
    let file = File::open(zip_path).map_err(|e| e.to_string())?;
    let mut archive = zip::ZipArchive::new(file).map_err(|e| format!("Ongeldige ZIP: {e}"))?;
    for i in 0..archive.len() {
        let mut entry = archive.by_index(i).map_err(|e| e.to_string())?;
        if entry.is_dir() {
            continue;
        }
        let Some(fname) = Path::new(entry.name()).file_name().and_then(|s| s.to_str()) else {
            continue;
        };
        let lower = fname.to_lowercase();
        if lower == "llama-server.exe" || lower.ends_with(".dll") {
            let out_path = bin_dir.join(fname);
            let mut out = File::create(&out_path).map_err(|e| e.to_string())?;
            std::io::copy(&mut entry, &mut out).map_err(|e| e.to_string())?;
        }
    }
    Ok(())
}

fn ensure_builtin_server_running(preset: BuiltInModelPreset) -> Result<String, String> {
    if !is_builtin_ai_installed(preset) {
        return Err(
            "De ingebouwde lokale AI is nog niet gedownload. Open Instellingen → AI en klik op 'Download ingebouwde AI' (eenmalig), of gebruik 'Slim opschonen (0 MB offline)'.".to_string()
        );
    }

    let lock = BUILTIN_SERVER.get_or_init(|| Mutex::new(None));
    let mut guard = lock.lock().map_err(|_| "Lock fout".to_string())?;

    let needs_spawn = match guard.as_mut() {
        Some(srv) => {
            if srv.preset == preset && srv.child.try_wait().ok().flatten().is_none() {
                false
            } else {
                let _ = srv.child.kill();
                let _ = srv.child.wait();
                *guard = None;
                true
            }
        }
        None => true,
    };

    if needs_spawn {
        let exe = builtin_server_exe();
        let model = builtin_model_path(preset);
        let mut cmd = Command::new(&exe);
        cmd.arg("--model")
            .arg(&model)
            .arg("--host")
            .arg("127.0.0.1")
            .arg("--port")
            .arg(BUILTIN_AI_PORT.to_string())
            .arg("--ctx-size")
            .arg("4096")
            .stdout(Stdio::null())
            .stderr(Stdio::null());

        #[cfg(windows)]
        {
            const CREATE_NO_WINDOW: u32 = 0x08000000;
            cmd.creation_flags(CREATE_NO_WINDOW);
        }

        let child = cmd
            .spawn()
            .map_err(|e| format!("Kon ingebouwde AI-engine niet starten: {e}"))?;
        *guard = Some(ManagedServer { child, preset });
    }
    drop(guard);

    // Wait up to 25 seconds for /health to return 200
    let agent = build_http_agent(Duration::from_secs(3));
    let health_url = format!("http://127.0.0.1:{BUILTIN_AI_PORT}/health");
    let start = Instant::now();
    while start.elapsed() < Duration::from_secs(25) {
        if let Ok(resp) = agent.get(&health_url).call() {
            if resp.status() == 200 {
                return Ok(format!(
                    "http://127.0.0.1:{BUILTIN_AI_PORT}/v1/chat/completions"
                ));
            }
        }
        std::thread::sleep(Duration::from_millis(250));
    }

    Err("Ingebouwde AI-engine reageerde niet op tijd op poort 18434.".to_string())
}

fn build_http_agent(timeout: Duration) -> ureq::Agent {
    let mut builder = ureq::AgentBuilder::new().timeout(timeout);
    if let Ok(tls) = native_tls::TlsConnector::new() {
        builder = builder.tls_connector(std::sync::Arc::new(tls));
    }
    builder.build()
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

    let primary_app = apps.first().cloned().unwrap_or_else(|| "de applicatie".to_string());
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

        // Flag near-identical consecutive clicks as likely misclick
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

        // Improve generic or empty descriptions based on UIA metadata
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

        // Capitalize first letter of title cleanly
        if let Some(first) = title.chars().next() {
            let rest: String = title.chars().skip(1).collect();
            title = format!("{}{}", first.to_uppercase(), rest);
        }

        // Suggest helpful context tips when empty
        if tip.is_empty() {
            if step.ui_info.is_password || step.mask_typed_text {
                tip = "Let op: gebruik hier je eigen persoonlijke gegevens (invoer is afgeschermd).".to_string();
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
        subtitle: Some(format!("Stapsgewijze werkinstructie ({} stappen)", project.steps.len())),
        introduction: Some(intro),
        steps: polished,
    }
}

/// Tests connectivity to local Ollama and returns available model names.
pub fn list_ollama_models(endpoint: &str) -> Result<Vec<String>, String> {
    let base = endpoint.trim_end_matches('/');
    let url = format!("{base}/api/tags");
    let agent = build_http_agent(Duration::from_secs(10));
    let resp = agent
        .get(&url)
        .call()
        .map_err(|e| format!("Kan Ollama niet bereiken op {url}: {e}"))?;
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

/// Polishes all guide steps using compact UI Automation metadata (ultra-fast & cheap).
pub fn polish_project_with_ai(
    project: &Project,
    cfg: &AiConfig,
) -> Result<AiPolishResult, String> {
    if project.steps.is_empty() {
        return Err("Voeg eerst minstens één stap toe voordat AI de handleiding verbetert.".to_string());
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

    let steps_json = serde_json::to_string_pretty(&inputs).map_err(|e| e.to_string())?;
    let system_prompt = format!(
        "Je bent een ervaren technisch schrijver voor softwarehandleidingen. \
Schrijf in de volgende toon en taal: {}. \
Zet ruwe klik- en typ-stappen om naar een superduidelijke, vriendelijke, stap-voor-stap handleiding voor eindgebruikers. \
Antwoord UITSLUITEND met geldig JSON zonder extra uitleg, met exact dit schema:\n\
{{\n\
  \"title\": \"Korte pakkende handleidingtitel\",\n\
  \"subtitle\": \"Korte ondertitel\",\n\
  \"introduction\": \"1-2 zinnen inleiding voor de lezer\",\n\
  \"steps\": [\n\
    {{\n\
      \"index\": 0,\n\
      \"title\": \"Korte actietitel (max 50 tekens)\",\n\
      \"description\": \"Duidelijke uitleg in 1-2 zinnen: waar klikken en waarom.\",\n\
      \"tip\": \"Optionele handige tip of lege string\",\n\
      \"flagged_misclick\": false\n\
    }}\n\
  ]\n\
}}\n\
Zet flagged_misclick op true als een klik overduidelijk per ongeluk naast een knop of dubbel lijkt.",
        cfg.tone
    );

    let user_prompt = format!(
        "Huidige titel: {}\nRuwe stappen:\n{}",
        project.title, steps_json
    );

    let raw = call_llm(cfg, &system_prompt, &user_prompt, None)?;
    let cleaned = extract_json_block(&raw);
    serde_json::from_str::<AiPolishResult>(&cleaned)
        .map_err(|e| format!("AI gaf geen geldig JSON terug ({e}). Antwoord:\n{cleaned}"))
}

/// Crops a focused region around the click point, draws a clear target marker,
/// and asks a Vision model (local Ollama VL or Gemini/OpenAI) to explain what was clicked.
pub fn analyze_step_vision(
    step: &Step,
    project_dir: &Path,
    cfg: &AiConfig,
) -> Result<AiStepVisionResult, String> {
    if cfg.provider == AiProvider::BuiltInLocal {
        return Err(
            "De kleine ingebouwde tekst-AI (Qwen 2.5) verwerkt tekst supersnel maar heeft geen Vision. Kies Gemini API (gratis tier / spotgoedkoop) of een Ollama Vision-model voor beeldherkenning.".to_string()
        );
    }

    let Some(path) = Project::resolve_screenshot_path(project_dir, step) else {
        return Err("Deze stap heeft geen screenshot.".to_string());
    };
    let mut img = image::open(&path)
        .map_err(|e| format!("Kon screenshot niet openen: {e}"))?
        .to_rgba8();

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
        "Je bent een assistent voor het schrijven van softwarehandleidingen ({}). \
Je krijgt een uitsnede van een screenshot met een RODE CIRKEL precies op de plek waar de gebruiker klikte. \
Beschrijf precies op welke knop, icoon of invoerveld wordt geklikt. \
Antwoord UITSLUITEND met geldig JSON:\n\
{{\"title\": \"Korte actietitel\", \"description\": \"Duidelijke uitleg in 1-2 zinnen\", \"tip\": \"Optionele korte tip of leeg\"}}",
        cfg.tone
    );
    let user_prompt = format!(
        "App: {} | Venster: {} | Actie: {} | Bestaande naam: {}",
        step.ui_info.app_name,
        step.ui_info.window_title,
        step.kind.label_nl(),
        step.ui_info.name
    );

    let raw = call_llm(cfg, &system_prompt, &user_prompt, Some(&b64))?;
    let cleaned = extract_json_block(&raw);
    serde_json::from_str::<AiStepVisionResult>(&cleaned)
        .map_err(|e| format!("Vision AI gaf geen geldig JSON terug ({e}). Antwoord:\n{cleaned}"))
}

fn call_llm(
    cfg: &AiConfig,
    system_prompt: &str,
    user_prompt: &str,
    jpeg_base64: Option<&str>,
) -> Result<String, String> {
    let agent = build_http_agent(Duration::from_secs(120));

    match cfg.provider {
        AiProvider::BuiltInLocal => {
            let url = ensure_builtin_server_running(cfg.builtin_preset)?;
            let body = json!({
                "model": cfg.builtin_preset.filename(),
                "temperature": 0.25,
                "messages": [
                    { "role": "system", "content": system_prompt },
                    { "role": "user", "content": user_prompt }
                ]
            });
            let resp = agent
                .post(&url)
                .send_json(body)
                .map_err(|e| format!("Ingebouwde AI fout: {e}"))?;
            let val: Value = resp.into_json().map_err(|e| e.to_string())?;
            val["choices"][0]["message"]["content"]
                .as_str()
                .map(String::from)
                .ok_or_else(|| format!("Onverwacht antwoord van ingebouwde AI: {val}"))
        }
        AiProvider::OllamaLocal => {
            let base = cfg.endpoint_url.trim_end_matches('/');
            let url = format!("{base}/api/chat");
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

            let resp = agent
                .post(&url)
                .send_json(body)
                .map_err(|e| format!("Ollama fout ({url}): {e}\nTip: draait Ollama lokaal en is model '{}' gedownload?", cfg.model_name))?;
            let val: Value = resp.into_json().map_err(|e| e.to_string())?;
            val["message"]["content"]
                .as_str()
                .map(String::from)
                .ok_or_else(|| format!("Onverwacht Ollama-antwoord: {val}"))
        }
        AiProvider::GeminiApi => {
            if cfg.api_key.trim().is_empty() {
                return Err("Vul eerst je Google Gemini API key in bij Instellingen.".to_string());
            }
            let model = if cfg.model_name.trim().is_empty() {
                "gemini-2.5-flash-lite"
            } else {
                cfg.model_name.trim()
            };
            let url = format!(
                "https://generativelanguage.googleapis.com/v1beta/models/{model}:generateContent?key={}",
                cfg.api_key.trim()
            );

            let mut parts = vec![json!({ "text": format!("{system_prompt}\n\n{user_prompt}") })];
            if let Some(img) = jpeg_base64 {
                parts.push(json!({
                    "inline_data": {
                        "mime_type": "image/jpeg",
                        "data": img
                    }
                }));
            }
            let body = json!({
                "contents": [{ "parts": parts }],
                "generationConfig": {
                    "responseMimeType": "application/json",
                    "temperature": 0.3
                }
            });

            let resp = agent
                .post(&url)
                .send_json(body)
                .map_err(|e| format!("Gemini API fout: {e}"))?;
            let val: Value = resp.into_json().map_err(|e| e.to_string())?;
            val["candidates"][0]["content"]["parts"][0]["text"]
                .as_str()
                .map(String::from)
                .ok_or_else(|| format!("Onverwacht Gemini-antwoord: {val}"))
        }
        AiProvider::OpenAiCompatible => {
            let base = if cfg.endpoint_url.trim().is_empty() {
                "https://api.openai.com"
            } else {
                cfg.endpoint_url.trim().trim_end_matches('/')
            };
            let url = if base.ends_with("/v1/chat/completions") {
                base.to_string()
            } else if base.ends_with("/v1") {
                format!("{base}/chat/completions")
            } else {
                format!("{base}/v1/chat/completions")
            };

            let user_content = if let Some(img) = jpeg_base64 {
                json!([
                    { "type": "text", "text": user_prompt },
                    { "type": "image_url", "image_url": { "url": format!("data:image/jpeg;base64,{img}") } }
                ])
            } else {
                json!(user_prompt)
            };

            let body = json!({
                "model": cfg.model_name,
                "temperature": 0.3,
                "messages": [
                    { "role": "system", "content": system_prompt },
                    { "role": "user", "content": user_content }
                ]
            });

            let mut req = agent.post(&url);
            if !cfg.api_key.trim().is_empty() {
                req = req.set("Authorization", &format!("Bearer {}", cfg.api_key.trim()));
            }
            let resp = req
                .send_json(body)
                .map_err(|e| format!("API fout ({url}): {e}"))?;
            let val: Value = resp.into_json().map_err(|e| e.to_string())?;
            val["choices"][0]["message"]["content"]
                .as_str()
                .map(String::from)
                .ok_or_else(|| format!("Onverwacht API-antwoord: {val}"))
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
}

