use crate::model::{AppSettings, BrandingConfig};
use image::GenericImageView;
use serde::Serialize;
use std::fs::{self, File};
use std::io::Read;
use std::path::{Component, Path, PathBuf};

#[derive(Debug, Clone, Serialize)]
pub struct BrandImportResult {
    pub summary: String,
    pub accent_color: Option<[u8; 3]>,
    pub font_name: Option<String>,
    pub logo_imported: bool,
    pub docx_template_attached: bool,
    pub source_name: String,
}

/// Official persistent app-state root directory:
/// - Inside Microsoft Store / MSIX packages: WinRT `ApplicationData.Current.LocalFolder`
///   (`%LOCALAPPDATA%\Packages\<PFN>\LocalState`), which Microsoft officially guarantees to persist
///   across every Store update & Windows backup/restore without VFS redirection bugs.
/// - Outside MSIX (Installer / Portable): `%APPDATA%\Guideslide\Guideslide\config` so `settings.json`
///   and `brand\` always live together in one durable directory tree.
pub fn persistent_state_dir() -> PathBuf {
    #[cfg(windows)]
    if crate::updater::is_running_as_msix() {
        if let Ok(app_data) = windows::Storage::ApplicationData::Current() {
            if let Ok(folder) = app_data.LocalFolder() {
                if let Ok(path_hstr) = folder.Path() {
                    let p = PathBuf::from(path_hstr.to_string());
                    if !p.as_os_str().is_empty() && fs::create_dir_all(&p).is_ok() {
                        return p;
                    }
                }
            }
        }
    }

    let dir = directories::ProjectDirs::from("nl", "Guideslide", "Guideslide")
        .map(|d| d.config_dir().to_path_buf())
        .unwrap_or_else(|| std::env::temp_dir().join("Guideslide-Config"));
    let _ = fs::create_dir_all(&dir);
    dir
}

/// Legacy v0.1–v0.9.1 settings location (`%APPDATA%\Guideslide\Guideslide\config\settings.json`,
/// virtualized to `LocalCache\Roaming` inside MSIX). Used strictly for seamless one-time migration.
pub fn legacy_config_path() -> Option<PathBuf> {
    directories::ProjectDirs::from("nl", "Guideslide", "Guideslide")
        .map(|d| d.config_dir().join("settings.json"))
}

/// Legacy v0.1–v0.9.1 brand assets location (`%LOCALAPPDATA%\Guideslide\Guideslide\data\brand`,
/// virtualized to `LocalCache\Local` inside MSIX). Used strictly for seamless migration.
pub fn legacy_brand_assets_dir() -> Option<PathBuf> {
    directories::ProjectDirs::from("nl", "Guideslide", "Guideslide")
        .map(|d| d.data_local_dir().join("brand"))
}

/// Companion profile mirror stored alongside user manuals (`Documents\Guideslide-Projecten\.guideslide-profile`)
/// so templates, colors, and logos automatically survive even MSIX resets, reinstalls, or switching
/// between Standalone and Microsoft Store builds.
pub fn backup_mirror_dir() -> Option<PathBuf> {
    Some(crate::library::library_root_dir().join(".guideslide-profile"))
}

pub fn brand_assets_dir() -> PathBuf {
    let dir = persistent_state_dir().join("brand");
    let _ = fs::create_dir_all(&dir);
    dir
}

fn safe_profile_subdir(profile_id: &str) -> Option<String> {
    let safe: String = profile_id
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '-' | '_') {
                c
            } else {
                '_'
            }
        })
        .collect();
    if safe.is_empty() || safe == "default" {
        None
    } else {
        Some(safe)
    }
}

fn brand_dir_under(base: &Path, profile_id: &str) -> PathBuf {
    match safe_profile_subdir(profile_id) {
        None => base.to_path_buf(),
        Some(sub) => base.join(sub),
    }
}

fn has_parent_traversal(p: &Path) -> bool {
    p.components().any(|c| matches!(c, Component::ParentDir))
}

fn normalized_components_lower(p: &Path) -> Vec<String> {
    p.components()
        .filter_map(|c| match c {
            Component::CurDir => None,
            other => Some(other.as_os_str().to_string_lossy().to_ascii_lowercase()),
        })
        .collect()
}

fn path_starts_with_ci(candidate: &Path, root: &Path) -> bool {
    let c = normalized_components_lower(candidate);
    let r = normalized_components_lower(root);
    !r.is_empty() && c.len() >= r.len() && c[..r.len()] == r[..]
}

fn is_inside_root(candidate: &Path, root: &Path) -> bool {
    if has_parent_traversal(candidate) {
        return false;
    }
    if let (Ok(canon_root), Ok(canon_cand)) = (fs::canonicalize(root), fs::canonicalize(candidate)) {
        if path_starts_with_ci(&canon_cand, &canon_root) {
            return true;
        }
    }
    candidate.is_absolute() && path_starts_with_ci(candidate, root)
}

/// Strictly verifies a path resolves inside GuideSlide's own brand asset directories
/// (active `LocalState\brand` / `config\brand`, legacy `%LOCALAPPDATA%\...\brand`, or `.guideslide-profile\brand`).
pub fn is_inside_brand_assets_dir(candidate: &Path) -> bool {
    if has_parent_traversal(candidate) {
        return false;
    }
    let active = brand_assets_dir();
    if is_inside_root(candidate, &active) {
        return true;
    }
    if let Some(legacy) = legacy_brand_assets_dir() {
        if is_inside_root(candidate, &legacy) && candidate.exists() {
            return true;
        }
    }
    if let Some(mirror) = backup_mirror_dir().map(|d| d.join("brand")) {
        if is_inside_root(candidate, &mirror) && candidate.exists() {
            return true;
        }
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
    let dir = brand_dir_under(&brand_assets_dir(), profile_id);
    let _ = fs::create_dir_all(&dir);
    dir
}

/// Migrates and heals all branding asset paths (`logo_path`, `docx_template_path`, `pptx_template_path`)
/// across all profiles into the active persistent `brand_assets_dir()`.
/// Automatically recovers assets from legacy `%LOCALAPPDATA%\...\brand` or the `.guideslide-profile` mirror.
pub fn reconcile_branding_assets(settings: &mut AppSettings) -> bool {
    let active_root = brand_assets_dir();
    let legacy_root = legacy_brand_assets_dir();
    let mirror_root = backup_mirror_dir().map(|d| d.join("brand"));
    reconcile_branding_assets_with_roots(
        settings,
        &active_root,
        legacy_root.as_deref(),
        mirror_root.as_deref(),
    )
}

pub fn reconcile_branding_assets_with_roots(
    settings: &mut AppSettings,
    active_brand_root: &Path,
    legacy_brand_root: Option<&Path>,
    mirror_brand_root: Option<&Path>,
) -> bool {
    let mut changed = false;
    let _ = fs::create_dir_all(active_brand_root);

    let allowed_roots: Vec<&Path> = [Some(active_brand_root), legacy_brand_root, mirror_brand_root]
        .into_iter()
        .flatten()
        .collect();

    for prof in &mut settings.profiles {
        let target_dir = brand_dir_under(active_brand_root, &prof.id);
        let legacy_dir = legacy_brand_root.map(|r| brand_dir_under(r, &prof.id));
        let mirror_dir = mirror_brand_root.map(|r| brand_dir_under(r, &prof.id));

        let slots: [(&mut Option<String>, &str); 3] = [
            (&mut prof.branding.logo_path, "logo.png"),
            (&mut prof.branding.docx_template_path, "template.docx"),
            (&mut prof.branding.pptx_template_path, "template.potx"),
        ];

        for (slot, default_name) in slots {
            let Some(raw) = slot.clone() else {
                continue;
            };
            let trimmed = raw.trim();
            if trimmed.is_empty() {
                *slot = None;
                changed = true;
                continue;
            }
            let raw_path = Path::new(trimmed);
            let file_name = raw_path
                .file_name()
                .and_then(|s| s.to_str())
                .filter(|s| !s.is_empty() && !s.contains("..") && !s.contains('/') && !s.contains('\\'))
                .unwrap_or(default_name);
            let dest = target_dir.join(file_name);

            let mut candidates: Vec<PathBuf> = vec![dest.clone()];
            if raw_path.is_relative() && !has_parent_traversal(raw_path) {
                if let Some(parent) = active_brand_root.parent() {
                    candidates.push(parent.join(raw_path));
                }
                if let Some(m_parent) = mirror_brand_root.and_then(|r| r.parent()) {
                    candidates.push(m_parent.join(raw_path));
                }
                if let Some(l_parent) = legacy_brand_root.and_then(|r| r.parent()) {
                    candidates.push(l_parent.join(raw_path));
                }
            } else if raw_path.is_absolute()
                && !has_parent_traversal(raw_path)
                && allowed_roots.iter().any(|r| is_inside_root(raw_path, r))
            {
                candidates.push(raw_path.to_path_buf());
            }
            if let Some(ref ldir) = legacy_dir {
                candidates.push(ldir.join(file_name));
            }
            if let Some(ref mdir) = mirror_dir {
                candidates.push(mdir.join(file_name));
            }

            if let Some(found) = candidates.into_iter().find(|c| c.is_file()) {
                let same_file = path_starts_with_ci(&found, &dest) && path_starts_with_ci(&dest, &found);
                if !same_file {
                    if let Some(parent) = dest.parent() {
                        let _ = fs::create_dir_all(parent);
                    }
                    if let Ok(bytes) = fs::read(&found) {
                        let _ = crate::export::atomic_write_bytes(&dest, &bytes);
                    }
                }
                let final_path = if dest.is_file() { dest } else { found };
                let final_str = final_path.to_string_lossy().to_string();
                if *slot != Some(final_str.clone()) {
                    *slot = Some(final_str);
                    changed = true;
                }
            } else {
                // Asset truly does not exist in active, legacy, or mirror locations
                *slot = None;
                changed = true;
            }
        }
    }

    settings.ensure_profiles_consistent();
    changed
}

/// Mirrors `settings.json` (using portable relative `brand/...` paths) and all active profile brand
/// files into `Documents\Guideslide-Projecten\.guideslide-profile` so settings & logos survive even
/// MSIX resets, reinstalls, or switching between Installer and Microsoft Store.
pub fn mirror_settings_and_brand_assets(settings: &AppSettings) {
    let Some(mirror_root) = backup_mirror_dir() else {
        return;
    };
    mirror_settings_to_dir(settings, &mirror_root);
}

pub fn mirror_settings_to_dir(settings: &AppSettings, mirror_root: &Path) {
    if fs::create_dir_all(mirror_root).is_err() {
        return;
    }
    let mirror_brand_root = mirror_root.join("brand");
    let _ = fs::create_dir_all(&mirror_brand_root);

    let mut portable = settings.clone();
    portable.ensure_profiles_consistent();

    let mut active_mirror_files: std::collections::HashSet<String> = std::collections::HashSet::new();

    for prof in &mut portable.profiles {
        let sub = safe_profile_subdir(&prof.id);
        let mirror_prof_dir = brand_dir_under(&mirror_brand_root, &prof.id);

        let slots: [(&mut Option<String>, &str); 3] = [
            (&mut prof.branding.logo_path, "logo.png"),
            (&mut prof.branding.docx_template_path, "template.docx"),
            (&mut prof.branding.pptx_template_path, "template.potx"),
        ];

        for (slot, default_name) in slots {
            let Some(raw) = slot.clone() else {
                continue;
            };
            let src = Path::new(&raw);
            if !src.is_file() {
                *slot = None;
                continue;
            }
            let file_name = src
                .file_name()
                .and_then(|s| s.to_str())
                .filter(|s| !s.is_empty() && !s.contains("..") && !s.contains('/') && !s.contains('\\'))
                .unwrap_or(default_name);
            let dest = mirror_prof_dir.join(file_name);
            let rel = match &sub {
                None => format!("brand/{file_name}"),
                Some(s) => format!("brand/{s}/{file_name}"),
            };

            let needs_copy = match (fs::read(src), fs::read(&dest)) {
                (Ok(src_bytes), Ok(dst_bytes)) => {
                    if src_bytes != dst_bytes {
                        let _ = crate::export::atomic_write_bytes(&dest, &src_bytes);
                    }
                    false
                }
                (Ok(src_bytes), Err(_)) => {
                    let _ = crate::export::atomic_write_bytes(&dest, &src_bytes);
                    false
                }
                _ => true,
            };
            if !needs_copy && dest.is_file() {
                *slot = Some(rel.clone());
                active_mirror_files.insert(dest.to_string_lossy().to_ascii_lowercase());
            }
        }
    }

    // Prune stale mirrored brand files that the user cleared or deleted
    fn prune_stale_files(dir: &Path, keep: &std::collections::HashSet<String>) {
        if let Ok(entries) = fs::read_dir(dir) {
            for entry in entries.flatten() {
                let p = entry.path();
                if p.is_dir() {
                    prune_stale_files(&p, keep);
                    if fs::read_dir(&p).map(|mut it| it.next().is_none()).unwrap_or(false) {
                        let _ = fs::remove_dir(&p);
                    }
                } else if p.is_file() {
                    let key = p.to_string_lossy().to_ascii_lowercase();
                    if !keep.contains(&key) {
                        let _ = fs::remove_file(&p);
                    }
                }
            }
        }
    }
    prune_stale_files(&mirror_brand_root, &active_mirror_files);

    portable.ensure_profiles_consistent();
    if let Ok(json) = serde_json::to_string_pretty(&portable) {
        let _ = crate::export::atomic_write_bytes(&mirror_root.join("settings.json"), json.as_bytes());
    }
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{AppSettings, StyleProfile};

    #[test]
    fn mirror_and_reconcile_survives_msix_container_reset_with_logo_and_colors() {
        let base = std::env::temp_dir().join(format!("gs_persist_{}", uuid::Uuid::new_v4().simple()));
        let old_state = base.join("old_container");
        let new_state = base.join("new_msix_localstate");
        let mirror = base.join("documents_mirror");
        let old_brand = old_state.join("brand");
        fs::create_dir_all(old_brand.join("custom-corp")).unwrap();

        let logo_bytes = b"\x89PNG\r\n\x1a\nFAKE_LOGO_BYTES_FOR_UPDATE_TEST";
        let old_logo = old_brand.join("custom-corp").join("logo.png");
        fs::write(&old_logo, logo_bytes).unwrap();

        let mut settings = AppSettings::default();
        let mut corp_branding = BrandingConfig::default();
        corp_branding.accent_color = [220, 38, 38];
        corp_branding.company_name = "Hollands Kroon".to_string();
        corp_branding.logo_path = Some(old_logo.to_string_lossy().to_string());
        corp_branding.logo_source_name = Some("hk-logo.png".to_string());
        settings.profiles.push(StyleProfile {
            id: "custom-corp".to_string(),
            name: "Gemeente HK".to_string(),
            branding: corp_branding,
        });
        settings.active_profile_id = "custom-corp".to_string();
        settings.dark_mode = true;
        settings.ensure_profiles_consistent();

        // 1. Mirror settings + brand assets (as AppSettings::save() does)
        mirror_settings_to_dir(&settings, &mirror);
        assert!(mirror.join("settings.json").is_file());
        assert!(mirror.join("brand").join("custom-corp").join("logo.png").is_file());

        // 2. Simulate total MSIX container wipe/reset (old_state completely gone!)
        fs::remove_dir_all(&old_state).unwrap();

        // 3. Reload from mirror into brand-new MSIX LocalState container and reconcile
        let raw = fs::read_to_string(mirror.join("settings.json")).unwrap();
        let mut restored: AppSettings = serde_json::from_str(&raw).unwrap();
        let new_brand = new_state.join("brand");
        let changed = reconcile_branding_assets_with_roots(
            &mut restored,
            &new_brand,
            None,
            Some(&mirror.join("brand")),
        );
        assert!(changed);
        assert!(restored.dark_mode);
        assert_eq!(restored.active_profile_id, "custom-corp");
        assert_eq!(restored.branding.accent_color, [220, 38, 38]);
        assert_eq!(restored.branding.company_name, "Hollands Kroon");
        let healed_logo = PathBuf::from(restored.branding.logo_path.as_ref().unwrap());
        assert!(healed_logo.starts_with(&new_brand));
        assert_eq!(fs::read(&healed_logo).unwrap(), logo_bytes);

        let _ = fs::remove_dir_all(&base);
    }
}
