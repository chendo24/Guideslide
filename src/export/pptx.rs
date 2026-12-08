use crate::model::{NormRect, Project, Step, StepKind};
use crate::render::{render_step_image, FontSet};
use image::codecs::png::{CompressionType, FilterType as PngFilterType, PngEncoder};
use image::ImageEncoder;
use std::fs::File;
use std::io::{Cursor, Write};
use std::path::Path;
use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, ZipWriter};

const SLIDE_W_EMU: i64 = 12_192_000; // 13.333 in (16:9 widescreen)
const SLIDE_H_EMU: i64 = 6_858_000; // 7.5 in

/// Exports the guide to a 100% ECMA-376 / Microsoft PowerPoint spec-compliant,
/// editable 16:9 PowerPoint (.pptx) file with native shapes for click rings, badges,
/// element highlight boxes, and clean editable text cards.
pub fn export_pptx(
    project: &Project,
    project_dir: &Path,
    output_path: &Path,
) -> Result<(), String> {
    let tmp_path = crate::export::sibling_temp_path(output_path);
    let res = export_pptx_to_file(project, project_dir, &tmp_path);
    if let Err(e) = res {
        let _ = std::fs::remove_file(&tmp_path);
        return Err(e);
    }
    crate::export::atomic_replace_file(&tmp_path, output_path)
}

fn export_pptx_to_file(
    project: &Project,
    project_dir: &Path,
    output_path: &Path,
) -> Result<(), String> {
    if let Some(parent) = output_path.parent() {
        if !parent.as_os_str().is_empty() {
            let _ = std::fs::create_dir_all(parent);
        }
    }
    let file = File::create(output_path)
        .map_err(|e| format!("Kon PowerPoint bestand niet aanmaken: {e}"))?;
    let mut zip = ZipWriter::new(file);
    let opts = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);
    let opts_stored = SimpleFileOptions::default().compression_method(CompressionMethod::Stored);

    let fonts = FontSet::global();
    let total_slides = project.steps.len() + 2; // Cover + Steps + Outro
    let accent_hex = rgb_hex(project.branding.accent_color);

    // 1. [Content_Types].xml
    let mut ct_slides = String::new();
    for i in 1..=total_slides {
        ct_slides.push_str(&format!(
            r#"  <Override PartName="/ppt/slides/slide{i}.xml" ContentType="application/vnd.openxmlformats-officedocument.presentationml.slide+xml"/>"#
        ));
        ct_slides.push('\n');
    }
    let content_types = format!(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types">
  <Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/>
  <Default Extension="xml" ContentType="application/xml"/>
  <Default Extension="png" ContentType="image/png"/>
  <Default Extension="jpeg" ContentType="image/jpeg"/>
  <Override PartName="/ppt/presentation.xml" ContentType="application/vnd.openxmlformats-officedocument.presentationml.presentation.main+xml"/>
  <Override PartName="/ppt/presProps.xml" ContentType="application/vnd.openxmlformats-officedocument.presentationml.presProps+xml"/>
  <Override PartName="/ppt/viewProps.xml" ContentType="application/vnd.openxmlformats-officedocument.presentationml.viewProps+xml"/>
  <Override PartName="/ppt/tableStyles.xml" ContentType="application/vnd.openxmlformats-officedocument.presentationml.tableStyles+xml"/>
  <Override PartName="/ppt/slideMasters/slideMaster1.xml" ContentType="application/vnd.openxmlformats-officedocument.presentationml.slideMaster+xml"/>
  <Override PartName="/ppt/slideLayouts/slideLayout1.xml" ContentType="application/vnd.openxmlformats-officedocument.presentationml.slideLayout+xml"/>
  <Override PartName="/ppt/theme/theme1.xml" ContentType="application/vnd.openxmlformats-officedocument.theme+xml"/>
  <Override PartName="/docProps/core.xml" ContentType="application/vnd.openxmlformats-package.core-properties+xml"/>
  <Override PartName="/docProps/app.xml" ContentType="application/vnd.openxmlformats-officedocument.extended-properties+xml"/>
{ct_slides}</Types>"#
    );
    write_zip_str(&mut zip, "[Content_Types].xml", &content_types, opts)?;

    // 2. _rels/.rels
    let root_rels = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
  <Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="ppt/presentation.xml"/>
  <Relationship Id="rId2" Type="http://schemas.openxmlformats.org/package/2006/relationships/metadata/core-properties" Target="docProps/core.xml"/>
  <Relationship Id="rId3" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/extended-properties" Target="docProps/app.xml"/>
</Relationships>"#;
    write_zip_str(&mut zip, "_rels/.rels", root_rels, opts)?;

    // 3. docProps/core.xml & docProps/app.xml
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

    let app_xml = format!(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Properties xmlns="http://schemas.openxmlformats.org/officeDocument/2006/extended-properties">
  <PresentationFormat>Widescreen</PresentationFormat>
  <Slides>{total_slides}</Slides>
  <Application>Guideslide</Application>
</Properties>"#
    );
    write_zip_str(&mut zip, "docProps/app.xml", &app_xml, opts)?;

    // 4. ppt/presentation.xml & ppt/_rels/presentation.xml.rels
    let mut sld_id_list = String::new();
    let mut pres_rels = String::from(
        r#"  <Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/slideMaster" Target="slideMasters/slideMaster1.xml"/>
  <Relationship Id="rId2" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/presProps" Target="presProps.xml"/>
  <Relationship Id="rId3" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/viewProps" Target="viewProps.xml"/>
  <Relationship Id="rId4" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/tableStyles" Target="tableStyles.xml"/>
"#,
    );
    for i in 1..=total_slides {
        let rid = i + 4;
        let sid = 255 + i;
        sld_id_list.push_str(&format!(
            r#"    <p:sldId id="{sid}" r:id="rId{rid}"/>"#
        ));
        sld_id_list.push('\n');
        pres_rels.push_str(&format!(
            r#"  <Relationship Id="rId{rid}" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/slide" Target="slides/slide{i}.xml"/>"#
        ));
        pres_rels.push('\n');
    }

    let office_locale = project.export_strings().office_locale;
    let presentation_xml = format!(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<p:presentation xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main"
                xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships"
                xmlns:p="http://schemas.openxmlformats.org/presentationml/2006/main"
                saveSubsetFonts="1">
  <p:sldMasterIdLst>
    <p:sldMasterId id="2147483648" r:id="rId1"/>
  </p:sldMasterIdLst>
  <p:sldIdLst>
{sld_id_list}  </p:sldIdLst>
  <p:sldSz cx="{SLIDE_W_EMU}" cy="{SLIDE_H_EMU}"/>
  <p:notesSz cx="{SLIDE_H_EMU}" cy="{SLIDE_W_EMU}"/>
  <p:defaultTextStyle>
    <a:defPPr><a:defRPr lang="{office_locale}"/></a:defPPr>
    <a:lvl1pPr marL="0" algn="l" defTabSz="914400" rtl="0" eaLnBrk="1" latinLnBrk="0" hangingPunct="1">
      <a:defRPr sz="1800" kern="1200">
        <a:solidFill><a:schemeClr val="tx1"/></a:solidFill>
        <a:latin typeface="+mn-lt"/>
        <a:ea typeface="+mn-ea"/>
        <a:cs typeface="+mn-cs"/>
      </a:defRPr>
    </a:lvl1pPr>
  </p:defaultTextStyle>
</p:presentation>"#
    );
    write_zip_str(&mut zip, "ppt/presentation.xml", &presentation_xml, opts)?;

    let pres_rels_xml = format!(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
{pres_rels}</Relationships>"#
    );
    write_zip_str(
        &mut zip,
        "ppt/_rels/presentation.xml.rels",
        &pres_rels_xml,
        opts,
    )?;

    // 5. Presentation properties, view properties, table styles
    write_zip_str(&mut zip, "ppt/presProps.xml", PRES_PROPS_XML, opts)?;
    write_zip_str(&mut zip, "ppt/viewProps.xml", VIEW_PROPS_XML, opts)?;
    write_zip_str(&mut zip, "ppt/tableStyles.xml", TABLE_STYLES_XML, opts)?;

    // 6. Spec-compliant SlideMaster (with ../ relative targets and <p:txStyles>!), SlideLayout, Theme
    let slide_master_xml = SLIDE_MASTER_XML.replace(
        r#"lang="nl-NL""#,
        &format!(r#"lang="{office_locale}""#),
    );
    write_zip_str(
        &mut zip,
        "ppt/slideMasters/slideMaster1.xml",
        &slide_master_xml,
        opts,
    )?;
    write_zip_str(
        &mut zip,
        "ppt/slideMasters/_rels/slideMaster1.xml.rels",
        SLIDE_MASTER_RELS_XML,
        opts,
    )?;
    write_zip_str(
        &mut zip,
        "ppt/slideLayouts/slideLayout1.xml",
        SLIDE_LAYOUT_XML,
        opts,
    )?;
    write_zip_str(
        &mut zip,
        "ppt/slideLayouts/_rels/slideLayout1.xml.rels",
        SLIDE_LAYOUT_RELS_XML,
        opts,
    )?;
    let theme_content = build_safe_theme_xml(
        project.branding.pptx_template_path.as_deref(),
        &accent_hex,
        &project.branding.font_name,
    );
    write_zip_str(
        &mut zip,
        "ppt/theme/theme1.xml",
        &theme_content,
        opts,
    )?;

    // 7. Slide 1: Cover Slide (with auto-trimmed, contrast-safe company logo reused across deck!)
    let mut logo_meta: Option<(u32, u32, bool, bool)> = None;
    if let Some(prep_logo) = crate::export::prepare_brand_logo(project.branding.logo_path.as_deref()) {
        if let Some(png_bytes) = crate::export::encode_rgba_png(&prep_logo.image) {
            zip.start_file("ppt/media/company_logo.png", opts_stored)
                .map_err(|e| e.to_string())?;
            zip.write_all(&png_bytes).map_err(|e| e.to_string())?;
            logo_meta = Some((
                prep_logo.image.width(),
                prep_logo.image.height(),
                prep_logo.needs_light_plate,
                prep_logo.needs_dark_plate_on_light,
            ));
        }
    }

    let cover_xml = build_cover_slide_xml(project, &accent_hex, logo_meta);
    write_zip_str(&mut zip, "ppt/slides/slide1.xml", &cover_xml, opts)?;
    let cover_rels = if logo_meta.is_some() {
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
  <Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/slideLayout" Target="../slideLayouts/slideLayout1.xml"/>
  <Relationship Id="rId2" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/image" Target="../media/company_logo.png"/>
</Relationships>"#
    } else {
        SLIDE_BASE_RELS_XML
    };
    write_zip_str(
        &mut zip,
        "ppt/slides/_rels/slide1.xml.rels",
        cover_rels,
        opts,
    )?;

    // 8. Step Slides (render & fast-encode all step screenshots in parallel across CPU cores!)
    struct PreparedPptxImg {
        png_bytes: Vec<u8>,
        w: u32,
        h: u32,
        click_pos: Option<(f32, f32)>,
        elem_rect: Option<NormRect>,
    }

    let step_count = project.steps.len();
    let prepared_imgs: Vec<Result<Option<PreparedPptxImg>, String>> = std::thread::scope(|scope| {
        let workers = std::thread::available_parallelism()
            .map(|n| n.get())
            .unwrap_or(4)
            .clamp(1, 8)
            .min(step_count.max(1));
        let prepare_one = |idx: usize, step: &Step| -> Result<Option<PreparedPptxImg>, String> {
            let Some(shot_path) = Project::resolve_screenshot_path(project_dir, step) else {
                return Ok(None);
            };
            let Ok(dyn_img) = image::open(&shot_path) else {
                return Ok(None);
            };
            let rgba = dyn_img.to_rgba8();
            let bake_drag_annotations =
                step.show_click_indicator && step.click_pos.is_some() && step.drag_to_pos.is_some();
            let rendered = render_step_image(
                &rgba,
                step,
                idx + 1,
                &project.branding,
                fonts,
                bake_drag_annotations,
            );
            let mut png_bytes = Vec::new();
            let enc = PngEncoder::new_with_quality(
                Cursor::new(&mut png_bytes),
                CompressionType::Fast,
                PngFilterType::NoFilter,
            );
            enc.write_image(
                rendered.image.as_raw(),
                rendered.image.width(),
                rendered.image.height(),
                image::ExtendedColorType::Rgba8,
            )
            .map_err(|e| format!("PNG encoding fout voor PPTX: {e}"))?;
            Ok(Some(PreparedPptxImg {
                png_bytes,
                w: rendered.image.width(),
                h: rendered.image.height(),
                click_pos: rendered.click_pos,
                elem_rect: rendered.element_rect,
            }))
        };
        if step_count <= 2 || workers <= 1 {
            return Ok(project
                .steps
                .iter()
                .enumerate()
                .map(|(idx, step)| prepare_one(idx, step))
                .collect());
        }
        let chunk_size = step_count.div_ceil(workers);
        let handles: Vec<_> = project
            .steps
            .chunks(chunk_size)
            .enumerate()
            .map(|(chunk_idx, slice)| {
                let start_idx = chunk_idx * chunk_size;
                scope.spawn(move || {
                    slice
                        .iter()
                        .enumerate()
                        .map(|(off, step)| prepare_one(start_idx + off, step))
                        .collect::<Vec<_>>()
                })
            })
            .collect();
        let mut merged = Vec::with_capacity(step_count);
        for h in handles {
            let part = h
                .join()
                .map_err(|_| "Render-thread onverwacht afgebroken bij PowerPoint-export".to_string())?;
            merged.extend(part);
        }
        Ok::<Vec<Result<Option<PreparedPptxImg>, String>>, String>(merged)
    })?;

    for (idx, (step, img_res)) in project.steps.iter().zip(prepared_imgs.into_iter()).enumerate() {
        let slide_num = idx + 2;
        let step_num = idx + 1;
        let prep_opt = img_res?;

        let mut img_info: Option<(u32, u32, Option<(f32, f32)>, Option<NormRect>)> = None;
        if let Some(prep) = prep_opt {
            let media_path = format!("ppt/media/step_{step_num}.png");
            zip.start_file(&media_path, opts_stored)
                .map_err(|e| e.to_string())?;
            zip.write_all(&prep.png_bytes).map_err(|e| e.to_string())?;
            img_info = Some((prep.w, prep.h, prep.click_pos, prep.elem_rect));
        }

        let slide_xml = build_step_slide_xml(
            project,
            step,
            step_num,
            project.steps.len(),
            &accent_hex,
            img_info,
            logo_meta,
        );
        write_zip_str(
            &mut zip,
            &format!("ppt/slides/slide{slide_num}.xml"),
            &slide_xml,
            opts,
        )?;

        let mut step_rels = String::from(
            r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
  <Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/slideLayout" Target="../slideLayouts/slideLayout1.xml"/>
"#,
        );
        if img_info.is_some() {
            step_rels.push_str(&format!(
                r#"  <Relationship Id="rId2" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/image" Target="../media/step_{step_num}.png"/>
"#
            ));
        }
        if logo_meta.is_some() {
            step_rels.push_str(
                r#"  <Relationship Id="rIdLogo" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/image" Target="../media/company_logo.png"/>
"#,
            );
        }
        step_rels.push_str("</Relationships>");
        write_zip_str(
            &mut zip,
            &format!("ppt/slides/_rels/slide{slide_num}.xml.rels"),
            &step_rels,
            opts,
        )?;
    }

    // 9. Final Outro Slide
    let outro_num = total_slides;
    let outro_xml = build_outro_slide_xml(project, &accent_hex, logo_meta);
    write_zip_str(
        &mut zip,
        &format!("ppt/slides/slide{outro_num}.xml"),
        &outro_xml,
        opts,
    )?;
    let outro_rels = if logo_meta.is_some() {
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
  <Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/slideLayout" Target="../slideLayouts/slideLayout1.xml"/>
  <Relationship Id="rIdLogo" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/image" Target="../media/company_logo.png"/>
</Relationships>"#
    } else {
        SLIDE_BASE_RELS_XML
    };
    write_zip_str(
        &mut zip,
        &format!("ppt/slides/_rels/slide{outro_num}.xml.rels"),
        outro_rels,
        opts,
    )?;

    zip.finish().map_err(|e| e.to_string())?;
    Ok(())
}

fn build_cover_slide_xml(
    project: &Project,
    accent: &str,
    logo_meta: Option<(u32, u32, bool, bool)>,
) -> String {
    let es = project.export_strings();
    let date_str = project.updated_at.format("%d-%m-%Y").to_string();
    let company = if project.branding.company_name.trim().is_empty() {
        "GuideSlide"
    } else {
        project.branding.company_name.trim()
    };
    let step_word = if project.steps.len() == 1 {
        es.step_lower
    } else {
        es.steps_lower
    };
    let meta = format!("{company}  •  {} {step_word}  •  {date_str}", project.steps.len());

    let mut shapes = String::new();
    shapes.push_str(&rect_shape(2, "BG", 0, 0, SLIDE_W_EMU, SLIDE_H_EMU, "090B12", None, 0));
    shapes.push_str(&rect_shape(3, "AccentBar", 0, 0, 200_000, SLIDE_H_EMU, accent, None, 0));
    shapes.push_str(&round_rect_text(
        4,
        "Badge",
        920_000,
        1_080_000,
        2_500_000,
        440_000,
        accent,
        "FFFFFF",
        es.guide_upper,
        1300,
        true,
        "ctr",
    ));
    shapes.push_str(&text_box(
        5,
        "Title",
        920_000,
        1_780_000,
        10_300_000,
        1_450_000,
        &project.title,
        3800,
        true,
        "FFFFFF",
        "l",
    ));
    shapes.push_str(&text_box(
        6,
        "Subtitle",
        920_000,
        3_280_000,
        10_000_000,
        620_000,
        &project.subtitle,
        1900,
        false,
        "94A3B8",
        "l",
    ));
    shapes.push_str(&text_box(
        7,
        "Intro",
        920_000,
        4_120_000,
        9_700_000,
        1_380_000,
        &project.introduction,
        1450,
        false,
        "CBD5E1",
        "l",
    ));
    shapes.push_str(&text_box(
        8,
        "Meta",
        920_000,
        5_960_000,
        10_000_000,
        420_000,
        &meta,
        1250,
        false,
        "64748B",
        "l",
    ));
    if let Some((lw, lh, needs_light_plate, _)) = logo_meta {
        let max_w = 2_300_000f64;
        let max_h = 740_000f64;
        let aspect = lw as f64 / lh.max(1) as f64;
        let (dw, dh) = if max_h * aspect <= max_w {
            ((max_h * aspect).round() as i64, max_h.round() as i64)
        } else {
            (max_w.round() as i64, (max_w / aspect).round() as i64)
        };
        let pad_x = if needs_light_plate { 180_000i64 } else { 0 };
        let pad_y = if needs_light_plate { 115_000i64 } else { 0 };
        let plate_w = dw + pad_x * 2;
        let plate_h = dh + pad_y * 2;
        let px = SLIDE_W_EMU - 720_000 - plate_w;
        let py = 820_000 + (820_000 - plate_h) / 2;
        if needs_light_plate {
            shapes.push_str(&round_rect_shape(
                9,
                "CompanyLogoPlate",
                px,
                py,
                plate_w,
                plate_h,
                "FFFFFF",
                Some("E2E8F0"),
                12_700,
            ));
        }
        shapes.push_str(&picture_shape(
            10,
            "CompanyLogo",
            "rId2",
            px + pad_x,
            py + pad_y,
            dw,
            dh,
        ));
    }

    wrap_slide_xml(&shapes, &project.branding.font_name, project.export_strings().office_locale)
}

fn build_step_slide_xml(
    project: &Project,
    step: &Step,
    step_num: usize,
    total_steps: usize,
    accent: &str,
    img_info: Option<(u32, u32, Option<(f32, f32)>, Option<crate::model::NormRect>)>,
    logo_meta: Option<(u32, u32, bool, bool)>,
) -> String {
    let mut shapes = String::new();
    let mut next_id = 2u32;

    // Clean light canvas
    shapes.push_str(&rect_shape(
        next_id,
        "SlideBG",
        0,
        0,
        SLIDE_W_EMU,
        SLIDE_H_EMU,
        "F8FAFC",
        None,
        0,
    ));
    next_id += 1;

    // Top white header bar + bottom divider
    shapes.push_str(&rect_shape(
        next_id,
        "HeaderBG",
        0,
        0,
        SLIDE_W_EMU,
        900_000,
        "FFFFFF",
        None,
        0,
    ));
    next_id += 1;
    shapes.push_str(&rect_shape(
        next_id,
        "HeaderLine",
        0,
        900_000,
        SLIDE_W_EMU,
        16_000,
        "E2E8F0",
        None,
        0,
    ));
    next_id += 1;

    // Step pill (width scales cleanly for localized labels & 3-digit step numbers like "SCHRITT 100")
    let es = project.export_strings();
    let lang = project.effective_language();
    let pill_label = format!("{} {step_num}", es.step_upper);
    let pill_w = (360_000 + (pill_label.chars().count() as i64) * 145_000).clamp(1_380_000, 2_350_000);
    shapes.push_str(&round_rect_text(
        next_id,
        "StepPill",
        380_000,
        215_000,
        pill_w,
        460_000,
        accent,
        "FFFFFF",
        &pill_label,
        1350,
        true,
        "ctr",
    ));
    next_id += 1;

    // Step title (starts smoothly after pill with consistent breathing room)
    let title_x = 380_000 + pill_w + 160_000;
    let title_w = (10_290_000 - title_x).max(5_200_000);
    shapes.push_str(&text_box_centered_v(
        next_id,
        "StepTitle",
        title_x,
        160_000,
        title_w,
        580_000,
        &step.title,
        2100,
        true,
        "0F172A",
        "l",
    ));
    next_id += 1;

    // Progress counter top-right
    shapes.push_str(&text_box_centered_v(
        next_id,
        "Progress",
        10_400_000,
        215_000,
        1_410_000,
        460_000,
        &format!("{step_num} / {total_steps}"),
        1350,
        true,
        "64748B",
        "r",
    ));
    next_id += 1;

    // Screenshot area (left 70%)
    let area_x: i64 = 380_000;
    let area_y: i64 = 1_140_000;
    let area_w: i64 = 8_160_000;
    let area_h: i64 = 5_160_000;

    if let Some((iw, ih, click_pos, elem_rect)) = img_info {
        let img_aspect = iw as f64 / ih.max(1) as f64;
        let box_aspect = area_w as f64 / area_h as f64;
        let (pic_w, pic_h) = if img_aspect > box_aspect {
            let pw = area_w;
            let ph = ((area_w as f64) / img_aspect).round() as i64;
            (pw, ph)
        } else {
            let ph = area_h;
            let pw = ((area_h as f64) * img_aspect).round() as i64;
            (pw, ph)
        };
        let pic_x = area_x + (area_w - pic_w) / 2;
        let pic_y = area_y + (area_h - pic_h) / 2;

        // Crisp image border card
        shapes.push_str(&rect_shape(
            next_id,
            "ImgFrame",
            pic_x - 16_000,
            pic_y - 16_000,
            pic_w + 32_000,
            pic_h + 32_000,
            "FFFFFF",
            Some("CBD5E1"),
            12_700,
        ));
        next_id += 1;

        // Picture referencing rId2
        shapes.push_str(&picture_shape(
            next_id,
            "Screenshot",
            "rId2",
            pic_x,
            pic_y,
            pic_w,
            pic_h,
        ));
        next_id += 1;

        let baked_drag =
            step.show_click_indicator && click_pos.is_some() && step.drag_to_pos.is_some();

        // Native editable rounded field highlight (`Kader`) + step number badge!
        if !baked_drag && step.should_show_field_highlight() {
            let box_rect = elem_rect.or_else(|| {
                if step.kind == StepKind::TypeText {
                    click_pos.map(|(cx, cy)| {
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
            if let Some(er) = box_rect {
                let pad_x = (pic_w as f64 * 0.005).round() as i64;
                let pad_y = (pic_h as f64 * 0.008).round() as i64;
                let fx_min = pic_x + 15_000;
                let fx_max = (pic_x + pic_w - 80_000).max(fx_min);
                let fy_min = pic_y + 15_000;
                let fy_max = (pic_y + pic_h - 60_000).max(fy_min);
                let fx = (pic_x + (er.x as f64 * pic_w as f64).round() as i64 - pad_x)
                    .clamp(fx_min, fx_max);
                let fy = (pic_y + (er.y as f64 * pic_h as f64).round() as i64 - pad_y)
                    .clamp(fy_min, fy_max);
                let fw = ((er.w as f64 * pic_w as f64).round() as i64 + pad_x * 2)
                    .clamp(80_000, (pic_x + pic_w - fx - 15_000).max(80_000));
                let fh = ((er.h as f64 * pic_h as f64).round() as i64 + pad_y * 2)
                    .clamp(60_000, (pic_y + pic_h - fy - 15_000).max(60_000));

                // White contrast halo + crisp accent rounded border
                shapes.push_str(&field_highlight_halo_shape(
                    next_id,
                    "FieldHalo",
                    fx - 18_000,
                    fy - 18_000,
                    fw + 36_000,
                    fh + 36_000,
                ));
                next_id += 1;

                shapes.push_str(&field_highlight_shape(
                    next_id,
                    "FieldHighlight",
                    fx,
                    fy,
                    fw,
                    fh,
                    accent,
                ));
                next_id += 1;

                if project.branding.show_step_numbers && !step.show_click_indicator {
                    let badge_d = 230_000i64;
                    let bx = (fx + fw - badge_d / 2)
                        .clamp(pic_x + 20_000, (pic_x + pic_w - badge_d - 20_000).max(pic_x + 20_000));
                    let by = (if fy > pic_y + badge_d / 2 + 20_000 {
                        fy - badge_d / 2
                    } else {
                        fy + fh - badge_d / 2
                    })
                    .clamp(pic_y + 20_000, (pic_y + pic_h - badge_d - 20_000).max(pic_y + 20_000));

                    shapes.push_str(&badge_ellipse(
                        next_id,
                        "StepBadge",
                        bx,
                        by,
                        badge_d,
                        badge_d,
                        accent,
                        &step_num.to_string(),
                    ));
                    next_id += 1;
                }
            }
        }

        // Native editable click ring (white outer halo + accent ring!) + step number badge
        if !baked_drag && step.show_click_indicator {
            if let Some((cx_n, cy_n)) = click_pos {
                let outer_r = 185_000i64;
                let cx = (pic_x + (cx_n as f64 * pic_w as f64).round() as i64)
                    .clamp(pic_x, pic_x + pic_w);
                let cy = (pic_y + (cy_n as f64 * pic_h as f64).round() as i64)
                    .clamp(pic_y, pic_y + pic_h);

                // White contrast halo so click ring stands out on dark & light UIs
                shapes.push_str(&halo_ring_ellipse(
                    next_id,
                    "ClickHalo",
                    cx - outer_r - 18_000,
                    cy - outer_r - 18_000,
                    (outer_r + 18_000) * 2,
                    (outer_r + 18_000) * 2,
                ));
                next_id += 1;

                shapes.push_str(&click_ring_ellipse(
                    next_id,
                    "ClickRing",
                    cx - outer_r,
                    cy - outer_r,
                    outer_r * 2,
                    outer_r * 2,
                    accent,
                ));
                next_id += 1;

                if project.branding.show_step_numbers {
                    let badge_d = 240_000i64;
                    let bx = (if cx + outer_r + badge_d < pic_x + pic_w {
                        cx + 115_000
                    } else {
                        cx - 115_000 - badge_d
                    })
                    .clamp(pic_x + 20_000, (pic_x + pic_w - badge_d - 20_000).max(pic_x + 20_000));
                    let by = (if cy - outer_r - badge_d > pic_y {
                        cy - 200_000
                    } else {
                        cy + 85_000
                    })
                    .clamp(pic_y + 20_000, (pic_y + pic_h - badge_d - 20_000).max(pic_y + 20_000));

                    shapes.push_str(&badge_ellipse(
                        next_id,
                        "StepBadge",
                        bx,
                        by,
                        badge_d,
                        badge_d,
                        accent,
                        &step_num.to_string(),
                    ));
                    next_id += 1;
                }
            }
        }
    }

    // Instruction card (right panel alongside screenshot, or full-width centered card on text-only ManualNote slides!)
    let (card_x, card_y, card_w, card_h) = if img_info.is_some() {
        (8_820_000i64, 1_140_000i64, 2_990_000i64, 5_160_000i64)
    } else {
        (680_000i64, 1_140_000i64, 10_830_000i64, 5_160_000i64)
    };

    shapes.push_str(&round_rect_shape(
        next_id,
        "InfoCard",
        card_x,
        card_y,
        card_w,
        card_h,
        "FFFFFF",
        Some("E2E8F0"),
        12_700,
    ));
    next_id += 1;

    // Action badge (width scales cleanly for localized labels like "Doppelklick", "Clic derecho", "Double-click")
    let kind_hex = rgb_hex(step.kind.badge_color());
    let action_label = step.kind.label_localized(lang);
    let badge_w = (360_000 + (action_label.chars().count() as i64) * 118_000)
        .clamp(1_350_000, (card_w - 440_000).max(1_350_000));
    shapes.push_str(&round_rect_text(
        next_id,
        "ActionBadge",
        card_x + 220_000,
        card_y + 240_000,
        badge_w,
        350_000,
        &kind_hex,
        "FFFFFF",
        action_label,
        1100,
        true,
        "ctr",
    ));
    next_id += 1;

    shapes.push_str(&text_box(
        next_id,
        "DescHeading",
        card_x + 220_000,
        card_y + 740_000,
        card_w - 440_000,
        300_000,
        es.desc_heading_upper,
        1050,
        true,
        "64748B",
        "l",
    ));
    next_id += 1;

    let has_tip = !step.tip.trim().is_empty();
    let desc_h = if has_tip { 2_180_000 } else { 3_420_000 };
    shapes.push_str(&text_box(
        next_id,
        "DescBody",
        card_x + 220_000,
        card_y + 1_040_000,
        card_w - 440_000,
        desc_h,
        &step.description,
        1450,
        false,
        "1E293B",
        "l",
    ));
    next_id += 1;

    if has_tip {
        shapes.push_str(&round_rect_shape(
            next_id,
            "TipBG",
            card_x + 200_000,
            card_y + 3_320_000,
            card_w - 400_000,
            1_240_000,
            "FEF3C7",
            Some("F59E0B"),
            12_700,
        ));
        next_id += 1;
        shapes.push_str(&text_box(
            next_id,
            "TipText",
            card_x + 300_000,
            card_y + 3_420_000,
            card_w - 600_000,
            1_040_000,
            &format!("Tip: {}", step.tip.trim()),
            1200,
            false,
            "92400E",
            "l",
        ));
        next_id += 1;
    }

    if !step.ui_info.app_name.is_empty() || !step.ui_info.name.is_empty() {
        let base_lang = lang.to_ascii_lowercase();
        let base_lang = base_lang.split(['-', '_']).next().unwrap_or("en");
        let (app_lbl, elem_lbl) = match base_lang {
            "de" => ("App", "Element"),
            "fr" => ("Application", "Élément"),
            "es" => ("Aplicación", "Elemento"),
            "pt" => ("Aplicativo", "Elemento"),
            "it" => ("App", "Elemento"),
            "pl" => ("Aplikacja", "Element"),
            _ => ("App", "Element"),
        };
        let mut meta = String::new();
        if !step.ui_info.app_name.is_empty() {
            meta.push_str(&format!("{app_lbl}: {}", step.ui_info.app_name));
        }
        if !step.ui_info.name.is_empty() {
            if !meta.is_empty() {
                meta.push('\n');
            }
            meta.push_str(&format!("{elem_lbl}: {}", step.ui_info.name));
        }
        shapes.push_str(&text_box(
            next_id,
            "UiMeta",
            card_x + 220_000,
            card_y + 4_620_000,
            card_w - 440_000,
            460_000,
            &meta,
            1000,
            false,
            "64748B",
            "l",
        ));
        next_id += 1;
    }

    let footer_text = if project.branding.company_name.trim().is_empty() {
        project.title.clone()
    } else {
        format!("{}  •  {}", project.title, project.branding.company_name.trim())
    };
    let footer_w = if logo_meta.is_some() { 9_600_000 } else { 11_430_000 };
    shapes.push_str(&text_box(
        next_id,
        "Footer",
        380_000,
        6_460_000,
        footer_w,
        300_000,
        &footer_text,
        1050,
        false,
        "94A3B8",
        "l",
    ));
    next_id += 1;

    if let Some((lw, lh, _, needs_dark_plate_on_light)) = logo_meta {
        let max_w = 1_360_000f64;
        let max_h = 280_000f64;
        let aspect = lw as f64 / lh.max(1) as f64;
        let (dw, dh) = if max_h * aspect <= max_w {
            ((max_h * aspect).round() as i64, max_h.round() as i64)
        } else {
            (max_w.round() as i64, (max_w / aspect).round() as i64)
        };
        let pad_x = if needs_dark_plate_on_light { 90_000i64 } else { 0 };
        let pad_y = if needs_dark_plate_on_light { 45_000i64 } else { 0 };
        let plate_w = dw + pad_x * 2;
        let plate_h = dh + pad_y * 2;
        let px = 11_810_000 - plate_w;
        let py = 6_410_000 + (370_000 - plate_h) / 2;
        if needs_dark_plate_on_light {
            shapes.push_str(&round_rect_shape(
                next_id,
                "FooterLogoPlate",
                px,
                py,
                plate_w,
                plate_h,
                "191715",
                None,
                0,
            ));
            next_id += 1;
        }
        shapes.push_str(&picture_shape(
            next_id,
            "FooterLogo",
            "rIdLogo",
            px + pad_x,
            py + pad_y,
            dw,
            dh,
        ));
    }

    wrap_slide_xml(&shapes, &project.branding.font_name, project.export_strings().office_locale)
}

fn build_outro_slide_xml(
    project: &Project,
    accent: &str,
    logo_meta: Option<(u32, u32, bool, bool)>,
) -> String {
    let es = project.export_strings();
    let mut shapes = String::new();
    shapes.push_str(&rect_shape(2, "BG", 0, 0, SLIDE_W_EMU, SLIDE_H_EMU, "090B12", None, 0));
    shapes.push_str(&rect_shape(3, "AccentTop", 0, 0, SLIDE_W_EMU, 130_000, accent, None, 0));
    shapes.push_str(&text_box(
        4,
        "DoneTitle",
        1_200_000,
        2_250_000,
        9_800_000,
        1_000_000,
        es.outro_title,
        3600,
        true,
        "FFFFFF",
        "ctr",
    ));
    shapes.push_str(&text_box(
        5,
        "DoneSub",
        1_600_000,
        3_420_000,
        9_000_000,
        800_000,
        &es.outro_subtitle(project.steps.len(), &project.title, false),
        1800,
        false,
        "CBD5E1",
        "ctr",
    ));
    if let Some((lw, lh, needs_light_plate, _)) = logo_meta {
        let max_w = 2_100_000f64;
        let max_h = 620_000f64;
        let aspect = lw as f64 / lh.max(1) as f64;
        let (dw, dh) = if max_h * aspect <= max_w {
            ((max_h * aspect).round() as i64, max_h.round() as i64)
        } else {
            (max_w.round() as i64, (max_w / aspect).round() as i64)
        };
        let pad_x = if needs_light_plate { 160_000i64 } else { 0 };
        let pad_y = if needs_light_plate { 95_000i64 } else { 0 };
        let plate_w = dw + pad_x * 2;
        let plate_h = dh + pad_y * 2;
        let px = (SLIDE_W_EMU - plate_w) / 2;
        let py = 4_640_000i64;
        if needs_light_plate {
            shapes.push_str(&round_rect_shape(
                7,
                "OutroLogoPlate",
                px,
                py,
                plate_w,
                plate_h,
                "FFFFFF",
                Some("E2E8F0"),
                12_700,
            ));
        }
        shapes.push_str(&picture_shape(
            8,
            "OutroLogo",
            "rIdLogo",
            px + pad_x,
            py + pad_y,
            dw,
            dh,
        ));
    }
    if !project.branding.company_name.trim().is_empty() {
        shapes.push_str(&text_box(
            6,
            "Brand",
            1_600_000,
            5_720_000,
            9_000_000,
            450_000,
            project.branding.company_name.trim(),
            1300,
            false,
            "94A3B8",
            "ctr",
        ));
    }
    wrap_slide_xml(&shapes, &project.branding.font_name, project.export_strings().office_locale)
}

fn wrap_slide_xml(shapes: &str, font_name: &str, office_locale: &str) -> String {
    let font = if font_name.trim().is_empty() {
        "Segoe UI".to_string()
    } else {
        xml_escape(font_name.trim())
    };
    let mut rendered_shapes = if font == "Segoe UI" {
        shapes.to_string()
    } else {
        shapes.replace(
            r#"<a:latin typeface="Segoe UI"/>"#,
            &format!(r#"<a:latin typeface="{font}"/>"#),
        )
    };
    if office_locale != "nl-NL" {
        rendered_shapes = rendered_shapes.replace(
            r#"lang="nl-NL""#,
            &format!(r#"lang="{office_locale}""#),
        );
    }
    format!(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<p:sld xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main"
       xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships"
       xmlns:p="http://schemas.openxmlformats.org/presentationml/2006/main">
  <p:cSld>
    <p:spTree>
      <p:nvGrpSpPr>
        <p:cNvPr id="1" name=""/>
        <p:cNvGrpSpPr/>
        <p:nvPr/>
      </p:nvGrpSpPr>
      <p:grpSpPr>
        <a:xfrm>
          <a:off x="0" y="0"/>
          <a:ext cx="0" cy="0"/>
          <a:chOff x="0" y="0"/>
          <a:chExt cx="0" cy="0"/>
        </a:xfrm>
      </p:grpSpPr>
{rendered_shapes}
    </p:spTree>
  </p:cSld>
  <p:clrMapOvr><a:masterClrMapping/></p:clrMapOvr>
</p:sld>"#
    )
}

fn rect_shape(
    id: u32,
    name: &str,
    x: i64,
    y: i64,
    cx: i64,
    cy: i64,
    fill_hex: &str,
    stroke_hex: Option<&str>,
    stroke_w: i64,
) -> String {
    let ln = match stroke_hex {
        Some(sh) => format!(
            r#"<a:ln w="{stroke_w}"><a:solidFill><a:srgbClr val="{sh}"/></a:solidFill></a:ln>"#
        ),
        None => r#"<a:ln><a:noFill/></a:ln>"#.to_string(),
    };
    format!(
        r#"      <p:sp>
        <p:nvSpPr><p:cNvPr id="{id}" name="{name}"/><p:cNvSpPr/><p:nvPr/></p:nvSpPr>
        <p:spPr>
          <a:xfrm><a:off x="{x}" y="{y}"/><a:ext cx="{cx}" cy="{cy}"/></a:xfrm>
          <a:prstGeom prst="rect"><a:avLst/></a:prstGeom>
          <a:solidFill><a:srgbClr val="{fill_hex}"/></a:solidFill>
          {ln}
        </p:spPr>
      </p:sp>
"#
    )
}

fn round_rect_shape(
    id: u32,
    name: &str,
    x: i64,
    y: i64,
    cx: i64,
    cy: i64,
    fill_hex: &str,
    stroke_hex: Option<&str>,
    stroke_w: i64,
) -> String {
    let ln = match stroke_hex {
        Some(sh) => format!(
            r#"<a:ln w="{stroke_w}"><a:solidFill><a:srgbClr val="{sh}"/></a:solidFill></a:ln>"#
        ),
        None => r#"<a:ln><a:noFill/></a:ln>"#.to_string(),
    };
    format!(
        r#"      <p:sp>
        <p:nvSpPr><p:cNvPr id="{id}" name="{name}"/><p:cNvSpPr/><p:nvPr/></p:nvSpPr>
        <p:spPr>
          <a:xfrm><a:off x="{x}" y="{y}"/><a:ext cx="{cx}" cy="{cy}"/></a:xfrm>
          <a:prstGeom prst="roundRect"><a:avLst><a:gd name="adj" fmla="val 5000"/></a:avLst></a:prstGeom>
          <a:solidFill><a:srgbClr val="{fill_hex}"/></a:solidFill>
          {ln}
        </p:spPr>
      </p:sp>
"#
    )
}

#[allow(clippy::too_many_arguments)]
fn round_rect_text(
    id: u32,
    name: &str,
    x: i64,
    y: i64,
    cx: i64,
    cy: i64,
    fill_hex: &str,
    text_hex: &str,
    text: &str,
    sz: u32,
    bold: bool,
    align: &str,
) -> String {
    let b = if bold { "1" } else { "0" };
    let esc = xml_escape(text);
    format!(
        r#"      <p:sp>
        <p:nvSpPr><p:cNvPr id="{id}" name="{name}"/><p:cNvSpPr/><p:nvPr/></p:nvSpPr>
        <p:spPr>
          <a:xfrm><a:off x="{x}" y="{y}"/><a:ext cx="{cx}" cy="{cy}"/></a:xfrm>
          <a:prstGeom prst="roundRect"><a:avLst><a:gd name="adj" fmla="val 35000"/></a:avLst></a:prstGeom>
          <a:solidFill><a:srgbClr val="{fill_hex}"/></a:solidFill>
          <a:ln><a:noFill/></a:ln>
        </p:spPr>
        <p:txBody>
          <a:bodyPr wrap="none" anchor="ctr" lIns="45720" rIns="45720" tIns="22860" bIns="22860"/>
          <a:lstStyle/>
          <a:p><a:pPr algn="{align}"/><a:r><a:rPr lang="nl-NL" sz="{sz}" b="{b}" dirty="0"><a:solidFill><a:srgbClr val="{text_hex}"/></a:solidFill><a:latin typeface="Segoe UI"/></a:rPr><a:t>{esc}</a:t></a:r><a:endParaRPr lang="nl-NL" sz="{sz}"/></a:p>
        </p:txBody>
      </p:sp>
"#
    )
}

#[allow(clippy::too_many_arguments)]
fn text_box(
    id: u32,
    name: &str,
    x: i64,
    y: i64,
    cx: i64,
    cy: i64,
    text: &str,
    sz: u32,
    bold: bool,
    color_hex: &str,
    align: &str,
) -> String {
    text_box_with_anchor(id, name, x, y, cx, cy, text, sz, bold, color_hex, align, "t")
}

#[allow(clippy::too_many_arguments)]
fn text_box_centered_v(
    id: u32,
    name: &str,
    x: i64,
    y: i64,
    cx: i64,
    cy: i64,
    text: &str,
    sz: u32,
    bold: bool,
    color_hex: &str,
    align: &str,
) -> String {
    text_box_with_anchor(id, name, x, y, cx, cy, text, sz, bold, color_hex, align, "ctr")
}

#[allow(clippy::too_many_arguments)]
fn text_box_with_anchor(
    id: u32,
    name: &str,
    x: i64,
    y: i64,
    cx: i64,
    cy: i64,
    text: &str,
    sz: u32,
    bold: bool,
    color_hex: &str,
    align: &str,
    anchor: &str,
) -> String {
    let b = if bold { "1" } else { "0" };
    let mut paras = String::new();
    let normalized = text.replace("\r\n", "\n").replace('\r', "\n");
    for line in normalized.split('\n') {
        let esc = xml_escape(line);
        if esc.is_empty() {
            paras.push_str(&format!(
                r#"<a:p><a:pPr algn="{align}"/><a:endParaRPr lang="nl-NL" sz="{sz}"/></a:p>"#
            ));
        } else {
            paras.push_str(&format!(
                r#"<a:p><a:pPr algn="{align}"><a:lnSpc><a:spcPct val="122000"/></a:lnSpc></a:pPr><a:r><a:rPr lang="nl-NL" sz="{sz}" b="{b}" dirty="0"><a:solidFill><a:srgbClr val="{color_hex}"/></a:solidFill><a:latin typeface="Segoe UI"/></a:rPr><a:t>{esc}</a:t></a:r><a:endParaRPr lang="nl-NL" sz="{sz}"/></a:p>"#
            ));
        }
    }
    format!(
        r#"      <p:sp>
        <p:nvSpPr><p:cNvPr id="{id}" name="{name}"/><p:cNvSpPr txBox="1"/><p:nvPr/></p:nvSpPr>
        <p:spPr>
          <a:xfrm><a:off x="{x}" y="{y}"/><a:ext cx="{cx}" cy="{cy}"/></a:xfrm>
          <a:prstGeom prst="rect"><a:avLst/></a:prstGeom>
          <a:noFill/>
          <a:ln><a:noFill/></a:ln>
        </p:spPr>
        <p:txBody>
          <a:bodyPr wrap="square" anchor="{anchor}" lIns="36000" rIns="36000" tIns="24000" bIns="24000"><a:normAutofit/></a:bodyPr>
          <a:lstStyle/>
          {paras}
        </p:txBody>
      </p:sp>
"#
    )
}

fn picture_shape(
    id: u32,
    name: &str,
    rid: &str,
    x: i64,
    y: i64,
    cx: i64,
    cy: i64,
) -> String {
    format!(
        r#"      <p:pic>
        <p:nvPicPr>
          <p:cNvPr id="{id}" name="{name}"/>
          <p:cNvPicPr><a:picLocks noChangeAspect="1"/></p:cNvPicPr>
          <p:nvPr/>
        </p:nvPicPr>
        <p:blipFill>
          <a:blip r:embed="{rid}"/>
          <a:stretch><a:fillRect/></a:stretch>
        </p:blipFill>
        <p:spPr>
          <a:xfrm><a:off x="{x}" y="{y}"/><a:ext cx="{cx}" cy="{cy}"/></a:xfrm>
          <a:prstGeom prst="rect"><a:avLst/></a:prstGeom>
        </p:spPr>
      </p:pic>
"#
    )
}

fn field_highlight_halo_shape(
    id: u32,
    name: &str,
    x: i64,
    y: i64,
    cx: i64,
    cy: i64,
) -> String {
    format!(
        r#"      <p:sp>
        <p:nvSpPr><p:cNvPr id="{id}" name="{name}"/><p:cNvSpPr/><p:nvPr/></p:nvSpPr>
        <p:spPr>
          <a:xfrm><a:off x="{x}" y="{y}"/><a:ext cx="{cx}" cy="{cy}"/></a:xfrm>
          <a:prstGeom prst="roundRect"><a:avLst><a:gd name="adj" fmla="val 12000"/></a:avLst></a:prstGeom>
          <a:noFill/>
          <a:ln w="47625"><a:solidFill><a:srgbClr val="FFFFFF"><a:alpha val="92000"/></a:srgbClr></a:solidFill></a:ln>
        </p:spPr>
      </p:sp>
"#
    )
}

fn field_highlight_shape(
    id: u32,
    name: &str,
    x: i64,
    y: i64,
    cx: i64,
    cy: i64,
    accent: &str,
) -> String {
    format!(
        r#"      <p:sp>
        <p:nvSpPr><p:cNvPr id="{id}" name="{name}"/><p:cNvSpPr/><p:nvPr/></p:nvSpPr>
        <p:spPr>
          <a:xfrm><a:off x="{x}" y="{y}"/><a:ext cx="{cx}" cy="{cy}"/></a:xfrm>
          <a:prstGeom prst="roundRect"><a:avLst><a:gd name="adj" fmla="val 12000"/></a:avLst></a:prstGeom>
          <a:solidFill><a:srgbClr val="{accent}"><a:alpha val="10000"/></a:srgbClr></a:solidFill>
          <a:ln w="31750"><a:solidFill><a:srgbClr val="{accent}"/></a:solidFill></a:ln>
        </p:spPr>
      </p:sp>
"#
    )
}

fn halo_ring_ellipse(id: u32, name: &str, x: i64, y: i64, cx: i64, cy: i64) -> String {
    format!(
        r#"      <p:sp>
        <p:nvSpPr><p:cNvPr id="{id}" name="{name}"/><p:cNvSpPr/><p:nvPr/></p:nvSpPr>
        <p:spPr>
          <a:xfrm><a:off x="{x}" y="{y}"/><a:ext cx="{cx}" cy="{cy}"/></a:xfrm>
          <a:prstGeom prst="ellipse"><a:avLst/></a:prstGeom>
          <a:noFill/>
          <a:ln w="44450"><a:solidFill><a:srgbClr val="FFFFFF"><a:alpha val="92000"/></a:srgbClr></a:solidFill></a:ln>
        </p:spPr>
      </p:sp>
"#
    )
}

fn click_ring_ellipse(
    id: u32,
    name: &str,
    x: i64,
    y: i64,
    cx: i64,
    cy: i64,
    accent: &str,
) -> String {
    format!(
        r#"      <p:sp>
        <p:nvSpPr><p:cNvPr id="{id}" name="{name}"/><p:cNvSpPr/><p:nvPr/></p:nvSpPr>
        <p:spPr>
          <a:xfrm><a:off x="{x}" y="{y}"/><a:ext cx="{cx}" cy="{cy}"/></a:xfrm>
          <a:prstGeom prst="ellipse"><a:avLst/></a:prstGeom>
          <a:solidFill><a:srgbClr val="{accent}"><a:alpha val="22000"/></a:srgbClr></a:solidFill>
          <a:ln w="34925"><a:solidFill><a:srgbClr val="{accent}"/></a:solidFill></a:ln>
        </p:spPr>
      </p:sp>
"#
    )
}

#[allow(clippy::too_many_arguments)]
fn badge_ellipse(
    id: u32,
    name: &str,
    x: i64,
    y: i64,
    cx: i64,
    cy: i64,
    accent: &str,
    label: &str,
) -> String {
    let esc = xml_escape(label);
    format!(
        r#"      <p:sp>
        <p:nvSpPr><p:cNvPr id="{id}" name="{name}"/><p:cNvSpPr/><p:nvPr/></p:nvSpPr>
        <p:spPr>
          <a:xfrm><a:off x="{x}" y="{y}"/><a:ext cx="{cx}" cy="{cy}"/></a:xfrm>
          <a:prstGeom prst="ellipse"><a:avLst/></a:prstGeom>
          <a:solidFill><a:srgbClr val="{accent}"/></a:solidFill>
          <a:ln w="22860"><a:solidFill><a:srgbClr val="FFFFFF"/></a:solidFill></a:ln>
        </p:spPr>
        <p:txBody>
          <a:bodyPr anchor="ctr" lIns="0" rIns="0" tIns="0" bIns="0"/>
          <a:lstStyle/>
          <a:p><a:pPr algn="ctr"/><a:r><a:rPr lang="nl-NL" sz="1250" b="1" dirty="0"><a:solidFill><a:srgbClr val="FFFFFF"/></a:solidFill><a:latin typeface="Segoe UI"/></a:rPr><a:t>{esc}</a:t></a:r><a:endParaRPr lang="nl-NL" sz="1250"/></a:p>
        </p:txBody>
      </p:sp>
"#
    )
}

fn rgb_hex(c: [u8; 3]) -> String {
    format!("{:02X}{:02X}{:02X}", c[0], c[1], c[2])
}

fn xml_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        let code = ch as u32;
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

/// Builds a 100% self-contained OOXML `theme1.xml`. If a `.potx`/`.pptx` template is configured,
/// only its `<a:clrScheme>` and `<a:fontScheme>` are spliced into our safe theme skeleton so
/// dangling `r:embed` image/media references in corporate templates can never corrupt PowerPoint.
fn build_safe_theme_xml(template_path: Option<&str>, accent: &str, font_name: &str) -> String {
    let base = theme_xml(accent, font_name);
    let Some(raw) = load_raw_template_theme_xml(template_path) else {
        return base;
    };
    sanitize_template_theme_into_base(&base, &raw)
}

fn load_raw_template_theme_xml(template_path: Option<&str>) -> Option<String> {
    use std::io::Read;
    let p = Path::new(template_path?);
    if !p.exists() {
        return None;
    }
    let f = File::open(p).ok()?;
    let mut z = zip::ZipArchive::new(f).ok()?;
    let mut entry = z.by_name("ppt/theme/theme1.xml").ok()?;
    let mut xml = String::new();
    entry.read_to_string(&mut xml).ok()?;
    let clean = xml.trim_start_matches('\u{FEFF}').to_string();
    if clean.contains("<a:theme") && clean.contains("</a:theme>") {
        Some(clean)
    } else {
        None
    }
}

fn extract_xml_element<'a>(xml: &'a str, tag: &str) -> Option<&'a str> {
    let open = format!("<{tag}");
    let close = format!("</{tag}>");
    let start = xml.find(&open)?;
    let after = &xml[start..];
    let next_ch = after.as_bytes().get(open.len()).copied()?;
    if !matches!(next_ch, b' ' | b'\t' | b'\n' | b'\r' | b'>') {
        return None;
    }
    let end = after.find(&close)? + close.len();
    let slice = &after[..end];
    if slice.contains("r:embed") || slice.contains("r:link") {
        return None;
    }
    Some(slice)
}

/// Strips `<a:extLst>...</a:extLst>` blocks and rejects any XML slice referencing
/// namespace prefixes other than `a:` / `xml:` (preventing unbound `thm15:` / `a14:` / `mc:`
/// prefixes from corrupting `ppt/theme/theme1.xml`).
fn clean_spliced_theme_block(block: &str) -> Option<String> {
    let mut cleaned = block.to_string();
    while let Some(s) = cleaned.find("<a:extLst") {
        if let Some(end_rel) = cleaned[s..].find("</a:extLst>") {
            cleaned.replace_range(s..s + end_rel + "</a:extLst>".len(), "");
        } else if let Some(gt_rel) = cleaned[s..].find("/>") {
            cleaned.replace_range(s..s + gt_rel + 2, "");
        } else {
            return None;
        }
    }
    // Verify every prefixed element tag uses only `a:` (which is declared on our `<a:theme>`)
    let bytes = cleaned.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] == b'<' {
            let mut j = i + 1;
            if j < bytes.len() && bytes[j] == b'/' {
                j += 1;
            }
            let name_start = j;
            while j < bytes.len()
                && !matches!(bytes[j], b' ' | b'\t' | b'\n' | b'\r' | b'>' | b'/')
            {
                j += 1;
            }
            let tag_name = &cleaned[name_start..j];
            if let Some((prefix, _)) = tag_name.split_once(':') {
                if prefix != "a" {
                    return None;
                }
            }
            // Also verify no unbound prefixed attributes (e.g. mc:Ignorable, a14:*) appear inside the tag!
            let tag_end = cleaned[j..].find('>').map(|off| j + off).unwrap_or(bytes.len());
            let attr_slice = &cleaned[j..tag_end];
            for tok in attr_slice.split_whitespace() {
                if let Some((attr_name, _)) = tok.split_once('=') {
                    if let Some((apfx, _)) = attr_name.split_once(':') {
                        if apfx != "a" && apfx != "xml" && apfx != "xmlns" {
                            return None;
                        }
                    }
                }
            }
            i = tag_end;
            continue;
        }
        i += 1;
    }
    Some(cleaned)
}

fn sanitize_template_theme_into_base(base: &str, template_xml: &str) -> String {
    let mut out = base.to_string();
    for tag in ["a:clrScheme", "a:fontScheme"] {
        if let (Some(src_block), Some(dst_block)) = (
            extract_xml_element(template_xml, tag).and_then(clean_spliced_theme_block),
            extract_xml_element(&out, tag).map(|s| s.to_string()),
        ) {
            out = out.replacen(&dst_block, &src_block, 1);
        }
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

const PRES_PROPS_XML: &str = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<p:presentationPr xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main"
                  xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships"
                  xmlns:p="http://schemas.openxmlformats.org/presentationml/2006/main"/>"#;

const VIEW_PROPS_XML: &str = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<p:viewPr xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main"
          xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships"
          xmlns:p="http://schemas.openxmlformats.org/presentationml/2006/main">
  <p:normalViewPr><p:restoredLeft sz="15620"/><p:restoredTop sz="94660"/></p:normalViewPr>
  <p:slideViewPr><p:cSldViewPr><p:cViewPr varScale="1"><p:scale><a:sx n="100" d="100"/><a:sy n="100" d="100"/></p:scale><p:origin x="0" y="0"/></p:cViewPr></p:cSldViewPr></p:slideViewPr>
  <p:gridSpacing cx="72008" cy="72008"/>
</p:viewPr>"#;

const TABLE_STYLES_XML: &str = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<a:tblStyleLst xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main" def="{5C22544A-7EE6-4342-B048-85BDC9FD1C3A}"/>"#;

const SLIDE_BASE_RELS_XML: &str = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
  <Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/slideLayout" Target="../slideLayouts/slideLayout1.xml"/>
</Relationships>"#;

const SLIDE_MASTER_XML: &str = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<p:sldMaster xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main"
             xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships"
             xmlns:p="http://schemas.openxmlformats.org/presentationml/2006/main">
  <p:cSld>
    <p:bg><p:bgPr><a:solidFill><a:srgbClr val="FFFFFF"/></a:solidFill><a:effectLst/></p:bgPr></p:bg>
    <p:spTree>
      <p:nvGrpSpPr><p:cNvPr id="1" name=""/><p:cNvGrpSpPr/><p:nvPr/></p:nvGrpSpPr>
      <p:grpSpPr><a:xfrm><a:off x="0" y="0"/><a:ext cx="0" cy="0"/><a:chOff x="0" y="0"/><a:chExt cx="0" cy="0"/></a:xfrm></p:grpSpPr>
    </p:spTree>
  </p:cSld>
  <p:clrMap bg1="lt1" tx1="dk1" bg2="lt2" tx2="dk2" accent1="accent1" accent2="accent2" accent3="accent3" accent4="accent4" accent5="accent5" accent6="accent6" hlink="hlink" folHlink="folHlink"/>
  <p:sldLayoutIdLst><p:sldLayoutId id="2147483649" r:id="rId1"/></p:sldLayoutIdLst>
  <p:txStyles>
    <p:titleStyle>
      <a:lvl1pPr algn="l"><a:defRPr sz="3600"><a:solidFill><a:schemeClr val="tx1"/></a:solidFill><a:latin typeface="+mj-lt"/></a:defRPr></a:lvl1pPr>
    </p:titleStyle>
    <p:bodyStyle>
      <a:lvl1pPr algn="l"><a:defRPr sz="1800"><a:solidFill><a:schemeClr val="tx1"/></a:solidFill><a:latin typeface="+mn-lt"/></a:defRPr></a:lvl1pPr>
    </p:bodyStyle>
    <p:otherStyle>
      <a:defPPr><a:defRPr lang="nl-NL"/></a:defPPr>
    </p:otherStyle>
  </p:txStyles>
</p:sldMaster>"#;

const SLIDE_MASTER_RELS_XML: &str = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
  <Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/slideLayout" Target="../slideLayouts/slideLayout1.xml"/>
  <Relationship Id="rId2" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/theme" Target="../theme/theme1.xml"/>
</Relationships>"#;

const SLIDE_LAYOUT_XML: &str = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<p:sldLayout xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main"
             xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships"
             xmlns:p="http://schemas.openxmlformats.org/presentationml/2006/main" type="blank" preserve="1">
  <p:cSld name="Blank">
    <p:spTree>
      <p:nvGrpSpPr><p:cNvPr id="1" name=""/><p:cNvGrpSpPr/><p:nvPr/></p:nvGrpSpPr>
      <p:grpSpPr><a:xfrm><a:off x="0" y="0"/><a:ext cx="0" cy="0"/><a:chOff x="0" y="0"/><a:chExt cx="0" cy="0"/></a:xfrm></p:grpSpPr>
    </p:spTree>
  </p:cSld>
  <p:clrMapOvr><a:masterClrMapping/></p:clrMapOvr>
</p:sldLayout>"#;

const SLIDE_LAYOUT_RELS_XML: &str = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
  <Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/slideMaster" Target="../slideMasters/slideMaster1.xml"/>
</Relationships>"#;

fn theme_xml(accent: &str, font_name: &str) -> String {
    let f = if font_name.trim().is_empty() {
        "Segoe UI".to_string()
    } else {
        xml_escape(font_name.trim())
    };
    format!(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<a:theme xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main" name="Guideslide">
  <a:themeElements>
    <a:clrScheme name="Guideslide">
      <a:dk1><a:srgbClr val="0F172A"/></a:dk1>
      <a:lt1><a:srgbClr val="FFFFFF"/></a:lt1>
      <a:dk2><a:srgbClr val="334155"/></a:dk2>
      <a:lt2><a:srgbClr val="F8FAFC"/></a:lt2>
      <a:accent1><a:srgbClr val="{accent}"/></a:accent1>
      <a:accent2><a:srgbClr val="059669"/></a:accent2>
      <a:accent3><a:srgbClr val="D97706"/></a:accent3>
      <a:accent4><a:srgbClr val="7C3AED"/></a:accent4>
      <a:accent5><a:srgbClr val="0E7490"/></a:accent5>
      <a:accent6><a:srgbClr val="E11D48"/></a:accent6>
      <a:hlink><a:srgbClr val="{accent}"/></a:hlink>
      <a:folHlink><a:srgbClr val="7C3AED"/></a:folHlink>
    </a:clrScheme>
    <a:fontScheme name="Guideslide">
      <a:majorFont><a:latin typeface="{f}"/><a:ea typeface=""/><a:cs typeface=""/></a:majorFont>
      <a:minorFont><a:latin typeface="{f}"/><a:ea typeface=""/><a:cs typeface=""/></a:minorFont>
    </a:fontScheme>
    <a:fmtScheme name="Guideslide">
      <a:fillStyleLst>
        <a:solidFill><a:schemeClr val="phClr"/></a:solidFill>
        <a:solidFill><a:schemeClr val="phClr"/></a:solidFill>
        <a:solidFill><a:schemeClr val="phClr"/></a:solidFill>
      </a:fillStyleLst>
      <a:lnStyleLst>
        <a:ln w="9525"><a:solidFill><a:schemeClr val="phClr"/></a:solidFill></a:ln>
        <a:ln w="19050"><a:solidFill><a:schemeClr val="phClr"/></a:solidFill></a:ln>
        <a:ln w="28575"><a:solidFill><a:schemeClr val="phClr"/></a:solidFill></a:ln>
      </a:lnStyleLst>
      <a:effectStyleLst>
        <a:effectStyle><a:effectLst/></a:effectStyle>
        <a:effectStyle><a:effectLst/></a:effectStyle>
        <a:effectStyle><a:effectLst/></a:effectStyle>
      </a:effectStyleLst>
      <a:bgFillStyleLst>
        <a:solidFill><a:schemeClr val="phClr"/></a:solidFill>
        <a:solidFill><a:schemeClr val="phClr"/></a:solidFill>
        <a:solidFill><a:schemeClr val="phClr"/></a:solidFill>
      </a:bgFillStyleLst>
    </a:fmtScheme>
  </a:themeElements>
</a:theme>"#
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::BrandingConfig;
    use crate::sample;
    use std::collections::HashSet;
    use std::io::Read;

    #[test]
    fn pptx_all_rels_targets_exist_in_archive() {
        let tmp = std::env::temp_dir().join("guideslide_pptx_test");
        let _ = std::fs::remove_dir_all(&tmp);
        let proj = sample::create_demo_project(&tmp, BrandingConfig::default()).unwrap();
        let out = tmp.join("test.pptx");
        export_pptx(&proj, &tmp, &out).unwrap();

        let file = File::open(&out).unwrap();
        let mut archive = zip::ZipArchive::new(file).unwrap();
        let mut all_names = HashSet::new();
        for i in 0..archive.len() {
            all_names.insert(archive.by_index(i).unwrap().name().to_string());
        }

        for i in 0..archive.len() {
            let mut entry = archive.by_index(i).unwrap();
            let name = entry.name().to_string();
            if !name.ends_with(".rels") {
                continue;
            }
            let mut xml = String::new();
            entry.read_to_string(&mut xml).unwrap();

            // Determine owner folder of this .rels file
            let rels_dir = if name == "_rels/.rels" {
                String::new()
            } else {
                // e.g. "ppt/slideMasters/_rels/slideMaster1.xml.rels" -> "ppt/slideMasters"
                name.split("/_rels/").next().unwrap_or("").to_string()
            };

            let mut rest = xml.as_str();
            while let Some(pos) = rest.find("Target=\"") {
                rest = &rest[pos + 8..];
                let end = rest.find('"').unwrap();
                let target = &rest[..end];
                let resolved = resolve_ooxml_path(&rels_dir, target);
                assert!(
                    all_names.contains(&resolved),
                    "Broken OOXML relationship in {name}: target '{target}' resolved to '{resolved}' which is missing from PPTX!"
                );
                rest = &rest[end + 1..];
            }
        }
        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn sanitize_template_theme_strips_dangling_embed_and_keeps_schemes() {
        let base = theme_xml("2B59F0", "Segoe UI");
        let corporate = r#"<a:theme xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main" name="Corp">
          <a:themeElements>
            <a:clrScheme name="Corp">
              <a:dk1><a:srgbClr val="111111"/></a:dk1>
              <a:accent1><a:srgbClr val="D97706"/></a:accent1>
            </a:clrScheme>
            <a:fontScheme name="Corp">
              <a:majorFont><a:latin typeface="Calibri"/></a:majorFont>
              <a:minorFont><a:latin typeface="Calibri"/></a:minorFont>
            </a:fontScheme>
            <a:fmtScheme name="Corp">
              <a:bgFillStyleLst><a:blipFill><a:blip r:embed="rId99"/></a:blipFill></a:bgFillStyleLst>
            </a:fmtScheme>
          </a:themeElements>
        </a:theme>"#;
        let out = sanitize_template_theme_into_base(&base, corporate);
        assert!(out.contains("D97706"), "should preserve corporate clrScheme");
        assert!(out.contains("Calibri"), "should preserve corporate fontScheme");
        assert!(!out.contains("r:embed"), "must never keep dangling r:embed references");
    }

    fn resolve_ooxml_path(base_dir: &str, rel_target: &str) -> String {
        let mut parts: Vec<&str> = if base_dir.is_empty() {
            Vec::new()
        } else {
            base_dir.split('/').collect()
        };
        for seg in rel_target.split('/') {
            match seg {
                "" | "." => {}
                ".." => {
                    parts.pop();
                }
                other => parts.push(other),
            }
        }
        parts.join("/")
    }
}
