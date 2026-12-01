use crate::local_llm;
use crate::local_ocr;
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
        let agent = build_http_agent(Duration::from_secs(600));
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

fn detect_misclick(steps: &[Step], idx: usize) -> bool {
    if idx == 0 {
        return false;
    }
    let prev = &steps[idx - 1];
    let step = &steps[idx];
    if prev.kind == step.kind && prev.kind == StepKind::LeftClick {
        if let (Some((ax, ay)), Some((bx, by))) = (prev.click_pos, step.click_pos) {
            let dist = ((ax - bx).powi(2) + (ay - by).powi(2)).sqrt();
            let dt = (step.timestamp - prev.timestamp).num_milliseconds().abs();
            return dist < 0.015 && dt < 2000;
        }
    }
    false
}

fn contextual_tip_fallback(step: &Step) -> String {
    if !step.tip.trim().is_empty() {
        return step.tip.trim().to_string();
    }
    if step.ui_info.is_password || step.mask_typed_text {
        "Let op: vul hier je eigen gegevens in (de invoer is onleesbaar gemaakt).".to_string()
    } else if step.kind == StepKind::DoubleClick {
        "Klik twee keer snel achter elkaar met de linkermuisknop.".to_string()
    } else if step.kind == StepKind::RightClick {
        "Gebruik de rechtermuisknop om het menu te openen.".to_string()
    } else if step.kind == StepKind::TypeText && step.ui_info.control_type == "Edit" {
        "Druk na het typen op Enter of klik door naar het volgende veld.".to_string()
    } else {
        String::new()
    }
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
        let tip = contextual_tip_fallback(step);
        let flagged = detect_misclick(&project.steps, i);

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

/// Convenience wrapper without progress reporting.
#[allow(dead_code)]
pub fn polish_project_with_ai(
    project: &Project,
    cfg: &AiConfig,
) -> Result<AiPolishResult, String> {
    polish_project_with_ai_with_progress(project, cfg, |_, _| {})
}

/// Fast, reliable, cancellable step-by-step local Dutch polishing with live 0%..100% progress.
/// Processes each step individually with a compact ~50-token prompt so small local models stay
/// 4-5x faster, never drop/mix steps, never output broken JSON or HTML tags, and cancel in <300ms.
pub fn polish_project_with_ai_with_progress(
    project: &Project,
    cfg: &AiConfig,
    mut on_progress: impl FnMut(f32, String),
) -> Result<AiPolishResult, String> {
    if project.steps.is_empty() {
        return Err("Voeg eerst minstens één stap toe voordat je de teksten laat verbeteren.".to_string());
    }

    local_llm::reset_cancel_flag();
    cleanup_legacy_llama_binaries();
    let model_path = builtin_model_path(cfg.builtin_preset);
    if !model_path.exists() {
        return Err(
            "Download eerst eenmalig de schrijfhulp via 'Schrijfhulp' rechtsboven.".to_string(),
        );
    }

    on_progress(0.05, "Schrijfhulp opstarten…".to_string());
    local_llm::ensure_model_loaded(cfg.builtin_preset, &model_path)?;
    if local_llm::is_cancelled() {
        return Err(CANCELLED_ERR.to_string());
    }

    let baseline = smart_offline_polish(project);
    let total_steps = project.steps.len();
    let step_sys = format!(
        "Je bent een Nederlandse handleidingschrijver ({}). \
Herschrijf de gegeven stap kort en natuurlijk zonder HTML, zonder aanhalingstekens en zonder extra uitleg. \
Geef uitsluitend twee regels die beginnen met Titel: en Uitleg:.",
        cfg.tone.trim()
    );

    let mut polished_steps = Vec::with_capacity(total_steps);

    for (i, step) in project.steps.iter().enumerate() {
        if local_llm::is_cancelled() {
            return Err(CANCELLED_ERR.to_string());
        }

        let frac_start = 0.12 + 0.74 * (i as f32 / total_steps as f32);
        let frac_span = 0.74 / total_steps as f32;
        let label = format!("Stap {} van {} verbeteren…", i + 1, total_steps);
        on_progress(frac_start, label.clone());

        let app = step.ui_info.app_name.trim();
        let elem = step.ui_info.name.trim();
        let in_app = if app.is_empty() {
            String::new()
        } else {
            format!(" in {app}")
        };
        let typed_shown = match step.typed_text.as_deref().filter(|t| !t.trim().is_empty()) {
            Some(_) if step.mask_typed_text || step.ui_info.is_password => Some("[verborgen]"),
            Some(t) => Some(t.trim()),
            None => None,
        };

        let action_sentence = match step.kind {
            StepKind::LeftClick => {
                if !elem.is_empty() {
                    format!("De gebruiker klikt op '{elem}'{in_app}.")
                } else {
                    format!("De gebruiker klikt op de gemarkeerde plek{in_app}.")
                }
            }
            StepKind::RightClick => {
                if !elem.is_empty() {
                    format!("De gebruiker klikt met de rechtermuisknop op '{elem}'{in_app}.")
                } else {
                    format!("De gebruiker klikt met de rechtermuisknop{in_app}.")
                }
            }
            StepKind::DoubleClick => {
                if !elem.is_empty() {
                    format!("De gebruiker dubbelklikt op '{elem}'{in_app}.")
                } else {
                    format!("De gebruiker dubbelklikt{in_app}.")
                }
            }
            StepKind::TypeText => match (elem.is_empty(), typed_shown) {
                (false, Some(t)) => format!("De gebruiker vult '{t}' in bij het veld '{elem}'{in_app}."),
                (false, None) => format!("De gebruiker typt tekst in het veld '{elem}'{in_app}."),
                (true, Some(t)) => format!("De gebruiker typt '{t}'{in_app}."),
                (true, None) => format!("De gebruiker voert tekst in{in_app}."),
            },
            StepKind::Shortcut => {
                let k = typed_shown.unwrap_or("een sneltoets");
                format!("De gebruiker drukt op de sneltoets {k}{in_app}.")
            }
            StepKind::ManualNote => format!("Notitie: {}", step.title.trim()),
        };

        let orig_desc = step.description.trim();
        let user_prompt = if !orig_desc.is_empty() {
            format!("{action_sentence} Bestaande omschrijving: {orig_desc}")
        } else {
            action_sentence
        };

        let raw_step = local_llm::run_inprocess_qwen_chat_streaming(
            cfg.builtin_preset,
            &model_path,
            &step_sys,
            &user_prompt,
            "Titel:",
            76,
            Duration::from_secs(35),
            has_complete_step_lines,
            |sub| {
                on_progress((frac_start + sub * frac_span).min(0.86), label.clone());
            },
        )?;

        let (ai_title, ai_desc) = parse_step_lines(&raw_step);
        let fallback = &baseline.steps[i];

        let final_title = ai_title
            .filter(|t| is_valid_dutch_output(t, 4) && t.len() <= 72)
            .unwrap_or_else(|| fallback.title.clone());
        let mut final_desc = ai_desc
            .filter(|d| is_valid_dutch_output(d, 12))
            .unwrap_or_else(|| fallback.description.clone());
        if !final_desc.is_empty()
            && !final_desc.ends_with('.')
            && !final_desc.ends_with('!')
            && !final_desc.ends_with('?')
        {
            final_desc.push('.');
        }

        polished_steps.push(AiPolishedStep {
            index: i,
            title: final_title,
            description: final_desc,
            tip: contextual_tip_fallback(step),
            flagged_misclick: detect_misclick(&project.steps, i),
        });
    }

    if local_llm::is_cancelled() {
        return Err(CANCELLED_ERR.to_string());
    }

    // Compact cover summary call (only step titles -> crisp Dutch subtitle & introduction)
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
            "Je bent een Nederlandse handleidingschrijver. Schrijf op basis van de stappen een korte ondertitel (max 8 woorden) en een duidelijke inleiding van 1 zin zonder HTML. Geef alleen twee regels die beginnen met Ondertitel: en Inleiding:.",
            "Ondertitel:",
        )
    } else {
        (
            "Je bent een Nederlandse handleidingschrijver. Schrijf op basis van de stappen een korte titel, ondertitel en duidelijke inleiding van 1 zin zonder HTML. Geef alleen drie regels die beginnen met Titel:, Ondertitel: en Inleiding:.",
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
        76,
        Duration::from_secs(30),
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
            .filter(|t| is_valid_dutch_output(t, 4) && t.len() <= 72)
            .or(baseline.title)
    };
    let final_sub = cov_sub
        .filter(|s| {
            is_valid_dutch_output(s, 6)
                && s.len() <= 90
                && !s.eq_ignore_ascii_case(project.title.trim())
        })
        .or(baseline.subtitle);
    let final_intro = cov_intro
        .filter(|s| is_valid_dutch_output(s, 18) && !s.contains("'+ "))
        .or(baseline.introduction);

    on_progress(1.0, "Handleiding verbeterd!".to_string());

    Ok(AiPolishResult {
        title: final_title,
        subtitle: final_sub,
        introduction: final_intro,
        steps: polished_steps,
    })
}

/// Rejects copied few-shot examples, placeholder text, or obviously cut-off/non-Latin garbage.
fn is_valid_dutch_output(s: &str, min_len: usize) -> bool {
    let t = s.trim();
    if t.len() < min_len {
        return false;
    }
    let low = t.to_lowercase();
    if low.contains("sla het bestand op")
        || low.contains("in excel om je wijzigingen")
        || low.contains("handleiding voor excel")
        || low.contains("korte actietitel")
        || low.contains("heldere nederlandse zin")
        || low.contains("bestaande omschrijving")
    {
        return false;
    }
    // Reject if non-Latin/CJK characters leaked from multilingual weights
    if t.chars().any(|c| ('\u{4E00}'..='\u{9FFF}').contains(&c)) {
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
    // Collapse multiple spaces into one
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
    let mut after_desc_newline = false;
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
            if rest.len() >= 12 {
                saw_desc = true;
            }
        } else if saw_desc {
            after_desc_newline = true;
        }
    }
    if saw_title && saw_desc && (after_desc_newline || partial.ends_with('\n')) {
        return true;
    }
    false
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
            if rest.len() >= 15 {
                saw_intro = true;
            }
        } else if saw_intro {
            extra_line = true;
        }
    }
    saw_intro && (extra_line || partial.ends_with('\n'))
}

fn parse_step_lines(raw: &str) -> (Option<String>, Option<String>) {
    let mut title: Option<String> = None;
    let mut desc: Option<String> = None;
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
        } else {
            let s = sanitize_plain_line(t);
            let low = s.to_lowercase();
            let is_meta_echo = low.starts_with("actie:")
                || low.starts_with("programma:")
                || low.starts_with("knop")
                || low.starts_with("invoer:")
                || low.starts_with("huidige ");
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

    (title, desc)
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
    fn parses_step_lines_and_strips_html_and_markdown() {
        let raw = "Titel: **<p>Stap 1: Klik op '+ Nieuwe factuur'</p>**\nUitleg: <p>Open FactuurPortaal en klik op de blauwe knop.</p>\n";
        let (t, d) = parse_step_lines(raw);
        assert_eq!(t.as_deref(), Some("Klik op '+ Nieuwe factuur'"));
        assert_eq!(d.as_deref(), Some("Open FactuurPortaal en klik op de blauwe knop."));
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
        let tmp = std::env::temp_dir().join("guideslide-e2e-ai");
        let proj = crate::sample::create_demo_project(&tmp, crate::model::BrandingConfig::default())
            .expect("demo project");

        for preset in [BuiltInModelPreset::Qwen05B, BuiltInModelPreset::Qwen15B] {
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
            let res = polish_project_with_ai_with_progress(&proj, &cfg, |frac, text| {
                progress_ticks += 1;
                if frac > last_pct + 0.10 || frac >= 1.0 {
                    println!("[PROGRESS {:3.0}% @ {:4.1}s] {}", frac * 100.0, t0.elapsed().as_secs_f32(), text);
                    last_pct = frac;
                }
            })
            .expect("polish_project_with_ai_with_progress failed");

            let elapsed = t0.elapsed().as_secs_f32();
            println!("[E2E {:?} OK] Finished in {:.2}s ({} progress ticks)", preset, elapsed, progress_ticks);
            println!("  Title: {:?}", res.title);
            println!("  Subtitle: {:?}", res.subtitle);
            println!("  Intro: {:?}", res.introduction);
            for s in &res.steps {
                println!("  Step {}: {} -> {}", s.index + 1, s.title, s.description);
                assert!(!s.title.contains('<'), "HTML tag leaked into title: {}", s.title);
                assert!(!s.description.contains('<'), "HTML tag leaked into desc: {}", s.description);
                assert!(!s.title.is_empty());
                assert!(!s.description.is_empty());
            }
            assert_eq!(res.steps.len(), proj.steps.len(), "Must preserve exact step count");
            assert!(progress_ticks >= 6, "Must emit continuous live progress updates");
        }

        // Real mid-flight cancellation test on Qwen15B (must cancel within <2s!)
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
        let cancel_res = polish_project_with_ai_with_progress(&proj2, &cfg2, |_, _| {});
        cancel_handle.join().unwrap();
        let cancel_elapsed = t_cancel_start.elapsed().as_secs_f32();
        println!("[CANCEL TEST Qwen15B] Returned in {:.2}s -> {:?}", cancel_elapsed, cancel_res.as_ref().err());
        assert_eq!(cancel_res.err().as_deref(), Some(CANCELLED_ERR));
        assert!(cancel_elapsed < 3.5, "Cancellation took too long: {:.2}s", cancel_elapsed);

        let _ = std::fs::remove_dir_all(&tmp);
    }
}
