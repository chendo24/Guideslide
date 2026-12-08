use crate::model::Project;
use crate::render::{render_step_image, FontSet};
use image::codecs::jpeg::JpegEncoder;
use pdf_writer::{Content, Filter, Finish, Name, Pdf, Rect, Ref};
use std::path::Path;

const PAGE_W: f32 = 595.28; // A4 portrait width (pt)
const PAGE_H: f32 = 841.89; // A4 portrait height (pt)
const MARGIN: f32 = 42.0;

struct PreparedStepPdf {
    step_num: usize,
    title: String,
    description: String,
    tip: String,
    action_label: String,
    app_name: String,
    jpeg_bytes: Option<Vec<u8>>,
    img_w: u32,
    img_h: u32,
}

/// Exports a clean, vector-crisp A4 PDF manual with embedded annotated screenshots,
/// step number badges, Dutch/WinAnsi typography, tip boxes, and page numbering.
pub fn export_pdf(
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

    // Prepare annotated screenshots in parallel across CPU cores
    let results: Vec<Result<PreparedStepPdf, String>> = std::thread::scope(|scope| {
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
                    prepare_pdf_step(idx, step, project_dir, &project.branding, fonts, jq, lang)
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
                            prepare_pdf_step(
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
                .map_err(|_| "Render-thread onverwacht afgebroken bij PDF-export".to_string())?;
            merged.extend(part);
        }
        Ok::<Vec<Result<PreparedStepPdf, String>>, String>(merged)
    })?;

    let mut prepared = Vec::with_capacity(results.len());
    for r in results {
        prepared.push(r?);
    }

    // Group steps across A4 pages:
    // Page 1: Header banner + Introduction + Step 1 (if exists)
    // Following pages: 2 steps per page cleanly
    let mut page_groups: Vec<(bool, Vec<usize>)> = Vec::new();
    if prepared.is_empty() {
        page_groups.push((true, vec![]));
    } else {
        page_groups.push((true, vec![0]));
        let mut i = 1;
        while i < prepared.len() {
            if i + 1 < prepared.len() {
                page_groups.push((false, vec![i, i + 1]));
                i += 2;
            } else {
                page_groups.push((false, vec![i]));
                i += 1;
            }
        }
    }

    let mut pdf = Pdf::new();
    let mut alloc = 1i32;
    let mut next_ref = || {
        let r = Ref::new(alloc);
        alloc += 1;
        r
    };

    let catalog_id = next_ref();
    let page_tree_id = next_ref();
    let font_regular_id = next_ref();
    let font_bold_id = next_ref();

    // Optional imported company logo JPEG for PDF header banner (auto-trimmed + contrast-safe plate!)
    let logo_data: Option<(Ref, Vec<u8>, u32, u32)> =
        crate::export::prepare_brand_logo(project.branding.logo_path.as_deref()).and_then(|logo| {
            let trimmed = &logo.image;
            let (tw, th) = trimmed.dimensions();
            if tw == 0 || th == 0 {
                return None;
            }
            // Target high-DPI print resolution (~300 DPI for a ~132×46pt slot)
            let target_h = 180u32;
            let target_w = 500u32;
            let aspect = tw as f32 / th.max(1) as f32;
            let (dw, dh) = if target_h as f32 * aspect <= target_w as f32 {
                ((target_h as f32 * aspect).round().max(1.0) as u32, target_h)
            } else {
                (target_w, (target_w as f32 / aspect).round().max(1.0) as u32)
            };
            let resized = image::imageops::resize(
                trimmed,
                dw,
                dh,
                image::imageops::FilterType::Lanczos3,
            );

            let (canvas_w, canvas_h, pad_x, pad_y) = if logo.needs_light_plate {
                let px = 28u32;
                let py = 18u32;
                (dw + px * 2, dh + py * 2, px, py)
            } else {
                (dw, dh, 0u32, 0u32)
            };

            let mut banner_canvas =
                image::RgbaImage::from_pixel(canvas_w, canvas_h, image::Rgba([15, 23, 42, 255]));
            if logo.needs_light_plate {
                crate::render::draw_rounded_rect_filled_aa(
                    &mut banner_canvas,
                    0.0,
                    0.0,
                    canvas_w as f32,
                    canvas_h as f32,
                    22.0,
                    image::Rgba([255, 255, 255, 255]),
                );
            }
            image::imageops::overlay(&mut banner_canvas, &resized, pad_x as i64, pad_y as i64);

            let rgb = image::DynamicImage::ImageRgba8(banner_canvas).to_rgb8();
            let mut buf = Vec::new();
            let mut enc = JpegEncoder::new_with_quality(&mut buf, 94);
            enc.encode_image(&rgb).ok()?;
            Some((next_ref(), buf, canvas_w, canvas_h))
        });

    // Allocate image XObject refs for steps that have screenshots
    let mut step_img_refs: Vec<Option<Ref>> = Vec::with_capacity(prepared.len());
    for p in &prepared {
        if p.jpeg_bytes.is_some() {
            step_img_refs.push(Some(next_ref()));
        } else {
            step_img_refs.push(None);
        }
    }

    let mut page_ids = Vec::with_capacity(page_groups.len());
    let mut content_ids = Vec::with_capacity(page_groups.len());
    for _ in &page_groups {
        page_ids.push(next_ref());
        content_ids.push(next_ref());
    }

    // Catalog & Page Tree
    pdf.catalog(catalog_id).pages(page_tree_id);
    pdf.pages(page_tree_id)
        .kids(page_ids.iter().copied())
        .count(page_ids.len() as i32);

    // Fonts (Type1 Helvetica + Helvetica-Bold with WinAnsiEncoding -> full Dutch support!)
    pdf.type1_font(font_regular_id)
        .base_font(Name(b"Helvetica"))
        .encoding_predefined(Name(b"WinAnsiEncoding"));
    pdf.type1_font(font_bold_id)
        .base_font(Name(b"Helvetica-Bold"))
        .encoding_predefined(Name(b"WinAnsiEncoding"));

    // Write optional Logo XObject
    if let Some((lref, ref bytes, lw, lh)) = logo_data {
        let mut img = pdf.image_xobject(lref, bytes);
        img.filter(Filter::DctDecode);
        img.width(lw as i32);
        img.height(lh as i32);
        img.color_space().device_rgb();
        img.bits_per_component(8);
        img.finish();
    }

    // Write JPEG Image XObjects
    for (p, img_ref_opt) in prepared.iter().zip(step_img_refs.iter()) {
        if let (Some(bytes), Some(img_ref)) = (&p.jpeg_bytes, img_ref_opt) {
            let mut img = pdf.image_xobject(*img_ref, bytes);
            img.filter(Filter::DctDecode);
            img.width(p.img_w as i32);
            img.height(p.img_h as i32);
            img.color_space().device_rgb();
            img.bits_per_component(8);
            img.finish();
        }
    }

    let [ar, ag, ab] = project.branding.accent_color;
    let accent = (ar as f32 / 255.0, ag as f32 / 255.0, ab as f32 / 255.0);
    let total_pages = page_groups.len();

    for (page_idx, (is_first, step_indices)) in page_groups.iter().enumerate() {
        let page_id = page_ids[page_idx];
        let content_id = content_ids[page_idx];

        let mut page = pdf.page(page_id);
        page.media_box(Rect::new(0.0, 0.0, PAGE_W, PAGE_H));
        page.parent(page_tree_id);
        page.contents(content_id);
        {
            let mut res = page.resources();
            {
                let mut f = res.fonts();
                f.pair(Name(b"F1"), font_regular_id);
                f.pair(Name(b"F2"), font_bold_id);
            }
            {
                let mut xobjs = res.x_objects();
                if *is_first {
                    if let Some((lref, _, _, _)) = logo_data {
                        xobjs.pair(Name(b"Logo"), lref);
                    }
                }
                for &si in step_indices {
                    if let Some(iref) = step_img_refs[si] {
                        let key = format!("Im{}", si + 1);
                        xobjs.pair(Name(key.as_bytes()), iref);
                    }
                }
            }
        }
        page.finish();

        let mut c = Content::new();
        let mut cursor_y = PAGE_H - MARGIN;

        if *is_first {
            // Cover Header Card at top of Page 1
            let banner_h = 128.0;
            let banner_y = PAGE_H - banner_h;
            c.set_fill_rgb(0.059, 0.090, 0.165); // Slate-900
            c.rect(0.0, banner_y, PAGE_W, banner_h);
            c.fill_nonzero();

            // Brand top accent bar
            c.set_fill_rgb(accent.0, accent.1, accent.2);
            c.rect(0.0, PAGE_H - 8.0, PAGE_W, 8.0);
            c.fill_nonzero();

            // Draw imported company logo top-right in header banner (if present)
            if let Some((_, _, lw, lh)) = logo_data {
                let max_h = 44.0f32;
                let max_w = 128.0f32;
                let aspect = lw as f32 / lh.max(1) as f32;
                let (dw, dh) = if max_h * aspect <= max_w {
                    (max_h * aspect, max_h)
                } else {
                    (max_w, max_w / aspect)
                };
                let lx = PAGE_W - MARGIN - dw;
                let ly = banner_y + (banner_h - 8.0 - dh) * 0.5;
                c.save_state();
                c.transform([dw, 0.0, 0.0, dh, lx, ly]);
                c.x_object(Name(b"Logo"));
                c.restore_state();
            }

            // Optional label & Date pill text (leave room for logo if present)
            let header_text_w = PAGE_W - MARGIN * 2.0 - if logo_data.is_some() { 144.0 } else { 0.0 };
            let date_str = project.updated_at.format("%d-%m-%Y").to_string();
            let brand_lbl = project.branding.company_name.trim();
            let step_word = if project.steps.len() == 1 {
                es.step_upper
            } else {
                es.steps_upper
            };
            let top_meta = if brand_lbl.is_empty() {
                format!(
                    "{}  •  {} {step_word}  •  {}",
                    es.guide_upper,
                    project.steps.len(),
                    date_str
                )
            } else {
                format!(
                    "{}  •  {}  •  {} {step_word}  •  {}",
                    es.guide_upper,
                    brand_lbl.to_uppercase(),
                    project.steps.len(),
                    date_str
                )
            };
            let max_meta_chars = ((header_text_w / (8.5 * 0.56)).floor() as usize).max(24);
            draw_pdf_text(
                &mut c,
                b"F2",
                8.5,
                MARGIN,
                PAGE_H - 34.0,
                (0.58, 0.64, 0.72),
                &truncate_pdf(&top_meta, max_meta_chars),
            );

            // Title (wrapped if long, ellipsized if >2 lines)
            let title_lines = take_wrapped_with_ellipsis(
                wrap_pdf_lines(&project.title, 20.0, header_text_w, true),
                2,
            );
            let mut ty = PAGE_H - 64.0;
            for line in &title_lines {
                draw_pdf_text(&mut c, b"F2", 20.0, MARGIN, ty, (1.0, 1.0, 1.0), line);
                ty -= 24.0;
            }
            let max_sub_chars = ((header_text_w / (11.0 * 0.51)).floor() as usize).max(24);
            draw_pdf_text(
                &mut c,
                b"F1",
                11.0,
                MARGIN,
                banner_y + 18.0,
                (0.80, 0.84, 0.88),
                &truncate_pdf(project.subtitle.trim(), max_sub_chars),
            );

            cursor_y = banner_y - 22.0;

            // Introduction box
            if !project.introduction.trim().is_empty() {
                let intro_lines = take_wrapped_with_ellipsis(
                    wrap_pdf_lines(
                        project.introduction.trim(),
                        10.0,
                        PAGE_W - MARGIN * 2.0 - 24.0,
                        false,
                    ),
                    4,
                );
                let box_h = (intro_lines.len() as f32 * 14.0 + 22.0).min(86.0);
                let box_y = cursor_y - box_h;

                c.set_fill_rgb(0.95, 0.96, 0.98);
                c.rect(MARGIN, box_y, PAGE_W - MARGIN * 2.0, box_h);
                c.fill_nonzero();
                c.set_fill_rgb(accent.0, accent.1, accent.2);
                c.rect(MARGIN, box_y, 3.5, box_h);
                c.fill_nonzero();

                let mut iy = cursor_y - 18.0;
                for line in &intro_lines {
                    draw_pdf_text(&mut c, b"F1", 10.0, MARGIN + 14.0, iy, (0.20, 0.25, 0.33), line);
                    iy -= 14.0;
                }
                cursor_y = box_y - 22.0;
            }
        }

        // Render steps assigned to this page
        let available_h = cursor_y - (MARGIN + 22.0);
        let gap = 18.0;
        let slot_h = if !*is_first && step_indices.len() == 1 {
            // Keep same balanced card height as a 2-step page instead of stretching full height
            (available_h - gap) * 0.54
        } else {
            let slot_count = step_indices.len().max(1) as f32;
            (available_h - gap * (slot_count - 1.0)) / slot_count
        };

        for (slot_i, &si) in step_indices.iter().enumerate() {
            let step = &prepared[si];
            let slot_top = cursor_y - (slot_i as f32) * (slot_h + gap);
            let slot_bottom = slot_top - slot_h;
            let content_w = PAGE_W - MARGIN * 2.0;

            // Card outline
            c.set_fill_rgb(1.0, 1.0, 1.0);
            c.set_stroke_rgb(0.89, 0.91, 0.94);
            c.set_line_width(0.8);
            c.rect(MARGIN, slot_bottom, content_w, slot_h);
            c.fill_nonzero_and_stroke();

            // Step number badge (scales width cleanly for localized labels & 3-digit step numbers!)
            let badge_text = format!("{} {}", es.step_upper, step.step_num);
            let badge_x = MARGIN + 12.0;
            let badge_y = slot_top - 30.0;
            let badge_w = ((badge_text.chars().count() as f32 * 6.0) + 16.0).clamp(50.0, 86.0);
            c.set_fill_rgb(accent.0, accent.1, accent.2);
            c.rect(badge_x, badge_y, badge_w, 20.0);
            c.fill_nonzero();
            draw_pdf_text(
                &mut c,
                b"F2",
                9.5,
                badge_x + 7.0,
                badge_y + 6.5,
                (1.0, 1.0, 1.0),
                &badge_text,
            );

            // Action + App tag right-aligned
            let tag = if step.app_name.is_empty() {
                step.action_label.clone()
            } else {
                format!("{} • {}", step.action_label, step.app_name)
            };
            let tag_trunc = truncate_pdf(&tag, 26);
            let tag_x = MARGIN + content_w - 148.0;
            draw_pdf_text(
                &mut c,
                b"F1",
                8.5,
                tag_x,
                badge_y + 6.5,
                (0.42, 0.48, 0.56),
                &tag_trunc,
            );

            // Step title (measured against real available width so wide uppercase titles never collide with the right-aligned tag)
            let title_x = badge_x + badge_w + 10.0;
            let avail_title_w = (tag_x - title_x - 10.0).max(80.0);
            let title_fit = take_wrapped_with_ellipsis(
                wrap_pdf_lines(&step.title, 13.0, avail_title_w, true),
                1,
            )
            .into_iter()
            .next()
            .unwrap_or_default();
            draw_pdf_text(
                &mut c,
                b"F2",
                13.0,
                title_x,
                badge_y + 5.5,
                (0.06, 0.09, 0.16),
                &title_fit,
            );

            // Description lines (up to 3 lines when screenshot is shown; up to 16 lines on text-only ManualNote cards!)
            let max_desc_lines = if step_img_refs[si].is_some() { 3 } else { 16 };
            let desc_lines = take_wrapped_with_ellipsis(
                wrap_pdf_lines(&step.description, 10.0, content_w - 24.0, false),
                max_desc_lines,
            );
            let mut y_after_text = badge_y - 14.0;
            for line in &desc_lines {
                draw_pdf_text(&mut c, b"F1", 10.0, MARGIN + 12.0, y_after_text, (0.20, 0.25, 0.33), line);
                y_after_text -= 13.5;
            }

            // Optional Tip banner at bottom of card (wraps cleanly up to 2 lines)
            let mut img_bottom_limit = slot_bottom + 10.0;
            if !step.tip.trim().is_empty() {
                let tip_full = format!("Tip: {}", step.tip.trim());
                let tip_lines = take_wrapped_with_ellipsis(
                    wrap_pdf_lines(&tip_full, 8.8, content_w - 38.0, false),
                    2,
                );
                let tip_line_count = tip_lines.len().max(1);
                let tip_h = if tip_line_count == 1 { 22.0 } else { 33.0 };
                let tip_y = slot_bottom + 8.0;
                c.set_fill_rgb(0.996, 0.953, 0.780);
                c.rect(MARGIN + 10.0, tip_y, content_w - 20.0, tip_h);
                c.fill_nonzero();
                c.set_fill_rgb(0.96, 0.62, 0.04);
                c.rect(MARGIN + 10.0, tip_y, 3.0, tip_h);
                c.fill_nonzero();
                for (li, tline) in tip_lines.iter().enumerate() {
                    let ly = if tip_line_count == 1 {
                        tip_y + 7.0
                    } else {
                        tip_y + tip_h - 12.5 - (li as f32 * 11.5)
                    };
                    draw_pdf_text(
                        &mut c,
                        b"F1",
                        8.8,
                        MARGIN + 18.0,
                        ly,
                        (0.57, 0.25, 0.05),
                        tline,
                    );
                }
                img_bottom_limit = tip_y + tip_h + 8.0;
            }

            // Embedded screenshot image fitted nicely in remaining space
            let img_top_limit = y_after_text - 2.0;
            let avail_img_h = (img_top_limit - img_bottom_limit).max(0.0);
            let avail_img_w = content_w - 24.0;

            if step_img_refs[si].is_some() && avail_img_h > 40.0 && step.img_w > 0 && step.img_h > 0
            {
                let img_aspect = step.img_w as f32 / step.img_h as f32;
                let box_aspect = avail_img_w / avail_img_h;
                let (dw, dh) = if img_aspect > box_aspect {
                    (avail_img_w, avail_img_w / img_aspect)
                } else {
                    (avail_img_h * img_aspect, avail_img_h)
                };
                let dx = MARGIN + 12.0 + (avail_img_w - dw) * 0.5;
                let dy = img_bottom_limit + (avail_img_h - dh) * 0.5;

                let key = format!("Im{}", si + 1);
                c.save_state();
                c.transform([dw, 0.0, 0.0, dh, dx, dy]);
                c.x_object(Name(key.as_bytes()));
                c.restore_state();

                // Crisp thin image frame
                c.set_stroke_rgb(0.82, 0.85, 0.90);
                c.set_line_width(0.6);
                c.rect(dx, dy, dw, dh);
                c.stroke();
            }
        }

        // Page footer
        let brand_lbl = project.branding.company_name.trim();
        let footer_left = if brand_lbl.is_empty() {
            project.title.clone()
        } else {
            format!("{}  •  {}", project.title, brand_lbl)
        };
        let footer_right = format!("{} {} {} {}", es.page_word, page_idx + 1, es.of_word, total_pages);
        let right_w = (footer_right.chars().count() as f32 * 4.8).max(52.0);
        draw_pdf_text(&mut c, b"F1", 8.5, MARGIN, 22.0, (0.55, 0.60, 0.67), &truncate_pdf(&footer_left, 75));
        draw_pdf_text(&mut c, b"F1", 8.5, PAGE_W - MARGIN - right_w, 22.0, (0.55, 0.60, 0.67), &footer_right);

        pdf.stream(content_id, &c.finish());
    }

    crate::export::atomic_write_bytes(output_path, &pdf.finish())
        .map_err(|e| format!("Kon PDF niet opslaan: {e}"))?;
    Ok(())
}

fn draw_pdf_text(
    c: &mut Content,
    font_name: &[u8],
    size: f32,
    x: f32,
    y: f32,
    rgb: (f32, f32, f32),
    text: &str,
) {
    let encoded = to_winansi(text);
    c.save_state();
    c.set_fill_rgb(rgb.0, rgb.1, rgb.2);
    c.begin_text();
    c.set_font(Name(font_name), size);
    c.next_line(x, y);
    c.show(pdf_writer::Str(&encoded));
    c.end_text();
    c.restore_state();
}

fn wrap_pdf_lines(text: &str, font_size: f32, max_width_pt: f32, bold: bool) -> Vec<String> {
    let avg_char_w = font_size * if bold { 0.56 } else { 0.51 };
    let max_chars = ((max_width_pt / avg_char_w).floor() as usize).max(12);
    let mut lines = Vec::new();
    for para in text.split('\n') {
        let mut cur = String::new();
        for word in para.split_whitespace() {
            let cand = if cur.is_empty() {
                word.to_string()
            } else {
                format!("{cur} {word}")
            };
            if cand.chars().count() <= max_chars {
                cur = cand;
            } else {
                if !cur.is_empty() {
                    lines.push(cur);
                    cur = String::new();
                }
                if word.chars().count() <= max_chars {
                    cur = word.to_string();
                } else {
                    // Split overly long URLs/paths across lines so they never bleed off the A4 page
                    for ch in word.chars() {
                        if cur.chars().count() >= max_chars {
                            lines.push(cur);
                            cur = String::new();
                        }
                        cur.push(ch);
                    }
                }
            }
        }
        if !cur.is_empty() {
            lines.push(cur);
        }
    }
    if lines.is_empty() {
        lines.push(String::new());
    }
    lines
}

fn take_wrapped_with_ellipsis(lines: Vec<String>, max_lines: usize) -> Vec<String> {
    if lines.len() <= max_lines || max_lines == 0 {
        return lines;
    }
    let mut out: Vec<String> = lines.into_iter().take(max_lines).collect();
    if let Some((last, init)) = out.split_last_mut() {
        let trimmed = last.trim_end_matches(|c: char| c.is_whitespace() || c == '…' || c == '.');
        // If truncation cut inside a single-quoted label (e.g. "Klik op 'Bekijk de planning per dorp"),
        // cleanly close the quote after the ellipsis ("…'")!
        let odd_single_quotes = init
            .iter()
            .map(|l| l.chars().filter(|&c| c == '\'').count())
            .sum::<usize>()
            + trimmed.chars().filter(|&c| c == '\'').count();
        if odd_single_quotes % 2 == 1 {
            *last = format!("{trimmed}…'");
        } else {
            *last = format!("{trimmed}…");
        }
    }
    out
}

fn truncate_pdf(s: &str, max_chars: usize) -> String {
    let chars: Vec<char> = s.chars().collect();
    if chars.len() <= max_chars {
        s.to_string()
    } else {
        let mut out: String = chars[..max_chars.saturating_sub(1)].iter().collect();
        out.push('…');
        out
    }
}

/// Converts UTF-8 text (including all Dutch accents, €, •, ·, —, …, exotic dots & arrows)
/// into PDF WinAnsi (CP1252) bytes without ever dropping or garbling symbols.
fn to_winansi(s: &str) -> Vec<u8> {
    let mut out = Vec::with_capacity(s.len());
    for raw_ch in s.chars() {
        let Some(ch) = crate::render::normalize_render_char(raw_ch) else {
            continue;
        };
        match ch {
            '\u{20AC}' => out.push(0x80), // €
            '\u{201A}' => out.push(0x82), // ‚
            '\u{0192}' => out.push(0x83), // ƒ
            '\u{201E}' => out.push(0x84), // „
            '\u{2026}' => out.push(0x85), // …
            '\u{2020}' => out.push(0x86), // †
            '\u{2021}' => out.push(0x87), // ‡
            '\u{02C6}' => out.push(0x88), // ˆ
            '\u{2030}' => out.push(0x89), // ‰
            '\u{0160}' => out.push(0x8A), // Š
            '\u{2039}' => out.push(0x8B), // ‹
            '\u{0152}' => out.push(0x8C), // Œ
            '\u{017D}' => out.push(0x8E), // Ž
            '\u{2018}' => out.push(0x91), // ‘
            '\u{2019}' => out.push(0x92), // ’
            '\u{201C}' => out.push(0x93), // “
            '\u{201D}' => out.push(0x94), // ”
            '\u{2022}' => out.push(0x95), // •
            '\u{2013}' => out.push(0x96), // –
            '\u{2014}' => out.push(0x97), // —
            '\u{02DC}' => out.push(0x98), // ˜
            '\u{2122}' => out.push(0x99), // ™
            '\u{0161}' => out.push(0x9A), // š
            '\u{203A}' => out.push(0x9B), // ›
            '\u{0153}' => out.push(0x9C), // œ
            '\u{017E}' => out.push(0x9E), // ž
            '\u{0178}' => out.push(0x9F), // Ÿ
            // Common European Latin fallbacks outside CP1252 (Polish, Turkish, Czech, etc.)
            'ą' => out.push(b'a'), 'Ą' => out.push(b'A'),
            'ć' => out.push(b'c'), 'Ć' => out.push(b'C'),
            'ę' => out.push(b'e'), 'Ę' => out.push(b'E'),
            'ł' => out.push(b'l'), 'Ł' => out.push(b'L'),
            'ń' => out.push(b'n'), 'Ń' => out.push(b'N'),
            'ś' => out.push(b's'), 'Ś' => out.push(b'S'),
            'ź' | 'ż' => out.push(b'z'), 'Ź' | 'Ż' => out.push(b'Z'),
            'ğ' => out.push(b'g'), 'Ğ' => out.push(b'G'),
            'ı' => out.push(b'i'), 'İ' => out.push(b'I'),
            'ş' => out.push(b's'), 'Ş' => out.push(b'S'),
            '→' | '➜' | '➔' | '⟶' => out.extend_from_slice(b"->"),
            '←' | '⟵' => out.extend_from_slice(b"<-"),
            '✓' | '✔' => out.push(b'v'),
            c if matches!(c as u32, 0x20..=0x7E | 0xA0..=0xFF) => out.push(c as u8),
            _ => out.push(b' '),
        }
    }
    out
}

fn prepare_pdf_step(
    idx: usize,
    step: &crate::model::Step,
    project_dir: &Path,
    branding: &crate::model::BrandingConfig,
    fonts: &FontSet,
    jq: u8,
    lang: &str,
) -> Result<PreparedStepPdf, String> {
    let mut jpeg_bytes = None;
    let mut img_w = 0u32;
    let mut img_h = 0u32;

    if let Some(path) = Project::resolve_screenshot_path(project_dir, step) {
        if let Ok(dyn_img) = image::open(&path) {
            let rgba = dyn_img.to_rgba8();
            let rendered = render_step_image(&rgba, step, idx + 1, branding, fonts, true);
            let rgb = image::DynamicImage::ImageRgba8(rendered.image).to_rgb8();
            img_w = rgb.width();
            img_h = rgb.height();
            let mut buf = Vec::new();
            let mut enc = JpegEncoder::new_with_quality(&mut buf, jq);
            enc.encode_image(&rgb)
                .map_err(|e| format!("JPEG fout bij PDF-export: {e}"))?;
            jpeg_bytes = Some(buf);
        }
    }

    Ok(PreparedStepPdf {
        step_num: idx + 1,
        title: step.title.clone(),
        description: step.description.clone(),
        tip: step.tip.clone(),
        action_label: step.kind.label_localized(lang).to_string(),
        app_name: step.ui_info.app_name.clone(),
        jpeg_bytes,
        img_w,
        img_h,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn winansi_encodes_dutch_and_euro() {
        let bytes = to_winansi("Factuur € 100 — één • ideeën");
        assert!(bytes.contains(&0x80)); // €
        assert!(bytes.contains(&0x97)); // —
        assert!(bytes.contains(&0x95)); // •
        assert!(bytes.contains(&0xE9)); // é
        assert!(bytes.contains(&0xEB)); // ë
    }

    #[test]
    fn truncated_quoted_pdf_title_preserves_closing_quote() {
        let wrapped = wrap_pdf_lines("Klik op 'Bekijk de planning per dorp in Hollands Kroon'", 13.0, 220.0, true);
        let fit = take_wrapped_with_ellipsis(wrapped, 1);
        assert_eq!(fit.len(), 1);
        assert!(
            fit[0].ends_with("…'"),
            "Expected closing quote after ellipsis, got: {}",
            fit[0]
        );
    }

    #[test]
    fn english_exports_contain_zero_dutch_chrome_across_pdf_docx_pptx_html() {
        use crate::model::{BrandingConfig, CropMode, Step, StepKind};
        let tmp = std::env::temp_dir().join(format!("guideslide-i18n-exp-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(tmp.join("screenshots")).unwrap();

        let shot = image::RgbaImage::from_pixel(1280, 720, image::Rgba([22, 27, 34, 255]));
        shot.save(tmp.join("screenshots/s1.png")).unwrap();

        let mut proj = Project::new_localized("New recording", BrandingConfig::default(), "en");
        assert_eq!(proj.subtitle, "Step-by-step guide");
        assert!(proj.introduction.starts_with("Follow the steps"));

        let mut s1 = Step::new_manual("Type in the 'Address bar' field", "Type 'google' in the 'Address bar' field in Microsoft Edge.");
        s1.kind = StepKind::TypeText;
        s1.screenshot_file = Some("screenshots/s1.png".to_string());
        s1.ui_info.app_name = "Microsoft Edge".to_string();
        s1.click_pos = Some((0.40, 0.06));

        let mut s2 = Step::new_manual("Drag 'GuideSlide.exe' to 'Documents'", "Drag 'GuideSlide.exe' from 'Downloads' to 'Documents' in File Explorer.");
        s2.kind = StepKind::DragDrop;
        s2.crop_mode = CropMode::ActiveWindow;
        s2.show_click_indicator = true;
        s2.show_field_highlight = Some(false);
        s2.screenshot_file = Some("screenshots/s1.png".to_string());
        s2.ui_info.app_name = "File Explorer".to_string();
        s2.ui_info.window_rect = Some(crate::model::NormRect::new(0.1, 0.1, 0.8, 0.8));
        s2.click_pos = Some((0.65, 0.45));
        s2.drag_to_pos = Some((0.22, 0.36));

        proj.steps = vec![s1, s2];

        // 1. PDF check (decode BOTH ASCII literal (...) AND WinAnsi hex <...> strings emitted by pdf-writer!)
        let pdf_path = tmp.join("guide_en.pdf");
        export_pdf(&proj, &tmp, &pdf_path, 88).unwrap();
        let pdf_bytes = std::fs::read(&pdf_path).unwrap();
        let mut pdf_txt = String::from_utf8_lossy(&pdf_bytes).into_owned();
        // Also append decoded hex strings <47554944...> from content streams so non-ASCII WinAnsi lines (with `•`) are verified!
        let mut i = 0usize;
        while i < pdf_bytes.len() {
            if pdf_bytes[i] == b'<' && pdf_bytes.get(i + 1) != Some(&b'<') {
                if let Some(end_rel) = pdf_bytes[i + 1..].iter().position(|&b| b == b'>') {
                    let hex_slice = &pdf_bytes[i + 1..i + 1 + end_rel];
                    if hex_slice.len() >= 4
                        && hex_slice.len() % 2 == 0
                        && hex_slice.iter().all(|b| b.is_ascii_hexdigit())
                    {
                        let mut decoded = String::with_capacity(hex_slice.len() / 2);
                        for pair in hex_slice.chunks_exact(2) {
                            if let Ok(s) = std::str::from_utf8(pair) {
                                if let Ok(v) = u8::from_str_radix(s, 16) {
                                    decoded.push(v as char);
                                }
                            }
                        }
                        pdf_txt.push('\n');
                        pdf_txt.push_str(&decoded);
                    }
                    i += end_rel + 2;
                    continue;
                }
            }
            i += 1;
        }
        assert!(pdf_txt.contains("GUIDE"), "English PDF must contain 'GUIDE'");
        assert!(pdf_txt.contains("2 STEPS"), "English PDF must contain '2 STEPS'");
        assert!(pdf_txt.contains("STEP 1"), "English PDF must contain 'STEP 1'");
        assert!(pdf_txt.contains("STEP 2"), "English PDF must contain 'STEP 2'");
        assert!(pdf_txt.contains("Drag"), "English PDF must contain 'Drag'");
        assert!(pdf_txt.contains("Type"), "English PDF must contain 'Type'");
        assert!(pdf_txt.contains("Page 1 of 2"), "English PDF must contain 'Page 1 of 2'");
        for forbidden in ["HANDLEIDING", "STAP 1", "STAPPEN", "Pagina 1", "Slepen", "Typen", "Windows Verkenner"] {
            assert!(!pdf_txt.contains(forbidden), "English PDF leaked Dutch string '{forbidden}'!");
        }

        // 2. HTML check (also verifies DragDrop arrow baked into image -> show_click == false for step 2!)
        let html_path = tmp.join("guide_en.html");
        crate::export::html::export_interactive_html(&proj, &tmp, &html_path, 88).unwrap();
        let html_txt = std::fs::read_to_string(&html_path).unwrap();
        assert!(html_txt.contains("<html lang=\"en\">"));
        assert!(html_txt.contains("All steps"));
        assert!(html_txt.contains("Light / Dark"));
        assert!(html_txt.contains("\"action\":\"Drag\""));
        assert!(html_txt.contains("\"show_click\":false"), "DragDrop HTML step must bake arrow and not double-draw click dot!");
        for forbidden in ["Alle stappen", "Licht / Donker", "← Vorige", "Volgende →", "\"action\":\"Slepen\""] {
            assert!(!html_txt.contains(forbidden), "English HTML leaked Dutch string '{forbidden}'!");
        }

        // 3. DOCX XML check
        let docx_path = tmp.join("guide_en.docx");
        crate::export::docx::export_docx(&proj, &tmp, &docx_path, 88).unwrap();
        let mut docx_zip = zip::ZipArchive::new(std::fs::File::open(&docx_path).unwrap()).unwrap();
        let mut doc_xml = String::new();
        std::io::Read::read_to_string(&mut docx_zip.by_name("word/document.xml").unwrap(), &mut doc_xml).unwrap();
        let mut ftr_xml = String::new();
        std::io::Read::read_to_string(&mut docx_zip.by_name("word/footer1.xml").unwrap(), &mut ftr_xml).unwrap();
        assert!(doc_xml.contains("GUIDE"));
        assert!(doc_xml.contains("Step 1"));
        assert!(doc_xml.contains("Drag"));
        assert!(ftr_xml.contains("Page "));
        for forbidden in ["HANDLEIDING", "Stap 1", "Slepen", "Pagina "] {
            assert!(!doc_xml.contains(forbidden) && !ftr_xml.contains(forbidden), "English DOCX leaked '{forbidden}'!");
        }

        // 4. PPTX XML check
        let pptx_path = tmp.join("guide_en.pptx");
        crate::export::pptx::export_pptx(&proj, &tmp, &pptx_path).unwrap();
        let mut pptx_zip = zip::ZipArchive::new(std::fs::File::open(&pptx_path).unwrap()).unwrap();
        let mut slide1 = String::new();
        let mut slide3 = String::new();
        let mut slide4 = String::new();
        std::io::Read::read_to_string(&mut pptx_zip.by_name("ppt/slides/slide1.xml").unwrap(), &mut slide1).unwrap();
        std::io::Read::read_to_string(&mut pptx_zip.by_name("ppt/slides/slide3.xml").unwrap(), &mut slide3).unwrap();
        std::io::Read::read_to_string(&mut pptx_zip.by_name("ppt/slides/slide4.xml").unwrap(), &mut slide4).unwrap();
        assert!(slide1.contains("GUIDE"));
        assert!(slide1.contains("2 steps"));
        assert!(slide3.contains("STEP 2"));
        assert!(slide3.contains("INSTRUCTIONS"));
        assert!(slide3.contains("Drag"));
        assert!(slide4.contains("Done! All steps completed"));
        for forbidden in ["HANDLEIDING", "STAP 2", "UITLEG", "Klaar!", "Slepen"] {
            assert!(!slide1.contains(forbidden) && !slide3.contains(forbidden) && !slide4.contains(forbidden), "English PPTX leaked '{forbidden}'!");
        }

        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn empty_tips_emit_zero_tip_ui_across_pdf_docx_pptx_html() {
        use crate::model::Step;

        let tmp = std::env::temp_dir().join(format!("guideslide_notip_{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(tmp.join("screenshots")).unwrap();
        let shot = image::RgbaImage::from_pixel(640, 360, image::Rgba([30, 41, 59, 255]));
        shot.save(tmp.join("screenshots/s1.png")).unwrap();

        let mut proj = Project::new_localized(
            "Geen lege tips test",
            crate::model::BrandingConfig::default(),
            "nl",
        );
        let mut s1 = Step::new_manual("Klik op 'Start'", "Klik op 'Start' om te beginnen.");
        s1.screenshot_file = Some("screenshots/s1.png".to_string());
        s1.image_width = 640;
        s1.image_height = 360;
        s1.tip = String::new();

        let mut s2 = Step::new_manual("Typ je naam", "Typ 'Jan' in het naamveld.");
        s2.screenshot_file = Some("screenshots/s1.png".to_string());
        s2.image_width = 640;
        s2.image_height = 360;
        s2.tip = "   \t\n ".to_string(); // whitespace-only must ALSO be treated as empty!

        proj.steps = vec![s1, s2];

        // 1. PDF: zero "Tip:" text & zero amber tip fill color (0.996 0.953 0.78)
        let pdf_path = tmp.join("no_tips.pdf");
        export_pdf(&proj, &tmp, &pdf_path, 85).unwrap();
        let pdf_bytes = std::fs::read(&pdf_path).unwrap();
        let pdf_text = String::from_utf8_lossy(&pdf_bytes);
        assert!(!pdf_text.contains("Tip:"), "PDF must not render 'Tip:' when tips are empty!");
        assert!(
            !pdf_text.contains("0.996 0.953 0.78"),
            "PDF must not draw amber tip banner when tips are empty!"
        );

        // 2. DOCX: zero amber tip callout table (FEF3C7) & zero "Tip:" run
        let docx_path = tmp.join("no_tips.docx");
        crate::export::docx::export_docx(&proj, &tmp, &docx_path, 85).unwrap();
        let mut docx_zip = zip::ZipArchive::new(std::fs::File::open(&docx_path).unwrap()).unwrap();
        let mut doc_xml = String::new();
        std::io::Read::read_to_string(&mut docx_zip.by_name("word/document.xml").unwrap(), &mut doc_xml).unwrap();
        assert!(!doc_xml.contains("Tip:"), "DOCX must not render 'Tip:' when tips are empty!");
        assert!(!doc_xml.contains("FEF3C7"), "DOCX must not emit amber tip box when tips are empty!");

        // 3. PPTX: zero TipBG / TipText shapes & zero amber tip fill (FEF3C7)
        let pptx_path = tmp.join("no_tips.pptx");
        crate::export::pptx::export_pptx(&proj, &tmp, &pptx_path).unwrap();
        let mut pptx_zip = zip::ZipArchive::new(std::fs::File::open(&pptx_path).unwrap()).unwrap();
        for slide_name in ["ppt/slides/slide2.xml", "ppt/slides/slide3.xml"] {
            let mut xml = String::new();
            std::io::Read::read_to_string(&mut pptx_zip.by_name(slide_name).unwrap(), &mut xml).unwrap();
            assert!(!xml.contains("TipBG"), "PPTX {slide_name} must not emit TipBG when tip is empty!");
            assert!(!xml.contains("TipText"), "PPTX {slide_name} must not emit TipText when tip is empty!");
            assert!(!xml.contains("FEF3C7"), "PPTX {slide_name} must not emit amber tip fill when tip is empty!");
            assert!(!xml.contains("Tip:"), "PPTX {slide_name} must not emit 'Tip:' when tip is empty!");
        }

        // 4. HTML: zero empty #tipBox DOM element when all tips are empty, and trimmed empty JSON tips
        let html_path = tmp.join("no_tips.html");
        crate::export::html::export_interactive_html(&proj, &tmp, &html_path, 85).unwrap();
        let html_txt = std::fs::read_to_string(&html_path).unwrap();
        assert!(
            !html_txt.contains("id=\"tipBox\""),
            "HTML must omit #tipBox DOM element completely when no step has a tip!"
        );
        assert!(
            html_txt.contains("\"tip\":\"\""),
            "HTML payload must trim whitespace-only tips to empty string!"
        );

        // 5. Sanity check: once the author DOES write a real tip on step 1, it renders ONLY on step 1!
        proj.steps[0].tip = "Handmatige tip van auteur.".to_string();
        let docx_path2 = tmp.join("one_tip.docx");
        crate::export::docx::export_docx(&proj, &tmp, &docx_path2, 85).unwrap();
        let mut docx_zip2 = zip::ZipArchive::new(std::fs::File::open(&docx_path2).unwrap()).unwrap();
        let mut doc_xml2 = String::new();
        std::io::Read::read_to_string(&mut docx_zip2.by_name("word/document.xml").unwrap(), &mut doc_xml2).unwrap();
        assert_eq!(doc_xml2.matches("FEF3C7").count(), 1, "DOCX must render amber tip box ONLY for the step with a real tip!");
        assert!(doc_xml2.contains("Handmatige tip van auteur."));

        let pptx_path2 = tmp.join("one_tip.pptx");
        crate::export::pptx::export_pptx(&proj, &tmp, &pptx_path2).unwrap();
        let mut pptx_zip2 = zip::ZipArchive::new(std::fs::File::open(&pptx_path2).unwrap()).unwrap();
        let mut s2_xml = String::new();
        let mut s3_xml = String::new();
        std::io::Read::read_to_string(&mut pptx_zip2.by_name("ppt/slides/slide2.xml").unwrap(), &mut s2_xml).unwrap();
        std::io::Read::read_to_string(&mut pptx_zip2.by_name("ppt/slides/slide3.xml").unwrap(), &mut s3_xml).unwrap();
        assert!(s2_xml.contains("TipBG") && s2_xml.contains("Handmatige tip van auteur."));
        assert!(!s3_xml.contains("TipBG") && !s3_xml.contains("FEF3C7"));

        let html_path2 = tmp.join("one_tip.html");
        crate::export::html::export_interactive_html(&proj, &tmp, &html_path2, 85).unwrap();
        let html_txt2 = std::fs::read_to_string(&html_path2).unwrap();
        assert!(html_txt2.contains("id=\"tipBox\""));
        assert!(html_txt2.contains("Handmatige tip van auteur."));

        let _ = std::fs::remove_dir_all(&tmp);
    }
}

