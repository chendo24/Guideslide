use crate::export::{
    contrast_ink_on_accent, dark_mode_lifted_accent, encode_rgba_png, prepare_brand_logo,
};
use crate::model::{NormRect, Project, StepKind};
use crate::render::{render_step_image, FontSet};
use base64::{engine::general_purpose::STANDARD as B64, Engine};
use image::codecs::jpeg::JpegEncoder;
use serde::Serialize;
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
    img_w: Option<u32>,
    img_h: Option<u32>,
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
    let mut img_w = None;
    let mut img_h = None;
    let mut click_x = None;
    let mut click_y = None;
    let mut field_box = None;
    let bake_drag =
        step.show_click_indicator && step.click_pos.is_some() && step.drag_to_pos.is_some();

    if let Some(shot_path) = Project::resolve_screenshot_path(project_dir, step) {
        if let Ok(dyn_img) = image::open(&shot_path) {
            let rgba = dyn_img.to_rgba8();
            let rendered = render_step_image(&rgba, step, idx + 1, branding, fonts, bake_drag);
            img_w = Some(rendered.image.width().max(1));
            img_h = Some(rendered.image.height().max(1));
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
        img_w,
        img_h,
        click_x,
        click_y,
        show_click: step.show_click_indicator && !bake_drag,
        show_field: !bake_drag && step.should_show_field_highlight() && field_box.is_some(),
        field_box,
    })
}

/// Exports a single self-contained 2027-ready Craft Linen & Physical Paper HTML Web Guide:
/// - Matches GuideSlide's signature warm linen desk, physical paper cards, editorial typography,
///   light/dark mode, and full template branding (logo with adaptive contrast plates, accent color, font).
/// - Interactive Slide View with Craft step outline rail + Document View with cover sheet & quick search.
/// - Native `<dialog closedby="any">` click-to-zoom screenshot lightbox + pixel-perfect `@media print`.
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
    let show_step_numbers_js = if project.branding.show_step_numbers {
        "true"
    } else {
        "false"
    };

    let [ar, ag, ab] = project.branding.accent_color;
    let [dar, dag, dab] = dark_mode_lifted_accent(project.branding.accent_color);
    let accent_ink_rgba = contrast_ink_on_accent(project.branding.accent_color);
    let accent_ink_hex = format!(
        "#{:02x}{:02x}{:02x}",
        accent_ink_rgba[0], accent_ink_rgba[1], accent_ink_rgba[2]
    );
    let accent_hex = format!("#{ar:02x}{ag:02x}{ab:02x}");
    let dark_accent_hex = format!("#{dar:02x}{dag:02x}{dab:02x}");

    let title_esc = html_escape(&project.title);
    let sub_esc = html_escape(&project.subtitle);
    let intro_esc = html_escape(&project.introduction);
    let company_trimmed = project.branding.company_name.trim();
    let brand_raw = if company_trimmed.is_empty() {
        es.guide_title
    } else {
        company_trimmed
    };
    let brand_kicker_esc = html_escape(&brand_raw.to_uppercase());
    let brand_esc = html_escape(brand_raw);

    let html_lang = es.lang_code;
    let html_dir_attr = if html_lang == "ar" { r#" dir="rtl""# } else { "" };
    let all_steps_btn = html_escape(es.all_steps_btn);
    let theme_btn = html_escape(es.theme_btn);
    let prev_btn = html_escape(strip_nav_arrows(es.prev_btn));
    let next_btn = html_escape(strip_nav_arrows(es.next_btn));
    let step_title_esc = html_escape(es.step_title);
    let step_upper_esc = html_escape(es.step_upper);
    let step_word_plural = if step_count == 1 {
        es.step_lower
    } else {
        es.steps_lower
    };
    let step_count_label_esc = html_escape(&format!("{step_count} {step_word_plural}"));

    let js_str = |s: &str| {
        serde_json::to_string(s)
            .unwrap_or_else(|_| "\"\"".to_string())
            .replace('<', "\\u003c")
            .replace('>', "\\u003e")
            .replace('&', "\\u0026")
    };
    let step_upper_js = js_str(es.step_upper);
    let step_title_js = js_str(es.step_title);
    let of_upper_js = js_str(es.of_upper);
    let no_steps_title_js = js_str(es.no_steps_title);
    let no_steps_desc_js = js_str(es.no_steps_desc);

    let font_css: String = project
        .branding
        .font_name
        .trim()
        .chars()
        .filter(|c| c.is_alphanumeric() || matches!(c, ' ' | '-' | '_'))
        .collect();
    let font_family = if font_css.is_empty() || font_css.eq_ignore_ascii_case("Segoe UI") {
        "'Segoe UI Variable Text', 'Segoe UI', system-ui, -apple-system, sans-serif".to_string()
    } else {
        format!("'{font_css}', 'Segoe UI Variable Text', 'Segoe UI', system-ui, sans-serif")
    };

    // Smart-trimmed template logo with adaptive light/dark contrast plates
    let prepared_logo = prepare_brand_logo(project.branding.logo_path.as_deref());
    let (header_logo_html, cover_logo_html, footer_logo_html) = if let Some(ref logo) = prepared_logo {
        if let Some(png_bytes) = encode_rgba_png(&logo.image) {
            let data_uri = format!("data:image/png;base64,{}", B64.encode(&png_bytes));
            let mut plate_cls = String::from("brand-logo-wrap");
            if logo.needs_light_plate {
                plate_cls.push_str(" plate-on-dark");
            }
            if logo.needs_dark_plate_on_light {
                plate_cls.push_str(" plate-on-light");
            }
            let h_html = format!(
                r#"<span class="{plate_cls} header-logo"><img src="{data_uri}" alt="{brand_esc}"></span>"#
            );
            let c_html = format!(
                r#"<span class="{plate_cls} cover-logo"><img src="{data_uri}" alt="{brand_esc}"></span>"#
            );
            let f_html = format!(
                r#"<span class="{plate_cls} footer-logo"><img src="{data_uri}" alt="{brand_esc}"></span>"#
            );
            (h_html, c_html, f_html)
        } else {
            (String::new(), String::new(), String::new())
        }
    } else {
        (String::new(), String::new(), String::new())
    };

    let date_esc = project.updated_at.format("%d-%m-%Y").to_string();
    let header_meta = if company_trimmed.is_empty() {
        format!("{step_count_label_esc} · {date_esc}")
    } else {
        format!("{brand_esc} · {step_count_label_esc} · {date_esc}")
    };
    let cover_sub_html = if sub_esc.trim().is_empty() {
        String::new()
    } else {
        format!(r#"<p class="cover-sub">{sub_esc}</p>"#)
    };
    let cover_intro_html = if intro_esc.trim().is_empty() {
        String::new()
    } else {
        format!(r#"<div class="cover-divider"></div><p class="cover-intro">{intro_esc}</p>"#)
    };
    let intro_banner_html = if intro_esc.trim().is_empty() {
        String::new()
    } else {
        format!(r#"<div class="intro-callout">{intro_esc}</div>"#)
    };
    let tip_box_html = if project.steps.iter().any(|s| !s.tip.trim().is_empty()) {
        r#"<div class="tip-callout" id="tipBox" hidden>
            <svg class="tip-ico" width="15" height="15" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><path d="M15 14c.2-1 .7-1.7 1.5-2.5 1-.9 1.5-2.2 1.5-3.5A6 6 0 0 0 6 8c0 1 .2 2.2 1.5 3.5.7.7 1.3 1.5 1.5 2.5"/><path d="M9 18h6"/><path d="M10 22h4"/></svg>
            <span id="tipText"></span>
          </div>"#
    } else {
        ""
    };
    let search_bar_html = if step_count >= 4 {
        r#"<div class="doc-search-row">
            <div class="doc-search-pill">
              <svg width="14" height="14" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" aria-hidden="true"><circle cx="11" cy="11" r="8"/><path d="m21 21-4.3-4.3"/></svg>
              <input type="search" id="docSearch" placeholder="Filter…" aria-label="Filter">
            </div>
          </div>"#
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
<meta name="color-scheme" content="light dark">
<title>{title_esc} — {brand_esc}</title>
<style>
  :root {{
    color-scheme: light;
    --accent: {accent_hex};
    --accent-ui: {accent_hex};
    --accent-ink: {accent_ink_hex};
    --accent-soft: rgba({ar}, {ag}, {ab}, 0.12);
    --accent-ring: rgba({ar}, {ag}, {ab}, 0.28);

    --bg-desk: #f4f1ea;
    --bg-rail: #ebe7de;
    --bg-sheet: #ffffff;
    --bg-surface: #ffffff;
    --bg-inset: #f6f4ee;
    --bg-hover: #efece4;
    --bg-tip: #fdf8ee;
    --bg-tip-border: #d97706;

    --border-hairline: rgba(25, 23, 21, 0.08);
    --border-subtle: rgba(25, 23, 21, 0.12);
    --border-strong: rgba(25, 23, 21, 0.20);

    --shadow-card: 0 1px 2px rgba(25, 23, 21, 0.04), 0 6px 18px -6px rgba(25, 23, 21, 0.08);
    --shadow-sheet: 0 1px 2px rgba(25, 23, 21, 0.04), 0 20px 44px -20px rgba(25, 23, 21, 0.16), 0 0 0 1px rgba(25, 23, 21, 0.06);
    --shadow-dock: 0 12px 32px -12px rgba(25, 23, 21, 0.22), 0 1px 3px rgba(25, 23, 21, 0.07);
    --shadow-float: 0 24px 60px -16px rgba(25, 23, 21, 0.26), 0 0 0 1px rgba(25, 23, 21, 0.08);

    --ink-primary: #191715;
    --ink-secondary: #5e5851;
    --ink-muted: #8c857c;
    --ink-inverse: #faf8f5;
    --amber: #b45309;

    --font-sans: {font_family};
    --font-serif: 'Georgia', 'Cambria', 'Times New Roman', serif;
    --font-mono: 'Cascadia Code', 'Consolas', ui-monospace, monospace;
  }}

  :root[data-theme="dark"] {{
    color-scheme: dark;
    --accent-ui: {dark_accent_hex};
    --accent-soft: rgba({dar}, {dag}, {dab}, 0.16);
    --accent-ring: rgba({dar}, {dag}, {dab}, 0.36);

    --bg-desk: #141312;
    --bg-rail: #1a1917;
    --bg-sheet: #1f1e1c;
    --bg-surface: #252321;
    --bg-inset: #191816;
    --bg-hover: #2d2b28;
    --bg-tip: rgba(217, 119, 6, 0.11);
    --bg-tip-border: #f59e0b;

    --border-hairline: rgba(250, 248, 245, 0.075);
    --border-subtle: rgba(250, 248, 245, 0.12);
    --border-strong: rgba(250, 248, 245, 0.20);

    --shadow-card: 0 2px 10px rgba(0, 0, 0, 0.30);
    --shadow-sheet: 0 1px 2px rgba(0, 0, 0, 0.35), 0 26px 56px -20px rgba(0, 0, 0, 0.65), 0 0 0 1px rgba(255, 255, 255, 0.07);
    --shadow-dock: 0 16px 40px -12px rgba(0, 0, 0, 0.72), 0 0 0 1px rgba(255, 255, 255, 0.08);
    --shadow-float: 0 28px 68px -16px rgba(0, 0, 0, 0.80), 0 0 0 1px rgba(255, 255, 255, 0.10);

    --ink-primary: #f4f1ec;
    --ink-secondary: #b5afa6;
    --ink-muted: #938c83;
    --ink-inverse: #191715;
    --amber: #fbbf24;
  }}

  * {{ box-sizing: border-box; }}
  html {{ scroll-behavior: smooth; scrollbar-gutter: stable; }}
  html:has(dialog:modal) {{ overflow: hidden; }}
  body {{
    margin: 0;
    font-family: var(--font-sans);
    font-size: 14.5px;
    line-height: 1.55;
    background: var(--bg-desk);
    color: var(--ink-primary);
    min-block-size: 100dvh;
    display: flex;
    flex-direction: column;
    -webkit-font-smoothing: antialiased;
  }}
  [hidden] {{ display: none !important; }}
  button:focus-visible, a:focus-visible, input:focus-visible {{
    outline: 2px solid var(--accent-ui);
    outline-offset: 2px;
  }}

  /* ADAPTIVE LOGO PLATES (100% readable in both Light & Dark mode) */
  .brand-logo-wrap {{
    display: inline-flex;
    align-items: center;
    justify-content: center;
    flex-shrink: 0;
    border-radius: 9px;
    transition: background 140ms ease, padding 140ms ease, box-shadow 140ms ease;
  }}
  .brand-logo-wrap img {{
    display: block;
    width: auto;
    object-fit: contain;
  }}
  .brand-logo-wrap.header-logo img {{ max-height: 30px; max-width: 132px; }}
  .brand-logo-wrap.cover-logo img {{ max-height: 44px; max-width: 176px; }}
  .brand-logo-wrap.footer-logo img {{ max-height: 22px; max-width: 110px; }}

  :root:not([data-theme="dark"]) .brand-logo-wrap.plate-on-light {{
    background: #191715;
    padding: 5px 10px;
    box-shadow: 0 2px 8px rgba(25, 23, 21, 0.14);
  }}
  :root[data-theme="dark"] .brand-logo-wrap.plate-on-dark {{
    background: rgba(255, 255, 255, 0.96);
    padding: 5px 10px;
    box-shadow: 0 2px 10px rgba(0, 0, 0, 0.35);
  }}

  /* STICKY FROSTED GLASS TOPBAR */
  .topbar {{
    flex-shrink: 0;
    position: sticky;
    inset-block-start: 0;
    z-index: 30;
    background: color-mix(in srgb, var(--bg-desk) 82%, transparent);
    backdrop-filter: blur(14px) saturate(1.2);
    border-bottom: 1px solid var(--border-hairline);
  }}
  .topbar-inner {{
    max-width: 1220px;
    margin: 0 auto;
    padding: 10px 24px;
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 16px;
    flex-wrap: wrap;
  }}
  .brand-head {{
    display: flex;
    align-items: center;
    gap: 13px;
    min-width: 0;
    flex: 1 1 240px;
  }}
  .brand-divider {{
    width: 1px;
    height: 24px;
    background: var(--border-subtle);
    flex-shrink: 0;
  }}
  .brand-titles {{ min-width: 0; }}
  .brand-titles h1 {{
    margin: 0;
    font-size: 0.98rem;
    font-weight: 650;
    letter-spacing: -0.015em;
    white-space: nowrap;
    overflow: hidden;
    text-overflow: ellipsis;
  }}
  .brand-titles p {{
    margin: 1px 0 0;
    color: var(--ink-muted);
    font-size: 0.78rem;
    white-space: nowrap;
    overflow: hidden;
    text-overflow: ellipsis;
  }}

  .top-actions {{
    display: flex;
    align-items: center;
    gap: 8px;
    flex-wrap: wrap;
  }}
  .mode-seg {{
    display: inline-flex;
    padding: 3px;
    border-radius: 10px;
    background: var(--bg-rail);
    border: 1px solid var(--border-hairline);
    gap: 2px;
  }}
  .mode-seg button {{
    border: none;
    background: transparent;
    color: var(--ink-secondary);
    font-family: inherit;
    font-size: 0.82rem;
    font-weight: 500;
    height: 28px;
    padding: 0 12px;
    border-radius: 7px;
    cursor: pointer;
    transition: background 120ms ease, color 120ms ease;
  }}
  .mode-seg button:hover {{ color: var(--ink-primary); }}
  .mode-seg button[aria-selected="true"] {{
    background: var(--bg-surface);
    color: var(--ink-primary);
    font-weight: 600;
    box-shadow: 0 1px 3px rgba(25, 23, 21, 0.09);
  }}

  .btn {{
    display: inline-flex;
    align-items: center;
    justify-content: center;
    gap: 6px;
    height: 34px;
    padding: 0 13px;
    border-radius: 9px;
    border: 1px solid var(--border-subtle);
    background: var(--bg-surface);
    color: var(--ink-primary);
    font-family: inherit;
    font-size: 0.84rem;
    font-weight: 550;
    cursor: pointer;
    box-shadow: 0 1px 2px rgba(25, 23, 21, 0.05);
    transition: background 110ms ease, border-color 110ms ease, transform 80ms ease;
  }}
  .btn:hover:not(:disabled) {{ background: var(--bg-hover); border-color: var(--border-strong); }}
  .btn:active:not(:disabled) {{ transform: translateY(0.5px); }}
  .btn:disabled {{ opacity: 0.36; cursor: not-allowed; }}
  .btn.icon-only {{ width: 34px; padding: 0; }}
  .btn.primary {{
    background: var(--ink-primary);
    border-color: var(--ink-primary);
    color: var(--ink-inverse);
    border-radius: 99px;
    padding: 0 16px;
    font-weight: 600;
  }}
  .btn.primary:hover:not(:disabled) {{ opacity: 0.88; background: var(--ink-primary); }}
  .btn.accent-pill {{
    background: var(--accent);
    border-color: var(--accent);
    color: var(--accent-ink);
    border-radius: 99px;
    padding: 0 16px;
    font-weight: 600;
  }}
  .btn.accent-pill:hover:not(:disabled) {{ filter: brightness(1.06); }}

  /* READING PROGRESS HAIRLINE */
  .progress-rail {{
    height: 3px;
    background: var(--border-hairline);
    width: 100%;
    overflow: hidden;
  }}
  .progress-fill {{
    height: 100%;
    background: var(--accent);
    width: 0%;
    transition: width 220ms cubic-bezier(0.22, 1, 0.36, 1);
  }}

  /* MAIN DESK */
  main {{
    flex: 1 0 auto;
    display: flex;
    flex-direction: column;
    max-inline-size: 1220px;
    inline-size: 100%;
    margin-inline: auto;
    padding: 18px 24px 16px;
  }}
  body[data-view="list"] main {{
    padding-block-end: 48px;
  }}
  body[data-view="slides"] .guide-footer {{
    display: none;
  }}

  #slideView {{
    flex: 1 0 auto;
    display: flex;
    flex-direction: column;
    gap: 14px;
  }}

  .intro-callout {{
    inline-size: 100%;
    margin: 0;
    background: var(--bg-sheet);
    border: 1px solid var(--border-hairline);
    border-inline-start: 3.5px solid var(--accent);
    border-radius: 13px;
    padding: 11px 16px;
    color: var(--ink-secondary);
    font-size: 0.9rem;
    line-height: 1.55;
    white-space: pre-line;
    box-shadow: var(--shadow-card);
  }}

  /* SLIDE WORKSPACE (Craft 2-Pane: Sticky Outline Rail + Rock-Steady Paper Stage & Bottom Dock) */
  .slide-layout {{
    flex: 1 0 auto;
    display: grid;
    grid-template-columns: 268px minmax(0, 1fr);
    gap: 22px;
    align-items: stretch;
  }}
  .slide-col {{
    display: flex;
    flex-direction: column;
    gap: 14px;
    min-inline-size: 0;
  }}
  .step-rail {{
    position: sticky;
    inset-block-start: 76px;
    align-self: start;
    max-block-size: calc(100dvh - 94px);
    overflow-y: auto;
    overscroll-behavior: contain;
    scrollbar-gutter: stable;
    scrollbar-width: thin;
    background: var(--bg-rail);
    border: 1px solid var(--border-hairline);
    border-radius: 16px;
    padding: 10px;
    display: flex;
    flex-direction: column;
    gap: 3px;
  }}
  .rail-kicker {{
    font-size: 0.7rem;
    font-weight: 700;
    letter-spacing: 0.08em;
    text-transform: uppercase;
    color: var(--ink-muted);
    padding: 4px 8px 6px;
  }}
  .rail-item {{
    width: 100%;
    text-align: left;
    border: 1px solid transparent;
    background: transparent;
    color: var(--ink-secondary);
    font-family: inherit;
    padding: 8px 9px;
    border-radius: 10px;
    display: flex;
    align-items: center;
    gap: 9px;
    cursor: pointer;
    transition: background 110ms ease, color 110ms ease, box-shadow 110ms ease;
  }}
  .rail-item:hover {{ background: color-mix(in srgb, var(--bg-sheet) 55%, transparent); color: var(--ink-primary); }}
  .rail-item.active {{
    background: var(--bg-sheet);
    border-color: var(--border-hairline);
    color: var(--ink-primary);
    font-weight: 600;
    box-shadow: 0 1px 4px rgba(25, 23, 21, 0.07);
  }}
  .rail-num {{
    min-width: 22px;
    height: 22px;
    padding: 0 5px;
    border-radius: 6px;
    background: color-mix(in srgb, var(--ink-primary) 10%, transparent);
    color: var(--ink-secondary);
    font-family: var(--font-mono);
    font-size: 0.72rem;
    font-weight: 700;
    display: grid;
    place-items: center;
    flex-shrink: 0;
  }}
  .rail-item.active .rail-num {{
    background: var(--accent);
    color: var(--accent-ink);
  }}
  .rail-item-title {{
    font-size: 0.83rem;
    line-height: 1.3;
    overflow: hidden;
    display: -webkit-box;
    -webkit-line-clamp: 2;
    -webkit-box-orient: vertical;
  }}

  /* PHYSICAL PAPER SHEET */
  .paper-sheet {{
    background: var(--bg-sheet);
    border-radius: 20px;
    box-shadow: var(--shadow-sheet);
    padding: 24px 30px 26px;
    display: flex;
    flex-direction: column;
    gap: 14px;
    position: relative;
  }}
  .slide-sheet {{
    flex: 1 0 auto;
  }}
  .step-prose {{
    display: flex;
    flex-direction: column;
    gap: 6px;
  }}
  .sheet-head {{
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 10px;
    flex-wrap: wrap;
  }}
  .sheet-badges {{ display: flex; align-items: center; gap: 8px; flex-wrap: wrap; }}
  .step-pill {{
    display: inline-flex;
    align-items: center;
    padding: 3px 10px;
    border-radius: 99px;
    background: var(--accent);
    color: var(--accent-ink);
    font-family: var(--font-mono);
    font-size: 0.73rem;
    font-weight: 700;
    letter-spacing: 0.04em;
    text-transform: uppercase;
  }}
  .action-pill {{
    display: inline-flex;
    align-items: center;
    padding: 3px 10px;
    border-radius: 99px;
    background: var(--bg-inset);
    border: 1px solid var(--border-hairline);
    color: var(--ink-secondary);
    font-size: 0.77rem;
    font-weight: 600;
  }}
  .app-crumb {{ color: var(--ink-muted); font-size: 0.82rem; }}
  .step-title {{
    margin: 0;
    font-size: clamp(1.24rem, 1.08rem + 0.55vw, 1.56rem);
    font-weight: 700;
    letter-spacing: -0.02em;
    line-height: 1.25;
  }}
  .step-desc {{
    margin: 0;
    color: var(--ink-secondary);
    font-size: 0.96rem;
    line-height: 1.65;
    white-space: pre-line;
  }}

  /* HERO SCREENSHOT CANVAS WITH CLICK-TO-ZOOM */
  .shot-stage {{
    flex: 1 0 auto;
    display: flex;
    align-items: center;
    justify-content: center;
    padding-block: 2px;
  }}
  .shot-wrap {{
    position: relative;
    display: block;
    max-inline-size: 100%;
    border-radius: 12px;
    overflow: clip;
    background: var(--bg-inset);
    border: 1px solid var(--border-subtle);
    line-height: 0;
    cursor: zoom-in;
    box-shadow: 0 4px 18px -6px rgba(25, 23, 21, 0.14);
  }}
  .slide-sheet .shot-wrap {{
    inline-size: min(100%, calc(min(50dvh, 490px) * var(--img-ar, 1.7778)));
  }}
  .slide-sheet .shot-wrap img {{
    display: block;
    inline-size: 100%;
    block-size: auto;
  }}
  .doc-view .shot-wrap {{
    inline-size: 100%;
  }}
  .doc-view .shot-wrap img {{
    inline-size: 100%;
    block-size: auto;
    display: block;
  }}
  .shot-zoom-hint {{
    position: absolute;
    bottom: 10px;
    right: 10px;
    display: inline-flex;
    align-items: center;
    gap: 5px;
    padding: 5px 10px;
    border-radius: 99px;
    background: rgba(25, 23, 21, 0.78);
    backdrop-filter: blur(6px);
    color: #ffffff;
    font-size: 0.73rem;
    font-weight: 600;
    line-height: 1;
    opacity: 0;
    transition: opacity 150ms ease;
    pointer-events: none;
  }}
  .shot-wrap:hover .shot-zoom-hint {{ opacity: 1; }}

  .click-marker {{
    position: absolute;
    width: clamp(28px, 2.8vw, 36px);
    height: clamp(28px, 2.8vw, 36px);
    transform: translate(-50%, -50%);
    border-radius: 50%;
    border: 3px solid var(--accent);
    background: var(--accent-soft);
    box-shadow: 0 0 0 2.5px rgba(255, 255, 255, 0.94), 0 4px 14px rgba(0, 0, 0, 0.34);
    pointer-events: none;
  }}
  .click-marker::before {{
    content: "";
    position: absolute;
    inset: -6px;
    border-radius: 50%;
    border: 2px solid var(--accent);
    opacity: 0.55;
    animation: pulseRing 2s cubic-bezier(0.22, 1, 0.36, 1) infinite;
  }}
  .click-marker::after {{
    content: "";
    position: absolute;
    left: 50%;
    top: 50%;
    width: 7px;
    height: 7px;
    transform: translate(-50%, -50%);
    border-radius: 50%;
    background: var(--accent);
  }}
  @keyframes pulseRing {{
    0% {{ transform: scale(0.85); opacity: 0.65; }}
    75% {{ transform: scale(1.38); opacity: 0; }}
    100% {{ transform: scale(1.38); opacity: 0; }}
  }}
  .click-badge, .field-highlight-badge {{
    position: absolute;
    width: 22px;
    height: 22px;
    border-radius: 50%;
    background: var(--accent);
    color: var(--accent-ink);
    font-family: var(--font-mono);
    font-weight: 700;
    font-size: 11px;
    display: flex;
    align-items: center;
    justify-content: center;
    border: 2px solid #ffffff;
    box-shadow: 0 2px 8px rgba(0, 0, 0, 0.32);
    line-height: 1;
    top: -11px;
    right: -11px;
  }}
  .click-badge.flip-bottom, .field-highlight-badge.flip-bottom {{ top: auto; bottom: -11px; }}
  .click-badge.flip-left, .field-highlight-badge.flip-left {{ right: auto; left: -11px; }}
  .field-highlight {{
    position: absolute;
    border-radius: 9px;
    border: 3px solid var(--accent);
    background: rgba({ar}, {ag}, {ab}, 0.10);
    box-shadow: 0 0 0 2.5px rgba(255, 255, 255, 0.94), 0 4px 14px rgba(0, 0, 0, 0.28);
    pointer-events: none;
  }}

  /* WARM AMBER TIP CALLOUT */
  .tip-callout {{
    display: flex;
    align-items: flex-start;
    gap: 10px;
    padding: 11px 15px;
    border-radius: 11px;
    background: var(--bg-tip);
    border: 1px solid rgba(217, 119, 6, 0.22);
    border-inline-start: 3.5px solid var(--bg-tip-border);
    color: var(--ink-secondary);
    font-size: 0.9rem;
    line-height: 1.55;
    white-space: pre-line;
  }}
  .tip-ico {{ color: var(--amber); flex-shrink: 0; margin-top: 2px; }}

  /* LOCKED FLOATING BOTTOM STEPPER DOCK (never jumps when text height changes) */
  .stepper-bar {{
    margin-block-start: auto;
    position: sticky;
    inset-block-end: 16px;
    z-index: 20;
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 12px;
    padding: 7px 9px;
    border-radius: 99px;
    background: color-mix(in srgb, var(--bg-surface) 90%, transparent);
    backdrop-filter: blur(14px) saturate(1.25);
    border: 1px solid var(--border-subtle);
    box-shadow: var(--shadow-dock);
  }}
  .stepper-bar .nav-btn {{
    border-radius: 99px;
    min-inline-size: 112px;
    padding-inline: 15px;
    height: 36px;
  }}
  .nav-chevron {{
    flex-shrink: 0;
  }}
  :root[dir="rtl"] .nav-chevron {{
    transform: scaleX(-1);
  }}
  .stepper-count {{
    font-family: var(--font-mono);
    font-variant-numeric: tabular-nums;
    min-inline-size: 7ch;
    text-align: center;
    font-size: 0.83rem;
    font-weight: 600;
    color: var(--ink-muted);
  }}

  /* DOCUMENT VIEW (Cover Sheet + Stacked Paper Steps) */
  .doc-view {{
    max-width: 880px;
    margin: 0 auto;
    display: flex;
    flex-direction: column;
    gap: 20px;
  }}
  .cover-sheet {{
    background: var(--bg-sheet);
    border-radius: 20px;
    box-shadow: var(--shadow-sheet);
    padding: 40px 44px 34px;
    position: relative;
    overflow: hidden;
    display: flex;
    flex-direction: column;
    gap: 10px;
  }}
  .cover-accent-strip {{
    position: absolute;
    left: 0;
    top: 0;
    bottom: 0;
    width: 6px;
    background: var(--accent);
  }}
  :root[dir="rtl"] .cover-accent-strip {{ left: auto; right: 0; }}
  .cover-top {{
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 16px;
    margin-bottom: 6px;
    flex-wrap: wrap;
  }}
  .cover-kicker {{
    font-size: 0.72rem;
    font-weight: 700;
    letter-spacing: 0.1em;
    text-transform: uppercase;
    color: var(--accent-ui);
  }}
  .cover-title {{
    margin: 0;
    font-family: var(--font-serif);
    font-size: clamp(1.75rem, 1.35rem + 1.2vw, 2.35rem);
    font-weight: 600;
    letter-spacing: -0.025em;
    line-height: 1.18;
  }}
  .cover-sub {{
    margin: 2px 0 0;
    font-size: 1.02rem;
    color: var(--ink-secondary);
  }}
  .cover-divider {{ height: 1px; background: var(--border-hairline); margin: 10px 0 6px; }}
  .cover-intro {{
    margin: 0;
    color: var(--ink-secondary);
    font-size: 0.95rem;
    line-height: 1.65;
    white-space: pre-line;
  }}
  .cover-foot {{
    margin-top: 10px;
    padding-top: 12px;
    border-top: 1px solid var(--border-hairline);
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 10px;
    font-size: 0.8rem;
    color: var(--ink-muted);
    flex-wrap: wrap;
  }}

  .doc-search-row {{ display: flex; justify-content: flex-end; }}
  .doc-search-pill {{
    display: inline-flex;
    align-items: center;
    gap: 8px;
    height: 36px;
    padding: 0 13px;
    border-radius: 99px;
    background: var(--bg-surface);
    border: 1px solid var(--border-subtle);
    color: var(--ink-muted);
    width: min(280px, 100%);
    box-shadow: var(--shadow-card);
  }}
  .doc-search-pill input {{
    border: none;
    background: transparent;
    color: var(--ink-primary);
    font-family: inherit;
    font-size: 0.86rem;
    width: 100%;
    outline: none;
  }}

  /* NATIVE LIGHTBOX DIALOG */
  dialog.lightbox {{
    padding: 0;
    border: none;
    background: transparent;
    max-inline-size: 95dvw;
    max-block-size: 94dvh;
    overflow: visible;
    opacity: 0;
    transform: scale(0.97);
    transition: opacity 0.16s ease-out, transform 0.16s ease-out, display 0.16s ease-out, overlay 0.16s ease-out;
    transition-behavior: allow-discrete;
  }}
  dialog.lightbox:modal {{ overscroll-behavior: contain; }}
  dialog.lightbox::backdrop {{
    overflow: hidden;
    overscroll-behavior: contain;
    background: rgba(15, 14, 13, 0.78);
    backdrop-filter: blur(8px);
  }}
  dialog.lightbox[open] {{
    opacity: 1;
    transform: scale(1);
    @starting-style {{ opacity: 0; transform: scale(0.97); }}
  }}
  .lightbox-frame {{
    position: relative;
    background: var(--bg-sheet);
    border: 1px solid var(--border-subtle);
    border-radius: 16px;
    padding: 12px;
    box-shadow: var(--shadow-float);
    display: flex;
    flex-direction: column;
    gap: 10px;
  }}
  .lightbox-bar {{
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 12px;
    padding: 0 4px;
  }}
  .lightbox-caption {{
    font-size: 0.88rem;
    font-weight: 600;
    color: var(--ink-primary);
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }}
  .lightbox-stage {{
    position: relative;
    align-self: center;
    inline-size: min(90dvw, calc(82dvh * var(--img-ar, 1.7778)));
    line-height: 0;
    border-radius: 10px;
    overflow: clip;
  }}
  .lightbox-stage img {{
    display: block;
    inline-size: 100%;
    block-size: auto;
  }}

  /* FOOTER */
  footer.guide-footer {{
    max-width: 1220px;
    width: 100%;
    margin: auto auto 0;
    padding: 18px 24px 28px;
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 12px;
    flex-wrap: wrap;
    border-top: 1px solid var(--border-hairline);
    color: var(--ink-muted);
    font-size: 0.78rem;
  }}
  .footer-brand {{ display: inline-flex; align-items: center; gap: 10px; }}

  /* RESPONSIVE */
  @media (max-width: 920px) {{
    .slide-layout {{
      grid-template-columns: 1fr;
      grid-template-rows: auto 1fr;
      gap: 14px;
    }}
    .step-rail {{
      position: static;
      max-block-size: none;
      flex-direction: row;
      overflow-x: auto;
      padding: 8px;
    }}
    .rail-kicker {{ display: none; }}
    .rail-item {{ width: auto; flex-shrink: 0; padding: 6px 10px; }}
    .rail-item-title {{ max-width: 150px; -webkit-line-clamp: 1; }}
    .paper-sheet {{ padding: 20px 20px 22px; border-radius: 16px; }}
    .cover-sheet {{ padding: 28px 26px; }}
    main {{ padding: 14px 14px 16px; }}
    .topbar-inner {{ padding: 10px 16px; }}
    .stepper-bar .nav-btn {{ min-inline-size: 96px; padding-inline: 12px; }}
  }}
  @media (prefers-reduced-motion: reduce) {{
    .click-marker::before {{ animation: none; opacity: 0; }}
    .progress-fill {{ transition: none; }}
  }}

  /* PIXEL-PERFECT PRINT / PDF OUTPUT (preserves brand logo, cover card & annotations!) */
  @media print {{
    .topbar, .progress-rail, #slideView, .doc-search-row, .shot-zoom-hint, .guide-footer {{ display: none !important; }}
    #listView {{ display: flex !important; max-width: 100% !important; }}
    :root, :root[data-theme="dark"], :root[data-theme="light"] {{
      color-scheme: light;
      --bg-desk: #ffffff; --bg-sheet: #ffffff; --bg-surface: #ffffff; --bg-inset: #f8f7f4;
      --ink-primary: #191715; --ink-secondary: #3f3b36; --ink-muted: #6b655e;
      --border-hairline: #e2dfd9; --border-subtle: #d4d0c8;
      --shadow-sheet: none; --shadow-card: none;
    }}
    body {{ background: #ffffff !important; }}
    main {{ padding: 0 !important; max-width: 100% !important; }}
    .cover-sheet, .paper-sheet {{
      border: 1px solid #e2dfd9 !important;
      box-shadow: none !important;
      break-inside: avoid;
      page-break-inside: avoid;
    }}
    body, .cover-accent-strip, .step-pill, .click-marker, .click-badge, .field-highlight, .field-highlight-badge, .tip-callout, .brand-logo-wrap {{
      print-color-adjust: exact;
      -webkit-print-color-adjust: exact;
    }}
    .click-marker::before {{ animation: none !important; display: none !important; }}
  }}
</style>
</head>
<body data-view="slides">
<header class="topbar">
  <div class="topbar-inner">
    <div class="brand-head">
      {header_logo_html}
      <div class="brand-titles">
        <h1>{title_esc}</h1>
        <p>{header_meta}</p>
      </div>
    </div>
    <div class="top-actions">
      <div class="mode-seg" role="tablist" aria-label="{all_steps_btn}">
        <button type="button" id="btnSlides" role="tab" aria-selected="true" onclick="setView('slides')">{step_title_esc}</button>
        <button type="button" id="btnList" role="tab" aria-selected="false" onclick="setView('list')">{all_steps_btn}</button>
      </div>
      <button type="button" class="btn icon-only" onclick="toggleTheme()" id="btnTheme" title="{theme_btn}" aria-label="{theme_btn}">
        <svg id="icoSun" width="15" height="15" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" hidden aria-hidden="true"><circle cx="12" cy="12" r="4"/><path d="M12 2v2M12 20v2M4.93 4.93l1.41 1.41M17.66 17.66l1.41 1.41M2 12h2M20 12h2M6.34 17.66l-1.41 1.41M19.07 4.93l-1.41 1.41"/></svg>
        <svg id="icoMoon" width="15" height="15" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" aria-hidden="true"><path d="M12 3a6 6 0 0 0 9 9 9 9 0 1 1-9-9Z"/></svg>
      </button>
      <button type="button" class="btn primary" onclick="window.print()">Print / PDF</button>
    </div>
  </div>
  <div class="progress-rail" id="progressRail"><div class="progress-fill" id="progressFill"></div></div>
</header>

<main>
  <div id="slideView">
    {intro_banner_html}
    <div class="slide-layout">
      <nav class="step-rail" id="stepRail" aria-label="{all_steps_btn}">
        <span class="rail-kicker">{step_count_label_esc}</span>
      </nav>
      <div class="slide-col">
        <article class="paper-sheet slide-sheet" id="slideSheet">
          <div class="sheet-head">
            <div class="sheet-badges">
              <span class="step-pill" id="stepPill">{step_upper_esc} 1</span>
              <span class="action-pill" id="stepAction"></span>
              <span class="app-crumb" id="stepApp"></span>
            </div>
          </div>
          <div class="step-prose">
            <h2 class="step-title" id="stepTitle"></h2>
            <p class="step-desc" id="stepDesc"></p>
          </div>
          <div class="shot-stage" id="slideShotStage" hidden>
            <div class="shot-wrap" id="slideShotWrap">
              <img id="stepImg" alt="Screenshot">
              <div class="field-highlight" id="fieldHighlight" hidden>
                <span class="field-highlight-badge" id="fieldBadge">1</span>
              </div>
              <div class="click-marker" id="clickMarker" hidden>
                <span class="click-badge" id="clickBadge">1</span>
              </div>
              <span class="shot-zoom-hint">
                <svg width="12" height="12" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2.2" stroke-linecap="round" aria-hidden="true"><circle cx="11" cy="11" r="8"/><path d="m21 21-4.3-4.3"/><path d="M11 8v6M8 11h6"/></svg>
                Zoom
              </span>
            </div>
          </div>
          {tip_box_html}
        </article>
        <nav class="stepper-bar" aria-label="Navigation">
          <button type="button" class="btn nav-btn" id="prevBtn" onclick="prevStep()">
            <svg class="nav-chevron" width="14" height="14" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2.15" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><polyline points="15 18 9 12 15 6"/></svg>
            <span>{prev_btn}</span>
          </button>
          <span class="stepper-count" id="stepperCount">1 / {step_count}</span>
          <button type="button" class="btn accent-pill nav-btn" id="nextBtn" onclick="nextStep()">
            <span>{next_btn}</span>
            <svg class="nav-chevron" width="14" height="14" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2.15" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><polyline points="9 18 15 12 9 6"/></svg>
          </button>
        </nav>
      </div>
    </div>
  </div>

  <div class="doc-view" id="listView" hidden>
    <article class="cover-sheet">
      <div class="cover-accent-strip"></div>
      <div class="cover-top">
        <span class="cover-kicker">{brand_kicker_esc}</span>
        {cover_logo_html}
      </div>
      <h1 class="cover-title">{title_esc}</h1>
      {cover_sub_html}
      {cover_intro_html}
      <div class="cover-foot">
        <span>{brand_esc}</span>
        <span>{step_count_label_esc} · {date_esc}</span>
      </div>
    </article>
    {search_bar_html}
    <div id="docCards" style="display:flex;flex-direction:column;gap:20px;"></div>
  </div>
</main>

<footer class="guide-footer">
  <div class="footer-brand">
    {footer_logo_html}
    <span>{brand_esc}</span>
  </div>
  <span>{date_esc}</span>
</footer>

<dialog id="lightbox" class="lightbox" closedby="any" aria-labelledby="lbCaption">
  <div class="lightbox-frame">
    <div class="lightbox-bar">
      <span class="lightbox-caption" id="lbCaption"></span>
      <button type="button" class="btn icon-only" id="lbClose" aria-label="Close">
        <svg width="15" height="15" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2.2" stroke-linecap="round" aria-hidden="true"><path d="M18 6 6 18"/><path d="m6 6 12 12"/></svg>
      </button>
    </div>
    <div class="lightbox-stage">
      <img id="lbImg" alt="">
      <div class="field-highlight" id="lbField" hidden><span class="field-highlight-badge" id="lbFieldBadge"></span></div>
      <div class="click-marker" id="lbMarker" hidden><span class="click-badge" id="lbBadge"></span></div>
    </div>
  </div>
</dialog>

<script>
const STEPS = {steps_json};
const SHOW_STEP_NUMBERS = {show_step_numbers_js};
const STEP_UPPER = {step_upper_js};
const STEP_TITLE = {step_title_js};
const OF_UPPER = {of_upper_js};
const NO_STEPS_TITLE = {no_steps_title_js};
const NO_STEPS_DESC = {no_steps_desc_js};
let idx = 0;

function setView(v) {{
  const isSlides = v === 'slides';
  document.body.dataset.view = isSlides ? 'slides' : 'list';
  document.getElementById('btnSlides').setAttribute('aria-selected', isSlides ? 'true' : 'false');
  document.getElementById('btnList').setAttribute('aria-selected', isSlides ? 'false' : 'true');
  document.getElementById('slideView').hidden = !isSlides;
  document.getElementById('listView').hidden = isSlides;
  document.getElementById('progressRail').style.visibility = isSlides ? 'visible' : 'hidden';
}}

function toggleTheme() {{
  const root = document.documentElement;
  const nextDark = root.dataset.theme !== 'dark';
  root.dataset.theme = nextDark ? 'dark' : 'light';
  document.getElementById('icoSun').hidden = !nextDark;
  document.getElementById('icoMoon').hidden = nextDark;
}}

function applyMarker(markerEl, badgeEl, fieldEl, fieldBadgeEl, s) {{
  if (fieldEl && s.show_field && s.field_box) {{
    const r = s.field_box;
    const padX = 0.005, padY = 0.008;
    const bx = Math.min(0.98, Math.max(0.005, r.x - padX));
    const by = Math.min(0.98, Math.max(0.006, r.y - padY));
    const bw = Math.max(0.01, Math.min(0.995 - bx, r.w + padX * 2));
    const bh = Math.max(0.01, Math.min(0.994 - by, r.h + padY * 2));
    fieldEl.hidden = false;
    fieldEl.style.left = (bx * 100) + '%';
    fieldEl.style.top = (by * 100) + '%';
    fieldEl.style.width = (bw * 100) + '%';
    fieldEl.style.height = (bh * 100) + '%';
    if (fieldBadgeEl) {{
      const showB = SHOW_STEP_NUMBERS && !s.show_click;
      fieldBadgeEl.hidden = !showB;
      if (showB) {{
        fieldBadgeEl.textContent = s.num;
        fieldBadgeEl.classList.toggle('flip-bottom', by < 0.08);
        fieldBadgeEl.classList.toggle('flip-left', bx + bw > 0.94);
      }}
    }}
  }} else if (fieldEl) {{
    fieldEl.hidden = true;
  }}

  if (markerEl && s.show_click && s.click_x !== null && s.click_y !== null) {{
    const cx = Math.min(0.98, Math.max(0.02, s.click_x));
    const cy = Math.min(0.98, Math.max(0.02, s.click_y));
    markerEl.hidden = false;
    markerEl.style.left = (cx * 100) + '%';
    markerEl.style.top = (cy * 100) + '%';
    if (badgeEl) {{
      badgeEl.hidden = !SHOW_STEP_NUMBERS;
      if (SHOW_STEP_NUMBERS) {{
        badgeEl.textContent = s.num;
        badgeEl.classList.toggle('flip-bottom', cy < 0.14);
        badgeEl.classList.toggle('flip-left', cx > 0.88);
      }}
    }}
  }} else if (markerEl) {{
    markerEl.hidden = true;
  }}
}}

function openLightbox(s) {{
  if (!s || !s.image_data_uri) return;
  const dlg = document.getElementById('lightbox');
  const stage = dlg.querySelector('.lightbox-stage');
  if (stage && s.img_w && s.img_h) {{
    stage.style.setProperty('--img-ar', String(s.img_w / s.img_h));
    stage.style.aspectRatio = s.img_w + ' / ' + s.img_h;
  }}
  document.getElementById('lbCaption').textContent = STEP_TITLE + ' ' + s.num + ' — ' + s.title;
  document.getElementById('lbImg').src = s.image_data_uri;
  applyMarker(
    document.getElementById('lbMarker'),
    document.getElementById('lbBadge'),
    document.getElementById('lbField'),
    document.getElementById('lbFieldBadge'),
    s
  );
  dlg.returnValue = '';
  dlg.showModal();
}}

function buildRail() {{
  const rail = document.getElementById('stepRail');
  const kicker = rail.querySelector('.rail-kicker');
  rail.innerHTML = '';
  if (kicker) rail.appendChild(kicker);
  STEPS.forEach((st, i) => {{
    const b = document.createElement('button');
    b.type = 'button';
    b.className = 'rail-item' + (i === idx ? ' active' : '');
    b.dataset.idx = String(i);
    b.innerHTML = '<span class="rail-num"></span><span class="rail-item-title"></span>';
    b.querySelector('.rail-num').textContent = st.num;
    b.querySelector('.rail-item-title').textContent = st.title || (STEP_TITLE + ' ' + st.num);
    b.addEventListener('click', () => {{ idx = i; renderSlide(); }});
    rail.appendChild(b);
  }});
}}

function renderSlide() {{
  if (!STEPS.length) {{
    document.getElementById('slideSheet').innerHTML =
      '<h2 class="step-title">' + NO_STEPS_TITLE + '</h2><p class="step-desc">' + NO_STEPS_DESC + '</p>';
    document.getElementById('prevBtn').disabled = true;
    document.getElementById('nextBtn').disabled = true;
    document.getElementById('stepperCount').textContent = '0 / 0';
    return;
  }}
  const s = STEPS[idx];
  document.getElementById('progressFill').style.width = (((idx + 1) / STEPS.length) * 100) + '%';
  document.getElementById('stepPill').textContent = STEP_UPPER + ' ' + s.num + ' ' + OF_UPPER + ' ' + STEPS.length;
  document.getElementById('stepAction').textContent = s.action || '';
  document.getElementById('stepAction').hidden = !s.action;
  const appEl = document.getElementById('stepApp');
  appEl.textContent = s.app_name || '';
  appEl.hidden = !s.app_name;
  document.getElementById('stepTitle').textContent = s.title;
  document.getElementById('stepDesc').textContent = s.description;
  document.getElementById('stepDesc').hidden = !(s.description && s.description.trim());

  const tipBox = document.getElementById('tipBox');
  const tipText = document.getElementById('tipText');
  if (tipBox && tipText) {{
    if (s.tip && s.tip.trim()) {{
      tipText.textContent = s.tip.trim();
      tipBox.hidden = false;
    }} else {{
      tipText.textContent = '';
      tipBox.hidden = true;
    }}
  }}

  const shotStage = document.getElementById('slideShotStage');
  const shotWrap = document.getElementById('slideShotWrap');
  const img = document.getElementById('stepImg');
  if (s.image_data_uri) {{
    if (s.img_w && s.img_h) {{
      shotWrap.style.setProperty('--img-ar', String(s.img_w / s.img_h));
      shotWrap.style.aspectRatio = s.img_w + ' / ' + s.img_h;
    }} else {{
      shotWrap.style.removeProperty('--img-ar');
      shotWrap.style.removeProperty('aspect-ratio');
    }}
    img.src = s.image_data_uri;
    shotStage.hidden = false;
    shotWrap.onclick = () => openLightbox(s);
    applyMarker(
      document.getElementById('clickMarker'),
      document.getElementById('clickBadge'),
      document.getElementById('fieldHighlight'),
      document.getElementById('fieldBadge'),
      s
    );
  }} else {{
    shotStage.hidden = true;
  }}

  const sheetTop = document.getElementById('slideSheet')?.getBoundingClientRect().top ?? 80;
  if (sheetTop < 72) {{
    window.scrollTo({{ top: Math.max(0, window.scrollY + sheetTop - 76), behavior: 'instant' }});
  }}

  document.getElementById('prevBtn').disabled = idx === 0;
  document.getElementById('nextBtn').disabled = idx === STEPS.length - 1;
  document.getElementById('stepperCount').textContent = (idx + 1) + ' / ' + STEPS.length;

  document.querySelectorAll('#stepRail .rail-item').forEach((el) => {{
    const active = Number(el.dataset.idx) === idx;
    el.classList.toggle('active', active);
    el.setAttribute('aria-current', active ? 'step' : 'false');
    if (active) el.scrollIntoView({{ block: 'nearest', inline: 'nearest' }});
  }});
}}

function renderList(filterQuery = '') {{
  const container = document.getElementById('docCards');
  container.innerHTML = '';
  const q = filterQuery.trim().toLowerCase();
  const visible = STEPS.filter((s) =>
    !q ||
    (s.title || '').toLowerCase().includes(q) ||
    (s.description || '').toLowerCase().includes(q) ||
    (s.tip || '').toLowerCase().includes(q) ||
    (s.app_name || '').toLowerCase().includes(q)
  );
  if (!visible.length) {{
    container.innerHTML = '<article class="paper-sheet"><h2 class="step-title">' + NO_STEPS_TITLE + '</h2><p class="step-desc">' + NO_STEPS_DESC + '</p></article>';
    return;
  }}
  visible.forEach((s) => {{
    const card = document.createElement('article');
    card.className = 'paper-sheet';
    card.id = 'step-' + s.num;
    card.innerHTML = `
      <div class="sheet-head">
        <div class="sheet-badges">
          <span class="step-pill">${{STEP_UPPER}} ${{s.num}}</span>
          ${{s.action ? '<span class="action-pill"></span>' : ''}}
          ${{s.app_name ? '<span class="app-crumb"></span>' : ''}}
        </div>
      </div>
      <h2 class="step-title"></h2>
      <p class="step-desc"></p>
      ${{s.image_data_uri ? '<div class="shot-wrap"><img loading="lazy" alt="Screenshot"><div class="field-highlight" hidden><span class="field-highlight-badge"></span></div><div class="click-marker" hidden><span class="click-badge"></span></div><span class="shot-zoom-hint">Zoom</span></div>' : ''}}
      ${{s.tip && s.tip.trim() ? '<div class="tip-callout"><svg class="tip-ico" width="15" height="15" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><path d="M15 14c.2-1 .7-1.7 1.5-2.5 1-.9 1.5-2.2 1.5-3.5A6 6 0 0 0 6 8c0 1 .2 2.2 1.5 3.5.7.7 1.3 1.5 1.5 2.5"/><path d="M9 18h6"/><path d="M10 22h4"/></svg><span class="doc-tip-text"></span></div>' : ''}}
    `;
    card.querySelector('.step-title').textContent = s.title;
    const descEl = card.querySelector('.step-desc');
    descEl.textContent = s.description;
    descEl.hidden = !(s.description && s.description.trim());
    const actEl = card.querySelector('.action-pill');
    if (actEl) actEl.textContent = s.action;
    const appEl = card.querySelector('.app-crumb');
    if (appEl) appEl.textContent = s.app_name;
    const tb = card.querySelector('.doc-tip-text');
    if (tb) tb.textContent = s.tip.trim();
    if (s.image_data_uri) {{
      const wrap = card.querySelector('.shot-wrap');
      if (s.img_w && s.img_h) {{
        wrap.style.aspectRatio = s.img_w + ' / ' + s.img_h;
      }}
      wrap.querySelector('img').src = s.image_data_uri;
      wrap.addEventListener('click', () => openLightbox(s));
      applyMarker(
        wrap.querySelector('.click-marker'),
        wrap.querySelector('.click-badge'),
        wrap.querySelector('.field-highlight'),
        wrap.querySelector('.field-highlight-badge'),
        s
      );
    }}
    container.appendChild(card);
  }});
}}

function prevStep() {{ if (idx > 0) {{ idx--; renderSlide(); }} }}
function nextStep() {{ if (idx < STEPS.length - 1) {{ idx++; renderSlide(); }} }}

// Lightbox close & fallback backdrop click for browsers without closedby="any"
const lb = document.getElementById('lightbox');
document.getElementById('lbClose')?.addEventListener('click', () => lb.close('close'));
lb?.addEventListener('close', () => {{ lb.returnValue = ''; }});
if (lb && !('closedBy' in HTMLDialogElement.prototype)) {{
  lb.addEventListener('click', (e) => {{
    const r = lb.getBoundingClientRect();
    if (e.clientX < r.left || e.clientX > r.right || e.clientY < r.top || e.clientY > r.bottom) {{
      lb.close('dismiss');
    }}
  }});
}}

document.getElementById('docSearch')?.addEventListener('input', (e) => renderList(e.target.value));

// Keyboard navigation + touch swipe
document.addEventListener('keydown', (e) => {{
  if (lb && lb.open) return;
  if (e.target && (e.target.tagName === 'INPUT' || e.target.tagName === 'TEXTAREA')) return;
  if (document.getElementById('slideView').hidden) return;
  if (e.key === 'ArrowRight') nextStep();
  else if (e.key === 'ArrowLeft') prevStep();
  else if (e.key === 'Home') {{ idx = 0; renderSlide(); }}
  else if (e.key === 'End' && STEPS.length) {{ idx = STEPS.length - 1; renderSlide(); }}
}});
let touchX = null;
document.getElementById('slideSheet')?.addEventListener('touchstart', (e) => {{ touchX = e.touches[0]?.clientX ?? null; }}, {{ passive: true }});
document.getElementById('slideSheet')?.addEventListener('touchend', (e) => {{
  if (touchX === null) return;
  const dx = (e.changedTouches[0]?.clientX ?? touchX) - touchX;
  touchX = null;
  if (Math.abs(dx) > 54) {{ if (dx < 0) nextStep(); else prevStep(); }}
}});

buildRail();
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

fn strip_nav_arrows(label: &str) -> &str {
    label.trim_matches(|c: char| {
        c.is_whitespace() || matches!(c, '←' | '→' | '‹' | '›' | '«' | '»')
    })
}

fn html_escape(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{BrandingConfig, Step};

    #[test]
    fn html_export_embeds_trimmed_template_logo_and_omits_empty_tips() {
        let dir = std::env::temp_dir().join(format!("gs_html_test_{}", uuid::Uuid::new_v4().simple()));
        let _ = std::fs::create_dir_all(&dir);
        let logo_path = dir.join("brand.png");
        let mut logo = image::RgbaImage::from_pixel(120, 60, image::Rgba([0, 0, 0, 0]));
        crate::render::draw_filled_rect(&mut logo, 20, 15, 80, 30, image::Rgba([25, 23, 21, 255]));
        logo.save(&logo_path).unwrap();

        let mut branding = BrandingConfig::default();
        branding.company_name = "Acme Studio".to_string();
        branding.logo_path = Some(logo_path.to_string_lossy().to_string());

        let mut proj = Project::new("Test Handleiding", branding);
        proj.steps.push(Step::new_manual("Stap een", "Klik hier"));

        let out = dir.join("out.html");
        export_interactive_html(&proj, &dir, &out, 88).unwrap();
        let html = std::fs::read_to_string(&out).unwrap();
        assert!(html.contains("data:image/png;base64,"));
        assert!(html.contains("plate-on-dark"));
        assert!(html.contains("header-logo"));
        assert!(html.contains("cover-logo"));
        assert!(html.contains("Acme Studio"));
        assert!(!html.contains("id=\"tipBox\""));
        assert!(!html.contains("← ←"), "HTML nav buttons must never duplicate left arrows");
        assert!(!html.contains("→ →"), "HTML nav buttons must never duplicate right arrows");
        assert!(html.contains("<span>Vorige</span>"));
        assert!(html.contains("<span>Volgende</span>"));
        assert!(html.contains("inset-block-end: 16px;"));

        let _ = std::fs::remove_dir_all(&dir);
    }
}
