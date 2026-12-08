use crate::model::Project;
use crate::render::{render_step_image, FontSet};
use image::codecs::jpeg::JpegEncoder;
use std::fs::File;
use std::io::{Read, Write};
use std::path::Path;
use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, ZipArchive, ZipWriter};

const IMG_MAX_W_EMU: i64 = 5_760_000; // ~6.3 in (fits A4 nicely inside standard margins)

/// Prepares the template brand logo as a trimmed PNG for Word (.docx).
/// Pure-white transparent logos automatically receive a sleek dark rounded plate so they remain
/// crisp and legible on white Word pages!
fn prepare_docx_logo_png(logo_path: Option<&str>) -> Option<(Vec<u8>, u32, u32)> {
    let logo = crate::export::prepare_brand_logo(logo_path)?;
    let (lw, lh) = logo.image.dimensions();
    if lw == 0 || lh == 0 {
        return None;
    }
    if logo.needs_dark_plate_on_light {
        let pad_x = (lw as f32 * 0.14).round().clamp(14.0, 48.0) as u32;
        let pad_y = (lh as f32 * 0.22).round().clamp(10.0, 36.0) as u32;
        let cw = lw + pad_x * 2;
        let ch = lh + pad_y * 2;
        let radius = (ch as f32 * 0.20).clamp(8.0, 28.0);
        let mut plated = image::RgbaImage::from_pixel(cw, ch, image::Rgba([0, 0, 0, 0]));
        crate::render::draw_rounded_rect_filled_aa(
            &mut plated,
            0.0,
            0.0,
            cw as f32,
            ch as f32,
            radius,
            image::Rgba([25, 23, 21, 255]),
        );
        image::imageops::overlay(&mut plated, &logo.image, pad_x as i64, pad_y as i64);
        let bytes = crate::export::encode_rgba_png(&plated)?;
        Some((bytes, cw, ch))
    } else {
        let bytes = crate::export::encode_rgba_png(&logo.image)?;
        Some((bytes, lw, lh))
    }
}

fn scale_docx_logo_emu(lw: u32, lh: u32) -> (i64, i64) {
    let max_h = 480_000.0f64;
    let max_w = 2_200_000.0f64;
    let aspect = lw as f64 / lh.max(1) as f64;
    if max_h * aspect <= max_w {
        ((max_h * aspect).round() as i64, max_h as i64)
    } else {
        (max_w as i64, (max_w / aspect).round().max(10_000.0) as i64)
    }
}

struct PreparedDocxStep {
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

/// Exports the guide to a genuine Microsoft Word (.docx) document.
/// If the user imported a custom company Word letterhead/template (`branding.docx_template_path`),
/// Guideslide preserves their exact headers, footers, margins, styles & theme and injects the
/// complete guide directly into their template!
pub fn export_docx(
    project: &Project,
    project_dir: &Path,
    output_path: &Path,
    jpeg_quality: u8,
) -> Result<(), String> {
    let fonts = FontSet::global();
    let jq = jpeg_quality.clamp(65, 98);
    let step_count = project.steps.len();
    let lang = project.effective_language();

    // Parallel per-step screenshot rendering & JPEG encoding across CPU cores (zero extra crates!)
    let mut results: Vec<Result<PreparedDocxStep, String>> = std::thread::scope(|scope| {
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
                    prepare_docx_step(idx, step, project_dir, &project.branding, fonts, jq, lang)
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
                            prepare_docx_step(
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
                .map_err(|_| "Render-thread onverwacht afgebroken bij Word-export".to_string())?;
            merged.extend(part);
        }
        Ok::<Vec<Result<PreparedDocxStep, String>>, String>(merged)
    })?;

    let mut prepared = Vec::with_capacity(results.len());
    for r in results.drain(..) {
        prepared.push(r?);
    }

    if let Some(parent) = output_path.parent() {
        if !parent.as_os_str().is_empty() {
            let _ = std::fs::create_dir_all(parent);
        }
    }
    let tmp_path = crate::export::sibling_temp_path(output_path);
    let res = if let Some(ref tpl_str) = project.branding.docx_template_path {
        let tpl_path = Path::new(tpl_str);
        if tpl_path.exists() {
            export_into_word_template(project, &prepared, tpl_path, &tmp_path)
        } else {
            export_standalone_docx(project, &prepared, &tmp_path)
        }
    } else {
        export_standalone_docx(project, &prepared, &tmp_path)
    };
    if let Err(e) = res {
        let _ = std::fs::remove_file(&tmp_path);
        return Err(e);
    }
    crate::export::atomic_replace_file(&tmp_path, output_path)
}

fn prepare_docx_step(
    idx: usize,
    step: &crate::model::Step,
    project_dir: &Path,
    branding: &crate::model::BrandingConfig,
    fonts: &FontSet,
    jq: u8,
    lang: &str,
) -> Result<PreparedDocxStep, String> {
    let mut jpeg_bytes = None;
    let mut img_w = 0u32;
    let mut img_h = 0u32;

    if let Some(shot_path) = Project::resolve_screenshot_path(project_dir, step) {
        if let Ok(dyn_img) = image::open(&shot_path) {
            let rgba = dyn_img.to_rgba8();
            let rendered = render_step_image(&rgba, step, idx + 1, branding, fonts, true);
            let rgb = image::DynamicImage::ImageRgba8(rendered.image).to_rgb8();
            img_w = rgb.width();
            img_h = rgb.height();
            let mut buf = Vec::new();
            let mut enc = JpegEncoder::new_with_quality(&mut buf, jq);
            enc.encode_image(&rgb)
                .map_err(|e| format!("JPEG fout bij Word-export: {e}"))?;
            jpeg_bytes = Some(buf);
        }
    }

    Ok(PreparedDocxStep {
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

/// Injects the entire guide cleanly into an imported company `.docx` letterhead template,
/// preserving headers, footers, page margins, logos, theme, and styles 100%!
fn export_into_word_template(
    project: &Project,
    steps: &[PreparedDocxStep],
    template_path: &Path,
    output_path: &Path,
) -> Result<(), String> {
    let tpl_file = File::open(template_path)
        .map_err(|e| format!("Kon Word-sjabloon niet openen: {e}"))?;
    let mut tpl_zip = ZipArchive::new(tpl_file)
        .map_err(|e| format!("Ongeldig Word-sjabloon: {e}"))?;

    let out_file = File::create(output_path)
        .map_err(|e| format!("Kon Word-bestand niet aanmaken: {e}"))?;
    let mut out_zip = ZipWriter::new(out_file);
    let opts = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);

    let mut doc_xml = String::new();
    let mut doc_rels_xml = String::new();
    let mut content_types_xml = String::new();

    // Copy all untouched template files (headers, footers, theme, styles, media, settings, etc.)
    // Skip any previously-injected Guideslide step images & VBA/macro parts (including signatures)
    // so re-importing or exporting from .dotm/.docm never duplicates filenames or orphans content types.
    for i in 0..tpl_zip.len() {
        let mut entry = tpl_zip.by_index(i).map_err(|e| e.to_string())?;
        let raw_name = entry.name().to_string();
        let name = raw_name.replace('\\', "/");
        if entry.is_dir() || name.ends_with('/') {
            continue;
        }
        let lower = name.to_ascii_lowercase();
        if lower.starts_with("word/media/gs_step_")
            || lower.starts_with("word/vba")
            || lower.starts_with("word/_rels/vba")
        {
            continue;
        }
        if lower == "word/document.xml" {
            entry.read_to_string(&mut doc_xml).map_err(|e| e.to_string())?;
            continue;
        }
        if lower == "word/_rels/document.xml.rels" {
            entry
                .read_to_string(&mut doc_rels_xml)
                .map_err(|e| e.to_string())?;
            continue;
        }
        if lower == "[content_types].xml" {
            entry
                .read_to_string(&mut content_types_xml)
                .map_err(|e| e.to_string())?;
            continue;
        }

        let mut buf = Vec::new();
        entry.read_to_end(&mut buf).map_err(|e| e.to_string())?;
        out_zip.start_file(&name, opts).map_err(|e| e.to_string())?;
        out_zip.write_all(&buf).map_err(|e| e.to_string())?;
    }

    doc_xml = doc_xml.trim_start_matches('\u{FEFF}').to_string();
    doc_rels_xml = doc_rels_xml.trim_start_matches('\u{FEFF}').to_string();
    content_types_xml = content_types_xml.trim_start_matches('\u{FEFF}').to_string();
    if doc_xml.trim().is_empty() || content_types_xml.trim().is_empty() {
        return Err("Het gekozen Word-sjabloon is ongeldig (word/document.xml of [Content_Types].xml ontbreekt).".to_string());
    }

    // Normalize `.dotx` / `.dotm` / `.docm` main content types to standard `.docx`
    // and strip any VBA overrides so Microsoft Word never rejects macro-template packages saved as `.docx`.
    for tpl_ct in [
        "application/vnd.openxmlformats-officedocument.wordprocessingml.template.main+xml",
        "application/vnd.ms-word.template.macroEnabledTemplate.main+xml",
        "application/vnd.ms-word.document.macroEnabled.main+xml",
    ] {
        content_types_xml = content_types_xml.replace(
            tpl_ct,
            "application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml",
        );
    }
    if content_types_xml.contains("vbaProject") || content_types_xml.contains("vbaData") {
        content_types_xml = strip_self_closing_tags_containing(&content_types_xml, "<Override", "vba");
    }
    let ct_lower = content_types_xml.to_ascii_lowercase();
    if !ct_lower.contains("extension=\"jpg\"") {
        if let Some(pos) = content_types_xml.rfind("</Types>") {
            content_types_xml.insert_str(
                pos,
                r#"  <Default Extension="jpg" ContentType="image/jpeg"/>"#,
            );
        }
    }
    // Check if the template already has a logo image in any header part; if the user explicitly
    // attached a brand logo (and the template has no header image or the logo came from a separate file),
    // embed it cleanly at the top of the cover block!
    let mut template_has_header_image = false;
    for i in 0..tpl_zip.len() {
        if let Ok(mut e) = tpl_zip.by_index(i) {
            let n = e.name().replace('\\', "/").to_ascii_lowercase();
            if n.starts_with("word/header") && n.ends_with(".xml") {
                let mut hxml = String::new();
                if e.read_to_string(&mut hxml).is_ok()
                    && (hxml.contains("a:blip") || hxml.contains("v:imagedata"))
                {
                    template_has_header_image = true;
                    break;
                }
            }
        }
    }
    let has_separate_logo = project.branding.logo_path.is_some()
        && (!template_has_header_image
            || project.branding.logo_source_name != project.branding.docx_source_name);

    let mut tpl_logo_info: Option<(String, i64, i64)> = None;
    let opts_stored = SimpleFileOptions::default().compression_method(CompressionMethod::Stored);
    if has_separate_logo {
        if let Some((png_bytes, lw, lh)) = prepare_docx_logo_png(project.branding.logo_path.as_deref()) {
            let ct_check = content_types_xml.to_ascii_lowercase();
            if !ct_check.contains("extension=\"png\"") {
                if let Some(pos) = content_types_xml.rfind("</Types>") {
                    content_types_xml.insert_str(
                        pos,
                        r#"  <Default Extension="png" ContentType="image/png"/>"#,
                    );
                }
            }
            out_zip
                .start_file("word/media/gs_company_logo.png", opts_stored)
                .map_err(|e| e.to_string())?;
            out_zip.write_all(&png_bytes).map_err(|e| e.to_string())?;
            let (tw, th) = scale_docx_logo_emu(lw, lh);
            tpl_logo_info = Some(("rIdGsLogo".to_string(), tw, th));
        }
    }
    write_zip_str(&mut out_zip, "[Content_Types].xml", &content_types_xml, opts)?;

    // Strip any previously-injected Guideslide step relationships & VBA macro relationships safely (works on minified single-line Word XML!)
    if doc_rels_xml.contains("rIdGsStep") {
        doc_rels_xml = strip_self_closing_tags_containing(&doc_rels_xml, "<Relationship", "rIdGsStep");
    }
    if doc_rels_xml.contains("rIdGsLogo") {
        doc_rels_xml = strip_self_closing_tags_containing(&doc_rels_xml, "<Relationship", "rIdGsLogo");
    }
    if doc_rels_xml.contains("vbaProject") {
        doc_rels_xml = strip_self_closing_tags_containing(&doc_rels_xml, "<Relationship", "vbaProject");
    }

    // Write step screenshots into word/media/gs_step_{N}.jpg and add non-colliding rIds
    let mut extra_rels = String::new();
    if let Some((ref mut logo_rid, _, _)) = tpl_logo_info {
        let mut rid = logo_rid.clone();
        let mut bump = 1u32;
        while doc_rels_xml.contains(&format!("Id=\"{rid}\"")) {
            rid = format!("rIdGsLogo_{bump}");
            bump += 1;
        }
        *logo_rid = rid.clone();
        extra_rels.push_str(&format!(
            r#"  <Relationship Id="{rid}" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/image" Target="media/gs_company_logo.png"/>"#
        ));
        extra_rels.push('\n');
    }
    let mut step_rids: Vec<Option<String>> = Vec::with_capacity(steps.len());
    for s in steps {
        if let Some(ref bytes) = s.jpeg_bytes {
            let media_rel = format!("media/gs_step_{}.jpg", s.step_num);
            let media_full = format!("word/{media_rel}");
            out_zip
                .start_file(&media_full, opts)
                .map_err(|e| e.to_string())?;
            out_zip.write_all(bytes).map_err(|e| e.to_string())?;

            let mut rid = format!("rIdGsStep{}", s.step_num);
            let mut bump = 1u32;
            while doc_rels_xml.contains(&format!("Id=\"{rid}\""))
                || extra_rels.contains(&format!("Id=\"{rid}\""))
            {
                rid = format!("rIdGsStep{}_{bump}", s.step_num);
                bump += 1;
            }
            extra_rels.push_str(&format!(
                r#"  <Relationship Id="{rid}" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/image" Target="{media_rel}"/>"#
            ));
            extra_rels.push('\n');
            step_rids.push(Some(rid));
        } else {
            step_rids.push(None);
        }
    }

    if doc_rels_xml.trim().is_empty() {
        doc_rels_xml = format!(
            r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
{extra_rels}</Relationships>"#
        );
    } else if let Some(pos) = doc_rels_xml.rfind("</Relationships>") {
        doc_rels_xml.insert_str(pos, &extra_rels);
    } else if let Some(start) = doc_rels_xml.find("<Relationships") {
        // Handle self-closing empty <Relationships xmlns="..."/> cleanly!
        if let Some(rel_end) = doc_rels_xml[start..].find("/>") {
            let cut = start + rel_end;
            doc_rels_xml.replace_range(cut..cut + 2, &format!(">\n{extra_rels}</Relationships>"));
        }
    }
    write_zip_str(&mut out_zip, "word/_rels/document.xml.rels", &doc_rels_xml, opts)?;

    // Build guide body XML using the template's extracted accent color, font & brand logo!
    let guide_body = build_guide_body_xml(project, steps, &step_rids, tpl_logo_info.as_ref());

    // Inject cleanly into template's <w:body> while strictly preserving its <w:sectPr> (headers/footers/margins)!
    let final_doc_xml = inject_into_document_xml(&doc_xml, &guide_body);
    write_zip_str(&mut out_zip, "word/document.xml", &final_doc_xml, opts)?;

    out_zip.finish().map_err(|e| e.to_string())?;
    Ok(())
}

/// Removes individual XML elements (e.g. `<Relationship .../>` or `<Override .../>`)
/// whose text contains `needle` (case-insensitive), strictly respecting tag-name boundaries
/// so `<Relationship` never matches the `<Relationships` root container.
fn strip_self_closing_tags_containing(xml: &str, tag_prefix: &str, needle: &str) -> String {
    let needle_lower = needle.to_ascii_lowercase();
    let mut out = String::with_capacity(xml.len());
    let mut rest = xml;
    while let Some(start) = rest.find(tag_prefix) {
        out.push_str(&rest[..start]);
        let after = &rest[start..];
        let next_b = after.as_bytes().get(tag_prefix.len()).copied();
        let is_tag_boundary = matches!(
            next_b,
            Some(b' ' | b'\t' | b'\n' | b'\r' | b'>' | b'/')
        );
        if !is_tag_boundary {
            out.push_str(tag_prefix);
            rest = &after[tag_prefix.len()..];
            continue;
        }
        let Some(gt) = after.find('>') else {
            out.push_str(after);
            rest = "";
            break;
        };
        let is_self_closing = gt > 0 && after.as_bytes()[gt - 1] == b'/';
        if is_self_closing {
            let tag = &after[..gt + 1];
            if !tag.to_ascii_lowercase().contains(&needle_lower) {
                out.push_str(tag);
            }
            rest = &after[gt + 1..];
        } else {
            let tag_name = tag_prefix.trim_start_matches('<');
            let close_pat = format!("</{tag_name}>");
            if let Some(close_pos) = after[gt + 1..].find(&close_pat) {
                let full_end = gt + 1 + close_pos + close_pat.len();
                let elem = &after[..full_end];
                if !elem.to_ascii_lowercase().contains(&needle_lower) {
                    out.push_str(elem);
                }
                rest = &after[full_end..];
            } else {
                out.push_str(&after[..gt + 1]);
                rest = &after[gt + 1..];
            }
        }
    }
    out.push_str(rest);
    out
}

/// Extracts the final top-level balanced `<w:sectPr>...</w:sectPr>` inside `<w:body>`,
/// ignoring nested `<w:sectPrChange><w:sectPr>...</w:sectPr></w:sectPrChange>` Track Changes nodes.
fn extract_body_sect_pr(body_xml: &str) -> Option<String> {
    let bytes = body_xml.as_bytes();
    let mut i = 0usize;
    let mut depth = 0usize;
    let mut outer_start: Option<usize> = None;
    let mut last_outer: Option<&str> = None;
    let open = b"<w:sectPr";
    let close = b"</w:sectPr>";
    while i < bytes.len() {
        if bytes[i..].starts_with(open) {
            let boundary = bytes.get(i + open.len()).copied();
            if matches!(boundary, Some(b' ' | b'\t' | b'\n' | b'\r' | b'>' | b'/')) {
                if let Some(gt_rel) = body_xml[i..].find('>') {
                    let end = i + gt_rel + 1;
                    let self_closing = gt_rel > 0 && bytes[i + gt_rel - 1] == b'/';
                    if self_closing {
                        if depth == 0 {
                            last_outer = Some(&body_xml[i..end]);
                        }
                    } else {
                        if depth == 0 {
                            outer_start = Some(i);
                        }
                        depth += 1;
                    }
                    i = end;
                    continue;
                }
            }
        } else if bytes[i..].starts_with(close) {
            let end = i + close.len();
            if depth > 0 {
                depth -= 1;
                if depth == 0 {
                    if let Some(s) = outer_start.take() {
                        last_outer = Some(&body_xml[s..end]);
                    }
                }
            }
            i = end;
            continue;
        }
        i += 1;
    }
    last_outer.map(|s| strip_self_closing_tags_containing(s, "<w:sectPrChange", ""))
}

fn inject_into_document_xml(template_doc: &str, guide_body: &str) -> String {
    // Ensure required drawing & relationship namespaces exist on <w:document ...>
    // Check each namespace individually so we NEVER create duplicate XML attributes!
    let mut doc = template_doc.trim_start_matches('\u{FEFF}').to_string();
    if let Some(doc_start) = doc.find("<w:document") {
        if let Some(gt_rel) = doc[doc_start..].find('>') {
            let open_tag = doc[doc_start..doc_start + gt_rel].to_string();
            let mut missing_ns = String::new();
            let required = [
                ("xmlns:r=", r#" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships""#),
                ("xmlns:wp=", r#" xmlns:wp="http://schemas.openxmlformats.org/drawingml/2006/wordprocessingDrawing""#),
                ("xmlns:a=", r#" xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main""#),
                ("xmlns:pic=", r#" xmlns:pic="http://schemas.openxmlformats.org/drawingml/2006/picture""#),
            ];
            for (marker, decl) in required {
                if !open_tag.contains(marker) {
                    missing_ns.push_str(decl);
                }
            }
            if !missing_ns.is_empty() {
                doc.insert_str(doc_start + gt_rel, &missing_ns);
            }
        }
    }

    if let Some(b_open_start) = doc.find("<w:body") {
        if let Some(gt_rel) = doc[b_open_start..].find('>') {
            let tag_end = b_open_start + gt_rel + 1;
            let is_self_closing = gt_rel > 0 && doc.as_bytes()[b_open_start + gt_rel - 1] == b'/';
            if is_self_closing {
                let mut out = String::with_capacity(doc.len() + guide_body.len() + 256);
                out.push_str(&doc[..b_open_start]);
                out.push_str("<w:body>\n");
                out.push_str(guide_body);
                out.push('\n');
                out.push_str(DEFAULT_SECT_PR);
                out.push_str("\n</w:body>");
                out.push_str(&doc[tag_end..]);
                return out;
            }
            if let Some(b_close) = doc.rfind("</w:body>") {
                if tag_end <= b_close {
                    let inner_body = &doc[tag_end..b_close];
                    let sect_pr = extract_body_sect_pr(inner_body)
                        .unwrap_or_else(|| DEFAULT_SECT_PR.to_string());
                    let mut out = String::with_capacity(doc.len() + guide_body.len());
                    out.push_str(&doc[..tag_end]);
                    out.push('\n');
                    out.push_str(guide_body);
                    out.push('\n');
                    out.push_str(&sect_pr);
                    out.push('\n');
                    out.push_str(&doc[b_close..]);
                    return out;
                }
            }
        }
    }

    // Safe fallback without dangling rId2/rId3 header/footer references
    format!(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"
            xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships"
            xmlns:wp="http://schemas.openxmlformats.org/drawingml/2006/wordprocessingDrawing"
            xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main"
            xmlns:pic="http://schemas.openxmlformats.org/drawingml/2006/picture">
  <w:body>
{guide_body}
    {DEFAULT_SECT_PR}
  </w:body>
</w:document>"#
    )
}

fn export_standalone_docx(
    project: &Project,
    steps: &[PreparedDocxStep],
    output_path: &Path,
) -> Result<(), String> {
    let out_file = File::create(output_path)
        .map_err(|e| format!("Kon Word-bestand niet aanmaken: {e}"))?;
    let mut zip = ZipWriter::new(out_file);
    let opts = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);

    let accent = rgb_hex(project.branding.accent_color);
    let font = if project.branding.font_name.trim().is_empty() {
        "Segoe UI"
    } else {
        project.branding.font_name.trim()
    };

    // Optional imported company logo embedded cleanly at top of document
    let mut logo_info: Option<(String, i64, i64)> = None;
    let mut doc_rels = String::from(
        r#"  <Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/styles" Target="styles.xml"/>
  <Relationship Id="rId2" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/header" Target="header1.xml"/>
  <Relationship Id="rId3" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/footer" Target="footer1.xml"/>
"#,
    );

    let opts_stored = SimpleFileOptions::default().compression_method(CompressionMethod::Stored);
    if let Some((png_bytes, lw, lh)) = prepare_docx_logo_png(project.branding.logo_path.as_deref()) {
        zip.start_file("word/media/company_logo.png", opts_stored)
            .map_err(|e| e.to_string())?;
        zip.write_all(&png_bytes).map_err(|e| e.to_string())?;
        doc_rels.push_str(
            r#"  <Relationship Id="rIdGsLogo" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/image" Target="media/company_logo.png"/>"#,
        );
        doc_rels.push('\n');
        let (target_w, target_h) = scale_docx_logo_emu(lw, lh);
        logo_info = Some(("rIdGsLogo".to_string(), target_w, target_h));
    }

    let mut step_rids: Vec<Option<String>> = Vec::with_capacity(steps.len());
    for s in steps {
        if let Some(ref bytes) = s.jpeg_bytes {
            let media_rel = format!("media/gs_step_{}.jpg", s.step_num);
            zip.start_file(format!("word/{media_rel}"), opts_stored)
                .map_err(|e| e.to_string())?;
            zip.write_all(bytes).map_err(|e| e.to_string())?;
            let rid = format!("rIdGsStep{}", s.step_num);
            doc_rels.push_str(&format!(
                r#"  <Relationship Id="{rid}" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/image" Target="{media_rel}"/>"#
            ));
            doc_rels.push('\n');
            step_rids.push(Some(rid));
        } else {
            step_rids.push(None);
        }
    }

    write_zip_str(&mut zip, "[Content_Types].xml", STANDALONE_CONTENT_TYPES, opts)?;
    write_zip_str(&mut zip, "_rels/.rels", STANDALONE_ROOT_RELS, opts)?;

    let iso_now = project.updated_at.format("%Y-%m-%dT%H:%M:%SZ").to_string();
    let core_xml = format!(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<cp:coreProperties xmlns:cp="http://schemas.openxmlformats.org/package/2006/metadata/core-properties"
                   xmlns:dc="http://purl.org/dc/elements/1.1/"
                   xmlns:dcterms="http://purl.org/dc/terms/"
                   xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance">
  <dc:title>{}</dc:title>
  <dc:creator>{}</dc:creator>
  <dcterms:created xsi:type="dcterms:W3CDTF">{iso_now}</dcterms:created>
  <dcterms:modified xsi:type="dcterms:W3CDTF">{iso_now}</dcterms:modified>
</cp:coreProperties>"#,
        xml_escape(&project.title),
        xml_escape(&project.branding.company_name),
    );
    write_zip_str(&mut zip, "docProps/core.xml", &core_xml, opts)?;

    let doc_rels_xml = format!(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
{doc_rels}</Relationships>"#
    );
    write_zip_str(&mut zip, "word/_rels/document.xml.rels", &doc_rels_xml, opts)?;

    let styles_xml = build_styles_xml(font, &accent);
    write_zip_str(&mut zip, "word/styles.xml", &styles_xml, opts)?;

    let header_xml = build_header_xml(project, font, &accent);
    write_zip_str(&mut zip, "word/header1.xml", &header_xml, opts)?;

    let footer_xml = build_footer_xml(project, font);
    write_zip_str(&mut zip, "word/footer1.xml", &footer_xml, opts)?;

    let body = build_guide_body_xml(project, steps, &step_rids, logo_info.as_ref());
    let doc_xml = wrap_standalone_document_xml(&body);
    write_zip_str(&mut zip, "word/document.xml", &doc_xml, opts)?;

    zip.finish().map_err(|e| e.to_string())?;
    Ok(())
}

fn build_guide_body_xml(
    project: &Project,
    steps: &[PreparedDocxStep],
    step_rids: &[Option<String>],
    logo_info: Option<&(String, i64, i64)>,
) -> String {
    let accent = rgb_hex(project.branding.accent_color);
    let font = if project.branding.font_name.trim().is_empty() {
        "Segoe UI"
    } else {
        project.branding.font_name.trim()
    };
    let es = project.export_strings();
    let date_str = project.updated_at.format("%d-%m-%Y").to_string();
    let company = if project.branding.company_name.trim().is_empty() {
        es.guide_title
    } else {
        project.branding.company_name.trim()
    };

    let mut body = String::new();
    let mut docpr_id = 10_001u32;

    // Optional imported company logo at top (never draw a gray screenshot border around transparent logos!)
    if let Some((rid, lw, lh)) = logo_info {
        body.push_str(&format!(
            r#"<w:p><w:pPr><w:spacing w:after="160"/></w:pPr>{}</w:p>"#,
            inline_image_run(rid, docpr_id, "CompanyLogo.png", *lw, *lh, false)
        ));
        docpr_id += 1;
    }

    // Hero Title Banner Table (strict ECMA-376 order: tblPr -> tblBorders[top,left,bottom,right] -> tblCellMar -> tblGrid -> tr -> tc[tcW, shd])
    let banner_meta = if project.branding.company_name.trim().is_empty() {
        format!(
            "{}  •  {} {}  •  {}",
            es.guide_upper,
            steps.len(),
            if steps.len() == 1 { es.step_upper } else { es.steps_upper },
            date_str
        )
    } else {
        format!(
            "{}  •  {}  •  {} {}  •  {}",
            es.guide_upper,
            company.to_uppercase(),
            steps.len(),
            if steps.len() == 1 { es.step_upper } else { es.steps_upper },
            date_str
        )
    };
    body.push_str(&format!(
        r#"<w:tbl>
  <w:tblPr>
    <w:tblW w:w="9360" w:type="dxa"/>
    <w:tblBorders>
      <w:top w:val="none" w:sz="0" w:space="0" w:color="auto"/>
      <w:left w:val="single" w:sz="36" w:space="0" w:color="{accent}"/>
      <w:bottom w:val="none" w:sz="0" w:space="0" w:color="auto"/>
      <w:right w:val="none" w:sz="0" w:space="0" w:color="auto"/>
    </w:tblBorders>
    <w:tblCellMar><w:top w:w="180" w:type="dxa"/><w:left w:w="240" w:type="dxa"/><w:bottom w:w="180" w:type="dxa"/><w:right w:w="220" w:type="dxa"/></w:tblCellMar>
  </w:tblPr>
  <w:tblGrid><w:gridCol w:w="9360"/></w:tblGrid>
  <w:tr><w:tc>
    <w:tcPr><w:tcW w:w="9360" w:type="dxa"/><w:shd w:val="clear" w:color="auto" w:fill="F1F5F9"/></w:tcPr>
    <w:p><w:pPr><w:spacing w:after="60"/></w:pPr>
      <w:r><w:rPr><w:rFonts w:ascii="{f}" w:hAnsi="{f}"/><w:b/><w:color w:val="{accent}"/><w:sz w:val="18"/></w:rPr><w:t xml:space="preserve">{meta}</w:t></w:r>
    </w:p>
    <w:p><w:pPr><w:spacing w:after="80"/></w:pPr>
      <w:r><w:rPr><w:rFonts w:ascii="{f}" w:hAnsi="{f}"/><w:b/><w:color w:val="0F172A"/><w:sz w:val="44"/></w:rPr>{title}</w:r>
    </w:p>
    <w:p><w:pPr><w:spacing w:after="0"/></w:pPr>
      <w:r><w:rPr><w:rFonts w:ascii="{f}" w:hAnsi="{f}"/><w:color w:val="475569"/><w:sz w:val="22"/></w:rPr>{sub}</w:r>
    </w:p>
  </w:tc></w:tr>
</w:tbl>
"#,
        accent = accent,
        f = xml_escape(font),
        meta = xml_escape(&banner_meta),
        title = xml_multiline_text(&project.title),
        sub = xml_multiline_text(&project.subtitle),
    ));

    // Introduction paragraph
    if !project.introduction.trim().is_empty() {
        body.push_str(&format!(
            r#"<w:p><w:pPr><w:spacing w:before="200" w:after="220" w:line="280" w:lineRule="auto"/></w:pPr>
  <w:r><w:rPr><w:rFonts w:ascii="{f}" w:hAnsi="{f}"/><w:color w:val="334155"/><w:sz w:val="21"/></w:rPr>{intro}</w:r>
</w:p>
"#,
            f = xml_escape(font),
            intro = xml_multiline_text(project.introduction.trim()),
        ));
    }

    // Each step cleanly structured with keepNext so title never detaches from its screenshot!
    for (s, rid_opt) in steps.iter().zip(step_rids.iter()) {
        let meta_tag = if s.app_name.is_empty() {
            s.action_label.clone()
        } else {
            format!("{} • {}", s.action_label, s.app_name)
        };

        // Step heading paragraph (ECMA-376 pPr order: keepNext -> pBdr -> spacing)
        body.push_str(&format!(
            r#"<w:p>
  <w:pPr>
    <w:keepNext/>
    <w:pBdr><w:bottom w:val="single" w:sz="6" w:space="4" w:color="E2E8F0"/></w:pBdr>
    <w:spacing w:before="280" w:after="80"/>
  </w:pPr>
  <w:r><w:rPr><w:rFonts w:ascii="{f}" w:hAnsi="{f}"/><w:b/><w:color w:val="{accent}"/><w:sz w:val="26"/></w:rPr><w:t xml:space="preserve">{step_lbl} {num}  </w:t></w:r>
  <w:r><w:rPr><w:rFonts w:ascii="{f}" w:hAnsi="{f}"/><w:b/><w:color w:val="0F172A"/><w:sz w:val="26"/></w:rPr>{title}</w:r>
  <w:r><w:rPr><w:rFonts w:ascii="{f}" w:hAnsi="{f}"/><w:color w:val="64748B"/><w:sz w:val="18"/></w:rPr><w:t xml:space="preserve">   ({tag})</w:t></w:r>
</w:p>
"#,
            f = xml_escape(font),
            accent = accent,
            step_lbl = xml_escape(es.step_title),
            num = s.step_num,
            title = xml_multiline_text(&s.title),
            tag = xml_escape(&meta_tag),
        ));

        // Description (only emit <w:keepNext/> when followed by a screenshot or tip on this same step!)
        if !s.description.trim().is_empty() {
            let keep_next = if rid_opt.is_some() || !s.tip.trim().is_empty() {
                "<w:keepNext/>"
            } else {
                ""
            };
            body.push_str(&format!(
                r#"<w:p>
  <w:pPr>{keep_next}<w:spacing w:before="60" w:after="120" w:line="276" w:lineRule="auto"/></w:pPr>
  <w:r><w:rPr><w:rFonts w:ascii="{f}" w:hAnsi="{f}"/><w:color w:val="1E293B"/><w:sz w:val="21"/></w:rPr>{desc}</w:r>
</w:p>
"#,
                f = xml_escape(font),
                desc = xml_multiline_text(s.description.trim()),
            ));
        }

        // Screenshot image fitted cleanly inside margins (ECMA-376 pPr order: spacing -> jc)
        if let Some(rid) = rid_opt {
            if s.img_w > 0 && s.img_h > 0 {
                let aspect = s.img_w as f64 / s.img_h as f64;
                let w_emu = IMG_MAX_W_EMU;
                let h_emu = ((w_emu as f64) / aspect).round().min(4_200_000.0).max(10_000.0) as i64;
                let final_w = ((h_emu as f64) * aspect)
                    .round()
                    .min(IMG_MAX_W_EMU as f64)
                    .max(10_000.0) as i64;
                body.push_str(&format!(
                    r#"<w:p><w:pPr><w:spacing w:before="40" w:after="140"/><w:jc w:val="center"/></w:pPr>{}</w:p>
"#,
                    inline_image_run(rid, docpr_id, &format!("Stap{}", s.step_num), final_w, h_emu, true)
                ));
                docpr_id += 1;
            }
        }

        // Tip callout table (amber, strict ECMA-376 tblGrid + border order + trailing paragraph)
        if !s.tip.trim().is_empty() {
            body.push_str(&format!(
                r#"<w:tbl>
  <w:tblPr>
    <w:tblW w:w="9360" w:type="dxa"/>
    <w:tblBorders>
      <w:top w:val="none" w:sz="0" w:space="0" w:color="auto"/>
      <w:left w:val="single" w:sz="24" w:space="0" w:color="F59E0B"/>
      <w:bottom w:val="none" w:sz="0" w:space="0" w:color="auto"/>
      <w:right w:val="none" w:sz="0" w:space="0" w:color="auto"/>
    </w:tblBorders>
    <w:tblCellMar><w:top w:w="100" w:type="dxa"/><w:left w:w="180" w:type="dxa"/><w:bottom w:w="100" w:type="dxa"/><w:right w:w="160" w:type="dxa"/></w:tblCellMar>
  </w:tblPr>
  <w:tblGrid><w:gridCol w:w="9360"/></w:tblGrid>
  <w:tr><w:tc>
    <w:tcPr><w:tcW w:w="9360" w:type="dxa"/><w:shd w:val="clear" w:color="auto" w:fill="FEF3C7"/></w:tcPr>
    <w:p><w:pPr><w:spacing w:after="0"/></w:pPr>
      <w:r><w:rPr><w:rFonts w:ascii="{f}" w:hAnsi="{f}"/><w:b/><w:color w:val="92400E"/><w:sz w:val="19"/></w:rPr><w:t xml:space="preserve">Tip: </w:t></w:r>
      <w:r><w:rPr><w:rFonts w:ascii="{f}" w:hAnsi="{f}"/><w:color w:val="92400E"/><w:sz w:val="19"/></w:rPr>{tip}</w:r>
    </w:p>
  </w:tc></w:tr>
</w:tbl>
<w:p><w:pPr><w:spacing w:before="0" w:after="40"/></w:pPr></w:p>
"#,
                f = xml_escape(font),
                tip = xml_multiline_text(s.tip.trim()),
            ));
        }
    }

    // Microsoft Word requires a trailing paragraph before <w:sectPr> (never end a section directly on </w:tbl>).
    if body.trim_end().ends_with("</w:tbl>") || body.is_empty() {
        body.push_str("<w:p/>\n");
    }

    body
}

fn inline_image_run(rid: &str, id: u32, name: &str, cx: i64, cy: i64, with_border: bool) -> String {
    let safe_name = xml_escape(name);
    let file_name = if safe_name.ends_with(".png") || safe_name.ends_with(".jpg") {
        safe_name.clone()
    } else {
        format!("{safe_name}.jpg")
    };
    let border_xml = if with_border {
        r#"<a:ln w="9525"><a:solidFill><a:srgbClr val="CBD5E1"/></a:solidFill></a:ln>"#
    } else {
        ""
    };
    format!(
        r#"<w:r><w:drawing><wp:inline distT="0" distB="0" distL="0" distR="0"><wp:extent cx="{cx}" cy="{cy}"/><wp:effectExtent l="0" t="0" r="0" b="0"/><wp:docPr id="{id}" name="{safe_name}"/><wp:cNvGraphicFramePr><a:graphicFrameLocks xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main" noChangeAspect="1"/></wp:cNvGraphicFramePr><a:graphic xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main"><a:graphicData uri="http://schemas.openxmlformats.org/drawingml/2006/picture"><pic:pic xmlns:pic="http://schemas.openxmlformats.org/drawingml/2006/picture"><pic:nvPicPr><pic:cNvPr id="{id}" name="{file_name}"/><pic:cNvPicPr/></pic:nvPicPr><pic:blipFill><a:blip r:embed="{rid}"/><a:stretch><a:fillRect/></a:stretch></pic:blipFill><pic:spPr><a:xfrm><a:off x="0" y="0"/><a:ext cx="{cx}" cy="{cy}"/></a:xfrm><a:prstGeom prst="rect"><a:avLst/></a:prstGeom>{border_xml}</pic:spPr></pic:pic></a:graphicData></a:graphic></wp:inline></w:drawing></w:r>"#
    )
}

fn wrap_standalone_document_xml(body: &str) -> String {
    format!(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"
            xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships"
            xmlns:wp="http://schemas.openxmlformats.org/drawingml/2006/wordprocessingDrawing"
            xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main"
            xmlns:pic="http://schemas.openxmlformats.org/drawingml/2006/picture">
  <w:body>
{body}
    <w:sectPr>
      <w:headerReference w:type="default" r:id="rId2"/>
      <w:footerReference w:type="default" r:id="rId3"/>
      <w:pgSz w:w="11906" w:h="16838"/>
      <w:pgMar w:top="1134" w:right="1134" w:bottom="1134" w:left="1134" w:header="567" w:footer="567" w:gutter="0"/>
    </w:sectPr>
  </w:body>
</w:document>"#
    )
}

fn build_styles_xml(font: &str, accent: &str) -> String {
    let f = xml_escape(font);
    format!(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<w:styles xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main">
  <w:docDefaults>
    <w:rPrDefault><w:rPr><w:rFonts w:ascii="{f}" w:hAnsi="{f}"/><w:color w:val="1E293B"/><w:sz w:val="21"/></w:rPr></w:rPrDefault>
  </w:docDefaults>
  <w:style w:type="paragraph" w:default="1" w:styleId="Normal">
    <w:name w:val="Normal"/>
  </w:style>
  <w:style w:type="paragraph" w:styleId="Heading1">
    <w:name w:val="heading 1"/>
    <w:rPr><w:b/><w:color w:val="{accent}"/><w:sz w:val="32"/></w:rPr>
  </w:style>
</w:styles>"#
    )
}

fn build_header_xml(project: &Project, font: &str, accent: &str) -> String {
    let f = xml_escape(font);
    let comp = project.branding.company_name.trim();
    let header_text = if comp.is_empty() {
        xml_escape(&project.title)
    } else {
        format!("{}  \u{2022}  {}", xml_escape(&project.title), xml_escape(comp))
    };
    format!(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<w:hdr xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main">
  <w:p>
    <w:pPr><w:pBdr><w:bottom w:val="single" w:sz="4" w:space="4" w:color="{accent}"/></w:pBdr><w:jc w:val="right"/></w:pPr>
    <w:r><w:rPr><w:rFonts w:ascii="{f}" w:hAnsi="{f}"/><w:color w:val="64748B"/><w:sz w:val="16"/></w:rPr><w:t xml:space="preserve">{header_text}</w:t></w:r>
  </w:p>
</w:hdr>"#,
    )
}

fn build_footer_xml(project: &Project, font: &str) -> String {
    let f = xml_escape(font);
    let es = project.export_strings();
    let comp = project.branding.company_name.trim();
    let prefix = if comp.is_empty() {
        format!("{} ", es.page_word)
    } else {
        format!("{}  \u{2022}  {} ", xml_escape(comp), es.page_word)
    };
    format!(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<w:ftr xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main">
  <w:p>
    <w:pPr><w:jc w:val="center"/></w:pPr>
    <w:r><w:rPr><w:rFonts w:ascii="{f}" w:hAnsi="{f}"/><w:color w:val="94A3B8"/><w:sz w:val="16"/></w:rPr><w:t xml:space="preserve">{prefix}</w:t></w:r>
    <w:r><w:fldChar w:fldCharType="begin"/></w:r>
    <w:r><w:instrText xml:space="preserve"> PAGE </w:instrText></w:r>
    <w:r><w:fldChar w:fldCharType="separate"/></w:r>
    <w:r><w:rPr><w:rFonts w:ascii="{f}" w:hAnsi="{f}"/><w:color w:val="94A3B8"/><w:sz w:val="16"/></w:rPr><w:t>1</w:t></w:r>
    <w:r><w:fldChar w:fldCharType="end"/></w:r>
  </w:p>
</w:ftr>"#,
    )
}
fn rgb_hex(c: [u8; 3]) -> String {
    format!("{:02X}{:02X}{:02X}", c[0], c[1], c[2])
}

/// Escapes text for XML 1.0 and strips illegal XML 1.0 control characters
/// (which can otherwise appear in captured Windows UIA/keyboard strings and corrupt Word).
fn xml_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        let code = ch as u32;
        // XML 1.0 valid Char production
        let valid = code == 0x09
            || code == 0x0A
            || code == 0x0D
            || (0x20..=0xD7FF).contains(&code)
            || (0xE000..=0xFFFD).contains(&code)
            || (0x10000..=0x10FFFF).contains(&code);
        if !valid {
            continue;
        }
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            '\n' | '\r' => out.push(' '),
            _ => out.push(ch),
        }
    }
    out
}

/// Emits `<w:t xml:space="preserve">...</w:t>` runs separated by `<w:br/>` for newlines.
fn xml_multiline_text(s: &str) -> String {
    let normalized = s.replace("\r\n", "\n").replace('\r', "\n");
    let lines: Vec<&str> = normalized.split('\n').collect();
    let mut out = String::new();
    for (i, line) in lines.iter().enumerate() {
        if i > 0 {
            out.push_str("<w:br/>");
        }
        out.push_str(r#"<w:t xml:space="preserve">"#);
        out.push_str(&xml_escape(line));
        out.push_str("</w:t>");
    }
    out
}

fn write_zip_str(
    zip: &mut ZipWriter<File>,
    name: &str,
    content: &str,
    opts: SimpleFileOptions,
) -> Result<(), String> {
    zip.start_file(name, opts).map_err(|e| e.to_string())?;
    zip.write_all(content.as_bytes()).map_err(|e| e.to_string())
}

const DEFAULT_SECT_PR: &str = r#"<w:sectPr><w:pgSz w:w="11906" w:h="16838"/><w:pgMar w:top="1134" w:right="1134" w:bottom="1134" w:left="1134" w:header="567" w:footer="567" w:gutter="0"/></w:sectPr>"#;

const STANDALONE_CONTENT_TYPES: &str = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types">
  <Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/>
  <Default Extension="xml" ContentType="application/xml"/>
  <Default Extension="jpg" ContentType="image/jpeg"/>
  <Default Extension="jpeg" ContentType="image/jpeg"/>
  <Default Extension="png" ContentType="image/png"/>
  <Override PartName="/word/document.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml"/>
  <Override PartName="/word/styles.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.styles+xml"/>
  <Override PartName="/word/header1.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.header+xml"/>
  <Override PartName="/word/footer1.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.footer+xml"/>
  <Override PartName="/docProps/core.xml" ContentType="application/vnd.openxmlformats-package.core-properties+xml"/>
</Types>"#;

const STANDALONE_ROOT_RELS: &str = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
  <Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="word/document.xml"/>
  <Relationship Id="rId2" Type="http://schemas.openxmlformats.org/package/2006/relationships/metadata/core-properties" Target="docProps/core.xml"/>
</Relationships>"#;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::BrandingConfig;
    use crate::sample;
    use std::collections::HashSet;

    #[test]
    fn docx_standalone_and_template_injection_both_valid() {
        let tmp = std::env::temp_dir().join("guideslide_docx_test");
        let _ = std::fs::remove_dir_all(&tmp);
        let mut proj = sample::create_demo_project(&tmp, BrandingConfig::default()).unwrap();
        // Inject control char + multiline text + final-step tip to stress-test XML validity
        proj.steps[0].title = "Klik op\x0B '+ Nieuwe\x1B factuur'".to_string();
        proj.steps[0].description = "Eerste regel.\nTweede regel met & <tekens>.".to_string();
        if let Some(last) = proj.steps.last_mut() {
            last.tip = "Controleer alles nog één keer.".to_string();
        }

        // 1. Standalone export
        let standalone = tmp.join("standalone.docx");
        export_docx(&proj, &tmp, &standalone, 90).unwrap();
        assert_valid_docx_archive(&standalone);

        // 2. Simulate a real minified Microsoft Word corporate template with tricky edge cases:
        //    - single-line XML with UTF-8 BOM
        //    - [Content_Types].xml has Extension="jpeg" ONLY (missing "jpg") + dotx content-type
        //    - <w:document> already declares xmlns:a= and xmlns:r= (missing xmlns:wp= and xmlns:pic=)
        //    - single-line document.xml.rels containing a previous rIdGsStep1 entry
        let corp_tpl = tmp.join("corporate_template.docx");
        {
            let f = File::create(&corp_tpl).unwrap();
            let mut z = ZipWriter::new(f);
            let opts = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);
            write_zip_str(
                &mut z,
                "[Content_Types].xml",
                "\u{FEFF}<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?><Types xmlns=\"http://schemas.openxmlformats.org/package/2006/content-types\"><Default Extension=\"rels\" ContentType=\"application/vnd.openxmlformats-package.relationships+xml\"/><Default Extension=\"xml\" ContentType=\"application/xml\"/><Default Extension=\"jpeg\" ContentType=\"image/jpeg\"/><Override PartName=\"/word/document.xml\" ContentType=\"application/vnd.openxmlformats-officedocument.wordprocessingml.template.main+xml\"/><Override PartName=\"/word/header1.xml\" ContentType=\"application/vnd.openxmlformats-officedocument.wordprocessingml.header+xml\"/><Override PartName=\"/word/footer1.xml\" ContentType=\"application/vnd.openxmlformats-officedocument.wordprocessingml.footer+xml\"/></Types>",
                opts,
            ).unwrap();
            write_zip_str(&mut z, "_rels/.rels", STANDALONE_ROOT_RELS, opts).unwrap();
            write_zip_str(
                &mut z,
                "word/_rels/document.xml.rels",
                "\u{FEFF}<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?><Relationships xmlns=\"http://schemas.openxmlformats.org/package/2006/relationships\"><Relationship Id=\"rId2\" Type=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships/header\" Target=\"header1.xml\"/><Relationship Id=\"rId3\" Type=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships/footer\" Target=\"footer1.xml\"/><Relationship Id=\"rIdGsStep1\" Type=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships/image\" Target=\"media/gs_step_1.jpg\"/></Relationships>",
                opts,
            ).unwrap();
            write_zip_str(&mut z, "word/header1.xml", &build_header_xml(&proj, "Calibri", "2B59F0"), opts).unwrap();
            write_zip_str(&mut z, "word/footer1.xml", &build_footer_xml(&proj, "Calibri"), opts).unwrap();
            write_zip_str(
                &mut z,
                "word/document.xml",
                "\u{FEFF}<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?><w:document xmlns:w=\"http://schemas.openxmlformats.org/wordprocessingml/2006/main\" xmlns:r=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships\" xmlns:a=\"http://schemas.openxmlformats.org/drawingml/2006/main\"><w:body><w:p><w:r><w:t>Template placeholder</w:t></w:r></w:p><w:sectPr><w:headerReference w:type=\"default\" r:id=\"rId2\"/><w:footerReference w:type=\"default\" r:id=\"rId3\"/><w:pgSz w:w=\"11906\" w:h=\"16838\"/></w:sectPr></w:body></w:document>",
                opts,
            ).unwrap();
            z.finish().unwrap();
        }

        proj.branding.docx_template_path = Some(corp_tpl.to_string_lossy().to_string());
        let injected = tmp.join("injected_template.docx");
        export_docx(&proj, &tmp, &injected, 90).unwrap();
        assert_valid_docx_archive(&injected);

        // Optional E2E verification with a genuine Microsoft Word .dotx template when env vars are set
        if let (Ok(real_tpl), Ok(out_inj), Ok(out_std)) = (
            std::env::var("GS_VERIFY_TPL"),
            std::env::var("GS_VERIFY_OUT"),
            std::env::var("GS_VERIFY_STANDALONE"),
        ) {
            proj.branding.docx_template_path = None;
            export_docx(&proj, &tmp, Path::new(&out_std), 90).unwrap();
            proj.branding.docx_template_path = Some(real_tpl);
            export_docx(&proj, &tmp, Path::new(&out_inj), 90).unwrap();
        }

        let _ = std::fs::remove_dir_all(&tmp);
    }

    fn assert_valid_docx_archive(path: &Path) {
        let f = File::open(path).unwrap();
        let mut z = ZipArchive::new(f).unwrap();
        let mut names = HashSet::new();
        for i in 0..z.len() {
            names.insert(z.by_index(i).unwrap().name().to_string());
        }
        assert!(names.contains("word/document.xml"));
        assert!(names.contains("word/header1.xml"));
        assert!(names.contains("word/footer1.xml"));
        assert!(names.contains("word/media/gs_step_1.jpg"));

        // Verify [Content_Types].xml explicitly registers Extension="jpg" and uses document.main+xml
        let mut ct = String::new();
        z.by_name("[Content_Types].xml").unwrap().read_to_string(&mut ct).unwrap();
        assert!(ct.to_ascii_lowercase().contains("extension=\"jpg\""));
        assert!(ct.contains("wordprocessingml.document.main+xml"));
        assert!(!ct.contains("wordprocessingml.template.main+xml"));

        // Verify document.xml.rels preserved header/footer rels and has rIdGsStep1 once
        let mut rels = String::new();
        z.by_name("word/_rels/document.xml.rels").unwrap().read_to_string(&mut rels).unwrap();
        assert!(rels.contains("header1.xml"));
        assert!(rels.contains("footer1.xml"));
        assert_eq!(rels.matches("Id=\"rIdGsStep1\"").count(), 1);

        // Verify document.xml has no duplicate xmlns attrs on <w:document>, has <w:tblGrid>, and strips control chars
        let mut doc = String::new();
        z.by_name("word/document.xml").unwrap().read_to_string(&mut doc).unwrap();
        assert!(!doc.starts_with('\u{FEFF}'));
        assert!(!doc.contains('\x0B'));
        assert!(!doc.contains('\x1B'));
        assert!(doc.contains("<w:tblGrid>"));
        assert!(doc.contains("<wp:effectExtent"));
        let doc_open_end = doc.find('>').unwrap();
        let doc_tag_start = doc.find("<w:document").unwrap();
        let doc_tag_end = doc_tag_start + doc[doc_tag_start..].find('>').unwrap();
        let _ = doc_open_end;
        let open_tag = &doc[doc_tag_start..doc_tag_end];
        assert_eq!(open_tag.matches("xmlns:a=").count(), 1);
        assert_eq!(open_tag.matches("xmlns:r=").count(), 1);
        assert_eq!(open_tag.matches("xmlns:wp=").count(), 1);
        assert_eq!(open_tag.matches("xmlns:pic=").count(), 1);

        // Strictly verify every WordprocessingML XML part uses the ECMA-376 /2006/main namespace!
        for part in ["word/document.xml", "word/styles.xml", "word/header1.xml", "word/footer1.xml"] {
            if names.contains(part) {
                let mut xml = String::new();
                z.by_name(part).unwrap().read_to_string(&mut xml).unwrap();
                assert!(
                    xml.contains("http://schemas.openxmlformats.org/wordprocessingml/2006/main"),
                    "{part} missing official WordprocessingML 2006/main namespace"
                );
                assert!(
                    !xml.contains("http://schemas.openxmlformats.org/wordprocessingml/main"),
                    "{part} contains invalid WordprocessingML namespace without /2006/"
                );
            }
        }
    }
}
