use crate::model::{NormRect, Project, Step, StepKind};
use image::{imageops, RgbaImage};
use std::path::Path;

#[derive(Debug, Clone)]
pub struct LocalOcrButtonResult {
    pub detected_label: String,
    pub detected_rect: Option<NormRect>,
    pub title: String,
    pub description: String,
    pub tip: String,
}

/// Complete local visual understanding + quality check result for a single step's screenshot.
/// Runs 100% locally via Windows' built-in signed `Windows.Media.Ocr`
/// + Rust pixel analysis (0 MB extra download, ~80-150 ms per screenshot, zero cloud calls).
#[derive(Debug, Clone, Default, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct ScreenshotAnalysis {
    /// Exact button / link / label text visibly printed AT the click position
    pub clicked_label: Option<String>,
    /// True if `clicked_label` directly overlaps the click marker (high confidence)
    pub clicked_label_exact: bool,
    /// Detected form label directly above or to the left of a TypeText input box
    pub input_field_label: Option<String>,
    /// Prominent page/window headings visible near the top of the screenshot
    pub screen_headings: Vec<String>,
    /// Notable visible UI items near the user's action (gives the LLM screen context)
    pub context_snippets: Vec<String>,
    /// True when this screenshot is visually almost identical to the previous step's screenshot
    pub same_as_previous_screen: bool,
    /// True when the screenshot appears completely flat/blank/black (e.g. UAC / failed capture)
    pub looks_blank_screen: bool,
    /// True when a click landed on uniform empty space with no nearby text or UI label
    pub click_on_empty_space: bool,
    /// For TypeText steps: Some(true) = typed text confirmed visible on photo,
    /// Some(false) = typed text NOT visible on photo, None = masked/N/A/OCR unavailable.
    pub typed_text_visible: Option<bool>,
    /// Unblurred sensitive info categories spotted on the photo (e.g. "e-mailadres", "IBAN")
    pub sensitive_hits: Vec<String>,
    /// Normalized blur rectangles automatically detected for visible plaintext passwords
    pub auto_blur_rects: Vec<NormRect>,
    /// Human-readable Dutch check warning/notice (empty when everything looks clean)
    pub check_warning: String,
    /// Whether the step should be actively flagged (`flagged_misclick = true`) for review
    pub should_flag: bool,
    /// Whether screenshot image existed and was inspected
    pub photo_checked: bool,
    /// Whether Windows OCR ran successfully on this screenshot
    pub ocr_available: bool,
}

#[derive(Debug, Clone)]
struct OcrGroup {
    text: String,
    min_x: f32,
    min_y: f32,
    max_x: f32,
    max_y: f32,
    words: Vec<(String, f32, f32, f32, f32)>,
}

impl OcrGroup {
    fn height(&self) -> f32 {
        (self.max_y - self.min_y).max(1.0)
    }
    fn center_x(&self) -> f32 {
        (self.min_x + self.max_x) * 0.5
    }
    fn center_y(&self) -> f32 {
        (self.min_y + self.max_y) * 0.5
    }
}

/// Checks if a Windows UI Automation label is empty, generic, a container name, or noisy
/// so that real OCR text read directly from the screenshot should take priority.
pub fn is_weak_or_noisy_ui_label(label: &str) -> bool {
    is_weak_or_noisy_ui_label_in_context(label, "", "")
}

/// Context-aware weak-label filter: never erases real taskbar app buttons ("Microsoft Edge",
/// "Google Chrome") or real Explorer files ("Factuur.pdf", "Rapport.docx") when they are actual
/// interactive items (`Button`, `ListItem`, `DataItem`, `TreeItem`, `Hyperlink`, `MenuItem`, `TabItem`),
/// while still filtering generic container names (`Window`, `Pane`, `Document`, `Webgebied`).
pub fn is_weak_or_noisy_ui_label_in_context(
    label: &str,
    control_type: &str,
    app_name: &str,
) -> bool {
    let t = label.trim();
    if t.chars().count() < 2 {
        return true;
    }
    if is_gibberish_or_icon_ocr(t) {
        return true;
    }
    let low = t.to_lowercase();
    let is_container_ctrl = matches!(
        control_type.trim(),
        "" | "Window" | "Pane" | "Document" | "Group" | "Custom" | "TitleBar"
    );
    let is_shell_or_explorer = matches!(
        app_name.trim().to_ascii_lowercase().as_str(),
        "taakbalk"
            | "taskbar"
            | "bureaublad"
            | "desktop"
            | "windows verkenner"
            | "file explorer"
            | "explorer"
    );
    if low == "pane"
        || low == "document"
        || low == "window"
        || low == "desktop"
        || low == "groep"
        || low == "group"
        || low == "webgebied"
        || low == "chrome legacy window"
        || low == "het gemarkeerde punt"
        || low == "het invoerveld"
        || (low.starts_with("page ") && low.ends_with(" content"))
        || (low.starts_with("pagina ") && low.ends_with(" inhoud"))
        || low.starts_with("http://")
        || low.starts_with("https://")
        || low.starts_with("www.")
        || low.starts_with("edge://")
        || low.starts_with("chrome://")
        || low.starts_with("about:")
    {
        return true;
    }
    // Browser / app window names are container noise ONLY when clicked as a container inside that app
    // — NEVER when clicking the app's own Taskbar/Desktop icon button!
    let is_browser_name = matches!(
        low.as_str(),
        "microsoft edge" | "google chrome" | "mozilla firefox" | "brave browser" | "google"
    );
    if is_browser_name && !is_shell_or_explorer && (is_container_ctrl || low == app_name.trim().to_lowercase()) {
        return true;
    }
    // Document filenames as Window titles are noise in Word/PDF viewers, NEVER when clicking files in Explorer!
    let is_doc_ext = low.ends_with(".docx")
        || low.ends_with(".pptx")
        || low.ends_with(".pdf")
        || low.ends_with(".xlsx");
    if is_doc_ext && is_container_ctrl && !is_shell_or_explorer {
        return true;
    }
    // Check for ugly duplicated browser accessibility names like "Hyves Hyves hyves..."
    let words: Vec<&str> = t.split_whitespace().collect();
    if words.len() >= 2 && words[0].eq_ignore_ascii_case(words[1]) {
        return true;
    }
    if t.chars().count() > 64 {
        return true;
    }
    false
}

/// Collapses ugly duplicated UIA labels like "Hyves Hyves hyves.nl" -> "Hyves".
pub fn clean_ui_label(raw: &str) -> String {
    let trimmed = raw
        .trim()
        .trim_matches(|c: char| matches!(c, '|' | '[' | ']' | '{' | '}' | '`' | '~'));
    let words: Vec<&str> = trimmed.split_whitespace().collect();
    if words.is_empty() {
        return String::new();
    }
    // Deduplicate consecutive repeated words (case-insensitive), common in Edge/Chrome UIA
    let mut dedup: Vec<&str> = Vec::with_capacity(words.len());
    for w in words {
        if let Some(prev) = dedup.last() {
            let p_clean = prev.trim_matches(|c: char| !c.is_alphanumeric()).to_lowercase();
            let w_clean = w.trim_matches(|c: char| !c.is_alphanumeric()).to_lowercase();
            if !p_clean.is_empty() && (p_clean == w_clean || w_clean.starts_with(&format!("{p_clean}."))) {
                continue;
            }
        }
        dedup.push(w);
    }
    dedup.join(" ")
}

/// Recognizes the clicked UI button/label 100% locally using Windows' built-in signed
/// `Windows.Media.Ocr.OcrEngine` (0 MB download, ~30 ms, zero cloud APIs, never blocked by
/// Windows Smart App Control).
#[cfg(windows)]
pub fn recognize_clicked_button_local(
    shot: &RgbaImage,
    step: &Step,
) -> Result<LocalOcrButtonResult, String> {
    recognize_clicked_button_local_for_lang(shot, step, "nl")
}

#[cfg(windows)]
pub fn recognize_clicked_button_local_for_lang(
    shot: &RgbaImage,
    step: &Step,
    lang: &str,
) -> Result<LocalOcrButtonResult, String> {
    let is_nl = lang.eq_ignore_ascii_case("nl") || lang.to_ascii_lowercase().starts_with("nl");
    let (img_w, img_h) = shot.dimensions();
    if img_w < 8 || img_h < 8 {
        return Err(if is_nl {
            "Screenshot is te klein voor lokale tekstherkenning.".to_string()
        } else {
            "Screenshot is too small for local text recognition.".to_string()
        });
    }

    let engine = create_ocr_engine()?;
    let dpi_scale = (img_w as f32 / 1920.0).clamp(1.0, 2.5);
    let (cx_norm, cy_norm) = step.click_pos.unwrap_or((0.5, 0.5));
    let cx_px = (cx_norm * img_w as f32).round() as i32;
    let cy_px = (cy_norm * img_h as f32).round() as i32;

    // Focus crop around the click point scaled for 1080p..4K DPI so Windows OCR stays fast & crisp
    let crop_w = ((520.0 * dpi_scale).round() as i32).min(img_w as i32).max(16);
    let crop_h = ((260.0 * dpi_scale).round() as i32).min(img_h as i32).max(16);
    let x0 = (cx_px - crop_w / 2).clamp(0, (img_w as i32 - crop_w).max(0)) as u32;
    let y0 = (cy_px - crop_h / 2).clamp(0, (img_h as i32 - crop_h).max(0)) as u32;
    let cw = crop_w as u32;
    let ch = crop_h as u32;

    let cropped = imageops::crop_imm(shot, x0, y0, cw, ch).to_image();
    let scale = 2u32;
    let up = imageops::resize(
        &cropped,
        cw * scale,
        ch * scale,
        imageops::FilterType::CatmullRom,
    );

    let groups = run_ocr_groups(&engine, &up)?;
    let click_in_up_x = (cx_px as f32 - x0 as f32) * scale as f32;
    let click_in_up_y = (cy_px as f32 - y0 as f32) * scale as f32;

    let eff_scale = scale as f32 * dpi_scale;
    let Some((chosen, _exact)) = find_best_group_near_point(
        &groups,
        click_in_up_x,
        click_in_up_y,
        eff_scale,
        140.0 * eff_scale,
        None,
    ) else {
        return Err(if is_nl {
            "Geen leesbare tekst gevonden op of naast het klikpunt. Verplaats eventueel het klikpunt direct op het tekstlabel van de knop."
                .to_string()
        } else {
            "No readable text found at or near the click point. Try moving the click marker directly onto the button label."
                .to_string()
        });
    };

    // Map detected OCR bounding box back to full screenshot normalized coordinates with light button padding
    let pad_orig_x = 8.0 * dpi_scale;
    let pad_orig_y = 6.0 * dpi_scale;
    let rx = x0 as f32 + (chosen.min_x / scale as f32) - pad_orig_x;
    let ry = y0 as f32 + (chosen.min_y / scale as f32) - pad_orig_y;
    let rw = ((chosen.max_x - chosen.min_x) / scale as f32) + pad_orig_x * 2.0;
    let rh = ((chosen.max_y - chosen.min_y) / scale as f32) + pad_orig_y * 2.0;

    let detected_rect = NormRect::from_pixels(
        rx.round() as i32,
        ry.round() as i32,
        rw.round() as i32,
        rh.round() as i32,
        img_w,
        img_h,
    );

    let mut ui_preview = step.ui_info.clone();
    ui_preview.name = chosen.text.clone();
    if ui_preview.control_type.is_empty() {
        ui_preview.control_type = "Button".to_string();
    }
    let (title, description) = Step::build_auto_text_localized(
        lang,
        step.kind,
        &ui_preview,
        step.typed_text.as_deref(),
        step.mask_typed_text,
    );

    Ok(LocalOcrButtonResult {
        detected_label: chosen.text,
        detected_rect,
        title,
        description,
        tip: step.tip.clone(),
    })
}

#[cfg(not(windows))]
pub fn recognize_clicked_button_local(
    _shot: &RgbaImage,
    _step: &Step,
) -> Result<LocalOcrButtonResult, String> {
    recognize_clicked_button_local_for_lang(_shot, _step, "nl")
}

#[cfg(not(windows))]
pub fn recognize_clicked_button_local_for_lang(
    _shot: &RgbaImage,
    _step: &Step,
    _lang: &str,
) -> Result<LocalOcrButtonResult, String> {
    Err("Windows OCR is only available on Windows.".to_string())
}

/// Rejects truncated paragraph/body-prose snippets (e.g. `"Rust (Word, PDF, PowerPoint, MP4,"`)
/// that are never real button/link labels.
fn looks_like_truncated_prose_label(s: &str) -> bool {
    let t = s.trim();
    if t.is_empty() {
        return true;
    }
    if t.ends_with(',') || t.ends_with(';') || t.ends_with(':') {
        return true;
    }
    let open_p = t.chars().filter(|&c| c == '(').count();
    let close_p = t.chars().filter(|&c| c == ')').count();
    if open_p != close_p {
        return true;
    }
    let open_b = t.chars().filter(|&c| c == '[').count();
    let close_b = t.chars().filter(|&c| c == ']').count();
    if open_b != close_b {
        return true;
    }
    let comma_count = t.chars().filter(|&c| c == ',').count();
    if comma_count >= 2 {
        return true;
    }
    let word_count = t.split_whitespace().count();
    if word_count >= 6 && t.chars().count() > 42 {
        return true;
    }
    false
}

/// Lightweight pre-cropped ~340x84px RGBA tile extracted in ~0.03ms from a `RawBgraFrame`
/// so slow WinRT `Windows.Media.Ocr` recognition runs completely OFF `run_capture_worker`!
#[derive(Debug, Clone)]
pub struct QuickOcrTile {
    pub tile: RgbaImage,
    pub img_w: u32,
    pub img_h: u32,
    pub x0: u32,
    pub y0: u32,
    pub cx_px: i32,
    pub cy_px: i32,
    pub dpi_scale: f32,
}

impl QuickOcrTile {
    /// Extracts ONLY the tiny ~340x84px tile around `(nx, ny)` (strictly clipped inside `window_rect`)
    /// directly from raw BGRA pixels without touching the rest of a 4K frame (~0.03ms!).
    pub fn extract_from_bgra(
        bgra: &[u8],
        img_w: u32,
        img_h: u32,
        nx: f32,
        ny: f32,
        window_rect: Option<NormRect>,
    ) -> Option<Self> {
        if img_w < 32 || img_h < 32 {
            return None;
        }
        let expected = (img_w as usize)
            .checked_mul(img_h as usize)?
            .checked_mul(4)?;
        if bgra.len() < expected {
            return None;
        }
        let dpi_scale = (img_w as f32 / 1920.0).clamp(1.0, 2.5);
        let cx_px = (nx.clamp(0.0, 1.0) * img_w as f32).round() as i32;
        let cy_px = (ny.clamp(0.0, 1.0) * img_h as f32).round() as i32;

        // Strictly bound the OCR crop inside the clicked window so background windows can NEVER leak in!
        let (min_x_bound, min_y_bound, max_x_bound, max_y_bound) = if let Some(wr) = window_rect {
            let wx0 = (wr.x * img_w as f32).floor().clamp(0.0, (img_w - 1) as f32) as i32;
            let wy0 = (wr.y * img_h as f32).floor().clamp(0.0, (img_h - 1) as f32) as i32;
            let wx1 = ((wr.x + wr.w) * img_w as f32)
                .ceil()
                .clamp((wx0 + 1) as f32, img_w as f32) as i32;
            let wy1 = ((wr.y + wr.h) * img_h as f32)
                .ceil()
                .clamp((wy0 + 1) as f32, img_h as f32) as i32;
            (wx0, wy0, wx1, wy1)
        } else {
            (0, 0, img_w as i32, img_h as i32)
        };

        let half_w = (170.0 * dpi_scale).round() as i32;
        let half_h = (42.0 * dpi_scale).round() as i32;
        let bx0 = (cx_px - half_w).clamp(min_x_bound, max_x_bound);
        let by0 = (cy_px - half_h).clamp(min_y_bound, max_y_bound);
        let bx1 = (cx_px + half_w).clamp(bx0, max_x_bound);
        let by1 = (cy_px + half_h).clamp(by0, max_y_bound);
        let cw = (bx1 - bx0) as u32;
        let ch = (by1 - by0) as u32;
        if cw < 16 || ch < 12 {
            return None;
        }
        let x0 = bx0 as u32;
        let y0 = by0 as u32;

        let stride = (img_w as usize) * 4;
        let mut out = vec![0u8; (cw as usize) * (ch as usize) * 4];
        for row in 0..ch as usize {
            let src_off = (y0 as usize + row) * stride + (x0 as usize) * 4;
            let dst_off = row * (cw as usize) * 4;
            let src_row = &bgra[src_off..src_off + (cw as usize) * 4];
            let dst_row = &mut out[dst_off..dst_off + (cw as usize) * 4];
            for (s, d) in src_row.chunks_exact(4).zip(dst_row.chunks_exact_mut(4)) {
                d[0] = s[2];
                d[1] = s[1];
                d[2] = s[0];
                d[3] = 255;
            }
        }
        let tile = RgbaImage::from_raw(cw, ch, out)?;
        Some(Self {
            tile,
            img_w,
            img_h,
            x0,
            y0,
            cx_px,
            cy_px,
            dpi_scale,
        })
    }
}

/// Persistent WinRT `OcrEngine` session owned by the background `OcrEnricher` worker thread
/// so live recording NEVER pays WinRT COM / language-pack activation cost per click!
#[cfg(windows)]
pub struct QuickOcrSession {
    engine: Option<windows::Media::Ocr::OcrEngine>,
}

#[cfg(windows)]
impl QuickOcrSession {
    pub fn new() -> Self {
        Self {
            engine: create_ocr_engine().ok(),
        }
    }

    pub fn recognize_tile(&self, tile: &QuickOcrTile) -> Option<(String, Option<NormRect>)> {
        let engine = self.engine.as_ref()?;
        recognize_quick_ocr_tile_with_engine(engine, tile)
    }

    /// Scans a captured window/frame (downscaled <= 1920px for speed) for any visibly displayed
    /// plaintext password (e.g. after toggling "Show password" / "Wachtwoord tonen") and returns
    /// padded normalized blur boxes in full-screenshot coordinates.
    pub fn detect_visible_password_rects_in_bgra(
        &self,
        bgra: &[u8],
        img_w: u32,
        img_h: u32,
        window_rect: Option<NormRect>,
        existing_blurs: &[NormRect],
    ) -> Vec<NormRect> {
        let Some(engine) = self.engine.as_ref() else {
            return Vec::new();
        };
        if img_w < 32 || img_h < 32 {
            return Vec::new();
        }
        let expected = match (img_w as usize)
            .checked_mul(img_h as usize)
            .and_then(|n| n.checked_mul(4))
        {
            Some(n) if bgra.len() >= n => n,
            _ => return Vec::new(),
        };
        let _ = expected;

        let (wx0, wy0, cw, ch) = if let Some(wr) = window_rect {
            let x0 = (wr.x * img_w as f32).floor().clamp(0.0, (img_w - 1) as f32) as u32;
            let y0 = (wr.y * img_h as f32).floor().clamp(0.0, (img_h - 1) as f32) as u32;
            let x1 = ((wr.x + wr.w) * img_w as f32)
                .ceil()
                .clamp((x0 + 1) as f32, img_w as f32) as u32;
            let y1 = ((wr.y + wr.h) * img_h as f32)
                .ceil()
                .clamp((y0 + 1) as f32, img_h as f32) as u32;
            (x0, y0, x1 - x0, y1 - y0)
        } else {
            (0, 0, img_w, img_h)
        };
        if cw < 32 || ch < 32 {
            return Vec::new();
        }

        let stride = img_w as usize * 4;
        let mut rgba_raw = vec![0u8; cw as usize * ch as usize * 4];
        for row in 0..ch as usize {
            let src_off = (wy0 as usize + row) * stride + wx0 as usize * 4;
            let dst_off = row * cw as usize * 4;
            let s_row = &bgra[src_off..src_off + cw as usize * 4];
            let d_row = &mut rgba_raw[dst_off..dst_off + cw as usize * 4];
            for (s, d) in s_row.chunks_exact(4).zip(d_row.chunks_exact_mut(4)) {
                d[0] = s[2];
                d[1] = s[1];
                d[2] = s[0];
                d[3] = 255;
            }
        }
        let Some(crop_img) = RgbaImage::from_raw(cw, ch, rgba_raw) else {
            return Vec::new();
        };

        let max_dim = 1920u32;
        let resized_opt;
        let (scan_img, scan_w, scan_h) = if cw > max_dim || ch > max_dim {
            let ratio = max_dim as f32 / cw.max(ch) as f32;
            let nw = ((cw as f32 * ratio).round() as u32).max(16);
            let nh = ((ch as f32 * ratio).round() as u32).max(16);
            resized_opt = Some(imageops::resize(
                &crop_img,
                nw,
                nh,
                imageops::FilterType::Triangle,
            ));
            (resized_opt.as_ref().unwrap(), nw as f32, nh as f32)
        } else {
            (&crop_img, cw as f32, ch as f32)
        };

        let Ok(groups) = run_ocr_groups(engine, scan_img) else {
            return Vec::new();
        };
        let local_rects = detect_visible_password_rects_from_groups(&groups, scan_w, scan_h, &[]);
        let mut out = Vec::new();
        for lr in local_rects {
            let full_x = (wx0 as f32 + lr.x * cw as f32) / img_w as f32;
            let full_y = (wy0 as f32 + lr.y * ch as f32) / img_h as f32;
            let full_w = (lr.w * cw as f32) / img_w as f32;
            let full_h = (lr.h * ch as f32) / img_h as f32;
            let mapped = NormRect::new(full_x, full_y, full_w, full_h);
            if !is_covered_by_blur(&mapped, existing_blurs) {
                merge_blur_rects(&mut out, &[mapped]);
            }
        }
        out
    }
}

#[cfg(not(windows))]
pub struct QuickOcrSession;

#[cfg(not(windows))]
impl QuickOcrSession {
    pub fn new() -> Self {
        Self
    }

    pub fn recognize_tile(&self, _tile: &QuickOcrTile) -> Option<(String, Option<NormRect>)> {
        None
    }

    pub fn detect_visible_password_rects_in_bgra(
        &self,
        _bgra: &[u8],
        _img_w: u32,
        _img_h: u32,
        _window_rect: Option<NormRect>,
        _existing_blurs: &[NormRect],
    ) -> Vec<NormRect> {
        Vec::new()
    }
}

#[cfg(windows)]
fn recognize_quick_ocr_tile_with_engine(
    engine: &windows::Media::Ocr::OcrEngine,
    tile: &QuickOcrTile,
) -> Option<(String, Option<NormRect>)> {
    let (cw, ch) = tile.tile.dimensions();
    if cw < 16 || ch < 12 {
        return None;
    }
    let scale = 2u32;
    let up = imageops::resize(
        &tile.tile,
        cw * scale,
        ch * scale,
        imageops::FilterType::Triangle,
    );

    let groups = run_ocr_groups(engine, &up).ok()?;
    let click_in_up_x = (tile.cx_px as f32 - tile.x0 as f32) * scale as f32;
    let click_in_up_y = (tile.cy_px as f32 - tile.y0 as f32) * scale as f32;
    let eff_scale = scale as f32 * tile.dpi_scale;
    // Tight hit radius (~26px) + strict same-row check so clicking an icon-only button (e.g. `×`)
    // NEVER grabs random nearby text from another line!
    let (chosen, exact) = find_best_group_near_point(
        &groups,
        click_in_up_x,
        click_in_up_y,
        eff_scale,
        26.0 * eff_scale,
        None,
    )?;
    if !exact {
        let dy = if click_in_up_y < chosen.min_y {
            chosen.min_y - click_in_up_y
        } else if click_in_up_y > chosen.max_y {
            click_in_up_y - chosen.max_y
        } else {
            0.0
        };
        let dx = if click_in_up_x < chosen.min_x {
            chosen.min_x - click_in_up_x
        } else if click_in_up_x > chosen.max_x {
            click_in_up_x - chosen.max_x
        } else {
            0.0
        };
        if dy > 10.0 * eff_scale || dx > 24.0 * eff_scale || chosen.text.chars().count() < 3 {
            return None;
        }
    }
    let label = clean_ui_label(&chosen.text);
    if label.is_empty()
        || is_weak_or_noisy_ui_label(&label)
        || looks_like_truncated_prose_label(&label)
    {
        return None;
    }
    let pad_x = 6.0 * tile.dpi_scale;
    let pad_y = 4.0 * tile.dpi_scale;
    let rect = NormRect::from_pixels(
        (tile.x0 as f32 + chosen.min_x / scale as f32 - pad_x).round() as i32,
        (tile.y0 as f32 + chosen.min_y / scale as f32 - pad_y).round() as i32,
        ((chosen.max_x - chosen.min_x) / scale as f32 + pad_x * 2.0).round() as i32,
        ((chosen.max_y - chosen.min_y) / scale as f32 + pad_y * 2.0).round() as i32,
        tile.img_w,
        tile.img_h,
    );
    Some((crate::model::truncate_str(&label, 52), rect))
}

/// Fast local OCR lookup tightly cropped around a single click point `(nx, ny)` (~20-40ms).
/// Used as a live recording fallback ONLY when Windows UI Automation returns empty or a generic
/// browser `Document`/`Pane` container (e.g. GitHub repo links or web buttons).
/// Strictly clips the OCR region inside `window_rect` (never bleeds into background windows!)
/// and requires the click to physically hit the label (or sit immediately beside an icon on the same row).
#[cfg(windows)]
#[allow(dead_code)]
pub fn quick_ocr_label_at(
    shot: &RgbaImage,
    nx: f32,
    ny: f32,
    window_rect: Option<NormRect>,
) -> Option<(String, Option<NormRect>)> {
    let (img_w, img_h) = shot.dimensions();
    quick_ocr_label_from_cropper(img_w, img_h, nx, ny, window_rect, |x0, y0, cw, ch| {
        Some(imageops::crop_imm(shot, x0, y0, cw, ch).to_image())
    })
}

/// Zero-swizzle variant of `quick_ocr_label_at` that decodes ONLY the tiny cropped tile directly
/// from a `RawBgraFrame` (~0.05ms instead of swizzling all 33MB of a 4K frame!).
#[cfg(windows)]
#[allow(dead_code)]
pub fn quick_ocr_label_at_bgra(
    bgra: &[u8],
    img_w: u32,
    img_h: u32,
    nx: f32,
    ny: f32,
    window_rect: Option<NormRect>,
) -> Option<(String, Option<NormRect>)> {
    let tile = QuickOcrTile::extract_from_bgra(bgra, img_w, img_h, nx, ny, window_rect)?;
    let engine = create_ocr_engine().ok()?;
    recognize_quick_ocr_tile_with_engine(&engine, &tile)
}

#[cfg(windows)]
#[allow(dead_code)]
fn quick_ocr_label_from_cropper(
    img_w: u32,
    img_h: u32,
    nx: f32,
    ny: f32,
    window_rect: Option<NormRect>,
    crop_rgba: impl FnOnce(u32, u32, u32, u32) -> Option<RgbaImage>,
) -> Option<(String, Option<NormRect>)> {
    if img_w < 32 || img_h < 32 {
        return None;
    }
    let engine = create_ocr_engine().ok()?;
    let dpi_scale = (img_w as f32 / 1920.0).clamp(1.0, 2.5);
    let cx_px = (nx.clamp(0.0, 1.0) * img_w as f32).round() as i32;
    let cy_px = (ny.clamp(0.0, 1.0) * img_h as f32).round() as i32;

    let (min_x_bound, min_y_bound, max_x_bound, max_y_bound) = if let Some(wr) = window_rect {
        let wx0 = (wr.x * img_w as f32).floor().clamp(0.0, (img_w - 1) as f32) as i32;
        let wy0 = (wr.y * img_h as f32).floor().clamp(0.0, (img_h - 1) as f32) as i32;
        let wx1 = ((wr.x + wr.w) * img_w as f32)
            .ceil()
            .clamp((wx0 + 1) as f32, img_w as f32) as i32;
        let wy1 = ((wr.y + wr.h) * img_h as f32)
            .ceil()
            .clamp((wy0 + 1) as f32, img_h as f32) as i32;
        (wx0, wy0, wx1, wy1)
    } else {
        (0, 0, img_w as i32, img_h as i32)
    };

    let half_w = (170.0 * dpi_scale).round() as i32;
    let half_h = (42.0 * dpi_scale).round() as i32;
    let bx0 = (cx_px - half_w).clamp(min_x_bound, max_x_bound);
    let by0 = (cy_px - half_h).clamp(min_y_bound, max_y_bound);
    let bx1 = (cx_px + half_w).clamp(bx0, max_x_bound);
    let by1 = (cy_px + half_h).clamp(by0, max_y_bound);
    let cw = (bx1 - bx0) as u32;
    let ch = (by1 - by0) as u32;
    if cw < 16 || ch < 12 {
        return None;
    }
    let x0 = bx0 as u32;
    let y0 = by0 as u32;
    let tile = QuickOcrTile {
        tile: crop_rgba(x0, y0, cw, ch)?,
        img_w,
        img_h,
        x0,
        y0,
        cx_px,
        cy_px,
        dpi_scale,
    };
    recognize_quick_ocr_tile_with_engine(&engine, &tile)
}

#[cfg(not(windows))]
#[allow(dead_code)]
pub fn quick_ocr_label_at(
    _shot: &RgbaImage,
    _nx: f32,
    _ny: f32,
    _window_rect: Option<NormRect>,
) -> Option<(String, Option<NormRect>)> {
    None
}

#[cfg(not(windows))]
pub fn quick_ocr_label_at_bgra(
    _bgra: &[u8],
    _img_w: u32,
    _img_h: u32,
    _nx: f32,
    _ny: f32,
    _window_rect: Option<NormRect>,
) -> Option<(String, Option<NormRect>)> {
    None
}

/// Shared finalization so both full-project and single-step analysis synthesize consistent
/// quality flags AND always preserve privacy warnings (IBAN/e-mail/password) without hiding them!
fn finalize_step_analysis(
    step: &Step,
    analysis: &mut ScreenshotAnalysis,
    rapid_dup_click: bool,
    lang: &str,
) {
    let is_nl = lang.eq_ignore_ascii_case("nl") || lang.to_ascii_lowercase().starts_with("nl");
    if step.ui_info.is_password
        && !step.mask_typed_text
        && step
            .typed_text
            .as_deref()
            .is_some_and(|t| !t.trim().is_empty())
        && !analysis
            .sensitive_hits
            .iter()
            .any(|h| h == "wachtwoord" || h == "password")
    {
        analysis.sensitive_hits.push(if is_nl {
            "wachtwoord".to_string()
        } else {
            "password".to_string()
        });
    }

    let mut warnings: Vec<String> = Vec::new();
    if analysis.looks_blank_screen {
        analysis.should_flag = true;
        warnings.push(if is_nl {
            "Deze foto lijkt leeg of volledig donker — maak de dia eventueel opnieuw of verwijder hem."
                .to_string()
        } else {
            "This screenshot appears blank or completely dark — consider retaking or deleting this slide."
                .to_string()
        });
    } else if analysis.same_as_previous_screen {
        analysis.should_flag = true;
        warnings.push(if is_nl {
            "Het scherm op deze foto lijkt niet veranderd sinds de vorige dia — controleer of deze dia nodig is."
                .to_string()
        } else {
            "The screen in this screenshot looks unchanged from the previous slide — check whether this slide is needed."
                .to_string()
        });
    } else if analysis.click_on_empty_space {
        analysis.should_flag = true;
        warnings.push(if is_nl {
            "Het klikpunt lijkt op een leeg deel van het scherm te staan — verplaats het klikpunt naar de knop of verwijder deze dia."
                .to_string()
        } else {
            "The click marker appears to be on an empty area — move it onto the button or delete this slide."
                .to_string()
        });
    } else if analysis.typed_text_visible == Some(false) {
        analysis.should_flag = true;
        warnings.push(if is_nl {
            "De ingevoerde tekst is niet zichtbaar op deze foto — controleer of de juiste schermafbeelding is vastgelegd."
                .to_string()
        } else {
            "The typed text is not visible in this screenshot — check whether the right frame was captured."
                .to_string()
        });
    } else if rapid_dup_click {
        analysis.should_flag = true;
        warnings.push(if is_nl {
            "Dit lijkt op een dubbele klik op vrijwel dezelfde plek vlak achter elkaar.".to_string()
        } else {
            "This looks like a duplicate click on almost the same spot right after the previous slide."
                .to_string()
        });
    }

    // Privacy notices ALWAYS append independently of quality warnings so unblurred IBAN/email is never masked!
    if !analysis.sensitive_hits.is_empty() {
        let hits: Vec<String> = analysis
            .sensitive_hits
            .iter()
            .map(|h| {
                if is_nl {
                    h.clone()
                } else {
                    match h.as_str() {
                        "wachtwoord" => "password".to_string(),
                        "e-mailadres" => "email address".to_string(),
                        "IBAN-rekeningnummer" => "IBAN account number".to_string(),
                        other => other.to_string(),
                    }
                }
            })
            .collect();
        warnings.push(if is_nl {
            format!(
                "Privacytip: op deze foto lijkt een {} zichtbaar. Gebruik 'Vervaag' als je dit wilt afschermen.",
                hits.join(" en ")
            )
        } else {
            format!(
                "Privacy tip: this screenshot may show a {}. Use 'Blur' to redact sensitive details.",
                hits.join(" and ")
            )
        });
    }

    analysis.check_warning = warnings.join(" ");
}

/// Fast single-step visual + OCR inspection.
pub fn analyze_single_step_screenshot(
    project: &Project,
    step_idx: usize,
    project_dir: &Path,
) -> ScreenshotAnalysis {
    let lang = project.effective_language();
    let Some(step) = project.steps.get(step_idx) else {
        return ScreenshotAnalysis::default();
    };
    let mut analysis = ScreenshotAnalysis::default();
    if step.kind == StepKind::ManualNote && step.screenshot_file.is_none() {
        return analysis;
    }
    let Some(shot_path) = Project::resolve_screenshot_path(project_dir, step) else {
        return analysis;
    };
    let Ok(dyn_img) = image::open(&shot_path) else {
        return analysis;
    };
    let shot = dyn_img.to_rgba8();
    let (img_w, img_h) = shot.dimensions();
    if img_w < 16 || img_h < 16 {
        analysis.looks_blank_screen = true;
        finalize_step_analysis(step, &mut analysis, false, lang);
        return analysis;
    }
    analysis.photo_checked = true;
    let thumb = compute_thumbnail_rgb(&shot, 96, 54);
    if compute_luma_stddev(&thumb) < 3.5 {
        analysis.looks_blank_screen = true;
    }
    let dpi_scale = (img_w as f32 / 1920.0).clamp(1.0, 2.5);
    let flat_click_patch = if matches!(step.kind, StepKind::LeftClick | StepKind::DoubleClick) {
        step.click_pos
            .map(|(cx, cy)| local_edge_energy(&shot, cx, cy, (26.0 * dpi_scale).round() as i32) < 2.2)
            .unwrap_or(false)
    } else {
        false
    };
    #[cfg(windows)]
    if let Ok(eng) = create_ocr_engine() {
        analyze_with_windows_ocr(&eng, &shot, step, &mut analysis);
    }
    if flat_click_patch
        && analysis.clicked_label.is_none()
        && is_weak_or_noisy_ui_label(&step.ui_info.name)
        && !analysis.looks_blank_screen
    {
        analysis.click_on_empty_space = true;
    }
    let rapid_dup = step_idx > 0 && is_rapid_duplicate_click(&project.steps[step_idx - 1], step);
    finalize_step_analysis(step, &mut analysis, rapid_dup, lang);
    analysis
}

/// Inspects and visually checks ALL screenshots in a project 100% locally:
/// - Reads the actual button/field text right at each step's click/input point
/// - Reads page headings & visible surrounding context
/// - Checks for duplicate/unchanged screenshots, blank/black captures, clicks on empty space,
///   typed text missing from the screenshot, and unblurred sensitive data (email/IBAN/password).
pub fn analyze_project_screenshots(
    project: &Project,
    project_dir: &Path,
    mut on_step: impl FnMut(usize, usize),
    is_cancelled: impl Fn() -> bool,
) -> Vec<ScreenshotAnalysis> {
    let lang = project.effective_language();
    let is_nl = lang.eq_ignore_ascii_case("nl") || lang.to_ascii_lowercase().starts_with("nl");
    let total = project.steps.len();
    let mut results = Vec::with_capacity(total);

    #[cfg(windows)]
    let engine = create_ocr_engine().ok();

    let mut prev_thumb: Option<(Vec<u8>, u32, u32)> = None;
    let mut prev_img: Option<RgbaImage> = None;

    for (i, step) in project.steps.iter().enumerate() {
        if is_cancelled() {
            break;
        }
        on_step(i, total);
        let mut analysis = ScreenshotAnalysis::default();

        if step.kind == StepKind::ManualNote && step.screenshot_file.is_none() {
            prev_thumb = None;
            prev_img = None;
            results.push(analysis);
            continue;
        }

        let Some(shot_path) = Project::resolve_screenshot_path(project_dir, step) else {
            if step.kind != StepKind::ManualNote {
                analysis.should_flag = true;
                analysis.check_warning = if is_nl {
                    "Deze dia heeft geen schermafbeelding — voeg een foto toe of verwijder de dia."
                        .to_string()
                } else {
                    "This slide has no screenshot — add an image or delete the slide.".to_string()
                };
            }
            prev_thumb = None;
            prev_img = None;
            results.push(analysis);
            continue;
        };

        let Ok(dyn_img) = image::open(&shot_path) else {
            analysis.should_flag = true;
            analysis.check_warning = if is_nl {
                "De schermafbeelding van deze dia kon niet worden geopend.".to_string()
            } else {
                "The screenshot for this slide could not be opened.".to_string()
            };
            prev_thumb = None;
            prev_img = None;
            results.push(analysis);
            continue;
        };
        let shot = dyn_img.to_rgba8();
        let (img_w, img_h) = shot.dimensions();
        if img_w < 16 || img_h < 16 {
            analysis.looks_blank_screen = true;
            analysis.should_flag = true;
            analysis.check_warning = if is_nl {
                "Deze foto is ongeldig of te klein — maak deze dia eventueel opnieuw.".to_string()
            } else {
                "This screenshot is invalid or too small — consider retaking this slide.".to_string()
            };
            prev_thumb = None;
            prev_img = None;
            results.push(analysis);
            continue;
        }

        analysis.photo_checked = true;

        // 1. Visual fingerprint (96x54 RGB) -> blank screen & duplicate screen detection
        let thumb = compute_thumbnail_rgb(&shot, 96, 54);
        let luma_std = compute_luma_stddev(&thumb);
        if luma_std < 3.5 {
            analysis.looks_blank_screen = true;
        }

        let dpi_scale = (img_w as f32 / 1920.0).clamp(1.0, 2.5);
        if let Some((ref p_thumb, pw, ph)) = prev_thumb {
            let prev_step = i.checked_sub(1).and_then(|pi| project.steps.get(pi));
            let prev_was_non_nav = prev_step.is_some_and(|ps| {
                matches!(ps.kind, StepKind::TypeText | StepKind::Shortcut)
            });
            if pw == img_w && ph == img_h && !prev_was_non_nav {
                let (mean_diff, changed_ratio) = compare_thumbnails(p_thumb, &thumb);
                let prev_click_changed = prev_img
                    .as_ref()
                    .and_then(|pimg| {
                        prev_step
                            .and_then(|ps| ps.click_pos)
                            .map(|(cx, cy)| local_patch_diff(pimg, &shot, cx, cy, (36.0 * dpi_scale).round() as i32) > 8.0)
                    })
                    .unwrap_or(false);

                let cur_click_changed = prev_img
                    .as_ref()
                    .and_then(|pimg| {
                        step.click_pos
                            .map(|(cx, cy)| local_patch_diff(pimg, &shot, cx, cy, (42.0 * dpi_scale).round() as i32) > 7.5)
                    })
                    .unwrap_or(false);

                let moved_to_distinct_control =
                    match (prev_step.and_then(|ps| ps.click_pos), step.click_pos) {
                        (Some((ax, ay)), Some((bx, by))) => {
                            let d = ((ax - bx).powi(2) + (ay - by).powi(2)).sqrt();
                            d > 0.04 && !is_weak_or_noisy_ui_label(&step.ui_info.name)
                        }
                        _ => false,
                    };

                if mean_diff < 0.30
                    && changed_ratio < 0.004
                    && !prev_click_changed
                    && !cur_click_changed
                    && !moved_to_distinct_control
                    && matches!(
                        step.kind,
                        StepKind::LeftClick | StepKind::RightClick | StepKind::DoubleClick
                    )
                {
                    analysis.same_as_previous_screen = true;
                }
            }
        }

        // 2. Local texture check around click point (scaled for high-DPI 4K monitors)
        let flat_click_patch = if matches!(step.kind, StepKind::LeftClick | StepKind::DoubleClick) {
            step.click_pos
                .map(|(cx, cy)| local_edge_energy(&shot, cx, cy, (26.0 * dpi_scale).round() as i32) < 2.2)
                .unwrap_or(false)
        } else {
            false
        };

        // 3. Windows Built-In Signed OCR (focus crop + full screen)
        #[cfg(windows)]
        if let Some(ref eng) = engine {
            analyze_with_windows_ocr(eng, &shot, step, &mut analysis);
        }

        // 4. Empty-space click judgment (only flag when BOTH pixels are flat AND no readable label nearby)
        if flat_click_patch
            && analysis.clicked_label.is_none()
            && is_weak_or_noisy_ui_label(&step.ui_info.name)
            && !analysis.looks_blank_screen
        {
            analysis.click_on_empty_space = true;
        }

        // 5. Synthesize concise, jargon-free Dutch visual check verdict (and always keep privacy tips!)
        let rapid_dup_click = i > 0 && is_rapid_duplicate_click(&project.steps[i - 1], step);
        finalize_step_analysis(step, &mut analysis, rapid_dup_click, lang);

        prev_thumb = Some((thumb, img_w, img_h));
        prev_img = Some(shot);
        results.push(analysis);
    }

    results
}

#[cfg(windows)]
fn analyze_with_windows_ocr(
    engine: &windows::Media::Ocr::OcrEngine,
    shot: &RgbaImage,
    step: &Step,
    analysis: &mut ScreenshotAnalysis,
) {
    let (img_w, img_h) = shot.dimensions();
    let dpi_scale = (img_w as f32 / 1920.0).clamp(1.0, 2.5);

    // --- Pass A: 2x upscaled Focus OCR around click_pos / element_rect (scaled for 1080p..4K) ---
    let (focus_cx, focus_cy) = if step.kind == StepKind::TypeText {
        if let Some(er) = step.ui_info.element_rect {
            (er.x + (er.w * 0.25).min(0.18), er.y + er.h * 0.5)
        } else {
            step.click_pos.unwrap_or((0.5, 0.5))
        }
    } else {
        step.click_pos.unwrap_or((0.5, 0.5))
    };

    let cx_px = (focus_cx * img_w as f32).round() as i32;
    let cy_px = (focus_cy * img_h as f32).round() as i32;

    let crop_w = if step.kind == StepKind::TypeText {
        ((760.0 * dpi_scale).round() as i32).min(img_w as i32).max(16)
    } else {
        ((560.0 * dpi_scale).round() as i32).min(img_w as i32).max(16)
    };
    let crop_h = ((280.0 * dpi_scale).round() as i32).min(img_h as i32).max(16);
    // Anchor TypeText crop left edge relative to element_rect.x so wide 4K fields keep their left label in view!
    let raw_x0 = if step.kind == StepKind::TypeText {
        if let Some(er) = step.ui_info.element_rect {
            (er.x * img_w as f32 - 180.0 * dpi_scale).round() as i32
        } else {
            cx_px - crop_w / 2
        }
    } else {
        cx_px - crop_w / 2
    };
    let x0 = raw_x0.clamp(0, (img_w as i32 - crop_w).max(0)) as u32;
    let y0 = (cy_px - crop_h / 2).clamp(0, (img_h as i32 - crop_h).max(0)) as u32;
    let cw = crop_w as u32;
    let ch = crop_h as u32;

    let cropped = imageops::crop_imm(shot, x0, y0, cw, ch).to_image();
    let scale = 2u32;
    let eff_scale = scale as f32 * dpi_scale;
    let up = imageops::resize(
        &cropped,
        cw * scale,
        ch * scale,
        imageops::FilterType::CatmullRom,
    );

    let mut focus_text_all = String::new();
    if let Ok(focus_groups) = run_ocr_groups(engine, &up) {
        analysis.ocr_available = true;
        for g in &focus_groups {
            focus_text_all.push_str(&g.text);
            focus_text_all.push(' ');
        }

        let pt_x = (cx_px as f32 - x0 as f32) * scale as f32;
        let pt_y = (cy_px as f32 - y0 as f32) * scale as f32;

        if step.kind == StepKind::TypeText {
            let typed_exclude = step.typed_text.as_deref();
            // Look for form label directly ABOVE or directly LEFT of the input box
            let box_rect_up = step.ui_info.element_rect.map(|er| {
                (
                    (er.x * img_w as f32 - x0 as f32) * scale as f32,
                    (er.y * img_h as f32 - y0 as f32) * scale as f32,
                    ((er.x + er.w) * img_w as f32 - x0 as f32) * scale as f32,
                    ((er.y + er.h) * img_h as f32 - y0 as f32) * scale as f32,
                )
            });
            analysis.input_field_label = find_input_field_label(
                &focus_groups,
                pt_x,
                pt_y,
                box_rect_up,
                eff_scale,
                typed_exclude,
            );
        } else if matches!(
            step.kind,
            StepKind::LeftClick | StepKind::RightClick | StepKind::DoubleClick
        ) {
            // Prefer readable titles/labels over raw http(s):// URLs so clicking a link underneath
            // an article or card heading picks the human-readable heading instead of returning empty!
            let readable_groups: Vec<OcrGroup> = focus_groups
                .iter()
                .filter(|g| {
                    let t = g.text.trim();
                    let low = t.to_lowercase();
                    (t.chars().count() >= 2 || t.chars().any(is_cjk_char))
                        && !low.starts_with("http://")
                        && !low.starts_with("https://")
                        && !low.starts_with("www.")
                        && !is_chrome_noise(t)
                        && !looks_like_truncated_prose_label(t)
                })
                .cloned()
                .collect();

            if let Some((best, exact)) = find_best_group_near_point(
                &readable_groups,
                pt_x,
                pt_y,
                eff_scale,
                60.0 * eff_scale,
                None,
            ) {
                analysis.clicked_label = Some(best.text);
                analysis.clicked_label_exact = exact;
            } else if let Some((best_url, exact)) = find_best_group_near_point(
                &focus_groups,
                pt_x,
                pt_y,
                eff_scale,
                68.0 * eff_scale,
                None,
            ) {
                if let Some(domain) = extract_readable_domain(&best_url.text) {
                    analysis.clicked_label = Some(domain);
                    analysis.clicked_label_exact = exact;
                }
            }

            // Capture the sharpest 2x-upscaled nearby OCR text around the click as LLM context
            let mut near_focus: Vec<(f32, &OcrGroup)> = readable_groups
                .iter()
                .filter(|g| {
                    let len = g.text.chars().count();
                    len >= 3
                        && len <= 72
                        && analysis
                            .clicked_label
                            .as_deref()
                            .map_or(true, |cl| !cl.eq_ignore_ascii_case(&g.text))
                })
                .map(|g| {
                    let dx = g.center_x() - pt_x;
                    let dy = g.center_y() - pt_y;
                    ((dx * dx + dy * dy).sqrt(), g)
                })
                .collect();
            near_focus.sort_by(|a, b| a.0.partial_cmp(&b.0).unwrap_or(std::cmp::Ordering::Equal));
            for (_, g) in near_focus.into_iter().take(4) {
                if !analysis
                    .context_snippets
                    .iter()
                    .any(|s| s.eq_ignore_ascii_case(&g.text))
                {
                    analysis.context_snippets.push(g.text.clone());
                }
            }
        }
    }

    // --- Pass B: Full-screen OCR (clamped <= 2400px so 4K & ultrawide small text stays crisp!) ---
    let max_dim = 2400u32;
    let resized_storage: Option<RgbaImage>;
    let (full_img_ref, full_w, full_h): (&RgbaImage, f32, f32) = if img_w > max_dim || img_h > max_dim
    {
        let ratio = (max_dim as f32 / img_w.max(img_h) as f32).min(1.0);
        let nw = ((img_w as f32 * ratio).round() as u32).max(16);
        let nh = ((img_h as f32 * ratio).round() as u32).max(16);
        resized_storage = Some(imageops::resize(shot, nw, nh, imageops::FilterType::Triangle));
        (resized_storage.as_ref().unwrap(), nw as f32, nh as f32)
    } else {
        (shot, img_w as f32, img_h as f32)
    };

    let mut full_text_all = String::new();
    if let Ok(full_groups) = run_ocr_groups(engine, full_img_ref) {
        analysis.ocr_available = true;
        for g in &full_groups {
            full_text_all.push_str(&g.text);
            full_text_all.push(' ');
        }

        // Screen headings: prominent content headings BELOW the window titlebar & browser toolbar
        // (excludes ny < 0.085 / top browser icon chrome so toolbar glyphs like "C QI" NEVER win!)
        let chrome_top_floor = step
            .ui_info
            .window_rect
            .map(|wr| (wr.y + (wr.h * 0.085).clamp(0.055, 0.11)).min(0.32))
            .unwrap_or(0.085);
        let mut heading_cands: Vec<(f32, &OcrGroup)> = full_groups
            .iter()
            .filter(|g| {
                let ny = g.center_y() / full_h;
                let char_len = g.text.chars().count();
                let min_len = if g.text.chars().any(is_cjk_char) { 2 } else { 5 };
                ny >= chrome_top_floor
                    && ny <= 0.44
                    && char_len >= min_len
                    && char_len <= 64
                    && !is_chrome_noise(&g.text)
                    && !looks_like_truncated_prose_label(&g.text)
            })
            .map(|g| {
                let ny = g.center_y() / full_h;
                let score = g.height() * 1.8 - (ny - chrome_top_floor).max(0.0) * 45.0;
                (score, g)
            })
            .collect();
        heading_cands.sort_by(|a, b| b.0.partial_cmp(&a.0).unwrap_or(std::cmp::Ordering::Equal));

        for (_, g) in heading_cands {
            if analysis.screen_headings.len() >= 3 {
                break;
            }
            if !analysis
                .screen_headings
                .iter()
                .any(|h| h.eq_ignore_ascii_case(&g.text))
            {
                analysis.screen_headings.push(g.text.clone());
            }
        }

        // Context snippets: clean visible UI labels close to the action Y band
        let action_ny = focus_cy;
        let mut ctx_cands: Vec<(f32, &OcrGroup)> = full_groups
            .iter()
            .filter(|g| {
                let ny = g.center_y() / full_h;
                let char_len = g.text.chars().count();
                (ny - action_ny).abs() <= 0.28
                    && char_len >= 3
                    && char_len <= 52
                    && !is_chrome_noise(&g.text)
                    && !analysis
                        .screen_headings
                        .iter()
                        .any(|h| h.eq_ignore_ascii_case(&g.text))
                    && analysis
                        .clicked_label
                        .as_deref()
                        .map_or(true, |cl| !cl.eq_ignore_ascii_case(&g.text))
            })
            .map(|g| {
                let dx = (g.center_x() / full_w) - focus_cx;
                let dy = (g.center_y() / full_h) - action_ny;
                let dist = (dx * dx + dy * dy).sqrt();
                (dist, g)
            })
            .collect();
        ctx_cands.sort_by(|a, b| a.0.partial_cmp(&b.0).unwrap_or(std::cmp::Ordering::Equal));

        for (_, g) in ctx_cands {
            if analysis.context_snippets.len() >= 5 {
                break;
            }
            if !analysis
                .context_snippets
                .iter()
                .any(|s| s.eq_ignore_ascii_case(&g.text))
            {
                analysis.context_snippets.push(g.text.clone());
            }
        }

        // Privacy scan on unblurred OCR words/groups (IBAN & e-mail) using per-word bounding boxes!
        for g in &full_groups {
            // Filter out words that are already covered by a user blur box so blurring an email or IBAN
            // inside a longer line clears the privacy notice, and blurring unrelated text doesn't hide an email!
            let visible_words: Vec<&(String, f32, f32, f32, f32)> = g
                .words
                .iter()
                .filter(|(_, wx0, wy0, wx1, wy1)| {
                    let wr = NormRect::new(
                        *wx0 / full_w,
                        *wy0 / full_h,
                        (*wx1 - *wx0) / full_w,
                        (*wy1 - *wy0) / full_h,
                    );
                    !is_covered_by_blur(&wr, &step.blur_rects)
                })
                .collect();
            if visible_words.is_empty() {
                continue;
            }
            let visible_text = visible_words
                .iter()
                .map(|w| w.0.trim())
                .collect::<Vec<_>>()
                .join(" ");
            if contains_iban(&visible_text)
                && !analysis.sensitive_hits.iter().any(|h| h == "IBAN-nummer")
            {
                analysis.sensitive_hits.push("IBAN-nummer".to_string());
            }
            if contains_personal_email(&visible_text)
                && !analysis.sensitive_hits.iter().any(|h| h == "e-mailadres")
            {
                analysis.sensitive_hits.push("e-mailadres".to_string());
            }
        }

        // Auto-detect unblurred visible plaintext passwords (e.g. when "Show password" was checked
        // on a login screen) so Foto-controle can automatically mask them on the screenshot!
        let detected_pw_rects =
            detect_visible_password_rects_from_groups(&full_groups, full_w, full_h, &step.blur_rects);
        if !detected_pw_rects.is_empty() {
            merge_blur_rects(&mut analysis.auto_blur_rects, &detected_pw_rects);
        }
    }

    // --- Typed text visibility check ---
    if step.kind == StepKind::TypeText && !step.mask_typed_text && !step.ui_info.is_password {
        if let Some(typed) = step.typed_text.as_deref().map(str::trim).filter(|t| t.chars().count() >= 3) {
            if analysis.ocr_available {
                let combined_ocr = format!("{focus_text_all} {full_text_all}");
                let visible = ocr_contains_typed_text(&combined_ocr, typed);
                analysis.typed_text_visible = Some(visible);
            }
        }
    }
}

#[cfg(windows)]
fn create_ocr_engine() -> Result<windows::Media::Ocr::OcrEngine, String> {
    use windows::core::HSTRING;
    use windows::Globalization::Language;
    use windows::Media::Ocr::OcrEngine;

    OcrEngine::TryCreateFromUserProfileLanguages()
        .or_else(|_| {
            let lang = Language::CreateLanguage(&HSTRING::from("nl-NL"))?;
            OcrEngine::TryCreateFromLanguage(&lang)
        })
        .or_else(|_| {
            let lang = Language::CreateLanguage(&HSTRING::from("en-US"))?;
            OcrEngine::TryCreateFromLanguage(&lang)
        })
        .or_else(|_| {
            let langs = OcrEngine::AvailableRecognizerLanguages()?;
            let first = langs.GetAt(0)?;
            OcrEngine::TryCreateFromLanguage(&first)
        })
        .map_err(|_| {
            "Tekstherkenning is niet beschikbaar op deze Windows-installatie. Controleer of het Nederlandse of Engelse taalpakket in Windows is geïnstalleerd."
                .to_string()
        })
}

#[cfg(windows)]
fn run_ocr_groups(
    engine: &windows::Media::Ocr::OcrEngine,
    img: &RgbaImage,
) -> Result<Vec<OcrGroup>, String> {
    use windows::Graphics::Imaging::{BitmapPixelFormat, SoftwareBitmap};
    use windows::Security::Cryptography::CryptographicBuffer;

    let (w, h) = img.dimensions();
    let mut bgra = img.as_raw().clone();
    for px in bgra.chunks_exact_mut(4) {
        px.swap(0, 2);
        px[3] = 255;
    }

    let buffer = CryptographicBuffer::CreateFromByteArray(&bgra)
        .map_err(|_| "Kon de afbeelding niet klaarmaken voor tekstherkenning.".to_string())?;
    let bitmap = SoftwareBitmap::CreateCopyFromBuffer(
        &buffer,
        BitmapPixelFormat::Bgra8,
        w as i32,
        h as i32,
    )
    .map_err(|_| "Kon de afbeelding niet klaarmaken voor tekstherkenning.".to_string())?;

    let ocr_res = engine
        .RecognizeAsync(&bitmap)
        .map_err(|_| "Tekstherkenning starten is niet gelukt.".to_string())?
        .get()
        .map_err(|_| "Tekstherkenning is niet gelukt.".to_string())?;

    let mut out = Vec::new();
    if let Ok(lines) = ocr_res.Lines() {
        let line_count = lines.Size().unwrap_or(0);
        for li in 0..line_count {
            let Ok(line) = lines.GetAt(li) else { continue };
            let Ok(words) = line.Words() else { continue };
            let word_count = words.Size().unwrap_or(0);
            if word_count == 0 {
                continue;
            }

            let mut word_items: Vec<(String, f32, f32, f32, f32)> = Vec::new();
            for wi in 0..word_count {
                let Ok(w) = words.GetAt(wi) else { continue };
                let txt = w.Text().map(|t| t.to_string()).unwrap_or_default();
                let Ok(r) = w.BoundingRect() else { continue };
                if !txt.trim().is_empty() && r.Width > 0.0 && r.Height > 0.0 {
                    word_items.push((txt, r.X, r.Y, r.X + r.Width, r.Y + r.Height));
                }
            }
            if word_items.is_empty() {
                continue;
            }

            let mut groups: Vec<Vec<(String, f32, f32, f32, f32)>> = Vec::new();
            for item in word_items {
                if let Some(last_group) = groups.last_mut() {
                    let prev = last_group.last().unwrap();
                    let gap = item.1 - prev.3;
                    let avg_h = ((prev.4 - prev.2) + (item.4 - item.2)) * 0.5;
                    if gap >= -avg_h * 0.45 && gap <= avg_h * 1.35 {
                        last_group.push(item);
                        continue;
                    }
                }
                groups.push(vec![item]);
            }

            for grp in groups {
                let text = grp
                    .iter()
                    .map(|g| g.0.trim())
                    .collect::<Vec<_>>()
                    .join(" ");
                let cleaned = clean_ocr_label(&text);
                if cleaned.is_empty() {
                    continue;
                }
                let min_x = grp.iter().map(|g| g.1).fold(f32::INFINITY, f32::min);
                let min_y = grp.iter().map(|g| g.2).fold(f32::INFINITY, f32::min);
                let max_x = grp.iter().map(|g| g.3).fold(f32::NEG_INFINITY, f32::max);
                let max_y = grp.iter().map(|g| g.4).fold(f32::NEG_INFINITY, f32::max);
                out.push(OcrGroup {
                    text: cleaned,
                    min_x,
                    min_y,
                    max_x,
                    max_y,
                    words: grp,
                });
            }
        }
    }

    Ok(out)
}

#[cfg(windows)]
fn find_best_group_near_point(
    groups: &[OcrGroup],
    px: f32,
    py: f32,
    scale: f32,
    max_dist: f32,
    exclude_text: Option<&str>,
) -> Option<(OcrGroup, bool)> {
    let exclude_low = exclude_text.map(|s| normalize_alnum(s));
    let mut best: Option<(OcrGroup, bool, f32)> = None;

    for g in groups {
        if let Some(ref ex) = exclude_low {
            let gn = normalize_alnum(&g.text);
            if !ex.is_empty() && (gn == *ex || gn.contains(ex.as_str())) {
                continue;
            }
        }
        let pad_x = 18.0 * scale;
        let pad_y = 10.0 * scale;
        let contains = px >= (g.min_x - pad_x)
            && px <= (g.max_x + pad_x)
            && py >= (g.min_y - pad_y)
            && py <= (g.max_y + pad_y);

        let dx = if px < g.min_x {
            g.min_x - px
        } else if px > g.max_x {
            px - g.max_x
        } else {
            0.0
        };
        let dy = if py < g.min_y {
            g.min_y - py
        } else if py > g.max_y {
            py - g.max_y
        } else {
            0.0
        };
        let dist = (dx * dx + (dy * 1.45) * (dy * 1.45)).sqrt();
        if !contains && dist > max_dist {
            continue;
        }

        let is_better = match &best {
            None => true,
            Some((_, prev_contains, prev_dist)) => {
                if contains && !*prev_contains {
                    true
                } else if !contains && *prev_contains {
                    false
                } else {
                    dist < *prev_dist
                }
            }
        };
        if is_better {
            best = Some((g.clone(), contains, dist));
        }
    }

    best.map(|(g, exact, _)| (g, exact))
}

/// Looks for a form field label directly ABOVE or directly TO THE LEFT of a TypeText input box.
#[cfg(windows)]
fn find_input_field_label(
    groups: &[OcrGroup],
    pt_x: f32,
    pt_y: f32,
    box_rect: Option<(f32, f32, f32, f32)>,
    scale: f32,
    typed_text: Option<&str>,
) -> Option<String> {
    let typed_norm = typed_text.map(normalize_alnum).unwrap_or_default();
    let (bx0, by0, bx1, by1) = box_rect.unwrap_or((
        pt_x - 80.0 * scale,
        pt_y - 16.0 * scale,
        pt_x + 180.0 * scale,
        pt_y + 16.0 * scale,
    ));

    let mut best: Option<(String, f32)> = None;
    for g in groups {
        if g.text.chars().count() < 2 || g.text.chars().count() > 38 || is_chrome_noise(&g.text) {
            continue;
        }
        let gn = normalize_alnum(&g.text);
        if !typed_norm.is_empty()
            && (gn == typed_norm
                || gn.contains(&typed_norm)
                || (gn.chars().count() >= 4 && typed_norm.contains(&gn)))
        {
            continue;
        }

        // Case 1: Directly ABOVE the input box (classic stacked form label: "Klantnaam *" -> "Klantnaam")
        let dy_above = by0 - g.max_y;
        let x_aligned_above = g.min_x >= (bx0 - 40.0 * scale) && g.min_x <= (bx1.min(bx0 + 260.0 * scale));
        if dy_above >= -4.0 * scale && dy_above <= 58.0 * scale && x_aligned_above {
            let score = dy_above.abs() + (g.min_x - bx0).abs() * 0.35;
            if best.as_ref().map_or(true, |b| score < b.1) {
                let cleaned = g.text.trim_end_matches([':', '*', '•', ' ']).trim().to_string();
                best = Some((cleaned, score));
            }
            continue;
        }

        // Case 2: Directly to the LEFT of the input box (inline form label: "Klantnaam: [____]")
        let dx_left = bx0 - g.max_x;
        let y_aligned = (g.center_y() - (by0 + by1) * 0.5).abs() <= 24.0 * scale;
        if dx_left >= -6.0 * scale && dx_left <= 140.0 * scale && y_aligned {
            let score = dx_left.abs() * 0.8 + 8.0 * scale;
            if best.as_ref().map_or(true, |b| score < b.1) {
                let cleaned = g.text.trim_end_matches([':', '*', '•', ' ']).trim().to_string();
                best = Some((cleaned, score));
            }
        }
    }

    best.map(|(s, _)| s).filter(|s| !s.is_empty())
}

fn extract_readable_domain(raw: &str) -> Option<String> {
    let t = raw.trim();
    let stripped = t
        .strip_prefix("https://")
        .or_else(|| t.strip_prefix("http://"))
        .or_else(|| t.strip_prefix("www."))?;
    let host = stripped.split(['/', '?', '#', ' ']).next()?.trim();
    let host = host.strip_prefix("www.").unwrap_or(host);
    if host.contains('.') && host.len() >= 4 && host.len() <= 48 {
        Some(host.to_string())
    } else {
        None
    }
}

fn compute_thumbnail_rgb(img: &RgbaImage, tw: u32, th: u32) -> Vec<u8> {
    let small = imageops::resize(img, tw, th, imageops::FilterType::Triangle);
    let mut rgb = Vec::with_capacity((tw * th * 3) as usize);
    for px in small.pixels() {
        rgb.push(px[0]);
        rgb.push(px[1]);
        rgb.push(px[2]);
    }
    rgb
}

fn compute_luma_stddev(rgb: &[u8]) -> f32 {
    let n = (rgb.len() / 3).max(1) as f32;
    let mut sum = 0.0f32;
    let mut sum_sq = 0.0f32;
    for px in rgb.chunks_exact(3) {
        let luma = 0.299 * px[0] as f32 + 0.587 * px[1] as f32 + 0.114 * px[2] as f32;
        sum += luma;
        sum_sq += luma * luma;
    }
    let mean = sum / n;
    let var = (sum_sq / n - mean * mean).max(0.0);
    var.sqrt()
}

fn compare_thumbnails(a: &[u8], b: &[u8]) -> (f32, f32) {
    let px_count = (a.len().min(b.len()) / 3).max(1);
    let mut diff_sum = 0.0f32;
    let mut changed = 0usize;
    for i in 0..px_count {
        let base = i * 3;
        let dr = (a[base] as i32 - b[base] as i32).abs();
        let dg = (a[base + 1] as i32 - b[base + 1] as i32).abs();
        let db = (a[base + 2] as i32 - b[base + 2] as i32).abs();
        diff_sum += (dr + dg + db) as f32 / 3.0;
        if dr.max(dg).max(db) > 16 {
            changed += 1;
        }
    }
    (diff_sum / px_count as f32, changed as f32 / px_count as f32)
}

fn local_patch_diff(a: &RgbaImage, b: &RgbaImage, cx_norm: f32, cy_norm: f32, radius: i32) -> f32 {
    let (w, h) = a.dimensions();
    if b.dimensions() != (w, h) || w == 0 || h == 0 {
        return 255.0;
    }
    let cx = (cx_norm * w as f32).round() as i32;
    let cy = (cy_norm * h as f32).round() as i32;
    let x0 = (cx - radius).clamp(0, w as i32 - 1) as u32;
    let x1 = (cx + radius).clamp(0, w as i32 - 1) as u32;
    let y0 = (cy - radius).clamp(0, h as i32 - 1) as u32;
    let y1 = (cy + radius).clamp(0, h as i32 - 1) as u32;

    let mut sum = 0.0f32;
    let mut cnt = 0u32;
    for y in (y0..=y1).step_by(2) {
        for x in (x0..=x1).step_by(2) {
            let pa = a.get_pixel(x, y);
            let pb = b.get_pixel(x, y);
            let d = ((pa[0] as i32 - pb[0] as i32).abs()
                + (pa[1] as i32 - pb[1] as i32).abs()
                + (pa[2] as i32 - pb[2] as i32).abs()) as f32
                / 3.0;
            sum += d;
            cnt += 1;
        }
    }
    if cnt == 0 { 0.0 } else { sum / cnt as f32 }
}

fn local_edge_energy(img: &RgbaImage, cx_norm: f32, cy_norm: f32, radius: i32) -> f32 {
    let (w, h) = img.dimensions();
    if w < 4 || h < 4 {
        return 10.0;
    }
    let cx = (cx_norm * w as f32).round() as i32;
    let cy = (cy_norm * h as f32).round() as i32;
    let x0 = (cx - radius).clamp(1, w as i32 - 2) as u32;
    let x1 = (cx + radius).clamp(1, w as i32 - 2) as u32;
    let y0 = (cy - radius).clamp(1, h as i32 - 2) as u32;
    let y1 = (cy + radius).clamp(1, h as i32 - 2) as u32;

    let mut sum = 0.0f32;
    let mut cnt = 0u32;
    for y in (y0..=y1).step_by(2) {
        for x in (x0..=x1).step_by(2) {
            let p = img.get_pixel(x, y);
            let px = img.get_pixel(x - 1, y);
            let py = img.get_pixel(x, y - 1);
            let gx = ((p[0] as i32 - px[0] as i32).abs()
                + (p[1] as i32 - px[1] as i32).abs()
                + (p[2] as i32 - px[2] as i32).abs()) as f32
                / 3.0;
            let gy = ((p[0] as i32 - py[0] as i32).abs()
                + (p[1] as i32 - py[1] as i32).abs()
                + (p[2] as i32 - py[2] as i32).abs()) as f32
                / 3.0;
            sum += gx + gy;
            cnt += 1;
        }
    }
    if cnt == 0 { 0.0 } else { sum / cnt as f32 }
}

fn is_rapid_duplicate_click(prev: &Step, step: &Step) -> bool {
    if prev.kind == step.kind && prev.kind == StepKind::LeftClick {
        if let (Some((ax, ay)), Some((bx, by))) = (prev.click_pos, step.click_pos) {
            let dist = ((ax - bx).powi(2) + (ay - by).powi(2)).sqrt();
            let dt = (step.timestamp - prev.timestamp).num_milliseconds().abs();
            return dist < 0.015 && dt < 2000;
        }
    }
    false
}

fn normalize_alnum(s: &str) -> String {
    s.chars()
        .filter(|c| c.is_alphanumeric())
        .flat_map(|c| c.to_lowercase())
        .collect()
}

fn ocr_contains_typed_text(ocr_text: &str, typed: &str) -> bool {
    let ocr_norm = normalize_alnum(ocr_text);
    let typed_norm = normalize_alnum(typed);
    let typed_chars = typed_norm.chars().count();
    if typed_chars < 3 {
        return true;
    }
    if ocr_norm.contains(&typed_norm) {
        return true;
    }
    // Char-safe prefix check (never byte-slice UTF-8 strings with Dutch accents like 'België'/'café'!)
    if typed_chars >= 6 {
        let core: String = typed_norm.chars().take(6).collect();
        if ocr_norm.contains(&core) {
            return true;
        }
    }
    let words: Vec<String> = typed
        .split(|c: char| !c.is_alphanumeric())
        .map(normalize_alnum)
        .filter(|w| w.chars().count() >= 3)
        .collect();
    if !words.is_empty() {
        let matched = words.iter().filter(|w| ocr_norm.contains(w.as_str())).count();
        if matched * 2 >= words.len() {
            return true;
        }
    }
    false
}

fn is_covered_by_blur(rect: &NormRect, blurs: &[NormRect]) -> bool {
    let area = (rect.w * rect.h).max(1e-6);
    for b in blurs {
        let ix0 = rect.x.max(b.x);
        let iy0 = rect.y.max(b.y);
        let ix1 = (rect.x + rect.w).min(b.x + b.w);
        let iy1 = (rect.y + rect.h).min(b.y + b.h);
        if ix1 > ix0 && iy1 > iy0 {
            let inter = (ix1 - ix0) * (iy1 - iy0);
            if inter / area >= 0.35 {
                return true;
            }
        }
    }
    false
}

fn iban_expected_len(cc: [u8; 2]) -> Option<usize> {
    match &cc {
        b"NL" => Some(18),
        b"BE" => Some(16),
        b"DE" => Some(22),
        b"FR" => Some(27),
        b"ES" => Some(24),
        b"IT" => Some(27),
        b"LU" => Some(20),
        b"GB" => Some(22),
        b"AT" => Some(20),
        b"CH" => Some(21),
        b"PT" => Some(25),
        b"IE" => Some(22),
        b"FI" => Some(18),
        b"DK" => Some(18),
        b"SE" => Some(24),
        b"NO" => Some(15),
        b"PL" => Some(28),
        b"CZ" => Some(24),
        b"SK" => Some(24),
        b"HU" => Some(28),
        b"RO" => Some(24),
        b"BG" => Some(22),
        b"GR" => Some(27),
        b"HR" => Some(21),
        b"SI" => Some(19),
        b"EE" => Some(20),
        b"LV" => Some(21),
        b"LT" => Some(20),
        b"CY" => Some(28),
        b"MT" => Some(31),
        b"IS" => Some(26),
        b"LI" => Some(21),
        _ => None,
    }
}

fn iban_bban_structure_ok(iban: &[u8]) -> bool {
    match &iban[..2] {
        // NL: 4 uppercase bank letters + 10 digits
        b"NL" => iban[4..8].iter().all(u8::is_ascii_uppercase) && iban[8..18].iter().all(u8::is_ascii_digit),
        // BE/DE/AT/ES/FI/DK/SE/NO/PL/CZ/SK/PT/HR/SI/EE/LT/HU: digits-only BBAN
        b"BE" | b"DE" | b"AT" | b"ES" | b"FI" | b"DK" | b"SE" | b"NO" | b"PL" | b"CZ" | b"SK"
        | b"PT" | b"HR" | b"SI" | b"EE" | b"LT" | b"HU" => {
            iban[4..].iter().all(u8::is_ascii_digit)
        }
        // GB/IE: 4 letters + 14 digits
        b"GB" | b"IE" => {
            iban[4..8].iter().all(u8::is_ascii_uppercase) && iban[8..22].iter().all(u8::is_ascii_digit)
        }
        // Other EU/SEPA countries: require mostly digits in BBAN (>= 60%) to avoid matching English prose
        _ => {
            let digits = iban[4..].iter().filter(|b| b.is_ascii_digit()).count();
            digits * 5 >= (iban.len() - 4) * 3
        }
    }
}

fn iban_mod97_valid(iban: &[u8]) -> bool {
    // ISO 13616: move first 4 chars to end, convert A..Z -> 10..35, compute mod 97 == 1
    let mut rem: u32 = 0;
    for &b in iban[4..].iter().chain(&iban[..4]) {
        if b.is_ascii_digit() {
            rem = (rem * 10 + (b - b'0') as u32) % 97;
        } else if b.is_ascii_uppercase() {
            let val = (b - b'A' + 10) as u32;
            rem = (rem * 100 + val) % 97;
        } else {
            return false;
        }
    }
    rem == 1
}

fn contains_iban(text: &str) -> bool {
    // Detect real ISO 13616 EU/SEPA IBAN numbers with word-boundary, BBAN format & mod-97 checks
    // (eliminates false positives on invoice numbers or long hashes/UUIDs!)
    let chars: Vec<char> = text.chars().collect();
    let n = chars.len();
    let mut i = 0usize;
    while i < n {
        let prev_alnum = i > 0 && chars[i - 1].is_ascii_alphanumeric();
        if !prev_alnum && i + 3 < n && chars[i].is_ascii_alphabetic() && chars[i + 1].is_ascii_alphabetic() {
            let cc = [
                chars[i].to_ascii_uppercase() as u8,
                chars[i + 1].to_ascii_uppercase() as u8,
            ];
            if let Some(exp_len) = iban_expected_len(cc) {
                let mut cand = Vec::with_capacity(exp_len);
                let mut j = i;
                while j < n && cand.len() < exp_len {
                    let c = chars[j];
                    if c.is_ascii_alphanumeric() {
                        cand.push(c.to_ascii_uppercase() as u8);
                        j += 1;
                    } else if c == ' ' || c == '-' {
                        j += 1;
                    } else {
                        break;
                    }
                }
                let next_alnum = j < n && chars[j].is_ascii_alphanumeric();
                if cand.len() == exp_len
                    && !next_alnum
                    && cand[2].is_ascii_digit()
                    && cand[3].is_ascii_digit()
                    && iban_bban_structure_ok(&cand)
                    && iban_mod97_valid(&cand)
                {
                    return true;
                }
            }
        }
        i += 1;
    }
    false
}

fn contains_personal_email(text: &str) -> bool {
    for tok in text.split_whitespace() {
        let t = tok.trim_matches(|c: char| {
            matches!(c, ',' | '.' | ';' | ':' | '(' | ')' | '<' | '>' | '"' | '\'' | '[' | ']')
        });
        let Some((local, domain)) = t.split_once('@') else {
            continue;
        };
        // Reject multiple '@' or invalid RFC local/domain parts
        if domain.contains('@') || local.is_empty() || local.len() > 64 || domain.len() < 4 || !domain.contains('.') {
            continue;
        }
        if local.starts_with('.') || local.ends_with('.') || local.contains("..") {
            continue;
        }
        if !local
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '%' | '+' | '-'))
        {
            continue;
        }
        let labels: Vec<&str> = domain.split('.').collect();
        if labels.len() < 2
            || labels.iter().any(|lbl| {
                lbl.is_empty()
                    || lbl.starts_with('-')
                    || lbl.ends_with('-')
                    || !lbl.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')
            })
        {
            continue;
        }
        let low = t.to_lowercase();
        if low.starts_with("voorbeeld@")
            || low.starts_with("naam@")
            || low.starts_with("jouw@")
            || low.starts_with("user@")
            || low.starts_with("test@")
            || low.starts_with("john.doe@")
            || low.starts_with("jane.doe@")
            || low.ends_with("@example.com")
            || low.ends_with("@example.org")
            || low.ends_with("@example.net")
            || low.ends_with("@voorbeeld.nl")
            || low.ends_with("@test.nl")
            || low.ends_with("@test.com")
            || low.ends_with("@domain.com")
            || low.ends_with("@company.com")
        {
            continue;
        }
        if let Some(tld) = labels.last() {
            if (2..=24).contains(&tld.len()) && tld.chars().all(|c| c.is_ascii_alphabetic()) {
                return true;
            }
        }
    }
    false
}

fn is_cjk_char(c: char) -> bool {
    matches!(
        c as u32,
        0x3040..=0x30FF // Hiragana & Katakana
            | 0x3400..=0x4DBF // CJK Extension A
            | 0x4E00..=0x9FFF // CJK Unified Ideographs
            | 0xAC00..=0xD7AF // Hangul Syllables
    )
}

/// Detects Windows OCR icon-glyph gibberish such as `"C QI"`, `"X Q"`, `"| O"`, `"[] >"`
/// produced when OCR misreads browser toolbar icons, window buttons, or small UI symbols.
pub fn is_gibberish_or_icon_ocr(s: &str) -> bool {
    let t = s.trim();
    if t.is_empty() {
        return true;
    }
    // Non-Latin scripts (CJK, Cyrillic, Arabic, Devanagari, Greek, Hebrew) with >=2 letters are valid
    let non_latin_letters = t
        .chars()
        .filter(|c| c.is_alphabetic() && !c.is_ascii_alphabetic() && !('\u{00C0}'..='\u{024F}').contains(c))
        .count();
    if non_latin_letters >= 2 {
        return false;
    }
    let non_ws: Vec<char> = t.chars().filter(|c| !c.is_whitespace()).collect();
    if non_ws.is_empty() {
        return true;
    }
    let sym_count = non_ws
        .iter()
        .filter(|c| !c.is_alphanumeric() && !matches!(c, '\'' | '’' | '-' | '.' | '&' | '+' | '/'))
        .count();
    if non_ws.len() <= 8 && sym_count * 5 >= non_ws.len() * 2 {
        return true;
    }

    let words: Vec<String> = t
        .split(|c: char| !c.is_alphabetic())
        .filter(|w| !w.is_empty())
        .map(|w| w.to_lowercase())
        .collect();
    if words.is_empty() {
        return true;
    }

    const VALID_SHORT_UI: &[&str] = &[
        "ok", "go", "ja", "no", "ai", "id", "tv", "ui", "ux", "hr", "cv", "it", "nl", "en", "de",
        "fr", "es", "pt", "pl", "ip", "os", "pc", "cc", "to", "in", "on", "up",
    ];
    let has_valid_short = words.len() == 1 && VALID_SHORT_UI.contains(&words[0].as_str());
    if has_valid_short {
        return false;
    }

    // Reject strings where EVERY alphabetic token is 1-2 chars (e.g., "C QI", "X Q", "I O", "Q R")!
    let longest_word = words.iter().map(|w| w.chars().count()).max().unwrap_or(0);
    if longest_word < 3 {
        return true;
    }

    const VALID_ACRONYMS: &[&str] = &[
        "pdf", "csv", "xml", "svg", "png", "jpg", "jpeg", "mp4", "zip", "url", "app", "txt",
        "log", "src", "sql", "ssh", "dns", "vpn", "rgb", "hdr", "dpi", "fps", "cpu", "gpu",
        "ram", "ssd", "usb", "cmd", "exe", "dll", "msix", "html", "http", "https", "pptx",
        "docx", "xlsx", "ctrl", "shift", "alt", "tab", "esc", "del", "ins", "end", "f1", "f2",
        "f3", "f4", "f5", "f6", "f7", "f8", "f9", "f10", "f11", "f12", "btw", "iban", "kvk",
        "crm", "erp", "hr", "faq", "www",
    ];
    let has_real_word = words.iter().any(|w| {
        if w.chars().count() < 3 {
            return false;
        }
        if VALID_ACRONYMS.contains(&w.as_str()) {
            return true;
        }
        w.chars().any(|c| {
            matches!(
                c,
                'a' | 'e' | 'i' | 'o' | 'u' | 'y'
                    | 'á' | 'à' | 'ä' | 'â' | 'ã' | 'å'
                    | 'é' | 'è' | 'ë' | 'ê'
                    | 'í' | 'ì' | 'ï' | 'î'
                    | 'ó' | 'ò' | 'ö' | 'ô' | 'õ' | 'ø'
                    | 'ú' | 'ù' | 'ü' | 'û'
                    | 'æ' | 'œ'
            )
        })
    });
    !has_real_word
}

fn is_chrome_noise(s: &str) -> bool {
    let t = s.trim();
    if t.chars().any(is_cjk_char) {
        return false;
    }
    if t.chars().count() < 2 {
        return true;
    }
    // Filter pure digits/times/dates like "14:48", "01-12-2026", "100%"
    let alpha_count = t.chars().filter(|c| c.is_alphabetic()).count();
    if alpha_count < 2 {
        return true;
    }
    if is_gibberish_or_icon_ocr(t) {
        return true;
    }
    let low = t.to_lowercase();
    low.starts_with("http://")
        || low.starts_with("https://")
        || low.starts_with("www.")
        || low.starts_with("edge://")
        || low.starts_with("chrome://")
        || low.starts_with("about:")
        || low.starts_with("file://")
        || low == "new tab"
        || low == "nieuw tabblad"
        || low == "x"
        || low == "close"
        || low == "sluiten"
        || low == "minimaliseren"
        || low == "maximaliseren"
}

fn clean_ocr_label(raw: &str) -> String {
    let trimmed = raw
        .trim()
        .trim_matches(|c: char| matches!(c, '|' | '[' | ']' | '{' | '}' | '`' | '~'));
    let collapsed = trimmed.split_whitespace().collect::<Vec<_>>().join(" ");
    if collapsed.chars().count() < 2 && !collapsed.chars().any(is_cjk_char) {
        return String::new();
    }
    collapsed
}

/// Pads a detected password rectangle slightly so the entire text, descenders, and cursor
/// are cleanly obscured when privacy blur is applied.
pub fn pad_password_blur_rect(r: NormRect) -> NormRect {
    let pad_x = (r.w * 0.08).clamp(0.005, 0.018);
    let pad_y = (r.h * 0.22).clamp(0.005, 0.016);
    let x0 = (r.x - pad_x).clamp(0.0, 0.99);
    let y0 = (r.y - pad_y).clamp(0.0, 0.99);
    let x1 = (r.x + r.w + pad_x).clamp(x0 + 0.008, 1.0);
    let y1 = (r.y + r.h + pad_y).clamp(y0 + 0.008, 1.0);
    NormRect::new(x0, y0, x1 - x0, y1 - y0)
}

/// Appends any non-duplicate blur rectangles into `existing` and returns how many were added.
pub fn merge_blur_rects(existing: &mut Vec<NormRect>, incoming: &[NormRect]) -> usize {
    let mut added = 0usize;
    for &cand in incoming {
        if cand.w < 0.006 || cand.h < 0.006 {
            continue;
        }
        let duplicate = existing.iter().any(|ex| {
            let ix0 = cand.x.max(ex.x);
            let iy0 = cand.y.max(ex.y);
            let ix1 = (cand.x + cand.w).min(ex.x + ex.w);
            let iy1 = (cand.y + cand.h).min(ex.y + ex.h);
            if ix1 <= ix0 || iy1 <= iy0 {
                return false;
            }
            let inter = (ix1 - ix0) * (iy1 - iy0);
            let ca = (cand.w * cand.h).max(1e-6);
            let ea = (ex.w * ex.h).max(1e-6);
            let union = (ca + ea - inter).max(1e-6);
            (inter / ca) >= 0.72 || (inter / union) >= 0.55
        });
        if !duplicate {
            existing.push(cand);
            added += 1;
        }
    }
    added
}

/// Returns true for Show/Hide password visibility toggle checkboxes & buttons.
pub fn looks_like_show_password_toggle(name: &str) -> bool {
    let l = name.trim().to_lowercase();
    const TOGGLES: &[&str] = &[
        "show password",
        "hide password",
        "reveal password",
        "display password",
        "toggle password",
        "wachtwoord tonen",
        "wachtwoord weergeven",
        "wachtwoord laten zien",
        "wachtwoord verbergen",
        "toon wachtwoord",
        "verberg wachtwoord",
        "passwort anzeigen",
        "passwort einblenden",
        "passwort ausblenden",
        "afficher le mot de passe",
        "masquer le mot de passe",
        "mostrar contraseña",
        "ocultar contraseña",
        "mostrar contrasena",
        "ocultar contrasena",
    ];
    TOGGLES.iter().any(|p| l.contains(p))
}

/// Returns true for non-input UI actions/links/toggles mentioning "password" (e.g. "Show password",
/// "Forgot password?", "Change password") so we don't mistakenly blur the link/checkbox instead of
/// the actual password input field.
pub fn looks_like_password_action_or_toggle(name: &str) -> bool {
    if looks_like_show_password_toggle(name) {
        return true;
    }
    let l = name.trim().to_lowercase();
    const ACTIONS: &[&str] = &[
        "forgot password",
        "forgot your password",
        "reset password",
        "change password",
        "create password",
        "wachtwoord vergeten",
        "wachtwoord opnieuw instellen",
        "wachtwoord resetten",
        "wachtwoord wijzigen",
        "wachtwoord aanpassen",
        "wachtwoord aanmaken",
        "passwort vergessen",
        "passwort zurücksetzen",
        "mot de passe oublié",
        "olvidaste tu contraseña",
    ];
    ACTIONS.iter().any(|p| l.contains(p))
}

fn is_show_password_ocr_label(text: &str) -> bool {
    let t = text.trim();
    if t.is_empty() || t.chars().count() > 36 {
        return false;
    }
    looks_like_show_password_toggle(t)
}

fn is_password_field_ocr_label(text: &str) -> bool {
    let t = text.trim();
    if t.is_empty() || t.chars().count() > 42 || t.split_whitespace().count() > 5 {
        return false;
    }
    if looks_like_password_action_or_toggle(t) {
        return false;
    }
    let l = t.to_lowercase();
    const REJECT_HINTS: &[&str] = &[
        "forgot",
        "vergeten",
        "reset",
        "change",
        "wijzigen",
        "help",
        "must contain",
        "moet bevatten",
        "characters",
        "tekens",
        "incorrect",
        "wrong",
        "onjuist",
        "invalid",
        "ongeldig",
        "strong",
        "sterk",
        "create a",
        "maak een",
        "choose a",
        "kies een",
        "remember",
        "onthouden",
        "manager",
        "beheerder",
        "saved",
        "opgeslagen",
        "save your",
        "opslaan",
        "update password",
        "try another",
        "andere manier",
    ];
    if REJECT_HINTS.iter().any(|h| l.contains(h)) {
        return false;
    }
    const FIELD_LABELS: &[&str] = &[
        "enter your password",
        "enter password",
        "your password",
        "current password",
        "new password",
        "confirm password",
        "retype password",
        "repeat password",
        "password",
        "wachtwoord",
        "passwort",
        "kennwort",
        "mot de passe",
        "contraseña",
        "contrasena",
        "pincode",
        "pin-code",
        "pin code",
        "passcode",
        "verificatiecode",
        "verification code",
        "beveiligingscode",
        "security code",
        "toegangscode",
    ];
    FIELD_LABELS.iter().any(|p| l.contains(p))
}

fn is_non_password_ui_text(text: &str) -> bool {
    let t = text.trim();
    if t.chars().count() < 2 || t.chars().count() > 48 {
        return true;
    }
    if !t.chars().any(|c| c.is_alphanumeric()) {
        return true;
    }
    if t.split_whitespace().count() > 4 {
        return true;
    }
    if is_password_field_ocr_label(t) || is_show_password_ocr_label(t) {
        return true;
    }
    if contains_personal_email(t) {
        return true;
    }
    let l = t
        .trim_matches(|c: char| matches!(c, '?' | '!' | '.' | ':' | ',' | '›' | '»' | '→'))
        .trim()
        .to_lowercase();
    const UI_EXACT: &[&str] = &[
        "next",
        "volgende",
        "sign in",
        "signin",
        "log in",
        "login",
        "inloggen",
        "aanmelden",
        "continue",
        "doorgaan",
        "verder",
        "submit",
        "verzenden",
        "cancel",
        "annuleren",
        "back",
        "terug",
        "previous",
        "vorige",
        "skip",
        "overslaan",
        "ok",
        "done",
        "gereed",
        "confirm",
        "bevestigen",
        "save",
        "opslaan",
        "unlock",
        "ontgrendelen",
        "verify",
        "verifiëren",
        "verifieer",
        "show",
        "hide",
        "tonen",
        "verbergen",
        "help",
        "privacy",
        "terms",
        "voorwaarden",
        "cookies",
        "english",
        "nederlands",
        "deutsch",
        "français",
        "español",
        "email",
        "e-mail",
        "e-mailadres",
        "username",
        "gebruikersnaam",
        "phone",
        "telefoonnummer",
        "required",
        "vereist",
        "verplicht",
        "optional",
        "optioneel",
        "more options",
        "meer opties",
    ];
    if UI_EXACT.contains(&l.as_str()) {
        return true;
    }
    const UI_SUBSTR: &[&str] = &[
        "forgot",
        "vergeten",
        "try another",
        "andere manier",
        "keep me signed",
        "stay signed",
        "ingelogd blijven",
        "remember me",
        "onthoud mij",
        "create account",
        "account maken",
        "use another account",
        "ander account",
        "sign in with",
        "inloggen met",
        "wrong password",
        "onjuist wachtwoord",
        "incorrect",
        "characters",
        "tekens",
        "reset password",
        "wachtwoord opnieuw",
        "privacy",
        "voorwaarden",
    ];
    if UI_SUBSTR.iter().any(|s| l.contains(s)) {
        return true;
    }
    // Reject obvious email addresses like "name@gmail.com" (account chip above password box)
    if let Some(at) = l.find('@') {
        if l[at + 1..].contains('.') && !l.contains(' ') {
            return true;
        }
    }
    false
}

/// Detects visibly printed plaintext passwords inside OCR line groups using three spatial patterns:
/// 1. Directly below a password field label (e.g. Google/Microsoft `Enter your password` -> `Testen123`)
/// 2. Directly above a `Show password` / `Wachtwoord tonen` visibility toggle
/// 3. Inline to the right of a `Password:` / `Wachtwoord:` label on the same row
fn detect_visible_password_rects_from_groups(
    groups: &[OcrGroup],
    img_w: f32,
    img_h: f32,
    existing_blurs: &[NormRect],
) -> Vec<NormRect> {
    if img_w < 16.0 || img_h < 16.0 || groups.is_empty() {
        return Vec::new();
    }

    let mut matched_indices: Vec<usize> = Vec::new();
    let mut push_idx = |idx: usize| {
        if !matched_indices.contains(&idx) {
            matched_indices.push(idx);
        }
    };

    // Pattern A & C: Relative to each password field label
    for (li, lbl) in groups.iter().enumerate() {
        if !is_password_field_ocr_label(&lbl.text) {
            continue;
        }
        let lh = lbl.height().max(8.0);

        // Pattern A: Stacked below label (e.g. Material/Google/Microsoft floating or top-aligned label)
        let mut best_below: Option<(f32, usize)> = None;
        for (ci, cand) in groups.iter().enumerate() {
            if ci == li || is_non_password_ui_text(&cand.text) {
                continue;
            }
            let dy_top = cand.min_y - lbl.min_y;
            let dy_gap = cand.min_y - lbl.max_y;
            if dy_top < lh * 0.45 || dy_top > lh * 4.5 || dy_gap < -lh * 0.35 || dy_gap > lh * 3.5 {
                continue;
            }
            if cand.min_x < lbl.min_x - lh * 3.5 || cand.min_x > lbl.max_x + lh * 4.0 {
                continue;
            }
            let score = dy_top + (cand.min_x - lbl.min_x).abs() * 0.25;
            if best_below.is_none_or(|(bs, _)| score < bs) {
                best_below = Some((score, ci));
            }
        }
        if let Some((_, ci)) = best_below {
            push_idx(ci);
            continue;
        }

        // Pattern C: Inline to the right of the password label (`Password:  Secret123`)
        let mut best_right: Option<(f32, usize)> = None;
        for (ci, cand) in groups.iter().enumerate() {
            if ci == li || is_non_password_ui_text(&cand.text) {
                continue;
            }
            let row_tol = lh.max(cand.height()) * 0.9;
            if (cand.center_y() - lbl.center_y()).abs() > row_tol {
                continue;
            }
            let dx = cand.min_x - lbl.max_x;
            if dx < -lh * 0.4 || dx > lh * 14.0 {
                continue;
            }
            if best_right.is_none_or(|(bd, _)| dx < bd) {
                best_right = Some((dx, ci));
            }
        }
        if let Some((_, ci)) = best_right {
            push_idx(ci);
        }
    }

    // Pattern B: Directly above a "Show password" / "Wachtwoord tonen" toggle
    for (ti, tog) in groups.iter().enumerate() {
        if !is_show_password_ocr_label(&tog.text) {
            continue;
        }
        let th = tog.height().max(8.0);
        let mut best_above: Option<(f32, usize)> = None;
        for (ci, cand) in groups.iter().enumerate() {
            if ci == ti || is_non_password_ui_text(&cand.text) {
                continue;
            }
            let gap = tog.min_y - cand.max_y;
            if cand.center_y() >= tog.min_y || gap < -th * 0.25 || gap > th * 3.8 {
                continue;
            }
            if cand.min_x < tog.min_x - th * 5.0 || cand.min_x > tog.max_x + th * 3.0 {
                continue;
            }
            let score = gap.max(0.0) + (cand.min_x - tog.min_x).abs() * 0.15;
            if best_above.is_none_or(|(bs, _)| score < bs) {
                best_above = Some((score, ci));
            }
        }
        if let Some((_, ci)) = best_above {
            push_idx(ci);
        }
    }

    // Expand each matched password group to include closely-adjacent same-line siblings
    // (in case a password with spaces/symbols got split into 2 adjacent OCR groups) and pad cleanly!
    let mut out = Vec::new();
    for idx in matched_indices {
        let base = &groups[idx];
        let bh = base.height().max(8.0);
        let mut min_x = base.min_x;
        let mut min_y = base.min_y;
        let mut max_x = base.max_x;
        let mut max_y = base.max_y;
        for (oi, other) in groups.iter().enumerate() {
            if oi == idx || is_non_password_ui_text(&other.text) {
                continue;
            }
            if (other.center_y() - base.center_y()).abs() <= bh * 0.55
                && other.min_x >= max_x - bh * 0.5
                && other.min_x <= max_x + bh * 2.5
            {
                min_x = min_x.min(other.min_x);
                min_y = min_y.min(other.min_y);
                max_x = max_x.max(other.max_x);
                max_y = max_y.max(other.max_y);
            }
        }
        let w_px = (max_x - min_x).max(8.0);
        let h_px = (max_y - min_y).max(8.0);
        let pad_x = (w_px * 0.18).max(h_px * 0.9).max(14.0);
        let pad_y = (h_px * 0.45).max(8.0);
        if let Some(nr) = NormRect::from_pixels(
            (min_x - pad_x).floor() as i32,
            (min_y - pad_y).floor() as i32,
            (w_px + pad_x * 2.0).ceil() as i32,
            (h_px + pad_y * 2.0).ceil() as i32,
            img_w.round() as u32,
            img_h.round() as u32,
        ) {
            if !is_covered_by_blur(&nr, existing_blurs) {
                merge_blur_rects(&mut out, &[nr]);
            }
        }
    }
    out
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;
    use crate::model::{BrandingConfig, CropMode, StepKind, UiElementInfo};
    use crate::render::{draw_filled_rect, draw_text_rgba, FontSet};
    use chrono::Local;
    use image::Rgba;

    #[test]
    fn local_windows_ocr_reads_rendered_button_label() {
        let fonts = FontSet::load();
        let mut img = RgbaImage::from_pixel(640, 320, Rgba([248, 249, 250, 255]));
        draw_filled_rect(&mut img, 210, 130, 220, 52, Rgba([37, 99, 235, 255]));
        draw_text_rgba(
            &mut img,
            &fonts,
            true,
            24.0,
            262,
            144,
            "Opslaan",
            Rgba([255, 255, 255, 255]),
        );

        let step = Step {
            id: "test".to_string(),
            kind: StepKind::LeftClick,
            title: "Klik op het gemarkeerde punt".to_string(),
            description: String::new(),
            tip: String::new(),
            timestamp: Local::now(),
            screenshot_file: None,
            image_width: 640,
            image_height: 320,
            click_pos: Some((310.0 / 640.0, 156.0 / 320.0)),
            drag_to_pos: None,
            ui_info: UiElementInfo {
                app_name: "FactuurPortaal".to_string(),
                ..Default::default()
            },
            typed_text: None,
            clipboard_text: None,
            mask_typed_text: false,
            crop_mode: CropMode::SmartZoom,
            zoom_level: 1.5,
            show_click_indicator: true,
            show_field_highlight: Some(false),
            highlight_rects: vec![],
            blur_rects: vec![],
            duration_secs: 4.0,
            flagged_misclick: false,
            check_note: String::new(),
        };
        let _ = BrandingConfig::default();

        match recognize_clicked_button_local(&img, &step) {
            Ok(res) => {
                assert!(
                    res.detected_label.to_lowercase().contains("opslaan"),
                    "Expected 'Opslaan', got '{}'",
                    res.detected_label
                );
                assert!(res.detected_rect.is_some());
            }
            Err(e) => {
                assert!(
                    e.contains("taalpakket") || e.contains("niet beschikbaar"),
                    "Unexpected OCR error: {e}"
                );
            }
        }
    }

    #[test]
    fn screenshot_checker_detects_duplicates_empty_clicks_and_privacy_iban() {
        let tmp = std::env::temp_dir().join("guideslide-test-ocr-check");
        let _ = std::fs::remove_dir_all(&tmp);
        std::fs::create_dir_all(tmp.join("screenshots")).unwrap();

        let fonts = FontSet::load();
        let w = 960u32;
        let h = 540u32;

        // Shot 1: Header + Button "Opslaan" + unblurred IBAN
        let mut img1 = RgbaImage::from_pixel(w, h, Rgba([248, 249, 250, 255]));
        draw_filled_rect(&mut img1, 0, 0, w as i32, 64, Rgba([15, 23, 42, 255]));
        draw_text_rgba(&mut img1, &fonts, true, 26.0, 28, 18, "FactuurPortaal Overzicht", Rgba([255, 255, 255, 255]));
        draw_filled_rect(&mut img1, 320, 210, 200, 52, Rgba([37, 99, 235, 255]));
        draw_text_rgba(&mut img1, &fonts, true, 24.0, 368, 224, "Opslaan", Rgba([255, 255, 255, 255]));
        draw_text_rgba(&mut img1, &fonts, false, 20.0, 40, 450, "IBAN: NL91 ABNA 0417 1643 00", Rgba([30, 41, 59, 255]));
        img1.save(tmp.join("screenshots/s1.png")).unwrap();
        // Shot 2: exact duplicate of Shot 1
        img1.save(tmp.join("screenshots/s2.png")).unwrap();
        // Shot 3: different screen, click on huge blank white space
        let mut img3 = RgbaImage::from_pixel(w, h, Rgba([255, 255, 255, 255]));
        draw_filled_rect(&mut img3, 0, 0, w as i32, 64, Rgba([5, 150, 105, 255]));
        draw_text_rgba(&mut img3, &fonts, true, 26.0, 28, 18, "Bevestiging", Rgba([255, 255, 255, 255]));
        img3.save(tmp.join("screenshots/s3.png")).unwrap();

        let mut proj = Project::new("Test", BrandingConfig::default());
        let make_step = |file: &str, cx: f32, cy: f32| Step {
            id: file.to_string(),
            kind: StepKind::LeftClick,
            title: "Klik op het gemarkeerde punt".to_string(),
            description: String::new(),
            tip: String::new(),
            timestamp: Local::now(),
            screenshot_file: Some(file.to_string()),
            image_width: w,
            image_height: h,
            click_pos: Some((cx, cy)),
            drag_to_pos: None,
            ui_info: UiElementInfo::default(),
            typed_text: None,
            clipboard_text: None,
            mask_typed_text: false,
            crop_mode: CropMode::SmartZoom,
            zoom_level: 1.5,
            show_click_indicator: true,
            show_field_highlight: Some(false),
            highlight_rects: vec![],
            blur_rects: vec![],
            duration_secs: 4.0,
            flagged_misclick: false,
            check_note: String::new(),
        };
        proj.steps = vec![
            make_step("screenshots/s1.png", 420.0 / w as f32, 236.0 / h as f32),
            make_step("screenshots/s2.png", 420.0 / w as f32, 236.0 / h as f32),
            make_step("screenshots/s3.png", 0.5, 0.72),
        ];

        let analyses = analyze_project_screenshots(&proj, &tmp, |_, _| {}, || false);
        assert_eq!(analyses.len(), 3);
        assert!(analyses[0].photo_checked);
        assert!(analyses[1].same_as_previous_screen, "Shot 2 must be flagged as identical screen");
        assert!(analyses[1].should_flag);
        assert!(analyses[2].click_on_empty_space, "Shot 3 click on blank white area must be flagged");
        assert!(analyses[2].should_flag);
        if analyses[0].ocr_available {
            assert!(
                analyses[0]
                    .clicked_label
                    .as_deref()
                    .unwrap_or("")
                    .to_lowercase()
                    .contains("opslaan"),
                "Expected OCR clicked_label 'Opslaan', got {:?}",
                analyses[0].clicked_label
            );
            assert!(
                analyses[0].sensitive_hits.iter().any(|h| h.contains("IBAN")),
                "Expected unblurred IBAN privacy hit, got {:?}",
                analyses[0].sensitive_hits
            );
        }

        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn cleans_noisy_uia_and_detects_iban_email() {
        assert!(is_weak_or_noisy_ui_label("Page 2 content"));
        assert!(is_weak_or_noisy_ui_label("Hyves Hyves hyves.nl"));
        assert!(is_weak_or_noisy_ui_label("https://deadline.com/2026/news-item"));
        assert_eq!(clean_ui_label("Hyves Hyves hyves.nl"), "Hyves");
        assert!(contains_iban("Rekening NL91 ABNA 0417 1643 00 t.n.v."));
        assert!(!contains_iban("Ordernummer NL2026001234567890"));
        assert!(contains_personal_email("Contact: jan.jansen@bedrijf.nl."));
        assert!(!contains_personal_email("Vul in: voorbeeld@bedrijf.nl"));
        // UTF-8 safety test with Dutch accented characters at byte 6
        assert!(ocr_contains_typed_text("Welkom in België bij het café", "België"));
        assert!(!ocr_contains_typed_text("Geen overeenkomst", "café-speciële"));
    }

    #[cfg(windows)]
    #[test]
    fn quick_ocr_label_at_recovers_github_repo_link_and_ignores_blank_bg() {
        let fonts = crate::render::FontSet::load();
        if fonts.pick(false).is_none() {
            return;
        }
        let mut shot = RgbaImage::from_pixel(1280, 720, Rgba([13, 17, 23, 255]));
        // Draw crisp GitHub-style repo link on dark canvas (just like the user's PDF STAP 6/7!)
        crate::render::draw_text_rgba(
            &mut shot,
            &fonts,
            true,
            24.0,
            240,
            300,
            "chendo24/goy-android",
            Rgba([88, 166, 255, 255]),
        );

        let t0 = std::time::Instant::now();
        let hit = quick_ocr_label_at(&shot, 340.0 / 1280.0, 312.0 / 720.0, None);
        let ms = t0.elapsed().as_millis();
        eprintln!("[quick_ocr_label_at] result={hit:?} in {ms}ms");
        if let Some((lbl, rect)) = hit {
            assert!(
                lbl.to_ascii_lowercase().contains("goy") || lbl.to_ascii_lowercase().contains("chendo"),
                "Expected GitHub repo link text, got '{lbl}'"
            );
            assert!(rect.is_some(), "Expected bounding rect around OCR hit");
        }

        // Clicking blank background far away from text MUST return None (no phantom label!)
        let blank = quick_ocr_label_at(&shot, 0.85, 0.85, None);
        assert!(blank.is_none(), "Blank background must not invent a label, got {blank:?}");

        // Exact Slide 7 regression test:
        // Background Edge window shows "Rust (Word, PDF, PowerPoint, MP4," 12px ABOVE File Explorer's
        // top border (y=280..650), and the user clicks Explorer's red `×` icon at y=296!
        let mut s7 = RgbaImage::from_pixel(1280, 720, Rgba([13, 17, 23, 255]));
        crate::render::draw_text_rgba(
            &mut s7,
            &fonts,
            false,
            18.0,
            520,
            252,
            "Rust (Word, PDF, PowerPoint, MP4,",
            Rgba([220, 226, 234, 255]),
        );
        let explorer_wr = NormRect::from_pixels(200, 280, 520, 370, 1280, 720);
        // Click on Explorer's top-right red `×` button at (700, 296)
        let clipped = quick_ocr_label_at(&s7, 700.0 / 1280.0, 296.0 / 720.0, explorer_wr);
        assert!(
            clipped.is_none(),
            "Window-clipped OCR must NEVER read Edge paragraph text above Explorer! got {clipped:?}"
        );
        // Even WITHOUT window clipping, truncated comma-list prose must be rejected!
        assert!(looks_like_truncated_prose_label("Rust (Word, PDF, PowerPoint, MP4,"));
        assert!(!looks_like_truncated_prose_label("chendo24/goy-android"));
        assert!(!looks_like_truncated_prose_label("Extract All"));
    }

    #[test]
    fn gibberish_ocr_and_context_aware_label_filters_preserve_edge_and_reject_c_qi() {
        assert!(is_gibberish_or_icon_ocr("C QI"));
        assert!(is_gibberish_or_icon_ocr("X Q"));
        assert!(is_gibberish_or_icon_ocr("<>"));
        assert!(!is_gibberish_or_icon_ocr("Microsoft Edge"));
        assert!(!is_gibberish_or_icon_ocr("Opslaan"));
        assert!(!is_gibberish_or_icon_ocr("OK"));
        assert!(!is_gibberish_or_icon_ocr("Extract All..."));

        // Taskbar/Desktop icon clicks MUST keep app names like "Microsoft Edge"
        assert!(!is_weak_or_noisy_ui_label_in_context("Microsoft Edge", "Button", "Taakbalk"));
        assert!(!is_weak_or_noisy_ui_label_in_context("Microsoft Edge", "Button", "Taskbar"));
        assert!(!is_weak_or_noisy_ui_label_in_context("Google Chrome", "ListItem", "Bureaublad"));
        assert!(!is_weak_or_noisy_ui_label_in_context("Factuur.pdf", "ListItem", "Windows Verkenner"));
        // Container panes inside the browser still get filtered as weak
        assert!(is_weak_or_noisy_ui_label_in_context("Microsoft Edge", "Pane", "Microsoft Edge"));
    }

    #[test]
    fn ocr_visible_password_detector_blurs_revealed_google_signin_password_and_spares_ui() {
        // Exact geometric replica of the user's Dia 10 ("Klik op 'Next'") Google Sign-In screen
        // where "[x] Show password" revealed "Testen123" in plain text!
        let groups = vec![
            OcrGroup {
                text: "Enter your password".to_string(),
                min_x: 420.0,
                min_y: 260.0,
                max_x: 560.0,
                max_y: 276.0,
                words: vec![],
            },
            OcrGroup {
                text: "Testen123".to_string(),
                min_x: 424.0,
                min_y: 294.0,
                max_x: 520.0,
                max_y: 314.0,
                words: vec![],
            },
            OcrGroup {
                text: "Show password".to_string(),
                min_x: 446.0,
                min_y: 344.0,
                max_x: 556.0,
                max_y: 362.0,
                words: vec![],
            },
            OcrGroup {
                text: "Try another way".to_string(),
                min_x: 680.0,
                min_y: 420.0,
                max_x: 790.0,
                max_y: 438.0,
                words: vec![],
            },
            OcrGroup {
                text: "Next".to_string(),
                min_x: 840.0,
                min_y: 420.0,
                max_x: 880.0,
                max_y: 438.0,
                words: vec![],
            },
        ];

        let rects = detect_visible_password_rects_from_groups(&groups, 1280.0, 720.0, &[]);
        assert_eq!(
            rects.len(),
            1,
            "Should detect exactly 1 visible password blur box, got {rects:?}"
        );
        let r = rects[0];
        // Must cover "Testen123" (424..520, 294..314 on 1280x720)
        assert!(r.x <= 424.0 / 1280.0 && r.x + r.w >= 520.0 / 1280.0);
        assert!(r.y <= 294.0 / 720.0 && r.y + r.h >= 314.0 / 720.0);
        // Must NOT blur the "Next" button (840..880, 420..438)
        assert!(r.x + r.w < 800.0 / 1280.0 && r.y + r.h < 400.0 / 720.0);

        // If already covered by an existing blur box, do not duplicate!
        let again = detect_visible_password_rects_from_groups(&groups, 1280.0, 720.0, &rects);
        assert!(again.is_empty());

        // Real rendered Windows OCR end-to-end verification on a synthetic Google Sign-In screenshot!
        let fonts = FontSet::load();
        if fonts.pick(false).is_some() {
            let mut img = RgbaImage::from_pixel(1280, 720, Rgba([255, 255, 255, 255]));
            draw_text_rgba(&mut img, &fonts, false, 18.0, 420, 252, "Enter your password", Rgba([26, 115, 232, 255]));
            draw_text_rgba(&mut img, &fonts, false, 24.0, 424, 286, "Testen123", Rgba([32, 33, 36, 255]));
            draw_text_rgba(&mut img, &fonts, false, 20.0, 446, 336, "Show password", Rgba([32, 33, 36, 255]));
            draw_filled_rect(&mut img, 820, 412, 96, 40, Rgba([26, 115, 232, 255]));
            draw_text_rgba(&mut img, &fonts, true, 20.0, 848, 422, "Next", Rgba([255, 255, 255, 255]));
            if let Ok(eng) = create_ocr_engine() {
                if let Ok(ocr_groups) = run_ocr_groups(&eng, &img) {
                    let live_rects =
                        detect_visible_password_rects_from_groups(&ocr_groups, 1280.0, 720.0, &[]);
                    assert!(
                        !live_rects.is_empty(),
                        "Live Windows OCR should auto-detect 'Testen123' in Google Sign-In layout; groups={ocr_groups:?}"
                    );
                }
            }
        }
    }
}
