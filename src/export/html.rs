use crate::model::{NormRect, Project, StepKind};
use crate::render::{render_step_image, FontSet};
use base64::{engine::general_purpose::STANDARD as B64, Engine};
use image::codecs::jpeg::JpegEncoder;
use serde::Serialize;
use std::fs;
use std::path::Path;

#[derive(Serialize)]
struct HtmlStepPayload {
    num: usize,
    title: String,
    description: String,
    tip: String,
    action: String,
    app_name: String,
    image_data_uri: Option<String>,
    click_x: Option<f32>,
    click_y: Option<f32>,
    show_click: bool,
    field_box: Option<NormRect>,
    show_field: bool,
}

fn prepare_html_step(
    idx: usize,
    step: &crate::model::Step,
    project_dir: &Path,
    branding: &crate::model::BrandingConfig,
    fonts: &FontSet,
    jq: u8,
    lang: &str,
) -> Result<HtmlStepPayload, String> {
    let mut image_data_uri = None;
    let mut click_x = None;
    let mut click_y = None;
    let mut field_box = None;
    let bake_drag =
        step.show_click_indicator && step.click_pos.is_some() && step.drag_to_pos.is_some();

    if let Some(shot_path) = Project::resolve_screenshot_path(project_dir, step) {
        if let Ok(dyn_img) = image::open(&shot_path) {
            let rgba = dyn_img.to_rgba8();
            let rendered = render_step_image(&rgba, step, idx + 1, branding, fonts, bake_drag);
            let rgb = image::DynamicImage::ImageRgba8(rendered.image).to_rgb8();
            let mut jpg = Vec::new();
            let mut enc = JpegEncoder::new_with_quality(&mut jpg, jq);
            enc.encode_image(&rgb)
                .map_err(|e| format!("JPEG fout voor HTML export: {e}"))?;
            image_data_uri = Some(format!("data:image/jpeg;base64,{}", B64.encode(&jpg)));
            if let Some((cx, cy)) = rendered.click_pos {
                click_x = Some(cx);
                click_y = Some(cy);
            }
            if !bake_drag && step.should_show_field_highlight() {
                field_box = rendered.element_rect.or_else(|| {
                    if step.kind == StepKind::TypeText {
                        rendered.click_pos.map(|(cx, cy)| {
                            let rw = 0.26f32;
                            let rh = 0.062f32;
                            NormRect {
                                x: (cx - rw * 0.5).clamp(0.015, 1.0 - rw - 0.015),
                                y: (cy - rh * 0.5).clamp(0.015, 1.0 - rh - 0.015),
                                w: rw,
                                h: rh,
                            }
                        })
                    } else {
                        None
                    }
                });
            }
        }
    }

    Ok(HtmlStepPayload {
        num: idx + 1,
        title: step.title.clone(),
        description: step.description.clone(),
        tip: step.tip.trim().to_string(),
        action: step.kind.label_localized(lang).to_string(),
        app_name: step.ui_info.app_name.clone(),
        image_data_uri,
        click_x,
        click_y,
        show_click: step.show_click_indicator && !bake_drag,
        show_field: !bake_drag && step.should_show_field_highlight() && field_box.is_some(),
        field_box,
    })
}

/// Exports a single self-contained modern HTML Web Guide (no practice mode):
/// - Slide-weergave (step-by-step with keyboard arrows)
/// - Overzichtsweergave (all steps stacked cleanly for scrolling & crisp printing)
/// Click circles, rounded `Kader` field highlights & step number badges stay inside frame bounds.
pub fn export_interactive_html(
    project: &Project,
    project_dir: &Path,
    output_path: &Path,
    jpeg_quality: u8,
) -> Result<(), String> {
    let fonts = FontSet::global();
    let jq = jpeg_quality.clamp(60, 98);
    let step_count = project.steps.len();
    let lang = project.effective_language();
    let es = project.export_strings();

    let results: Vec<Result<HtmlStepPayload, String>> = std::thread::scope(|scope| {
        let workers = std::thread::available_parallelism()
            .map(|n| n.get())
            .unwrap_or(4)
            .clamp(1, 8)
            .min(step_count.max(1));
        if step_count <= 2 || workers <= 1 {
            return Ok(project
                .steps
                .iter()
                .enumerate()
                .map(|(idx, step)| {
                    prepare_html_step(idx, step, project_dir, &project.branding, fonts, jq, lang)
                })
                .collect());
        }
        let chunk_size = step_count.div_ceil(workers);
        let handles: Vec<_> = project
            .steps
            .chunks(chunk_size)
            .enumerate()
            .map(|(chunk_idx, slice)| {
                let start_idx = chunk_idx * chunk_size;
                let branding = &project.branding;
                scope.spawn(move || {
                    slice
                        .iter()
                        .enumerate()
                        .map(|(offset, step)| {
                            prepare_html_step(
                                start_idx + offset,
                                step,
                                project_dir,
                                branding,
                                fonts,
                                jq,
                                lang,
                            )
                        })
                        .collect::<Vec<_>>()
                })
            })
            .collect();
        let mut merged = Vec::with_capacity(step_count);
        for h in handles {
            let part = h
                .join()
                .map_err(|_| "Render-thread onverwacht afgebroken bij HTML-export".to_string())?;
            merged.extend(part);
        }
        Ok::<Vec<Result<HtmlStepPayload, String>>, String>(merged)
    })?;

    let mut payloads = Vec::with_capacity(results.len());
    for r in results {
        payloads.push(r?);
    }

    let raw_steps_json = serde_json::to_string(&payloads).map_err(|e| e.to_string())?;
    // Prevent </script> breakout / XSS inside inline <script> tag
    let steps_json = raw_steps_json
        .replace('<', "\\u003c")
        .replace('>', "\\u003e")
        .replace('&', "\\u0026")
        .replace('\u{2028}', "\\u2028")
        .replace('\u{2029}', "\\u2029");
    let show_step_numbers_js = if project.branding.show_step_numbers { "true" } else { "false" };
    let [ar, ag, ab] = project.branding.accent_color;
    let accent_hex = format!("#{ar:02x}{ag:02x}{ab:02x}");
    let title_esc = html_escape(&project.title);
    let sub_esc = html_escape(&project.subtitle);
    let intro_esc = html_escape(&project.introduction);
    let brand_raw = if project.branding.company_name.trim().is_empty() {
        es.guide_title
    } else {
        project.branding.company_name.trim()
    };
    let html_lang = es.lang_code;
    let html_dir_attr = if html_lang == "ar" { r#" dir="rtl""# } else { "" };
    let all_steps_btn = html_escape(es.all_steps_btn);
    let theme_btn = html_escape(es.theme_btn);
    let prev_btn = html_escape(es.prev_btn);
    let next_btn = html_escape(es.next_btn);
    let js_str = |s: &str| {
        serde_json::to_string(s)
            .unwrap_or_else(|_| "\"\"".to_string())
            .replace('<', "\\u003c")
            .replace('>', "\\u003e")
            .replace('&', "\\u0026")
    };
    let step_upper_esc = html_escape(es.step_upper);
    let step_upper_js = js_str(es.step_upper);
    let of_upper_js = js_str(es.of_upper);
    let no_steps_title_js = js_str(es.no_steps_title);
    let no_steps_desc_js = js_str(es.no_steps_desc);
    let brand_esc = html_escape(brand_raw);
    let font_css: String = project
        .branding
        .font_name
        .trim()
        .chars()
        .filter(|c| c.is_alphanumeric() || matches!(c, ' ' | '-' | '_'))
        .collect();
    let font_family = if font_css.is_empty() || font_css.eq_ignore_ascii_case("Segoe UI") {
        "'Segoe UI Variable', 'Segoe UI', system-ui, -apple-system, sans-serif".to_string()
    } else {
        format!("'{font_css}', 'Segoe UI Variable', 'Segoe UI', system-ui, sans-serif")
    };
    let logo_html = project
        .branding
        .logo_path
        .as_deref()
        .and_then(|lp| {
            let bytes = fs::read(lp).ok()?;
            let lower = lp.to_ascii_lowercase();
            let mime = if lower.ends_with(".jpg") || lower.ends_with(".jpeg") {
                "image/jpeg"
            } else if lower.ends_with(".webp") {
                "image/webp"
            } else {
                "image/png"
            };
            Some(format!(
                r#"<img class="brand-logo" src="data:{mime};base64,{}" alt="{brand_esc}">"#,
                B64.encode(&bytes)
            ))
        })
        .unwrap_or_default();
    let date_esc = project.updated_at.format("%d-%m-%Y").to_string();
    let header_meta = if sub_esc.trim().is_empty() {
        format!("{brand_esc} • {date_esc}")
    } else {
        format!("{sub_esc} • {brand_esc} • {date_esc}")
    };
    let intro_html = if intro_esc.trim().is_empty() {
        String::new()
    } else {
        format!(r#"<div class="intro-box">{intro_esc}</div>"#)
    };
    let tip_box_html = if project.steps.iter().any(|s| !s.tip.trim().is_empty()) {
        r#"<div class="tip-box" id="tipBox" hidden style="display:none"></div>"#
    } else {
        ""
    };
    let favicon_b64 = B64.encode(include_bytes!("../../assets/favicon.svg"));

    let html = format!(
        r##"<!DOCTYPE html>
<html lang="{html_lang}"{html_dir_attr}>
<head>
<meta charset="UTF-8">
<link rel="icon" type="image/svg+xml" href="data:image/svg+xml;base64,{favicon_b64}">
<meta name="viewport" content="width=device-width, initial-scale=1.0">
<meta name="color-scheme" content="dark light">
<title>{title_esc} — {brand_esc}</title>
<style>
  :root {{
    color-scheme: dark;
    --accent: {accent_hex};
    --accent-soft: rgba({ar}, {ag}, {ab}, 0.16);
    --bg: #09090b;
    --surface: #111114;
    --card: #18181c;
    --border: rgba(255, 255, 255, 0.09);
    --text: #fafafa;
    --muted: #a1a1aa;
  }}
  :root[data-theme="light"] {{
    color-scheme: light;
    --bg: #f4f4f5;
    --surface: #ffffff;
    --card: #ffffff;
    --border: rgba(15, 23, 42, 0.10);
    --text: #09090b;
    --muted: #52525b;
  }}
  * {{ box-sizing: border-box; }}
  body {{
    margin: 0; font-family: {font_family};
    background: var(--bg); color: var(--text); min-height: 100vh; display: flex; flex-direction: column;
    -webkit-font-smoothing: antialiased;
  }}
  header {{
    position: sticky; top: 0; z-index: 20;
    background: color-mix(in srgb, var(--surface) 88%, transparent);
    backdrop-filter: blur(12px);
    border-bottom: 1px solid var(--border);
    padding: 14px 24px; display: flex; align-items: center; justify-content: space-between; gap: 16px; flex-wrap: wrap;
  }}
  .brand-head {{ display: flex; align-items: center; gap: 14px; min-width: 0; }}
  .brand-logo {{ max-height: 36px; max-width: 140px; object-fit: contain; border-radius: 6px; }}
  .brand-title h1 {{ margin: 0; font-size: 1.15rem; font-weight: 600; letter-spacing: -0.01em; }}
  .brand-title p {{ margin: 3px 0 0; color: var(--muted); font-size: 0.84rem; }}
  .header-actions {{ display: flex; align-items: center; gap: 8px; flex-wrap: wrap; }}
  .seg {{
    display: inline-flex; background: var(--bg); border: 1px solid var(--border);
    padding: 3px; border-radius: 9px; gap: 2px;
  }}
  .btn {{
    display: inline-flex; align-items: center; gap: 7px;
    border: 1px solid var(--border); background: var(--card); color: var(--text);
    padding: 7px 13px; border-radius: 8px; cursor: pointer; font-weight: 500; font-size: 0.86rem;
    transition: background 120ms ease, border-color 120ms ease, transform 80ms ease;
  }}
  .seg .btn {{ border: none; background: transparent; padding: 6px 12px; border-radius: 6px; }}
  .seg .btn.active {{ background: var(--accent); color: #fff; }}
  .btn:hover {{ border-color: color-mix(in srgb, var(--text) 24%, transparent); }}
  .btn.primary {{ background: var(--accent); border-color: var(--accent); color: #fff; }}
  .btn:disabled {{ opacity: 0.4; cursor: not-allowed; }}
  main {{ flex: 1; max-width: 1240px; width: 100%; margin: 0 auto; padding: 24px 24px 48px; }}
  .intro-box {{
    background: var(--surface); border: 1px solid var(--border); border-left: 3px solid var(--accent);
    border-radius: 10px; padding: 14px 18px; margin-bottom: 20px; color: var(--muted); font-size: 0.94rem; line-height: 1.55;
  }}
  .progress-wrap {{ height: 5px; background: var(--border); border-radius: 99px; overflow: hidden; margin-bottom: 20px; }}
  .progress-fill {{ height: 100%; background: var(--accent); width: 0%; transition: width 220ms cubic-bezier(0.22,1,0.36,1); }}
  .workspace {{ display: grid; grid-template-columns: 1fr 340px; gap: 22px; align-items: start; }}
  @media (max-width: 960px) {{ .workspace {{ grid-template-columns: 1fr; }} }}
  .stage-card {{
    background: var(--surface); border: 1px solid var(--border); border-radius: 14px;
    padding: 14px; box-shadow: 0 18px 40px -24px rgba(0,0,0,0.55);
  }}
  .stage-inner {{
    position: relative; width: 100%; line-height: 0; border-radius: 8px;
  }}
  .stage-inner img {{
    width: 100%; height: auto; display: block; border-radius: 8px; border: 1px solid var(--border);
  }}
  .click-marker {{
    position: absolute; width: clamp(26px, 2.8vw, 36px); height: clamp(26px, 2.8vw, 36px);
    transform: translate(-50%, -50%);
    border-radius: 50%; border: 3px solid var(--accent); background: var(--accent-soft);
    box-shadow: 0 0 0 2.5px rgba(255,255,255,0.92), 0 4px 16px rgba(0,0,0,0.45);
    pointer-events: none; animation: pulse 1.8s ease-in-out infinite;
  }}
  .click-marker::after {{
    content: ""; position: absolute; left: 50%; top: 50%; width: 7px; height: 7px;
    transform: translate(-50%, -50%); border-radius: 50%; background: var(--accent);
  }}
  .click-badge {{
    position: absolute; width: 22px; height: 22px; border-radius: 50%;
    background: var(--accent); color: #fff; font-weight: 700; font-size: 11px;
    display: flex; align-items: center; justify-content: center; border: 2px solid #fff;
    box-shadow: 0 2px 8px rgba(0,0,0,0.4); line-height: 1;
    top: -11px; right: -11px;
  }}
  .click-badge.flip-bottom {{ top: auto; bottom: -11px; }}
  .click-badge.flip-left {{ right: auto; left: -11px; }}
  .field-highlight {{
    position: absolute; border-radius: 9px;
    border: 3px solid var(--accent); background: rgba({ar},{ag},{ab},0.10);
    box-shadow: 0 0 0 2.5px rgba(255,255,255,0.92), 0 4px 16px rgba(0,0,0,0.35);
    pointer-events: none;
  }}
  .field-highlight-badge {{
    position: absolute; width: 22px; height: 22px; border-radius: 50%;
    background: var(--accent); color: #fff; font-weight: 700; font-size: 11px;
    display: flex; align-items: center; justify-content: center; border: 2px solid #fff;
    box-shadow: 0 2px 8px rgba(0,0,0,0.4); line-height: 1;
    top: -12px; right: -12px;
  }}
  .field-highlight-badge.flip-bottom {{ top: auto; bottom: -12px; }}
  .field-highlight-badge.flip-left {{ right: auto; left: -12px; }}
  @keyframes pulse {{
    0%, 100% {{ box-shadow: 0 0 0 2.5px rgba(255,255,255,0.92), 0 0 0 4px var(--accent-soft); }}
    50% {{ box-shadow: 0 0 0 2.5px rgba(255,255,255,0.92), 0 0 0 11px rgba({ar},{ag},{ab},0.05); }}
  }}
  .info-card {{
    background: var(--surface); border: 1px solid var(--border); border-radius: 14px;
    padding: 20px; display: flex; flex-direction: column; gap: 14px;
  }}
  .step-pill {{
    display: inline-flex; align-items: center; background: var(--accent); color: #fff; font-weight: 600;
    font-size: 0.74rem; padding: 4px 10px; border-radius: 99px; letter-spacing: 0.04em;
  }}
  .step-title {{ margin: 0; font-size: 1.2rem; font-weight: 600; line-height: 1.32; letter-spacing: -0.01em; }}
  .step-desc {{ margin: 0; color: var(--muted); line-height: 1.6; font-size: 0.94rem; white-space: pre-line; }}
  .tip-box {{
    background: rgba(245,158,11,0.12); border-left: 3px solid #f59e0b; padding: 10px 13px;
    border-radius: 7px; color: #fbbf24; font-size: 0.87rem; line-height: 1.48; white-space: pre-line;
  }}
  .tip-box:empty, .tip-box[hidden] {{ display: none !important; }}
  :root[data-theme="light"] .tip-box {{
    background: rgba(180,83,9,0.09); border-left-color: #b45309; color: #92400e;
  }}
  .intro-box {{ white-space: pre-line; }}
  .nav-row {{ display: flex; gap: 8px; margin-top: 4px; }}
  .nav-row .btn {{ flex: 1; justify-content: center; }}
  .step-dots {{ display: flex; flex-wrap: wrap; gap: 6px; margin-top: 4px; }}
  .dot {{
    min-width: 30px; height: 30px; border-radius: 8px; border: 1px solid var(--border);
    background: var(--bg); color: var(--muted); font-weight: 600; cursor: pointer; font-size: 0.8rem;
  }}
  .dot.active {{ background: var(--accent); border-color: var(--accent); color: #fff; }}
  .list-view {{ display: none; flex-direction: column; gap: 22px; }}
  .list-card {{
    background: var(--surface); border: 1px solid var(--border); border-radius: 14px;
    padding: 20px; break-inside: avoid;
  }}
  .list-head {{ display: flex; align-items: center; gap: 12px; margin-bottom: 10px; flex-wrap: wrap; }}
  .list-card .stage-card {{ padding: 10px; margin-top: 14px; box-shadow: none; background: var(--bg); }}
  @media print {{
    header, .progress-wrap, #slideView {{ display: none !important; }}
    #listView {{ display: flex !important; }}
    :root, :root[data-theme="light"], :root[data-theme="dark"] {{
      color-scheme: light;
      --bg: #ffffff; --surface: #ffffff; --card: #ffffff; --text: #0f172a; --muted: #334155; --border: #cbd5e1;
    }}
    body, .step-pill, .click-marker, .click-badge, .field-highlight, .field-highlight-badge, .tip-box {{
      print-color-adjust: exact; -webkit-print-color-adjust: exact;
    }}
    .tip-box {{ background: #fef3c7 !important; border-left-color: #b45309 !important; color: #92400e !important; }}
    .click-marker {{ animation: none !important; }}
  }}
</style>
</head>
<body>
<header>
  <div class="brand-head">
    {logo_html}
    <div class="brand-title">
      <h1>{title_esc}</h1>
      <p>{header_meta}</p>
    </div>
  </div>
  <div class="header-actions">
    <div class="seg" role="tablist">
      <button class="btn active" id="btnSlides" onclick="setView('slides')">Slides</button>
      <button class="btn" id="btnList" onclick="setView('list')">{all_steps_btn}</button>
    </div>
    <button class="btn" onclick="toggleTheme()" id="btnTheme">{theme_btn}</button>
    <button class="btn primary" onclick="window.print()">Print / PDF</button>
  </div>
</header>
<main>
  {intro_html}

  <div id="slideView">
    <div class="progress-wrap"><div class="progress-fill" id="progressFill"></div></div>
    <div class="workspace" id="slideWorkspace">
      <div class="stage-card" id="slideStageCard">
        <div class="stage-inner" id="stageInner">
          <img id="stepImg" alt="Step screenshot">
          <div class="field-highlight" id="fieldHighlight" style="display:none">
            <span class="field-highlight-badge" id="fieldBadge">1</span>
          </div>
          <div class="click-marker" id="clickMarker" style="display:none">
            <span class="click-badge" id="clickBadge">1</span>
          </div>
        </div>
      </div>

      <div class="info-card">
        <div>
          <span class="step-pill" id="stepPill">{step_upper_esc} 1</span>
          <span style="margin-left:8px; color:var(--muted); font-size:0.82rem" id="stepMeta"></span>
        </div>
        <h2 class="step-title" id="stepTitle"></h2>
        <p class="step-desc" id="stepDesc"></p>
        {tip_box_html}
        <div class="nav-row">
          <button class="btn" id="prevBtn" onclick="prevStep()">{prev_btn}</button>
          <button class="btn primary" id="nextBtn" onclick="nextStep()">{next_btn}</button>
        </div>
        <div class="step-dots" id="stepDots"></div>
      </div>
    </div>
  </div>

  <div class="list-view" id="listView"></div>
</main>

<script>
const STEPS = {steps_json};
const SHOW_STEP_NUMBERS = {show_step_numbers_js};
const STEP_UPPER = {step_upper_js};
const OF_UPPER = {of_upper_js};
const NO_STEPS_TITLE = {no_steps_title_js};
const NO_STEPS_DESC = {no_steps_desc_js};
let idx = 0;

function setView(v) {{
  document.getElementById('btnSlides').classList.toggle('active', v === 'slides');
  document.getElementById('btnList').classList.toggle('active', v === 'list');
  document.getElementById('slideView').style.display = v === 'slides' ? 'block' : 'none';
  document.getElementById('listView').style.display = v === 'list' ? 'flex' : 'none';
}}

function toggleTheme() {{
  const root = document.documentElement;
  root.dataset.theme = root.dataset.theme === 'light' ? 'dark' : 'light';
}}

function applyMarker(markerEl, badgeEl, fieldEl, fieldBadgeEl, s) {{
  if (fieldEl && s.show_field && s.field_box) {{
    const r = s.field_box;
    const padX = 0.005, padY = 0.008;
    const bx = Math.min(0.98, Math.max(0.005, r.x - padX));
    const by = Math.min(0.98, Math.max(0.006, r.y - padY));
    const bw = Math.max(0.01, Math.min(0.995 - bx, r.w + padX * 2));
    const bh = Math.max(0.01, Math.min(0.994 - by, r.h + padY * 2));
    fieldEl.style.display = 'block';
    fieldEl.style.left = (bx * 100) + '%';
    fieldEl.style.top = (by * 100) + '%';
    fieldEl.style.width = (bw * 100) + '%';
    fieldEl.style.height = (bh * 100) + '%';
    if (fieldBadgeEl) {{
      if (SHOW_STEP_NUMBERS && !s.show_click) {{
        fieldBadgeEl.style.display = 'flex';
        fieldBadgeEl.textContent = s.num;
        fieldBadgeEl.classList.toggle('flip-bottom', by < 0.08);
        fieldBadgeEl.classList.toggle('flip-left', bx + bw > 0.94);
      }} else {{
        fieldBadgeEl.style.display = 'none';
      }}
    }}
  }} else if (fieldEl) {{
    fieldEl.style.display = 'none';
  }}

  if (s.show_click && s.click_x !== null && s.click_y !== null) {{
    const cx = Math.min(0.98, Math.max(0.02, s.click_x));
    const cy = Math.min(0.98, Math.max(0.02, s.click_y));
    markerEl.style.display = 'block';
    markerEl.style.left = (cx * 100) + '%';
    markerEl.style.top = (cy * 100) + '%';
    if (SHOW_STEP_NUMBERS) {{
      badgeEl.style.display = 'flex';
      badgeEl.textContent = s.num;
      badgeEl.classList.toggle('flip-bottom', cy < 0.14);
      badgeEl.classList.toggle('flip-left', cx > 0.88);
    }} else {{
      badgeEl.style.display = 'none';
    }}
  }} else {{
    markerEl.style.display = 'none';
  }}
}}

function renderSlide() {{
  if (!STEPS.length) {{
    document.getElementById('slideView').innerHTML =
      `<div class="info-card"><h2 class="step-title">${{NO_STEPS_TITLE}}</h2><p class="step-desc">${{NO_STEPS_DESC}}</p></div>`;
    return;
  }}
  const s = STEPS[idx];
  document.getElementById('progressFill').style.width = (((idx + 1) / STEPS.length) * 100) + '%';
  document.getElementById('stepPill').textContent = STEP_UPPER + ' ' + s.num + ' ' + OF_UPPER + ' ' + STEPS.length;
  document.getElementById('stepMeta').textContent = s.app_name ? (s.action + ' • ' + s.app_name) : s.action;
  document.getElementById('stepTitle').textContent = s.title;
  document.getElementById('stepDesc').textContent = s.description;

  const tipBox = document.getElementById('tipBox');
  if (tipBox) {{
    if (s.tip && s.tip.trim()) {{
      tipBox.hidden = false;
      tipBox.style.display = 'block';
      tipBox.textContent = 'Tip: ' + s.tip.trim();
    }} else {{
      tipBox.textContent = '';
      tipBox.hidden = true;
      tipBox.style.display = 'none';
    }}
  }}

  const img = document.getElementById('stepImg');
  const stageCard = document.getElementById('slideStageCard');
  const ws = document.getElementById('slideWorkspace');
  if (s.image_data_uri) {{
    img.src = s.image_data_uri;
    img.style.display = 'block';
    if (stageCard) stageCard.style.display = '';
    if (ws) ws.style.gridTemplateColumns = '';
  }} else {{
    img.style.display = 'none';
    if (stageCard) stageCard.style.display = 'none';
    if (ws) ws.style.gridTemplateColumns = '1fr';
  }}

  applyMarker(
    document.getElementById('clickMarker'),
    document.getElementById('clickBadge'),
    document.getElementById('fieldHighlight'),
    document.getElementById('fieldBadge'),
    s
  );

  document.getElementById('prevBtn').disabled = idx === 0;
  document.getElementById('nextBtn').disabled = idx === STEPS.length - 1;

  const dots = document.getElementById('stepDots');
  dots.innerHTML = '';
  STEPS.forEach((st, i) => {{
    const b = document.createElement('button');
    b.className = 'dot' + (i === idx ? ' active' : '');
    b.textContent = st.num;
    b.onclick = () => {{ idx = i; renderSlide(); }};
    dots.appendChild(b);
  }});
}}

function renderList() {{
  const container = document.getElementById('listView');
  container.innerHTML = '';
  if (!STEPS.length) {{
    container.innerHTML = `<article class="list-card"><h2 class="step-title">${{NO_STEPS_TITLE}}</h2><p class="step-desc">${{NO_STEPS_DESC}}</p></article>`;
    return;
  }}
  STEPS.forEach((s) => {{
    const card = document.createElement('article');
    card.className = 'list-card';
    card.innerHTML = `
      <div class="list-head">
        <span class="step-pill">${{STEP_UPPER}} ${{s.num}}</span>
        <h2 class="step-title"></h2>
        <span class="list-meta" style="margin-left:auto;color:var(--muted);font-size:0.82rem"></span>
      </div>
      <p class="step-desc"></p>
      ${{s.tip && s.tip.trim() ? '<div class="tip-box" style="margin-top:10px"></div>' : ''}}
      ${{s.image_data_uri ? '<div class="stage-card"><div class="stage-inner"><img alt="Stap screenshot"><div class="field-highlight" style="display:none"><span class="field-highlight-badge"></span></div><div class="click-marker" style="display:none"><span class="click-badge"></span></div></div></div>' : ''}}
    `;
    card.querySelector('.step-title').textContent = s.title;
    card.querySelector('.list-meta').textContent = s.app_name ? (s.action + ' • ' + s.app_name) : s.action;
    card.querySelector('.step-desc').textContent = s.description;
    const tb = card.querySelector('.tip-box');
    if (tb) tb.textContent = 'Tip: ' + s.tip;
    if (s.image_data_uri) {{
      card.querySelector('img').src = s.image_data_uri;
      applyMarker(
        card.querySelector('.click-marker'),
        card.querySelector('.click-badge'),
        card.querySelector('.field-highlight'),
        card.querySelector('.field-highlight-badge'),
        s
      );
    }}
    container.appendChild(card);
  }});
}}

function prevStep() {{ if (idx > 0) {{ idx--; renderSlide(); }} }}
function nextStep() {{ if (idx < STEPS.length - 1) {{ idx++; renderSlide(); }} }}

document.addEventListener('keydown', (e) => {{
  if (e.key === 'ArrowRight') nextStep();
  if (e.key === 'ArrowLeft') prevStep();
}});

renderSlide();
renderList();
</script>
</body>
</html>
"##
    );

    crate::export::atomic_write_bytes(output_path, html.as_bytes())
        .map_err(|e| format!("Kon HTML handleiding niet opslaan: {e}"))?;
    Ok(())
}

fn html_escape(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}
