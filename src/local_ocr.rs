use crate::model::{NormRect, Step};
use image::{imageops, RgbaImage};

#[derive(Debug, Clone)]
pub struct LocalOcrButtonResult {
    pub detected_label: String,
    pub detected_rect: Option<NormRect>,
    pub title: String,
    pub description: String,
    pub tip: String,
}

/// Recognizes the clicked UI button/label 100% locally using Windows' built-in signed
/// `Windows.Media.Ocr.OcrEngine` (0 MB download, ~30 ms, zero cloud APIs, never blocked by
/// Windows Smart App Control).
#[cfg(windows)]
pub fn recognize_clicked_button_local(
    shot: &RgbaImage,
    step: &Step,
) -> Result<LocalOcrButtonResult, String> {
    use windows::Globalization::Language;
    use windows::Graphics::Imaging::{BitmapPixelFormat, SoftwareBitmap};
    use windows::Media::Ocr::OcrEngine;
    use windows::Security::Cryptography::CryptographicBuffer;
    use windows::core::HSTRING;

    let (img_w, img_h) = shot.dimensions();
    if img_w < 8 || img_h < 8 {
        return Err("Screenshot is te klein voor lokale tekstherkenning.".to_string());
    }

    let (cx_norm, cy_norm) = step.click_pos.unwrap_or((0.5, 0.5));
    let cx_px = (cx_norm * img_w as f32).round() as i32;
    let cy_px = (cy_norm * img_h as f32).round() as i32;

    // Focus crop around the click point so Windows OCR is razor-fast and hyper-accurate
    let crop_w = 520i32.min(img_w as i32);
    let crop_h = 260i32.min(img_h as i32);
    let x0 = (cx_px - crop_w / 2).clamp(0, (img_w as i32 - crop_w).max(0)) as u32;
    let y0 = (cy_px - crop_h / 2).clamp(0, (img_h as i32 - crop_h).max(0)) as u32;
    let cw = crop_w as u32;
    let ch = crop_h as u32;

    let cropped = imageops::crop_imm(shot, x0, y0, cw, ch).to_image();
    // Upscale 2x so small 11-13px Windows UI labels read cleanly
    let scale = 2u32;
    let up = imageops::resize(
        &cropped,
        cw * scale,
        ch * scale,
        imageops::FilterType::CatmullRom,
    );
    let (up_w, up_h) = up.dimensions();

    // Windows.Media.Ocr requires BGRA8 (premultiplied)
    let mut bgra = up.into_raw();
    for px in bgra.chunks_exact_mut(4) {
        px.swap(0, 2);
        px[3] = 255;
    }

    let buffer = CryptographicBuffer::CreateFromByteArray(&bgra)
        .map_err(|_| "Kon de afbeelding niet klaarmaken voor tekstherkenning.".to_string())?;
    let bitmap = SoftwareBitmap::CreateCopyFromBuffer(
        &buffer,
        BitmapPixelFormat::Bgra8,
        up_w as i32,
        up_h as i32,
    )
    .map_err(|_| "Kon de afbeelding niet klaarmaken voor tekstherkenning.".to_string())?;

    let engine = OcrEngine::TryCreateFromUserProfileLanguages()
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
        })?;

    let ocr_res = engine
        .RecognizeAsync(&bitmap)
        .map_err(|_| "Tekstherkenning starten is niet gelukt.".to_string())?
        .get()
        .map_err(|_| "Tekstherkenning is niet gelukt.".to_string())?;

    let click_in_up_x = (cx_px as f32 - x0 as f32) * scale as f32;
    let click_in_up_y = (cy_px as f32 - y0 as f32) * scale as f32;

    struct Candidate {
        text: String,
        dist: f32,
        contains_click: bool,
        min_x: f32,
        min_y: f32,
        max_x: f32,
        max_y: f32,
    }

    let mut best: Option<Candidate> = None;

    if let Ok(lines) = ocr_res.Lines() {
        let line_count = lines.Size().unwrap_or(0);
        for li in 0..line_count {
            let Ok(line) = lines.GetAt(li) else { continue };
            let Ok(words) = line.Words() else { continue };
            let word_count = words.Size().unwrap_or(0);
            if word_count == 0 {
                continue;
            }

            // Collect word rects so we can cluster adjacent button words (e.g. "+ Nieuwe factuur")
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

            // Group words separated by small horizontal gaps (< 2.2 * line height) into discrete UI labels
            let mut groups: Vec<Vec<(String, f32, f32, f32, f32)>> = Vec::new();
            for item in word_items {
                if let Some(last_group) = groups.last_mut() {
                    let prev = last_group.last().unwrap();
                    let gap = item.1 - prev.3;
                    let avg_h = ((prev.4 - prev.2) + (item.4 - item.2)) * 0.5;
                    if gap >= -avg_h * 0.5 && gap <= avg_h * 2.2 {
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

                // Pad box slightly for typical button padding around text
                let pad_x = 18.0 * scale as f32;
                let pad_y = 10.0 * scale as f32;
                let contains = click_in_up_x >= (min_x - pad_x)
                    && click_in_up_x <= (max_x + pad_x)
                    && click_in_up_y >= (min_y - pad_y)
                    && click_in_up_y <= (max_y + pad_y);

                let dx = if click_in_up_x < min_x {
                    min_x - click_in_up_x
                } else if click_in_up_x > max_x {
                    click_in_up_x - max_x
                } else {
                    0.0
                };
                let dy = if click_in_up_y < min_y {
                    min_y - click_in_up_y
                } else if click_in_up_y > max_y {
                    click_in_up_y - max_y
                } else {
                    0.0
                };
                // Weight vertical distance slightly heavier so labels on the same row win
                let dist = (dx * dx + (dy * 1.45) * (dy * 1.45)).sqrt();

                let cand = Candidate {
                    text: cleaned,
                    dist,
                    contains_click: contains,
                    min_x,
                    min_y,
                    max_x,
                    max_y,
                };

                let is_better = match &best {
                    None => true,
                    Some(prev) => {
                        if cand.contains_click && !prev.contains_click {
                            true
                        } else if !cand.contains_click && prev.contains_click {
                            false
                        } else {
                            cand.dist < prev.dist
                        }
                    }
                };
                if is_better {
                    best = Some(cand);
                }
            }
        }
    }

    let Some(chosen) = best.filter(|c| c.contains_click || c.dist < 140.0 * scale as f32) else {
        return Err(
            "Geen leesbare tekst gevonden op of naast het klikpunt. Verplaats eventueel het klikpunt direct op het tekstlabel van de knop."
                .to_string(),
        );
    };

    // Map detected OCR bounding box back to full screenshot normalized coordinates with light button padding
    let pad_orig_x = 8.0;
    let pad_orig_y = 6.0;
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
    let (title, description) = Step::build_auto_text_nl(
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
    Err("Windows OCR is alleen beschikbaar op Windows.".to_string())
}

fn clean_ocr_label(raw: &str) -> String {
    let trimmed = raw
        .trim()
        .trim_matches(|c: char| matches!(c, '|' | '[' | ']' | '{' | '}' | '`' | '~'));
    let collapsed = trimmed.split_whitespace().collect::<Vec<_>>().join(" ");
    if collapsed.chars().count() < 2 {
        return String::new();
    }
    collapsed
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
            ui_info: UiElementInfo {
                app_name: "FactuurPortaal".to_string(),
                ..Default::default()
            },
            typed_text: None,
            mask_typed_text: false,
            crop_mode: CropMode::SmartZoom,
            zoom_level: 1.5,
            show_click_indicator: true,
            show_element_highlight: false,
            blur_rects: vec![],
            duration_secs: 4.0,
            flagged_misclick: false,
        };
        let _ = BrandingConfig::default();

        // On desktop Windows with a language pack installed, OCR reads "Opslaan".
        // On minimal headless CI servers without OCR packs, tolerate graceful unavailable error.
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
}
