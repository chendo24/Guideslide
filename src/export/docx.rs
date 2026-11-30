use crate::model::Project;
use crate::render::{render_step_image, FontSet};
use image::codecs::jpeg::JpegEncoder;
use image::GenericImageView;
use std::fs::File;
use std::io::{Read, Write};
use std::path::Path;
use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, ZipArchive, ZipWriter};

const IMG_MAX_W_EMU: i64 = 5_760_000; // ~6.3 in (fits A4 nicely inside standard margins)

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
    let fonts = FontSet::load();
    let jq = jpeg_quality.clamp(65, 98);

    let mut prepared = Vec::with_capacity(project.steps.len());
    for (idx, step) in project.steps.iter().enumerate() {
        let mut jpeg_bytes = None;
        let mut img_w = 0u32;
        let mut img_h = 0u32;

        if let Some(shot_path) = Project::resolve_screenshot_path(project_dir, step) {
            if let Ok(dyn_img) = image::open(&shot_path) {
                let rgba = dyn_img.to_rgba8();
                let rendered =
                    render_step_image(&rgba, step, idx + 1, &project.branding, &fonts, true);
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

        prepared.push(PreparedDocxStep {
            step_num: idx + 1,
            title: step.title.clone(),
            description: step.description.clone(),
            tip: step.tip.clone(),
            action_label: step.kind.label_nl().to_string(),
            app_name: step.ui_info.app_name.clone(),
            jpeg_bytes,
            img_w,
            img_h,
        });
    }

    if let Some(ref tpl_str) = project.branding.docx_template_path {
        let tpl_path = Path::new(tpl_str);
        if tpl_path.exists() {
            return export_into_word_template(project, &prepared, tpl_path, output_path);
        }
    }

    export_standalone_docx(project, &prepared, output_path)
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
    // Skip any previously-injected Guideslide step images so re-importing a Guideslide .docx never duplicates filenames!
    for i in 0..tpl_zip.len() {
        let mut entry = tpl_zip.by_index(i).map_err(|e| e.to_string())?;
        let name = entry.name().to_string();
        if entry.is_dir() {
            continue;
        }
        if name.starts_with("word/media/gs_step_") {
            continue;
        }
        if name == "word/document.xml" {
            entry.read_to_string(&mut doc_xml).map_err(|e| e.to_string())?;
            continue;
        }
        if name == "word/_rels/document.xml.rels" {
            entry
                .read_to_string(&mut doc_rels_xml)
                .map_err(|e| e.to_string())?;
            continue;
        }
        if name == "[Content_Types].xml" {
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

    // Ensure JPEG extension is registered in [Content_Types].xml
    if !content_types_xml.contains("Extension=\"jpeg\"") && !content_types_xml.contains("Extension=\"jpg\"") {
        if let Some(pos) = content_types_xml.find("</Types>") {
            content_types_xml.insert_str(
                pos,
                r#"  <Default Extension="jpg" ContentType="image/jpeg"/>"#,
            );
        }
    }
    write_zip_str(&mut out_zip, "[Content_Types].xml", &content_types_xml, opts)?;

    // Write step screenshots into word/media/gs_step_{N}.jpg and add non-colliding rIds
    let mut extra_rels = String::new();
    let mut step_rids: Vec<Option<String>> = Vec::with_capacity(steps.len());
    for s in steps {
        if let Some(ref bytes) = s.jpeg_bytes {
            let media_rel = format!("media/gs_step_{}.jpg", s.step_num);
            let media_full = format!("word/{media_rel}");
            out_zip
                .start_file(&media_full, opts)
                .map_err(|e| e.to_string())?;
            out_zip.write_all(bytes).map_err(|e| e.to_string())?;

            let rid = format!("rIdGsStep{}", s.step_num);
            extra_rels.push_str(&format!(
                r#"  <Relationship Id="{rid}" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/image" Target="{media_rel}"/>"#
            ));
            extra_rels.push('\n');
            step_rids.push(Some(rid));
        } else {
            step_rids.push(None);
        }
    }

    // Strip any previously-injected Guideslide step relationships if template came from Guideslide
    if doc_rels_xml.contains("rIdGsStep") {
        doc_rels_xml = doc_rels_xml
            .lines()
            .filter(|line| !line.contains("rIdGsStep"))
            .collect::<Vec<_>>()
            .join("\n");
    }

    if doc_rels_xml.trim().is_empty() {
        doc_rels_xml = format!(
            r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
{extra_rels}</Relationships>"#
        );
    } else if let Some(pos) = doc_rels_xml.rfind("</Relationships>") {
        doc_rels_xml.insert_str(pos, &extra_rels);
    }
    write_zip_str(&mut out_zip, "word/_rels/document.xml.rels", &doc_rels_xml, opts)?;

    // Build guide body XML using the template's extracted accent color & font!
    let guide_body = build_guide_body_xml(project, steps, &step_rids, None);

    // Inject cleanly into template's <w:body> while strictly preserving its <w:sectPr> (headers/footers/margins)!
    let final_doc_xml = inject_into_document_xml(&doc_xml, &guide_body);
    write_zip_str(&mut out_zip, "word/document.xml", &final_doc_xml, opts)?;

    out_zip.finish().map_err(|e| e.to_string())?;
    Ok(())
}

fn inject_into_document_xml(template_doc: &str, guide_body: &str) -> String {
    // Ensure required drawing namespaces exist on <w:document ...>
    let mut doc = template_doc.to_string();
    if !doc.contains("xmlns:wp=") {
        if let Some(pos) = doc.find("<w:document ") {
            doc.insert_str(
                pos + 12,
                r#"xmlns:wp="http://schemas.openxmlformats.org/drawingml/2006/wordprocessingDrawing" xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main" xmlns:pic="http://schemas.openxmlformats.org/drawingml/2006/picture" "#,
            );
        }
    }

    // Preserve <w:sectPr>...</w:sectPr> at the end of <w:body> (carries headers, footers & page margins!)
    let sect_pr = if let (Some(s_start), Some(s_end)) = (doc.rfind("<w:sectPr"), doc.rfind("</w:sectPr>")) {
        doc[s_start..s_end + "</w:sectPr>".len()].to_string()
    } else {
        DEFAULT_SECT_PR.to_string()
    };

    if let (Some(b_open_start), Some(b_close)) = (doc.find("<w:body"), doc.rfind("</w:body>")) {
        if let Some(gt_rel) = doc[b_open_start..].find('>') {
            let body_content_start = b_open_start + gt_rel + 1;
            let mut out = String::with_capacity(doc.len() + guide_body.len());
            out.push_str(&doc[..body_content_start]);
            out.push('\n');
            out.push_str(guide_body);
            out.push('\n');
            out.push_str(&sect_pr);
            out.push('\n');
            out.push_str(&doc[b_close..]);
            return out;
        }
    }

    // Fallback: wrap cleanly
    wrap_standalone_document_xml(guide_body)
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

    if let Some(ref lp) = project.branding.logo_path {
        let p = Path::new(lp);
        if p.exists() {
            if let Ok(img) = image::open(p) {
                let (lw, lh) = img.dimensions();
                if let Ok(raw_bytes) = std::fs::read(p) {
                    zip.start_file("word/media/company_logo.png", opts)
                        .map_err(|e| e.to_string())?;
                    zip.write_all(&raw_bytes).map_err(|e| e.to_string())?;
                    doc_rels.push_str(
                        r#"  <Relationship Id="rIdGsLogo" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/image" Target="media/company_logo.png"/>"#,
                    );
                    doc_rels.push('\n');
                    // Scale logo neatly to max height 0.55 in (~502920 EMU)
                    let target_h = 460_000i64;
                    let aspect = lw as f64 / lh.max(1) as f64;
                    let target_w = ((target_h as f64) * aspect).round().min(2_100_000.0) as i64;
                    logo_info = Some(("rIdGsLogo".to_string(), target_w, target_h));
                }
            }
        }
    }

    let mut step_rids: Vec<Option<String>> = Vec::with_capacity(steps.len());
    for s in steps {
        if let Some(ref bytes) = s.jpeg_bytes {
            let media_rel = format!("media/gs_step_{}.jpg", s.step_num);
            zip.start_file(format!("word/{media_rel}"), opts)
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
    let date_str = project.updated_at.format("%d-%m-%Y").to_string();
    let company = if project.branding.company_name.trim().is_empty() {
        "Guideslide"
    } else {
        project.branding.company_name.trim()
    };

    let mut body = String::new();
    let mut docpr_id = 10u32;

    // Optional imported company logo at top
    if let Some((rid, lw, lh)) = logo_info {
        body.push_str(&format!(
            r#"<w:p><w:pPr><w:spacing w:after="160"/></w:pPr>{}</w:p>"#,
            inline_image_run(rid, docpr_id, "CompanyLogo", *lw, *lh)
        ));
        docpr_id += 1;
    }

    // Hero Title Banner Table (brand accent left border + soft tint)
    body.push_str(&format!(
        r#"<w:tbl>
  <w:tblPr>
    <w:tblW w:w="9360" w:type="dxa"/>
    <w:tblBorders>
      <w:top w:val="none"/><w:right w:val="none"/><w:bottom w:val="none"/>
      <w:left w:val="single" w:sz="36" w:space="0" w:color="{accent}"/>
    </w:tblBorders>
    <w:tblCellMar><w:top w:w="180" w:type="dxa"/><w:left w:w="240" w:type="dxa"/><w:bottom w:w="180" w:type="dxa"/><w:right w:w="220" w:type="dxa"/></w:tblCellMar>
  </w:tblPr>
  <w:tr><w:tc>
    <w:tcPr><w:shd w:val="clear" w:color="auto" w:fill="F1F5F9"/></w:tcPr>
    <w:p><w:pPr><w:spacing w:after="60"/></w:pPr>
      <w:r><w:rPr><w:rFonts w:ascii="{f}" w:hAnsi="{f}"/><w:b/><w:color w:val="{accent}"/><w:sz w:val="18"/></w:rPr><w:t>HANDLEIDING  •  {comp}  •  {cnt} STAPPEN  •  {date}</w:t></w:r>
    </w:p>
    <w:p><w:pPr><w:spacing w:after="80"/></w:pPr>
      <w:r><w:rPr><w:rFonts w:ascii="{f}" w:hAnsi="{f}"/><w:b/><w:color w:val="0F172A"/><w:sz w:val="44"/></w:rPr><w:t>{title}</w:t></w:r>
    </w:p>
    <w:p><w:pPr><w:spacing w:after="0"/></w:pPr>
      <w:r><w:rPr><w:rFonts w:ascii="{f}" w:hAnsi="{f}"/><w:color w:val="475569"/><w:sz w:val="22"/></w:rPr><w:t>{sub}</w:t></w:r>
    </w:p>
  </w:tc></w:tr>
</w:tbl>
"#,
        accent = accent,
        f = xml_escape(font),
        comp = xml_escape(&company.to_uppercase()),
        cnt = steps.len(),
        date = date_str,
        title = xml_escape(&project.title),
        sub = xml_escape(&project.subtitle),
    ));

    // Introduction paragraph
    if !project.introduction.trim().is_empty() {
        body.push_str(&format!(
            r#"<w:p><w:pPr><w:spacing w:before="200" w:after="220" w:line="280" w:lineRule="auto"/></w:pPr>
  <w:r><w:rPr><w:rFonts w:ascii="{f}" w:hAnsi="{f}"/><w:color w:val="334155"/><w:sz w:val="21"/></w:rPr><w:t xml:space="preserve">{intro}</w:t></w:r>
</w:p>
"#,
            f = xml_escape(font),
            intro = xml_escape(project.introduction.trim()),
        ));
    }

    // Each step cleanly structured with keepNext so title never detaches from its screenshot!
    for (s, rid_opt) in steps.iter().zip(step_rids.iter()) {
        let meta_tag = if s.app_name.is_empty() {
            s.action_label.clone()
        } else {
            format!("{} • {}", s.action_label, s.app_name)
        };

        // Step heading paragraph
        body.push_str(&format!(
            r#"<w:p>
  <w:pPr>
    <w:keepNext/>
    <w:spacing w:before="280" w:after="80"/>
    <w:pBdr><w:bottom w:val="single" w:sz="6" w:space="4" w:color="E2E8F0"/></w:pBdr>
  </w:pPr>
  <w:r><w:rPr><w:rFonts w:ascii="{f}" w:hAnsi="{f}"/><w:b/><w:color w:val="{accent}"/><w:sz w:val="26"/></w:rPr><w:t xml:space="preserve">Stap {num}  </w:t></w:r>
  <w:r><w:rPr><w:rFonts w:ascii="{f}" w:hAnsi="{f}"/><w:b/><w:color w:val="0F172A"/><w:sz w:val="26"/></w:rPr><w:t>{title}</w:t></w:r>
  <w:r><w:rPr><w:rFonts w:ascii="{f}" w:hAnsi="{f}"/><w:color w:val="64748B"/><w:sz w:val="18"/></w:rPr><w:t xml:space="preserve">   ({tag})</w:t></w:r>
</w:p>
"#,
            f = xml_escape(font),
            accent = accent,
            num = s.step_num,
            title = xml_escape(&s.title),
            tag = xml_escape(&meta_tag),
        ));

        // Description
        if !s.description.trim().is_empty() {
            body.push_str(&format!(
                r#"<w:p>
  <w:pPr><w:keepNext/><w:spacing w:before="60" w:after="120" w:line="276" w:lineRule="auto"/></w:pPr>
  <w:r><w:rPr><w:rFonts w:ascii="{f}" w:hAnsi="{f}"/><w:color w:val="1E293B"/><w:sz w:val="21"/></w:rPr><w:t xml:space="preserve">{desc}</w:t></w:r>
</w:p>
"#,
                f = xml_escape(font),
                desc = xml_escape(s.description.trim()),
            ));
        }

        // Screenshot image fitted cleanly inside margins
        if let Some(rid) = rid_opt {
            if s.img_w > 0 && s.img_h > 0 {
                let aspect = s.img_w as f64 / s.img_h as f64;
                let w_emu = IMG_MAX_W_EMU;
                let h_emu = ((w_emu as f64) / aspect).round().min(4_200_000.0) as i64;
                let final_w = ((h_emu as f64) * aspect).round().min(IMG_MAX_W_EMU as f64) as i64;
                body.push_str(&format!(
                    r#"<w:p><w:pPr><w:jc w:val="center"/><w:spacing w:before="40" w:after="140"/></w:pPr>{}</w:p>
"#,
                    inline_image_run(rid, docpr_id, &format!("Stap{}", s.step_num), final_w, h_emu)
                ));
                docpr_id += 1;
            }
        }

        // Tip callout table (amber)
        if !s.tip.trim().is_empty() {
            body.push_str(&format!(
                r#"<w:tbl>
  <w:tblPr>
    <w:tblW w:w="9360" w:type="dxa"/>
    <w:tblBorders>
      <w:top w:val="none"/><w:right w:val="none"/><w:bottom w:val="none"/>
      <w:left w:val="single" w:sz="24" w:space="0" w:color="F59E0B"/>
    </w:tblBorders>
    <w:tblCellMar><w:top w:w="100" w:type="dxa"/><w:left w:w="180" w:type="dxa"/><w:bottom w:w="100" w:type="dxa"/><w:right w:w="160" w:type="dxa"/></w:tblCellMar>
  </w:tblPr>
  <w:tr><w:tc>
    <w:tcPr><w:shd w:val="clear" w:color="auto" w:fill="FEF3C7"/></w:tcPr>
    <w:p><w:pPr><w:spacing w:after="0"/></w:pPr>
      <w:r><w:rPr><w:rFonts w:ascii="{f}" w:hAnsi="{f}"/><w:b/><w:color w:val="92400E"/><w:sz w:val="19"/></w:rPr><w:t xml:space="preserve">Tip: </w:t></w:r>
      <w:r><w:rPr><w:rFonts w:ascii="{f}" w:hAnsi="{f}"/><w:color w:val="92400E"/><w:sz w:val="19"/></w:rPr><w:t xml:space="preserve">{tip}</w:t></w:r>
    </w:p>
  </w:tc></w:tr>
</w:tbl>
"#,
                f = xml_escape(font),
                tip = xml_escape(s.tip.trim()),
            ));
        }
    }

    body
}

fn inline_image_run(rid: &str, id: u32, name: &str, cx: i64, cy: i64) -> String {
    format!(
        r#"<w:r><w:drawing><wp:inline distT="0" distB="0" distL="0" distR="0"><wp:extent cx="{cx}" cy="{cy}"/><wp:docPr id="{id}" name="{name}"/><wp:cNvGraphicFramePr><a:graphicFrameLocks xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main" noChangeAspect="1"/></wp:cNvGraphicFramePr><a:graphic xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main"><a:graphicData uri="http://schemas.openxmlformats.org/drawingml/2006/picture"><pic:pic xmlns:pic="http://schemas.openxmlformats.org/drawingml/2006/picture"><pic:nvPicPr><pic:cNvPr id="{id}" name="{name}"/><pic:cNvPicPr/></pic:nvPicPr><pic:blipFill><a:blip r:embed="{rid}"/><a:stretch><a:fillRect/></a:stretch></pic:blipFill><pic:spPr><a:xfrm><a:off x="0" y="0"/><a:ext cx="{cx}" cy="{cy}"/></a:xfrm><a:prstGeom prst="rect"><a:avLst/></a:prstGeom><a:ln w="9525"><a:solidFill><a:srgbClr val="CBD5E1"/></a:solidFill></a:ln></pic:spPr></pic:pic></a:graphicData></a:graphic></wp:inline></w:drawing></w:r>"#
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
    <w:rPrDefault><w:rPr><w:rFonts w:ascii="{f}" w:hAnsi="{f}"/><w:sz w:val="21"/><w:color w:val="1E293B"/></w:rPr></w:rPrDefault>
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
    format!(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<w:hdr xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main">
  <w:p>
    <w:pPr><w:jc w:val="right"/><w:pBdr><w:bottom w:val="single" w:sz="4" w:space="4" w:color="{accent}"/></w:pBdr></w:pPr>
    <w:r><w:rPr><w:rFonts w:ascii="{f}" w:hAnsi="{f}"/><w:color w:val="64748B"/><w:sz w:val="16"/></w:rPr><w:t>{title}  •  {comp}</w:t></w:r>
  </w:p>
</w:hdr>"#,
        title = xml_escape(&project.title),
        comp = xml_escape(&project.branding.company_name),
    )
}

fn build_footer_xml(project: &Project, font: &str) -> String {
    let f = xml_escape(font);
    format!(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<w:ftr xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main">
  <w:p>
    <w:pPr><w:jc w:val="center"/></w:pPr>
    <w:r><w:rPr><w:rFonts w:ascii="{f}" w:hAnsi="{f}"/><w:color w:val="94A3B8"/><w:sz w:val="16"/></w:rPr><w:t xml:space="preserve">{comp}  •  Pagina </w:t></w:r>
    <w:r><w:fldChar w:fldCharType="begin"/></w:r>
    <w:r><w:instrText xml:space="preserve"> PAGE </w:instrText></w:r>
    <w:r><w:fldChar w:fldCharType="separate"/></w:r>
    <w:r><w:rPr><w:rFonts w:ascii="{f}" w:hAnsi="{f}"/><w:color w:val="94A3B8"/><w:sz w:val="16"/></w:rPr><w:t>1</w:t></w:r>
    <w:r><w:fldChar w:fldCharType="end"/></w:r>
  </w:p>
</w:ftr>"#,
        comp = xml_escape(&project.branding.company_name),
    )
}

fn rgb_hex(c: [u8; 3]) -> String {
    format!("{:02X}{:02X}{:02X}", c[0], c[1], c[2])
}

fn xml_escape(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&apos;")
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
    use crate::brand_import;
    use crate::model::BrandingConfig;
    use crate::sample;
    use std::collections::HashSet;

    #[test]
    fn docx_standalone_and_template_injection_both_valid() {
        let tmp = std::env::temp_dir().join("guideslide_docx_test");
        let _ = std::fs::remove_dir_all(&tmp);
        let mut proj = sample::create_demo_project(&tmp, BrandingConfig::default()).unwrap();

        // 1. Standalone export
        let standalone = tmp.join("standalone.docx");
        export_docx(&proj, &tmp, &standalone, 90).unwrap();
        assert_valid_docx_archive(&standalone);

        // 2. Import that standalone.docx as a company letterhead template & re-export into it!
        let mut new_brand = BrandingConfig::default();
        let imp = brand_import::import_brand_from_file(&standalone, &mut new_brand).unwrap();
        assert!(imp.docx_template_attached);
        proj.branding = new_brand;

        let injected = tmp.join("injected_template.docx");
        export_docx(&proj, &tmp, &injected, 90).unwrap();
        assert_valid_docx_archive(&injected);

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
    }
}
