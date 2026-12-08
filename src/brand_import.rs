use crate::model::BrandingConfig;
use image::GenericImageView;
use serde::Serialize;
use std::fs::{self, File};
use std::io::Read;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Serialize)]
pub struct BrandImportResult {
    pub summary: String,
    pub accent_color: Option<[u8; 3]>,
    pub font_name: Option<String>,
    pub logo_imported: bool,
    pub docx_template_attached: bool,
    pub source_name: String,
}

pub fn brand_assets_dir() -> PathBuf {
    let dir = directories::ProjectDirs::from("nl", "Guideslide", "Guideslide")
        .map(|d| d.data_local_dir().join("brand"))
        .unwrap_or_else(|| std::env::temp_dir().join("Guideslide-Brand"));
    let _ = fs::create_dir_all(&dir);
    dir
}

/// Strictly verifies a path resolves inside GuideSlide's own `brand_assets_dir()` before reading/deleting.
/// Handles both direct canonical paths and MSIX VFS-merged legacy `%LOCALAPPDATA%` paths cleanly.
pub fn is_inside_brand_assets_dir(candidate: &Path) -> bool {
    // Reject any path containing parent traversal components (`..`)
    if candidate
        .components()
        .any(|c| matches!(c, std::path::Component::ParentDir))
    {
        return false;
    }
    let root_raw = brand_assets_dir();
    if let (Ok(root), Ok(canon)) = (fs::canonicalize(&root_raw), fs::canonicalize(candidate)) {
        if canon.starts_with(&root) {
            return true;
        }
    }
    // MSIX VFS fallback: when migrating from Inno/Portable to Microsoft Store MSIX, existing
    // brand files in real `%LOCALAPPDATA%\Guideslide\...\brand\` remain readable through VFS
    // while `canonicalize(brand_assets_dir())` resolves to `LocalCache\Local\...`.
    if candidate.is_absolute() && candidate.starts_with(&root_raw) && candidate.exists() {
        return true;
    }
    false
}

fn safe_remove_brand_file(path_str: &str) {
    let p = Path::new(path_str);
    if is_inside_brand_assets_dir(p) {
        let _ = fs::remove_file(p);
    }
}

pub fn brand_assets_dir_for_profile(profile_id: &str) -> PathBuf {
    let safe: String = profile_id
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() || matches!(c, '-' | '_') { c } else { '_' })
        .collect();
    let dir = if safe.is_empty() || safe == "default" {
        brand_assets_dir()
    } else {
        brand_assets_dir().join(safe)
    };
    let _ = fs::create_dir_all(&dir);
    dir
}

pub fn delete_profile_assets(profile_id: &str, branding: &BrandingConfig) {
    for p in [
        branding.logo_path.as_deref(),
        branding.docx_template_path.as_deref(),
        branding.pptx_template_path.as_deref(),
    ]
    .into_iter()
    .flatten()
    {
        safe_remove_brand_file(p);
    }
    if !profile_id.is_empty() && profile_id != "default" {
        let dir = brand_assets_dir_for_profile(profile_id);
        if is_inside_brand_assets_dir(&dir) {
            let _ = fs::remove_dir_all(dir);
        }
    }
}

/// Imports styling assets (accent color, font, logo, and for .docx/.potx the full template!)
/// into the given profile's isolated folder so multiple templates never overwrite each other.
pub fn import_brand_from_file_for_profile(
    source_path: &Path,
    profile_id: &str,
    branding: &mut BrandingConfig,
) -> Result<BrandImportResult, String> {
    if !source_path.exists() {
        return Err("Het gekozen bestand bestaat niet.".to_string());
    }
    let ext = source_path
        .extension()
        .and_then(|s| s.to_str())
        .unwrap_or("")
        .to_lowercase();
    let source_name = source_path
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("sjabloon")
        .to_string();

    let assets_dir = brand_assets_dir_for_profile(profile_id);

    match ext.as_str() {
        "dotx" | "dotm" | "docx" | "docm" => {
            import_from_docx(source_path, &source_name, &assets_dir, branding)
        }
        "potx" | "potm" | "pptx" | "pptm" => {
            import_from_pptx(source_path, &source_name, &assets_dir, branding)
        }
        "thmx" => import_from_thmx(source_path, &source_name, branding),
        "pdf" => import_from_pdf(source_path, &source_name, &assets_dir, branding),
        "png" | "jpg" | "jpeg" => {
            import_from_logo_image(source_path, &source_name, &assets_dir, branding)
        }
        other => Err(format!(
            "Bestandstype '.{other}' wordt niet ondersteund. Kies een Word-sjabloon (.dotx/.dotm/.docx), PowerPoint-sjabloon (.potx/.potm/.pptx), Office-thema (.thmx), PDF of logo (.png/.jpg)."
        )),
    }
}

#[allow(dead_code)]
pub fn import_brand_from_file(
    source_path: &Path,
    branding: &mut BrandingConfig,
) -> Result<BrandImportResult, String> {
    import_brand_from_file_for_profile(source_path, "default", branding)
}

#[allow(dead_code)]
pub fn clear_imported_brand(branding: &mut BrandingConfig) {
    clear_brand_target_for_profile(branding, "default", "all");
}

#[allow(dead_code)]
pub fn clear_brand_target(branding: &mut BrandingConfig, target: &str) {
    clear_brand_target_for_profile(branding, "default", target);
}

/// Clears either a single format slot (`"word"`, `"pptx"`, `"logo"`/`"general"`) or `"all"` for one profile.
pub fn clear_brand_target_for_profile(
    branding: &mut BrandingConfig,
    profile_id: &str,
    target: &str,
) {
    let assets_dir = brand_assets_dir_for_profile(profile_id);
    match target {
        "word" => {
            if let Some(ref tpl) = branding.docx_template_path {
                safe_remove_brand_file(tpl);
            }
            let _ = fs::remove_file(assets_dir.join("template.docx"));
            branding.docx_template_path = None;
            branding.docx_source_name = None;
        }
        "pptx" => {
            if let Some(ref tpl) = branding.pptx_template_path {
                safe_remove_brand_file(tpl);
            }
            let _ = fs::remove_file(assets_dir.join("template.potx"));
            branding.pptx_template_path = None;
            branding.pptx_source_name = None;
        }
        "logo" | "general" => {
            if let Some(ref logo) = branding.logo_path {
                safe_remove_brand_file(logo);
            }
            let _ = fs::remove_file(assets_dir.join("logo.png"));
            branding.logo_path = None;
            branding.logo_source_name = None;
        }
        _ => {
            if let Some(ref tpl) = branding.docx_template_path {
                safe_remove_brand_file(tpl);
            }
            if let Some(ref tpl) = branding.pptx_template_path {
                safe_remove_brand_file(tpl);
            }
            if let Some(ref logo) = branding.logo_path {
                safe_remove_brand_file(logo);
            }
            let _ = fs::remove_file(assets_dir.join("template.docx"));
            let _ = fs::remove_file(assets_dir.join("template.potx"));
            let _ = fs::remove_file(assets_dir.join("logo.png"));

            branding.logo_path = None;
            branding.logo_source_name = None;
            branding.docx_template_path = None;
            branding.docx_source_name = None;
            branding.pptx_template_path = None;
            branding.pptx_source_name = None;
            branding.template_source_name = None;
            branding.font_name = "Segoe UI".to_string();
            branding.accent_color = BrandingConfig::default().accent_color;
        }
    }

    // Keep legacy `template_source_name` synced cleanly
    if branding.docx_template_path.is_none()
        && branding.pptx_template_path.is_none()
        && branding.logo_path.is_none()
    {
        branding.template_source_name = None;
        branding.font_name = "Segoe UI".to_string();
    } else {
        branding.template_source_name = branding
            .docx_source_name
            .clone()
            .or_else(|| branding.pptx_source_name.clone())
            .or_else(|| branding.logo_source_name.clone());
    }
}

fn import_from_docx(
    source_path: &Path,
    source_name: &str,
    assets_dir: &Path,
    branding: &mut BrandingConfig,
) -> Result<BrandImportResult, String> {
    let file = File::open(source_path).map_err(|e| format!("Kon Word-bestand niet openen: {e}"))?;
    let mut archive = zip::ZipArchive::new(file).map_err(|_| {
        "Dit Word-bestand kan niet worden ingelezen (mogelijk beveiligd met een wachtwoord of geen geldig .docx-bestand)."
            .to_string()
    })?;
    if archive.by_name("word/document.xml").is_err() {
        return Err(
            "Dit bestand bevat geen geldig Word-document (word/document.xml ontbreekt).".to_string(),
        );
    }

    // Copy the full Word template so Word exports inject content directly into the user's real letterhead!
    let template_dest = assets_dir.join("template.docx");
    fs::copy(source_path, &template_dest)
        .map_err(|e| format!("Kon Word-sjabloon niet opslaan: {e}"))?;
    branding.docx_template_path = Some(template_dest.to_string_lossy().to_string());
    branding.docx_source_name = Some(source_name.to_string());
    branding.template_source_name = Some(source_name.to_string());

    let mut found_color: Option<[u8; 3]> = None;
    let mut found_font: Option<String> = None;
    let mut found_logo = false;

    // 1. Extract theme accent1 + majorFont from word/theme/theme1.xml
    if let Ok(mut entry) = archive.by_name("word/theme/theme1.xml") {
        let mut xml = String::new();
        if entry.read_to_string(&mut xml).is_ok() {
            found_color = extract_ooxml_accent_color(&xml);
            found_font = extract_ooxml_major_font(&xml);
        }
    }

    // Fallback: check word/styles.xml for Heading1 color if theme had none
    if found_color.is_none() {
        if let Ok(mut entry) = archive.by_name("word/styles.xml") {
            let mut xml = String::new();
            if entry.read_to_string(&mut xml).is_ok() {
                found_color = extract_first_hex_attr(&xml, "w:val=\"");
            }
        }
    }

    // 2. Extract company logo ONLY from Word headers/footers (never random screenshots from document body!)
    // Allow updating if no custom user logo is set OR if existing logo was auto-extracted from a prior template.
    let can_replace_logo = branding.logo_path.is_none()
        || branding
            .logo_source_name
            .as_deref()
            .is_some_and(|s| s.starts_with("Logo uit "));
    if can_replace_logo {
        if let Some(logo_bytes) = extract_header_or_master_logo(&mut archive, true) {
            if let Ok(img) = image::load_from_memory(&logo_bytes) {
                let logo_dest = assets_dir.join("logo.png");
                if img.save(&logo_dest).is_ok() {
                    branding.logo_path = Some(logo_dest.to_string_lossy().to_string());
                    branding.logo_source_name = Some(format!("Logo uit {source_name}"));
                    found_logo = true;
                    if found_color.is_none() {
                        found_color = dominant_brand_color_from_image(&img);
                    }
                }
            }
        }
    }

    if let Some(c) = found_color {
        branding.accent_color = c;
    }
    if let Some(ref f) = found_font {
        branding.font_name = f.clone();
    }

    let mut parts = vec!["Word-sjabloon (koptekst, voettekst & stijlen) gekoppeld".to_string()];
    if let Some([r, g, b]) = found_color {
        parts.push(format!("accentkleur #{r:02X}{g:02X}{b:02X}"));
    }
    if let Some(ref f) = found_font {
        parts.push(format!("lettertype '{f}'"));
    }
    if found_logo {
        parts.push("bedrijfslogo overgenomen".to_string());
    }

    Ok(BrandImportResult {
        summary: format!("Uit '{source_name}': {}.", parts.join(", ")),
        accent_color: found_color,
        font_name: found_font,
        logo_imported: found_logo,
        docx_template_attached: true,
        source_name: source_name.to_string(),
    })
}

fn import_from_pptx(
    source_path: &Path,
    source_name: &str,
    assets_dir: &Path,
    branding: &mut BrandingConfig,
) -> Result<BrandImportResult, String> {
    let file = File::open(source_path).map_err(|e| format!("Kon PowerPoint-bestand niet openen: {e}"))?;
    let mut archive = zip::ZipArchive::new(file).map_err(|_| {
        "Dit PowerPoint-bestand kan niet worden ingelezen (mogelijk beveiligd met een wachtwoord of geen geldig .potx/.pptx-bestand)."
            .to_string()
    })?;
    if archive.by_name("ppt/presentation.xml").is_err() {
        return Err(
            "Dit bestand bevat geen geldige PowerPoint-presentatie (ppt/presentation.xml ontbreekt)."
                .to_string(),
        );
    }

    let template_dest = assets_dir.join("template.potx");
    fs::copy(source_path, &template_dest)
        .map_err(|e| format!("Kon PowerPoint-sjabloon niet opslaan: {e}"))?;
    branding.pptx_template_path = Some(template_dest.to_string_lossy().to_string());
    branding.pptx_source_name = Some(source_name.to_string());

    let mut found_color: Option<[u8; 3]> = None;
    let mut found_font: Option<String> = None;
    let mut found_logo = false;

    if let Ok(mut entry) = archive.by_name("ppt/theme/theme1.xml") {
        let mut xml = String::new();
        if entry.read_to_string(&mut xml).is_ok() {
            found_color = extract_ooxml_accent_color(&xml);
            found_font = extract_ooxml_major_font(&xml);
        }
    }

    let can_replace_logo = branding.logo_path.is_none()
        || branding
            .logo_source_name
            .as_deref()
            .is_some_and(|s| s.starts_with("Logo uit "));
    if can_replace_logo {
        if let Some(logo_bytes) = extract_header_or_master_logo(&mut archive, false) {
            if let Ok(img) = image::load_from_memory(&logo_bytes) {
                let logo_dest = assets_dir.join("logo.png");
                if img.save(&logo_dest).is_ok() {
                    branding.logo_path = Some(logo_dest.to_string_lossy().to_string());
                    branding.logo_source_name = Some(format!("Logo uit {source_name}"));
                    found_logo = true;
                    if found_color.is_none() {
                        found_color = dominant_brand_color_from_image(&img);
                    }
                }
            }
        }
    }

    if let Some(c) = found_color {
        branding.accent_color = c;
    }
    if let Some(ref f) = found_font {
        branding.font_name = f.clone();
    }
    branding.template_source_name = Some(source_name.to_string());

    let mut parts = vec!["PowerPoint-sjabloon (thema, kleuren & lettertype) gekoppeld".to_string()];
    if let Some([r, g, b]) = found_color {
        parts.push(format!("accentkleur #{r:02X}{g:02X}{b:02X}"));
    }
    if let Some(ref f) = found_font {
        parts.push(format!("lettertype '{f}'"));
    }
    if found_logo {
        parts.push("bedrijfslogo overgenomen".to_string());
    }

    Ok(BrandImportResult {
        summary: format!("Uit '{source_name}': {}.", parts.join(", ")),
        accent_color: found_color,
        font_name: found_font,
        logo_imported: found_logo,
        docx_template_attached: branding.docx_template_path.is_some(),
        source_name: source_name.to_string(),
    })
}

fn import_from_thmx(
    source_path: &Path,
    source_name: &str,
    branding: &mut BrandingConfig,
) -> Result<BrandImportResult, String> {
    let file = File::open(source_path).map_err(|e| format!("Kon Office-thema niet openen: {e}"))?;
    let mut archive =
        zip::ZipArchive::new(file).map_err(|e| format!("Ongeldig .thmx bestand: {e}"))?;

    let mut xml = String::new();
    let mut loaded = false;
    if let Ok(mut e) = archive.by_name("theme/theme/theme1.xml") {
        loaded = e.read_to_string(&mut xml).is_ok();
    }
    if !loaded {
        if let Ok(mut e) = archive.by_name("theme/theme1.xml") {
            loaded = e.read_to_string(&mut xml).is_ok();
        }
    }
    if !loaded {
        return Err("Geen geldig Office-thema (theme1.xml) gevonden in dit .thmx-bestand.".to_string());
    }

    let found_color = extract_ooxml_accent_color(&xml);
    let found_font = extract_ooxml_major_font(&xml);
    if let Some(c) = found_color {
        branding.accent_color = c;
    }
    if let Some(ref f) = found_font {
        branding.font_name = f.clone();
    }
    branding.template_source_name = Some(source_name.to_string());

    let mut parts = Vec::new();
    if let Some([r, g, b]) = found_color {
        parts.push(format!("accentkleur #{r:02X}{g:02X}{b:02X}"));
    }
    if let Some(ref f) = found_font {
        parts.push(format!("lettertype '{f}'"));
    }
    if parts.is_empty() {
        parts.push("Office-thema ingelezen".to_string());
    }

    Ok(BrandImportResult {
        summary: format!("Uit '{source_name}': {}.", parts.join(", ")),
        accent_color: found_color,
        font_name: found_font,
        logo_imported: false,
        docx_template_attached: branding.docx_template_path.is_some(),
        source_name: source_name.to_string(),
    })
}

fn import_from_pdf(
    source_path: &Path,
    source_name: &str,
    assets_dir: &Path,
    branding: &mut BrandingConfig,
) -> Result<BrandImportResult, String> {
    const MAX_PDF_IMPORT_BYTES: u64 = 40 * 1024 * 1024;
    let meta = fs::metadata(source_path).map_err(|e| format!("Kon PDF niet lezen: {e}"))?;
    if meta.len() > MAX_PDF_IMPORT_BYTES {
        return Err("Dit PDF-bestand is groter dan 40 MB en kan niet als huisstijl worden ingelezen.".to_string());
    }
    let bytes = fs::read(source_path).map_err(|e| format!("Kon PDF niet lezen: {e}"))?;
    if !bytes.starts_with(b"%PDF") {
        return Err("Dit bestand is geen geldig PDF-document.".to_string());
    }

    let mut found_color = extract_pdf_brand_color(&bytes);
    let mut found_logo = false;
    let can_replace_logo = branding.logo_path.is_none()
        || branding
            .logo_source_name
            .as_deref()
            .is_some_and(|n| n.starts_with("Logo uit "));

    // Scan for embedded JPEG images (SOI 0xFF 0xD8 0xFF .. EOI 0xFF 0xD9) to pick out a crisp logo
    if can_replace_logo {
        if let Some(logo_img) = extract_best_pdf_jpeg_logo(&bytes) {
            let logo_dest = assets_dir.join("logo.png");
            if logo_img.save(&logo_dest).is_ok() {
                branding.logo_path = Some(logo_dest.to_string_lossy().to_string());
                found_logo = true;
                if found_color.is_none() {
                    found_color = dominant_brand_color_from_image(&logo_img);
                }
            }
        }
    }

    if let Some(c) = found_color {
        branding.accent_color = c;
    }
    if found_logo {
        branding.logo_source_name = Some(format!("Logo uit {source_name}"));
    }
    branding.template_source_name = Some(source_name.to_string());

    let mut parts = Vec::new();
    if let Some([r, g, b]) = found_color {
        parts.push(format!("merkkleur #{r:02X}{g:02X}{b:02X}"));
    }
    if found_logo {
        parts.push("logo uit PDF overgenomen".to_string());
    }
    if parts.is_empty() {
        parts.push("PDF geanalyseerd (je kunt de accentkleur en het logo ook handmatig finetunen)".to_string());
    }

    Ok(BrandImportResult {
        summary: format!("Uit '{source_name}': {}.", parts.join(", ")),
        accent_color: found_color,
        font_name: None,
        logo_imported: found_logo,
        docx_template_attached: branding.docx_template_path.is_some(),
        source_name: source_name.to_string(),
    })
}

fn import_from_logo_image(
    source_path: &Path,
    source_name: &str,
    assets_dir: &Path,
    branding: &mut BrandingConfig,
) -> Result<BrandImportResult, String> {
    let img = image::open(source_path).map_err(|e| format!("Kon logo niet openen: {e}"))?;
    let logo_dest = assets_dir.join("logo.png");
    img.save(&logo_dest)
        .map_err(|e| format!("Kon logo niet opslaan: {e}"))?;
    branding.logo_path = Some(logo_dest.to_string_lossy().to_string());
    branding.logo_source_name = Some(source_name.to_string());
    branding.template_source_name = Some(source_name.to_string());

    let found_color = dominant_brand_color_from_image(&img);
    if let Some(c) = found_color {
        branding.accent_color = c;
    }

    let summary = match found_color {
        Some([r, g, b]) => format!(
            "Logo '{source_name}' geïmporteerd en passende accentkleur #{r:02X}{g:02X}{b:02X} ingesteld!"
        ),
        None => format!("Logo '{source_name}' geïmporteerd!"),
    };

    Ok(BrandImportResult {
        summary,
        accent_color: found_color,
        font_name: None,
        logo_imported: true,
        docx_template_attached: branding.docx_template_path.is_some(),
        source_name: source_name.to_string(),
    })
}

fn safe_slice_from(s: &str, start: usize, max_bytes: usize) -> &str {
    if start >= s.len() || !s.is_char_boundary(start) {
        return "";
    }
    let mut end = (start + max_bytes).min(s.len());
    while end > start && !s.is_char_boundary(end) {
        end -= 1;
    }
    &s[start..end]
}

fn extract_ooxml_accent_color(xml: &str) -> Option<[u8; 3]> {
    if let Some(pos) = xml.find("<a:accent1>") {
        let slice = safe_slice_from(xml, pos, 220);
        if let Some(c) = extract_first_hex_attr(slice, "val=\"") {
            return Some(c);
        }
    }
    extract_first_hex_attr(xml, "srgbClr val=\"")
}

fn unescape_xml_basic(s: &str) -> String {
    s.replace("&amp;", "&")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&apos;", "'")
}

fn percent_decode_simple(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let Ok(hex) = std::str::from_utf8(&bytes[i + 1..i + 3]) {
                if let Ok(val) = u8::from_str_radix(hex, 16) {
                    out.push(val);
                    i += 3;
                    continue;
                }
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn extract_ooxml_major_font(xml: &str) -> Option<String> {
    let pos = xml.find("<a:majorFont>")?;
    let slice = safe_slice_from(xml, pos, 280);
    let tp = slice.find("typeface=\"")?;
    let rest = &slice[tp + 10..];
    let end = rest.find('"')?;
    let decoded = unescape_xml_basic(rest[..end].trim());
    let name: String = decoded
        .chars()
        .filter(|c| !c.is_control() && !matches!(c, '<' | '>' | '{' | '}' | ';'))
        .collect();
    let name = name.trim();
    if name.is_empty() || name.starts_with('+') {
        None
    } else {
        Some(name.to_string())
    }
}

fn extract_first_hex_attr(xml: &str, marker: &str) -> Option<[u8; 3]> {
    let mut rest = xml;
    while let Some(p) = rest.find(marker) {
        rest = &rest[p + marker.len()..];
        if rest.len() >= 6 {
            let cand = &rest[..6];
            if cand.bytes().all(|b| b.is_ascii_hexdigit()) {
                if let (Ok(r), Ok(g), Ok(b)) = (
                    u8::from_str_radix(&cand[0..2], 16),
                    u8::from_str_radix(&cand[2..4], 16),
                    u8::from_str_radix(&cand[4..6], 16),
                ) {
                    if is_vibrant_brand_color(r, g, b) {
                        return Some([r, g, b]);
                    }
                }
            }
        }
    }
    None
}

/// Extracts ONLY genuine corporate letterhead/master logos referenced from
/// `word/_rels/header*.xml.rels` / `footer*.xml.rels` (for Word) or
/// `ppt/slideMasters/_rels/*.rels` / `slideLayouts/_rels/*.rels` (for PowerPoint).
/// Never pulls random body screenshots out of `word/media/` or `ppt/media/`!
fn extract_header_or_master_logo(archive: &mut zip::ZipArchive<File>, is_word: bool) -> Option<Vec<u8>> {
    let mut rels_files: Vec<String> = Vec::new();
    for i in 0..archive.len() {
        if let Ok(entry) = archive.by_index(i) {
            let name = entry.name().replace('\\', "/");
            let lower = name.to_lowercase();
            let matches_rel = if is_word {
                lower.starts_with("word/_rels/header")
                    || lower.starts_with("word/_rels/footer")
            } else {
                lower.starts_with("ppt/slidemasters/_rels/")
                    || lower.starts_with("ppt/slidelayouts/_rels/")
            };
            if matches_rel && lower.ends_with(".rels") {
                rels_files.push(name);
            }
        }
    }
    rels_files.sort();

    let mut media_paths: Vec<String> = Vec::new();
    for rel_name in rels_files {
        let mut xml = String::new();
        if let Ok(mut entry) = archive.by_name(&rel_name) {
            if entry.read_to_string(&mut xml).is_ok() {
                let mut rest = xml.as_str();
                while let Some(pos) = rest.find("Target=\"") {
                    rest = &rest[pos + 8..];
                    if let Some(end) = rest.find('"') {
                        let target = &rest[..end];
                        let target_dec = percent_decode_simple(&unescape_xml_basic(target));
                        let lower = target_dec.to_lowercase();
                        if lower.ends_with(".png") || lower.ends_with(".jpg") || lower.ends_with(".jpeg") {
                            let mut clean_s = target_dec.replace('\\', "/");
                            loop {
                                if let Some(s) = clean_s.strip_prefix('/') {
                                    clean_s = s.to_string();
                                } else if let Some(s) = clean_s.strip_prefix("./") {
                                    clean_s = s.to_string();
                                } else if let Some(s) = clean_s.strip_prefix("../") {
                                    clean_s = s.to_string();
                                } else {
                                    break;
                                }
                            }
                            let clean = clean_s;
                            let prefix = if is_word { "word/" } else { "ppt/" };
                            let resolved = if clean.to_ascii_lowercase().starts_with(prefix) {
                                clean
                            } else {
                                format!("{prefix}{clean}")
                            };
                            if !media_paths.iter().any(|m| m.eq_ignore_ascii_case(&resolved)) {
                                media_paths.push(resolved);
                            }
                        }
                        rest = &rest[end + 1..];
                    } else {
                        break;
                    }
                }
            }
        }
    }

    for media_name in media_paths {
        if let Ok(mut entry) = archive.by_name(&media_name) {
            if entry.size() > 512 && entry.size() < 4_000_000 {
                let mut buf = Vec::new();
                if entry.read_to_end(&mut buf).is_ok() {
                    if let Ok(img) = image::load_from_memory(&buf) {
                        let (w, h) = img.dimensions();
                        if w >= 24 && h >= 16 {
                            return Some(buf);
                        }
                    }
                }
            }
        }
    }
    None
}

fn extract_pdf_brand_color(bytes: &[u8]) -> Option<[u8; 3]> {
    // Parse plain uncompressed PDF RGB operators `r g b rg` or `r g b RG`
    let text = String::from_utf8_lossy(bytes);
    let tokens: Vec<&str> = text.split_whitespace().collect();
    let mut best: Option<([u8; 3], u32)> = None;
    let mut counts: std::collections::HashMap<[u8; 3], u32> = std::collections::HashMap::new();

    for win in tokens.windows(4) {
        if win[3] == "rg" || win[3] == "RG" {
            if let (Ok(rf), Ok(gf), Ok(bf)) = (
                win[0].parse::<f32>(),
                win[1].parse::<f32>(),
                win[2].parse::<f32>(),
            ) {
                if (0.0..=1.0).contains(&rf)
                    && (0.0..=1.0).contains(&gf)
                    && (0.0..=1.0).contains(&bf)
                {
                    let r = (rf * 255.0).round() as u8;
                    let g = (gf * 255.0).round() as u8;
                    let b = (bf * 255.0).round() as u8;
                    if is_vibrant_brand_color(r, g, b) {
                        let e = counts.entry([r, g, b]).or_insert(0);
                        *e += 1;
                        if best.is_none_or(|(_, bc)| *e > bc) {
                            best = Some(([r, g, b], *e));
                        }
                    }
                }
            }
        }
    }
    best.map(|(c, _)| c)
}

fn extract_best_pdf_jpeg_logo(bytes: &[u8]) -> Option<image::DynamicImage> {
    let mut i = 0;
    while i + 4 < bytes.len() {
        if bytes[i] == 0xFF && bytes[i + 1] == 0xD8 && bytes[i + 2] == 0xFF {
            // Find matching EOI 0xFF 0xD9 within reasonable 2MB window
            let limit = (i + 2_000_000).min(bytes.len() - 1);
            let mut j = i + 3;
            while j < limit {
                if bytes[j] == 0xFF && bytes[j + 1] == 0xD9 {
                    let slice = &bytes[i..=j + 1];
                    if let Ok(img) = image::load_from_memory(slice) {
                        let (w, h) = img.dimensions();
                        // Pick first clean logo-sized or header image
                        if w >= 40 && h >= 20 && w <= 1600 && h <= 800 {
                            return Some(img);
                        }
                    }
                    i = j + 2;
                    break;
                }
                j += 1;
            }
            if j >= limit {
                i += 3;
            }
        } else {
            i += 1;
        }
    }
    None
}

fn dominant_brand_color_from_image(img: &image::DynamicImage) -> Option<[u8; 3]> {
    let small = img.thumbnail(64, 64).to_rgba8();
    let mut buckets: std::collections::HashMap<[u8; 3], u32> = std::collections::HashMap::new();
    for px in small.pixels() {
        if px[3] < 180 {
            continue;
        }
        let (r, g, b) = (px[0], px[1], px[2]);
        if !is_vibrant_brand_color(r, g, b) {
            continue;
        }
        // Quantize to 16-step buckets to find dominant brand hue
        let key = [(r / 16) * 16 + 8, (g / 16) * 16 + 8, (b / 16) * 16 + 8];
        *buckets.entry(key).or_insert(0) += 1;
    }
    buckets
        .into_iter()
        .max_by_key(|(_, cnt)| *cnt)
        .map(|(rgb, _)| rgb)
}

fn is_vibrant_brand_color(r: u8, g: u8, b: u8) -> bool {
    let max = r.max(g).max(b);
    let min = r.min(g).min(b);
    let sat = max.saturating_sub(min);
    // Reject pure white, near-white, pure black, near-black, and neutral greys
    sat >= 36 && max >= 50 && min <= 220
}
