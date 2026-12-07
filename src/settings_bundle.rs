use crate::brand_import;
use crate::model::AppSettings;
use chrono::Local;
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::fs::{self, File};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, ZipArchive, ZipWriter};

const BUNDLE_APP_ID: &str = "GuideSlide";
const BUNDLE_FORMAT_VERSION: u32 = 1;
const MAX_MANIFEST_BYTES: u64 = 64 * 1024;
const MAX_SETTINGS_JSON_BYTES: u64 = 2 * 1024 * 1024;
const MAX_SINGLE_ASSET_BYTES: u64 = 40 * 1024 * 1024;
const MAX_TOTAL_ARCHIVE_BYTES: u64 = 100 * 1024 * 1024;

#[derive(Debug, Clone, Serialize, Deserialize)]
struct SettingsBundleManifest {
    app: String,
    #[serde(default)]
    kind: String,
    format_version: u32,
    exported_by_version: String,
    exported_at: String,
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct SettingsBundleSummary {
    pub profiles_count: usize,
    pub logos_count: usize,
    pub word_templates_count: usize,
    pub pptx_templates_count: usize,
    pub has_ai_instructions: bool,
}

impl SettingsBundleSummary {
    pub fn summary_nl(&self) -> String {
        let mut parts: Vec<String> = Vec::new();
        parts.push(if self.profiles_count == 1 {
            "1 sjabloon".to_string()
        } else {
            format!("{} sjablonen", self.profiles_count)
        });
        if self.logos_count > 0 {
            parts.push(if self.logos_count == 1 {
                "1 logo".to_string()
            } else {
                format!("{} logo's", self.logos_count)
            });
        }
        if self.word_templates_count > 0 {
            parts.push(if self.word_templates_count == 1 {
                "1 Word-sjabloon".to_string()
            } else {
                format!("{} Word-sjablonen", self.word_templates_count)
            });
        }
        if self.pptx_templates_count > 0 {
            parts.push(if self.pptx_templates_count == 1 {
                "1 PowerPoint-thema".to_string()
            } else {
                format!("{} PowerPoint-thema's", self.pptx_templates_count)
            });
        }
        if self.has_ai_instructions {
            parts.push("vaste schrijfinstructies".to_string());
        }
        match parts.len() {
            0 => "alle voorkeuren".to_string(),
            1 => parts.remove(0),
            _ => {
                let last = parts.pop().unwrap_or_default();
                format!("{} en {}", parts.join(", "), last)
            }
        }
    }
}

/// Builds a friendly default filename for exporting a `.gsconfig` settings bundle.
pub fn suggested_export_filename(settings: &AppSettings) -> String {
    let raw_company = settings
        .profile_by_id(&settings.active_profile_id)
        .map(|p| p.branding.company_name.trim())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| settings.branding.company_name.trim());

    let slug: String = raw_company
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() {
                c
            } else if c.is_whitespace() || c == '-' || c == '_' {
                '-'
            } else {
                ' '
            }
        })
        .collect::<String>()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join("-")
        .trim_matches('-')
        .chars()
        .take(32)
        .collect();

    if slug.is_empty() {
        "GuideSlide-Instellingen.gsconfig".to_string()
    } else {
        format!("{slug}-GuideSlide-Instellingen.gsconfig")
    }
}

fn is_windows_reserved_name(name: &str) -> bool {
    let base = name.split('.').next().unwrap_or(name).to_ascii_uppercase();
    matches!(
        base.as_str(),
        "CON"
            | "PRN"
            | "AUX"
            | "NUL"
            | "COM1"
            | "COM2"
            | "COM3"
            | "COM4"
            | "COM5"
            | "COM6"
            | "COM7"
            | "COM8"
            | "COM9"
            | "LPT1"
            | "LPT2"
            | "LPT3"
            | "LPT4"
            | "LPT5"
            | "LPT6"
            | "LPT7"
            | "LPT8"
            | "LPT9"
    )
}

fn sanitize_profile_id(raw: &str) -> String {
    let cleaned: String = raw
        .trim()
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_'))
        .take(48)
        .collect();
    if cleaned.is_empty() || is_windows_reserved_name(&cleaned) {
        uuid::Uuid::new_v4().to_string()
    } else {
        cleaned
    }
}

fn safe_extension<'a>(path: &Path, allowed: &[&'a str], fallback: &'a str) -> &'a str {
    let ext = path
        .extension()
        .and_then(|s| s.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    allowed
        .iter()
        .copied()
        .find(|a| *a == ext.as_str())
        .unwrap_or(fallback)
}

fn validate_archive_asset_path(rel: &str) -> Result<(), String> {
    let trimmed = rel.trim();
    if !trimmed.starts_with("assets/")
        || trimmed.contains('\\')
        || trimmed.contains("..")
        || trimmed.starts_with('/')
        || trimmed.contains('\0')
    {
        return Err("Het instellingenbestand bevat een ongeldig bestandspad.".to_string());
    }
    let segments: Vec<&str> = trimmed.split('/').collect();
    if segments.len() != 3
        || segments[0] != "assets"
        || segments[1].is_empty()
        || segments[2].is_empty()
        || segments[1] == "."
        || segments[2] == "."
    {
        return Err("Het instellingenbestand heeft een ongeldige mapstructuur.".to_string());
    }
    Ok(())
}

fn read_zip_entry_bounded(
    archive: &mut ZipArchive<File>,
    name: &str,
    max_bytes: u64,
    total_read: &mut u64,
) -> Result<Vec<u8>, String> {
    let mut entry = archive
        .by_name(name)
        .map_err(|_| format!("Ontbrekend onderdeel in instellingenbestand: {name}"))?;
    if entry.size() > max_bytes {
        return Err("Een bestand in het instellingenpakket is te groot om veilig te laden.".to_string());
    }
    let mut buf = Vec::new();
    let mut limited = (&mut entry).take(max_bytes + 1);
    limited
        .read_to_end(&mut buf)
        .map_err(|_| "Kon het instellingenbestand niet volledig lezen.".to_string())?;
    if buf.len() as u64 > max_bytes {
        return Err("Een bestand in het instellingenpakket overschrijdt de veiligheidslimiet.".to_string());
    }
    *total_read = total_read.saturating_add(buf.len() as u64);
    if *total_read > MAX_TOTAL_ARCHIVE_BYTES {
        return Err("Het totale instellingenbestand is te groot (maximaal 100 MB).".to_string());
    }
    Ok(buf)
}

fn profile_dir_under(base_brand_root: &Path, profile_id: &str) -> PathBuf {
    let safe = sanitize_profile_id(profile_id);
    if safe == "default" {
        base_brand_root.to_path_buf()
    } else {
        base_brand_root.join(safe)
    }
}

/// Exports ALL GuideSlide settings (every profile, logo, Word/PowerPoint template, AI settings,
/// recording defaults, video defaults and theme) into one portable `.gsconfig` ZIP file.
pub fn export_settings_bundle(
    settings: &AppSettings,
    dest_path: &Path,
) -> Result<SettingsBundleSummary, String> {
    let mut portable = settings.clone();
    portable.ensure_profiles_consistent();

    if let Some(parent) = dest_path.parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent)
                .map_err(|e| format!("Kan doelmap niet aanmaken: {e}"))?;
        }
    }

    let tmp_path = crate::export::sibling_temp_path(dest_path);
    let write_res = (|| -> Result<SettingsBundleSummary, String> {
        let file = File::create(&tmp_path)
            .map_err(|e| format!("Kan instellingenbestand niet aanmaken: {e}"))?;
        let mut zip = ZipWriter::new(file);
        let opts = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);

        let mut summary = SettingsBundleSummary {
            profiles_count: portable.profiles.len(),
            has_ai_instructions: !portable.ai.custom_instructions.trim().is_empty(),
            ..Default::default()
        };
        let mut total_written = 0u64;

        for (idx, prof) in portable.profiles.iter_mut().enumerate() {
            let safe_id = sanitize_profile_id(&prof.id);
            let arch_dir = format!("assets/p{:02}_{}", idx, safe_id);

            // Logo
            if let Some(ref raw_logo) = prof.branding.logo_path.clone() {
                let src = Path::new(raw_logo);
                if src.is_file() {
                    let meta = fs::metadata(src)
                        .map_err(|e| format!("Kan logo niet lezen: {e}"))?;
                    if meta.len() > MAX_SINGLE_ASSET_BYTES {
                        return Err("Een gekoppeld logo is groter dan 40 MB.".to_string());
                    }
                    total_written = total_written.saturating_add(meta.len());
                    if total_written > MAX_TOTAL_ARCHIVE_BYTES {
                        return Err("Het totale instellingenbestand overschrijdt de limiet van 100 MB.".to_string());
                    }
                    let bytes = fs::read(src).map_err(|e| format!("Kan logo niet lezen: {e}"))?;
                    let ext = safe_extension(src, &["png", "jpg", "jpeg", "webp"], "png");
                    let key = format!("{arch_dir}/logo.{ext}");
                    zip.start_file(&key, opts)
                        .map_err(|e| format!("Fout bij inpakken van logo: {e}"))?;
                    zip.write_all(&bytes)
                        .map_err(|e| format!("Fout bij schrijven van logo: {e}"))?;
                    prof.branding.logo_path = Some(key);
                    summary.logos_count += 1;
                } else {
                    prof.branding.logo_path = None;
                    prof.branding.logo_source_name = None;
                }
            }

            // Word template
            if let Some(ref raw_doc) = prof.branding.docx_template_path.clone() {
                let src = Path::new(raw_doc);
                if src.is_file() {
                    let meta = fs::metadata(src)
                        .map_err(|e| format!("Kan Word-sjabloon niet lezen: {e}"))?;
                    if meta.len() > MAX_SINGLE_ASSET_BYTES {
                        return Err("Een gekoppeld Word-sjabloon is groter dan 40 MB.".to_string());
                    }
                    total_written = total_written.saturating_add(meta.len());
                    if total_written > MAX_TOTAL_ARCHIVE_BYTES {
                        return Err("Het totale instellingenbestand overschrijdt de limiet van 100 MB.".to_string());
                    }
                    let bytes =
                        fs::read(src).map_err(|e| format!("Kan Word-sjabloon niet lezen: {e}"))?;
                    let ext = safe_extension(src, &["docx", "dotx", "docm", "dotm"], "docx");
                    let key = format!("{arch_dir}/word.{ext}");
                    zip.start_file(&key, opts)
                        .map_err(|e| format!("Fout bij inpakken van Word-sjabloon: {e}"))?;
                    zip.write_all(&bytes)
                        .map_err(|e| format!("Fout bij schrijven van Word-sjabloon: {e}"))?;
                    prof.branding.docx_template_path = Some(key);
                    summary.word_templates_count += 1;
                } else {
                    prof.branding.docx_template_path = None;
                    prof.branding.docx_source_name = None;
                }
            }

            // PowerPoint template
            if let Some(ref raw_ppt) = prof.branding.pptx_template_path.clone() {
                let src = Path::new(raw_ppt);
                if src.is_file() {
                    let meta = fs::metadata(src)
                        .map_err(|e| format!("Kan PowerPoint-thema niet lezen: {e}"))?;
                    if meta.len() > MAX_SINGLE_ASSET_BYTES {
                        return Err(
                            "Een gekoppeld PowerPoint-thema is groter dan 40 MB.".to_string(),
                        );
                    }
                    total_written = total_written.saturating_add(meta.len());
                    if total_written > MAX_TOTAL_ARCHIVE_BYTES {
                        return Err("Het totale instellingenbestand overschrijdt de limiet van 100 MB.".to_string());
                    }
                    let bytes = fs::read(src)
                        .map_err(|e| format!("Kan PowerPoint-thema niet lezen: {e}"))?;
                    let ext = safe_extension(src, &["potx", "pptx", "potm", "pptm"], "potx");
                    let key = format!("{arch_dir}/pptx.{ext}");
                    zip.start_file(&key, opts)
                        .map_err(|e| format!("Fout bij inpakken van PowerPoint-thema: {e}"))?;
                    zip.write_all(&bytes)
                        .map_err(|e| format!("Fout bij schrijven van PowerPoint-thema: {e}"))?;
                    prof.branding.pptx_template_path = Some(key);
                    summary.pptx_templates_count += 1;
                } else {
                    prof.branding.pptx_template_path = None;
                    prof.branding.pptx_source_name = None;
                }
            }
        }

        portable.ensure_profiles_consistent();

        let manifest = SettingsBundleManifest {
            app: BUNDLE_APP_ID.to_string(),
            kind: "settings".to_string(),
            format_version: BUNDLE_FORMAT_VERSION,
            exported_by_version: env!("CARGO_PKG_VERSION").to_string(),
            exported_at: Local::now().to_rfc3339(),
        };
        let manifest_json = serde_json::to_string_pretty(&manifest)
            .map_err(|e| format!("Kon manifest niet maken: {e}"))?;
        zip.start_file("manifest.json", opts)
            .map_err(|e| format!("Fout bij schrijven manifest: {e}"))?;
        zip.write_all(manifest_json.as_bytes())
            .map_err(|e| format!("Fout bij schrijven manifest: {e}"))?;

        let settings_json = serde_json::to_string_pretty(&portable)
            .map_err(|e| format!("Kon instellingen niet opslaan: {e}"))?;
        zip.start_file("settings.json", opts)
            .map_err(|e| format!("Fout bij schrijven instellingen: {e}"))?;
        zip.write_all(settings_json.as_bytes())
            .map_err(|e| format!("Fout bij schrijven instellingen: {e}"))?;

        zip.finish()
            .map_err(|e| format!("Fout bij afronden instellingenbestand: {e}"))?;
        Ok(summary)
    })();

    match write_res {
        Ok(summary) => {
            crate::export::atomic_replace_file(&tmp_path, dest_path)?;
            Ok(summary)
        }
        Err(e) => {
            let _ = fs::remove_file(&tmp_path);
            Err(e)
        }
    }
}

/// Imports a `.gsconfig` settings bundle into GuideSlide's active local brand directory.
pub fn import_settings_bundle(
    bundle_path: &Path,
) -> Result<(AppSettings, SettingsBundleSummary), String> {
    let brand_root = brand_import::brand_assets_dir();
    import_settings_bundle_into(bundle_path, &brand_root)
}

/// Imports a `.gsconfig` bundle into an explicit `target_brand_root` (also used by unit tests).
pub fn import_settings_bundle_into(
    bundle_path: &Path,
    target_brand_root: &Path,
) -> Result<(AppSettings, SettingsBundleSummary), String> {
    if !bundle_path.is_file() {
        return Err("Het gekozen instellingenbestand bestaat niet.".to_string());
    }
    let file = File::open(bundle_path)
        .map_err(|_| "Kon het gekozen instellingenbestand niet openen.".to_string())?;
    let mut archive = ZipArchive::new(file).map_err(|_| {
        "Dit bestand is geen geldig GuideSlide-instellingenbestand (.gsconfig).".to_string()
    })?;

    let mut total_read = 0u64;

    // 1. Validate manifest.json
    let manifest_bytes =
        read_zip_entry_bounded(&mut archive, "manifest.json", MAX_MANIFEST_BYTES, &mut total_read)?;
    let manifest: SettingsBundleManifest = serde_json::from_slice(&manifest_bytes).map_err(|_| {
        "Dit bestand is geen geldig GuideSlide-instellingenbestand (.gsconfig).".to_string()
    })?;
    if manifest.app != BUNDLE_APP_ID {
        return Err("Dit bestand hoort niet bij GuideSlide.".to_string());
    }
    if !manifest.kind.is_empty() && manifest.kind != "settings" {
        return Err(
            "Dit is een GuideSlide-handleiding (.guideslide), geen instellingenbestand (.gsconfig). Importeer deze via Bibliotheek → Handleiding importeren."
                .to_string(),
        );
    }
    if manifest.format_version > BUNDLE_FORMAT_VERSION {
        #[cfg(feature = "store-msix")]
        let hint = "Werk GuideSlide eerst bij via de Microsoft Store.";
        #[cfg(not(feature = "store-msix"))]
        let hint = "Werk GuideSlide eerst bij via Instellingen → Updates.";
        return Err(format!(
            "Dit instellingenbestand is gemaakt met een nieuwere versie van GuideSlide. {hint}"
        ));
    }

    // 2. Parse settings.json
    let settings_bytes = read_zip_entry_bounded(
        &mut archive,
        "settings.json",
        MAX_SETTINGS_JSON_BYTES,
        &mut total_read,
    )?;
    let mut settings: AppSettings = serde_json::from_slice(&settings_bytes).map_err(|_| {
        "De instellingen in dit bestand zijn beschadigd of onvolledig.".to_string()
    })?;
    settings.ensure_profiles_consistent();
    // Never import another user's personal recording consent from a shared .gsconfig bundle!
    settings.recording_consent_given = false;

    // 3. Sanitize & deduplicate every profile ID case-insensitively (safe on Windows NTFS!)
    // Snapshot original active_profile_id so updating it once can never collide with a later profile.
    let orig_active_id = settings.active_profile_id.clone();
    let mut active_updated = false;
    let mut used_ids_lower: HashSet<String> = HashSet::new();
    for prof in &mut settings.profiles {
        let old_id = prof.id.clone();
        let mut candidate = sanitize_profile_id(&old_id);
        if used_ids_lower.contains(&candidate.to_ascii_lowercase()) {
            candidate = uuid::Uuid::new_v4().to_string();
        }
        used_ids_lower.insert(candidate.to_ascii_lowercase());
        if !active_updated && orig_active_id == old_id {
            settings.active_profile_id = candidate.clone();
            active_updated = true;
        }
        prof.id = candidate;
    }

    // 4. Phase A: Read & validate ALL referenced binary assets from the archive BEFORE mutating disk
    struct StagedFile {
        dest: PathBuf,
        bytes: Vec<u8>,
    }
    let mut staged_files: Vec<StagedFile> = Vec::new();
    let mut summary = SettingsBundleSummary {
        profiles_count: settings.profiles.len(),
        has_ai_instructions: !settings.ai.custom_instructions.trim().is_empty(),
        ..Default::default()
    };

    for prof in &mut settings.profiles {
        let prof_dir = profile_dir_under(target_brand_root, &prof.id);

        // Logo
        if let Some(arch_key) = prof.branding.logo_path.clone() {
            validate_archive_asset_path(&arch_key)?;
            let bytes = read_zip_entry_bounded(
                &mut archive,
                &arch_key,
                MAX_SINGLE_ASSET_BYTES,
                &mut total_read,
            )?;
            let ext = safe_extension(Path::new(&arch_key), &["png", "jpg", "jpeg", "webp"], "png");
            let dest = prof_dir.join(format!("logo.{ext}"));
            prof.branding.logo_path = Some(dest.to_string_lossy().to_string());
            staged_files.push(StagedFile { dest, bytes });
            summary.logos_count += 1;
        }

        // Word template
        if let Some(arch_key) = prof.branding.docx_template_path.clone() {
            validate_archive_asset_path(&arch_key)?;
            let bytes = read_zip_entry_bounded(
                &mut archive,
                &arch_key,
                MAX_SINGLE_ASSET_BYTES,
                &mut total_read,
            )?;
            let ext = safe_extension(
                Path::new(&arch_key),
                &["docx", "dotx", "docm", "dotm"],
                "docx",
            );
            let dest = prof_dir.join(format!("template.{ext}"));
            prof.branding.docx_template_path = Some(dest.to_string_lossy().to_string());
            staged_files.push(StagedFile { dest, bytes });
            summary.word_templates_count += 1;
        }

        // PowerPoint template
        if let Some(arch_key) = prof.branding.pptx_template_path.clone() {
            validate_archive_asset_path(&arch_key)?;
            let bytes = read_zip_entry_bounded(
                &mut archive,
                &arch_key,
                MAX_SINGLE_ASSET_BYTES,
                &mut total_read,
            )?;
            let ext = safe_extension(
                Path::new(&arch_key),
                &["potx", "pptx", "potm", "pptm"],
                "potx",
            );
            let dest = prof_dir.join(format!("template.{ext}"));
            prof.branding.pptx_template_path = Some(dest.to_string_lossy().to_string());
            staged_files.push(StagedFile { dest, bytes });
            summary.pptx_templates_count += 1;
        }
    }

    // 5. Phase B: Stage into a temporary sibling directory first so an I/O failure never wipes existing templates
    fs::create_dir_all(target_brand_root)
        .map_err(|e| format!("Kan sjabloonmap niet voorbereiden: {e}"))?;

    let staging_dir = target_brand_root.join(format!(".staging-{}", uuid::Uuid::new_v4()));
    let stage_res = (|| -> Result<(), String> {
        fs::create_dir_all(&staging_dir)
            .map_err(|e| format!("Kan tijdelijke sjabloonmap niet aanmaken: {e}"))?;
        for sf in &staged_files {
            let rel = sf
                .dest
                .strip_prefix(target_brand_root)
                .map_err(|_| "Ongeldig sjabloonpad.".to_string())?;
            let tmp_dest = staging_dir.join(rel);
            if let Some(parent) = tmp_dest.parent() {
                fs::create_dir_all(parent)
                    .map_err(|e| format!("Kan sjabloonmap niet aanmaken: {e}"))?;
            }
            fs::write(&tmp_dest, &sf.bytes)
                .map_err(|e| format!("Kan sjabloonbestand niet opslaan: {e}"))?;
        }
        Ok(())
    })();
    if let Err(e) = stage_res {
        let _ = fs::remove_dir_all(&staging_dir);
        return Err(e);
    }

    // Atomic backup-and-swap: move existing templates to .backup-<uuid> first so a locked file
    // triggers a full rollback instead of permanently wiping the user's existing templates!
    let backup_dir = target_brand_root.join(format!(".backup-{}", uuid::Uuid::new_v4()));
    fs::create_dir_all(&backup_dir)
        .map_err(|e| format!("Kan back-upmap niet aanmaken: {e}"))?;

    let mut backed_up: Vec<std::ffi::OsString> = Vec::new();
    let backup_res: Result<(), String> = (|| {
        if let Ok(entries) = fs::read_dir(target_brand_root) {
            for entry in entries.flatten() {
                let p = entry.path();
                if p == staging_dir || p == backup_dir {
                    continue;
                }
                let fname = entry.file_name();
                fs::rename(&p, backup_dir.join(&fname)).map_err(|e| {
                    format!(
                        "Een bestaand sjabloonbestand is in gebruik (sluit Word/PowerPoint en probeer opnieuw): {e}"
                    )
                })?;
                backed_up.push(fname);
            }
        }
        Ok(())
    })();
    if let Err(e) = backup_res {
        for fname in backed_up.into_iter().rev() {
            let _ = fs::rename(backup_dir.join(&fname), target_brand_root.join(&fname));
        }
        let _ = fs::remove_dir_all(&backup_dir);
        let _ = fs::remove_dir_all(&staging_dir);
        return Err(e);
    }

    let mut promoted: Vec<std::ffi::OsString> = Vec::new();
    let promote_res: Result<(), String> = (|| {
        let entries = fs::read_dir(&staging_dir)
            .map_err(|e| format!("Kan tijdelijke sjabloonmap niet lezen: {e}"))?;
        for entry in entries {
            let entry = entry.map_err(|e| format!("Kan sjabloonitem niet lezen: {e}"))?;
            let fname = entry.file_name();
            let src = entry.path();
            let dst = target_brand_root.join(&fname);
            fs::rename(&src, &dst)
                .map_err(|e| format!("Kan sjabloonbestand niet verplaatsen: {e}"))?;
            promoted.push(fname);
        }
        Ok(())
    })();
    if let Err(e) = promote_res {
        for fname in promoted {
            let p = target_brand_root.join(&fname);
            if p.is_dir() {
                let _ = fs::remove_dir_all(&p);
            } else {
                let _ = fs::remove_file(&p);
            }
        }
        for fname in backed_up.into_iter().rev() {
            let _ = fs::rename(backup_dir.join(&fname), target_brand_root.join(&fname));
        }
        let _ = fs::remove_dir_all(&backup_dir);
        let _ = fs::remove_dir_all(&staging_dir);
        return Err(e);
    }
    let _ = fs::remove_dir_all(&backup_dir);
    let _ = fs::remove_dir_all(&staging_dir);

    settings.ui_theme_v3 = true;
    settings.ensure_profiles_consistent();
    // Never import another user's personal recording consent from a shared .gsconfig bundle!
    settings.recording_consent_given = false;

    Ok((settings, summary))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{
        AiConfig, BrandingConfig, BuiltInModelPreset, CropMode, Mp4Quality, StyleProfile, VideoPace,
    };

    #[test]
    fn roundtrips_complete_settings_and_all_profile_assets_portably() {
        let base = std::env::temp_dir().join(format!(
            "guideslide-bundle-test-{}",
            uuid::Uuid::new_v4()
        ));
        let src_assets = base.join("pc_a_brand");
        let dst_assets = base.join("pc_b_brand");
        let bundle_file = base.join("Acme-GuideSlide-Instellingen.gsconfig");
        fs::create_dir_all(&src_assets).unwrap();

        let logo1 = src_assets.join("acme_logo.png");
        let word1 = src_assets.join("acme_briefpapier.docx");
        let pptx1 = src_assets.join("acme_slides.potx");
        let logo2 = src_assets.join("intern_logo.jpg");

        fs::write(&logo1, b"\x89PNG-ACME-LOGO-DATA").unwrap();
        fs::write(&word1, b"PK-ACME-WORD-DATA").unwrap();
        fs::write(&pptx1, b"PK-ACME-PPTX-DATA").unwrap();
        fs::write(&logo2, b"\xFF\xD8-INTERN-LOGO-DATA").unwrap();

        let mut p1_brand = BrandingConfig::default();
        p1_brand.company_name = "Acme B.V.".to_string();
        p1_brand.accent_color = [15, 118, 110];
        p1_brand.show_step_numbers = false;
        p1_brand.logo_path = Some(logo1.to_string_lossy().to_string());
        p1_brand.logo_source_name = Some("acme_logo.png".to_string());
        p1_brand.docx_template_path = Some(word1.to_string_lossy().to_string());
        p1_brand.docx_source_name = Some("acme_briefpapier.docx".to_string());
        p1_brand.pptx_template_path = Some(pptx1.to_string_lossy().to_string());
        p1_brand.pptx_source_name = Some("acme_slides.potx".to_string());

        let mut p2_brand = BrandingConfig::default();
        p2_brand.company_name = "Acme Intern".to_string();
        p2_brand.accent_color = [190, 18, 60];
        p2_brand.logo_path = Some(logo2.to_string_lossy().to_string());
        p2_brand.logo_source_name = Some("intern_logo.jpg".to_string());

        let mut settings = AppSettings {
            branding: p1_brand.clone(),
            profiles: vec![
                StyleProfile {
                    id: "default".to_string(),
                    name: "Acme Extern".to_string(),
                    branding: p1_brand,
                },
                StyleProfile {
                    id: "intern-team".to_string(),
                    name: "Acme Intern".to_string(),
                    branding: p2_brand,
                },
            ],
            active_profile_id: "default".to_string(),
            ai: AiConfig {
                builtin_preset: BuiltInModelPreset::Qwen3B,
                tone: "Zakelijk (u)".to_string(),
                custom_instructions: "Noem de applicatie altijd het 'klantportaal'.".to_string(),
            },
            default_crop_mode: CropMode::ActiveWindow,
            capture_shortcuts: false,
            recording_consent_given: false,
            capture_typing: true,
            dark_mode: true,
            ui_theme_v3: true,
            mp4_quality: Mp4Quality::Qhd1440p,
            video_pace: VideoPace::Calm,
            auto_check_updates: false,
            language: "de".to_string(),
        };
        settings.ensure_profiles_consistent();
    // Never import another user's personal recording consent from a shared .gsconfig bundle!
    settings.recording_consent_given = false;

        assert_eq!(
            suggested_export_filename(&settings),
            "Acme-B-V-GuideSlide-Instellingen.gsconfig"
        );

        let exp_sum = export_settings_bundle(&settings, &bundle_file).unwrap();
        assert_eq!(exp_sum.profiles_count, 2);
        assert_eq!(exp_sum.logos_count, 2);
        assert_eq!(exp_sum.word_templates_count, 1);
        assert_eq!(exp_sum.pptx_templates_count, 1);
        assert!(exp_sum.has_ai_instructions);

        // Delete PC A's original files completely to prove 100% portability!
        fs::remove_dir_all(&src_assets).unwrap();

        let (imported, imp_sum) = import_settings_bundle_into(&bundle_file, &dst_assets).unwrap();
        assert_eq!(imp_sum.profiles_count, 2);
        assert_eq!(imp_sum.logos_count, 2);
        assert_eq!(imp_sum.word_templates_count, 1);
        assert_eq!(imp_sum.pptx_templates_count, 1);
        assert!(imp_sum.has_ai_instructions);

        assert_eq!(imported.profiles.len(), 2);
        assert_eq!(imported.active_profile_id, "default");
        assert_eq!(imported.ai.builtin_preset, BuiltInModelPreset::Qwen3B);
        assert_eq!(imported.ai.tone, "Zakelijk (u)");
        assert_eq!(
            imported.ai.custom_instructions,
            "Noem de applicatie altijd het 'klantportaal'."
        );
        assert_eq!(imported.default_crop_mode, CropMode::ActiveWindow);
        assert!(!imported.capture_shortcuts);
        assert!(imported.dark_mode);
        assert_eq!(imported.mp4_quality, Mp4Quality::Qhd1440p);
        assert_eq!(imported.video_pace, VideoPace::Calm);
        assert!(!imported.auto_check_updates);
        assert_eq!(imported.language, "de");

        // Verify remapped local files exist under PC B's brand folder with identical bytes
        let p1 = imported.profile_by_id("default").unwrap();
        assert_eq!(p1.name, "Acme Extern");
        assert_eq!(p1.branding.company_name, "Acme B.V.");
        assert_eq!(p1.branding.accent_color, [15, 118, 110]);
        assert!(!p1.branding.show_step_numbers);
        let imp_logo1 = PathBuf::from(p1.branding.logo_path.as_ref().unwrap());
        let imp_word1 = PathBuf::from(p1.branding.docx_template_path.as_ref().unwrap());
        let imp_pptx1 = PathBuf::from(p1.branding.pptx_template_path.as_ref().unwrap());
        assert!(imp_logo1.starts_with(&dst_assets));
        assert_eq!(fs::read(&imp_logo1).unwrap(), b"\x89PNG-ACME-LOGO-DATA");
        assert_eq!(fs::read(&imp_word1).unwrap(), b"PK-ACME-WORD-DATA");
        assert_eq!(fs::read(&imp_pptx1).unwrap(), b"PK-ACME-PPTX-DATA");

        let p2 = imported.profile_by_id("intern-team").unwrap();
        let imp_logo2 = PathBuf::from(p2.branding.logo_path.as_ref().unwrap());
        assert!(imp_logo2.starts_with(dst_assets.join("intern-team")));
        assert_eq!(fs::read(&imp_logo2).unwrap(), b"\xFF\xD8-INTERN-LOGO-DATA");

        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn rejects_path_traversal_and_invalid_bundles() {
        let base = std::env::temp_dir().join(format!(
            "guideslide-bundle-sec-{}",
            uuid::Uuid::new_v4()
        ));
        fs::create_dir_all(&base).unwrap();

        // 1. Not a ZIP file
        let junk = base.join("not_a_zip.gsconfig");
        fs::write(&junk, b"hello world").unwrap();
        assert!(import_settings_bundle_into(&junk, &base.join("out")).is_err());

        // 2. Malicious ZIP trying path traversal via logo_path
        let evil = base.join("evil.gsconfig");
        {
            let f = File::create(&evil).unwrap();
            let mut z = ZipWriter::new(f);
            let opts = SimpleFileOptions::default();
            let m = SettingsBundleManifest {
                app: BUNDLE_APP_ID.to_string(),
                kind: "settings".to_string(),
                format_version: 1,
                exported_by_version: "0.5.12".to_string(),
                exported_at: "2026-12-01T00:00:00Z".to_string(),
            };
            z.start_file("manifest.json", opts).unwrap();
            z.write_all(serde_json::to_string(&m).unwrap().as_bytes())
                .unwrap();
            let mut bad_settings = AppSettings::default();
            bad_settings.profiles[0].branding.logo_path = Some("assets/../evil.png".to_string());
            z.start_file("settings.json", opts).unwrap();
            z.write_all(serde_json::to_string(&bad_settings).unwrap().as_bytes())
                .unwrap();
            z.finish().unwrap();
        }
        assert!(import_settings_bundle_into(&evil, &base.join("out")).is_err());

        let _ = fs::remove_dir_all(&base);
    }
}
