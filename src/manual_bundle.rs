use crate::library;
use crate::model::{BrandingConfig, Project};
use chrono::Local;
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::fs::{self, File};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, ZipArchive, ZipWriter};

const BUNDLE_APP_ID: &str = "GuideSlide";
const BUNDLE_KIND: &str = "manual";
const BUNDLE_FORMAT_VERSION: u32 = 1;
const MAX_MANIFEST_BYTES: u64 = 64 * 1024;
const MAX_PROJECT_JSON_BYTES: u64 = 10 * 1024 * 1024;
const MAX_SINGLE_SHOT_BYTES: u64 = 30 * 1024 * 1024;
const MAX_TOTAL_ARCHIVE_BYTES: u64 = 250 * 1024 * 1024;

#[derive(Debug, Clone, Serialize, Deserialize)]
struct ManualBundleManifest {
    app: String,
    kind: String,
    format_version: u32,
    exported_by_version: String,
    exported_at: String,
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct ManualBundleSummary {
    pub title: String,
    pub steps_count: usize,
    pub screenshots_count: usize,
}

impl ManualBundleSummary {
    pub fn summary_nl(&self) -> String {
        let dias = if self.steps_count == 1 {
            "1 dia".to_string()
        } else {
            format!("{} dia's", self.steps_count)
        };
        if self.screenshots_count == 0 {
            dias
        } else {
            let shots = if self.screenshots_count == 1 {
                "1 afbeelding".to_string()
            } else {
                format!("{} afbeeldingen", self.screenshots_count)
            };
            format!("{dias} en {shots}")
        }
    }
}

fn safe_image_ext<'a>(path: &Path) -> &'a str {
    match path
        .extension()
        .and_then(|s| s.to_str())
        .unwrap_or("")
        .to_ascii_lowercase()
        .as_str()
    {
        "jpg" | "jpeg" => "jpg",
        "webp" => "webp",
        _ => "png",
    }
}

fn is_windows_reserved_stem(stem: &str) -> bool {
    let base = stem.split('.').next().unwrap_or(stem).to_ascii_uppercase();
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

fn validate_screenshot_entry_path(rel: &str, fallback_idx: usize) -> Result<String, String> {
    // Normalize path separators for clean portable ZIP archive keys
    let normalized = rel.trim().replace('\\', "/");
    let trimmed = normalized.as_str();
    if !trimmed.starts_with("screenshots/")
        || trimmed.contains("..")
        || trimmed.starts_with('/')
        || trimmed.contains('\0')
    {
        return Err("Het handleidingbestand bevat een ongeldig afbeeldingpad.".to_string());
    }
    let parts: Vec<&str> = trimmed.split('/').collect();
    if parts.len() != 2 || parts[0] != "screenshots" || parts[1].is_empty() || parts[1] == "." {
        return Err("Het handleidingbestand heeft een ongeldige mapstructuur.".to_string());
    }
    let fname = parts[1];
    let p = Path::new(fname);
    let ext = p
        .extension()
        .and_then(|s| s.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    if !matches!(ext.as_str(), "png" | "jpg" | "jpeg" | "webp") {
        return Err("Het handleidingbestand bevat een niet-ondersteund afbeeldingstype.".to_string());
    }
    let raw_stem = p.file_stem().and_then(|s| s.to_str()).unwrap_or("");
    let safe_stem: String = raw_stem
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_'))
        .take(64)
        .collect();
    let final_stem = if safe_stem.is_empty() || is_windows_reserved_stem(&safe_stem) {
        format!("dia_{:03}", fallback_idx + 1)
    } else {
        safe_stem
    };
    Ok(format!("{final_stem}.{ext}"))
}

fn read_zip_entry_bounded(
    archive: &mut ZipArchive<File>,
    name: &str,
    max_bytes: u64,
    total_read: &mut u64,
) -> Result<Vec<u8>, String> {
    let mut entry = archive
        .by_name(name)
        .map_err(|_| format!("Ontbrekend onderdeel in handleidingbestand: {name}"))?;
    if entry.size() > max_bytes {
        return Err("Een afbeelding in het handleidingbestand is te groot om veilig te laden.".to_string());
    }
    let mut buf = Vec::new();
    let mut limited = (&mut entry).take(max_bytes + 1);
    limited
        .read_to_end(&mut buf)
        .map_err(|_| "Kon het handleidingbestand niet volledig lezen.".to_string())?;
    if buf.len() as u64 > max_bytes {
        return Err("Een onderdeel in het handleidingbestand overschrijdt de veiligheidslimiet.".to_string());
    }
    *total_read = total_read.saturating_add(buf.len() as u64);
    if *total_read > MAX_TOTAL_ARCHIVE_BYTES {
        return Err("Het totale handleidingbestand is te groot (maximaal 250 MB).".to_string());
    }
    Ok(buf)
}

/// Exports an entire editable GuideSlide manual (project metadata, AI context, every dia,
/// click/field highlights, privacy blurs and all screenshots) into one portable `.guideslide` file.
pub fn export_manual_bundle(
    project: &Project,
    project_dir: &Path,
    dest_path: &Path,
) -> Result<ManualBundleSummary, String> {
    let mut portable = project.clone();
    // Never leak PC-A's local absolute template paths into a shared manual bundle
    portable.branding.logo_path = None;
    portable.branding.docx_template_path = None;
    portable.branding.pptx_template_path = None;

    if let Some(parent) = dest_path.parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent)
                .map_err(|e| format!("Kan doelmap niet aanmaken: {e}"))?;
        }
    }

    let tmp_path = crate::export::sibling_temp_path(dest_path);
    let write_res = (|| -> Result<ManualBundleSummary, String> {
        let file = File::create(&tmp_path)
            .map_err(|e| format!("Kan handleidingbestand niet aanmaken: {e}"))?;
        let mut zip = ZipWriter::new(file);
        let opts_json = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);
        // PNG/JPEG are already compressed: Stored is 5x faster with zero quality loss
        let opts_img = SimpleFileOptions::default().compression_method(CompressionMethod::Stored);

        let mut summary = ManualBundleSummary {
            title: portable.title.clone(),
            steps_count: portable.steps.len(),
            screenshots_count: 0,
        };
        let mut used_names_lower: HashSet<String> = HashSet::new();
        let mut total_written = 0u64;

        for (idx, step) in portable.steps.iter_mut().enumerate() {
            let resolved = Project::resolve_screenshot_path(project_dir, step)
                .filter(|p| p.is_file());
            if let Some(src) = resolved {
                let meta = fs::metadata(&src)
                    .map_err(|e| format!("Kan afbeelding niet lezen: {e}"))?;
                if meta.len() > MAX_SINGLE_SHOT_BYTES {
                    return Err("Een afbeelding in deze handleiding is groter dan 30 MB.".to_string());
                }
                total_written = total_written.saturating_add(meta.len());
                if total_written > MAX_TOTAL_ARCHIVE_BYTES {
                    return Err("De totale handleiding overschrijdt de limiet van 250 MB.".to_string());
                }
                let bytes = fs::read(&src)
                    .map_err(|e| format!("Kan afbeelding niet lezen: {e}"))?;
                let ext = safe_image_ext(&src);
                let id_frag: String = step
                    .id
                    .chars()
                    .filter(|c| c.is_ascii_alphanumeric())
                    .take(8)
                    .collect();
                let mut fname = format!("dia_{:03}_{}.{}", idx + 1, id_frag, ext);
                let mut bump = 1u32;
                while used_names_lower.contains(&fname.to_ascii_lowercase()) {
                    fname = format!("dia_{:03}_{}_{}.{}", idx + 1, id_frag, bump, ext);
                    bump += 1;
                }
                used_names_lower.insert(fname.to_ascii_lowercase());

                let arch_key = format!("screenshots/{fname}");
                zip.start_file(&arch_key, opts_img)
                    .map_err(|e| format!("Fout bij inpakken van afbeelding: {e}"))?;
                zip.write_all(&bytes)
                    .map_err(|e| format!("Fout bij schrijven van afbeelding: {e}"))?;
                step.screenshot_file = Some(arch_key);
                summary.screenshots_count += 1;
            } else {
                step.screenshot_file = None;
            }
        }

        let manifest = ManualBundleManifest {
            app: BUNDLE_APP_ID.to_string(),
            kind: BUNDLE_KIND.to_string(),
            format_version: BUNDLE_FORMAT_VERSION,
            exported_by_version: env!("CARGO_PKG_VERSION").to_string(),
            exported_at: Local::now().to_rfc3339(),
        };
        let manifest_json = serde_json::to_string_pretty(&manifest)
            .map_err(|e| format!("Kon manifest niet maken: {e}"))?;
        zip.start_file("manifest.json", opts_json)
            .map_err(|e| format!("Fout bij schrijven manifest: {e}"))?;
        zip.write_all(manifest_json.as_bytes())
            .map_err(|e| format!("Fout bij schrijven manifest: {e}"))?;

        let project_json = serde_json::to_string_pretty(&portable)
            .map_err(|e| format!("Kon handleidinggegevens niet opslaan: {e}"))?;
        zip.start_file("project.json", opts_json)
            .map_err(|e| format!("Fout bij schrijven handleiding: {e}"))?;
        zip.write_all(project_json.as_bytes())
            .map_err(|e| format!("Fout bij schrijven handleiding: {e}"))?;

        zip.finish()
            .map_err(|e| format!("Fout bij afronden handleidingbestand: {e}"))?;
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

/// Imports a `.guideslide` bundle into a brand-new editable folder in the user's Bibliotheek.
pub fn import_manual_bundle(
    bundle_path: &Path,
    local_branding: BrandingConfig,
) -> Result<(Project, PathBuf, ManualBundleSummary), String> {
    let root = library::library_root_dir();
    import_manual_bundle_into(bundle_path, &root, local_branding)
}

/// Imports a `.guideslide` bundle into an explicit library root (also used by unit tests).
pub fn import_manual_bundle_into(
    bundle_path: &Path,
    target_library_root: &Path,
    local_branding: BrandingConfig,
) -> Result<(Project, PathBuf, ManualBundleSummary), String> {
    if !bundle_path.is_file() {
        return Err("Het gekozen handleidingbestand bestaat niet.".to_string());
    }
    let file = File::open(bundle_path)
        .map_err(|_| "Kon het gekozen handleidingbestand niet openen.".to_string())?;
    let mut archive = ZipArchive::new(file).map_err(|_| {
        "Dit bestand is geen geldig GuideSlide-handleidingbestand (.guideslide).".to_string()
    })?;

    let mut total_read = 0u64;

    // 1. Validate manifest.json
    let manifest_bytes =
        read_zip_entry_bounded(&mut archive, "manifest.json", MAX_MANIFEST_BYTES, &mut total_read)?;
    let manifest: ManualBundleManifest = serde_json::from_slice(&manifest_bytes).map_err(|_| {
        "Dit bestand is geen geldig GuideSlide-handleidingbestand (.guideslide).".to_string()
    })?;
    if manifest.app != BUNDLE_APP_ID || manifest.kind != BUNDLE_KIND {
        return Err("Dit bestand is geen GuideSlide-handleidingpakket.".to_string());
    }
    if manifest.format_version > BUNDLE_FORMAT_VERSION {
        #[cfg(feature = "store-msix")]
        let hint = "Werk GuideSlide eerst bij via de Microsoft Store.";
        #[cfg(not(feature = "store-msix"))]
        let hint = "Werk GuideSlide eerst bij via Instellingen → Updates.";
        return Err(format!(
            "Deze handleiding is gemaakt met een nieuwere versie van GuideSlide. {hint}"
        ));
    }

    // 2. Parse project.json
    let proj_bytes = read_zip_entry_bounded(
        &mut archive,
        "project.json",
        MAX_PROJECT_JSON_BYTES,
        &mut total_read,
    )?;
    let mut project: Project = serde_json::from_slice(&proj_bytes).map_err(|_| {
        "De handleiding in dit bestand is beschadigd of onvolledig.".to_string()
    })?;

    // 3. Phase A: Read & validate ALL referenced screenshots BEFORE creating the library folder
    struct StagedShot {
        rel_fname: String,
        bytes: Vec<u8>,
    }
    let mut staged_shots: Vec<StagedShot> = Vec::new();
    let mut used_fnames_lower: HashSet<String> = HashSet::new();

    for (idx, step) in project.steps.iter_mut().enumerate() {
        if let Some(arch_key) = step.screenshot_file.clone() {
            let mut safe_fname = validate_screenshot_entry_path(&arch_key, idx)?;
            let normalized_key = arch_key.trim().replace('\\', "/");
            let bytes = read_zip_entry_bounded(
                &mut archive,
                &normalized_key,
                MAX_SINGLE_SHOT_BYTES,
                &mut total_read,
            )
            .or_else(|_| {
                read_zip_entry_bounded(
                    &mut archive,
                    &arch_key,
                    MAX_SINGLE_SHOT_BYTES,
                    &mut total_read,
                )
            })?;
            let ext = safe_image_ext(Path::new(&safe_fname));
            let mut bump = 1u32;
            while used_fnames_lower.contains(&safe_fname.to_ascii_lowercase()) {
                safe_fname = format!("dia_{:03}_{}.{}", idx + 1, bump, ext);
                bump += 1;
            }
            used_fnames_lower.insert(safe_fname.to_ascii_lowercase());
            step.screenshot_file = Some(format!("screenshots/{safe_fname}"));
            staged_shots.push(StagedShot {
                rel_fname: safe_fname,
                bytes,
            });
        }
    }

    // 4. Phase B: Write cleanly into a dedicated new folder in the user's Bibliotheek
    let new_id = uuid::Uuid::new_v4().to_string();
    let stamp = Local::now().format("%Y%m%d_%H%M%S");
    let slug = library::slugify(&project.title);
    let new_dir = target_library_root.join(format!("{slug}_{stamp}_{}", &new_id[..6]));
    let shots_dir = new_dir.join("screenshots");

    let write_res = (|| -> Result<(), String> {
        fs::create_dir_all(&shots_dir)
            .map_err(|e| format!("Kan handleidingmap niet aanmaken: {e}"))?;
        for shot in &staged_shots {
            fs::write(shots_dir.join(&shot.rel_fname), &shot.bytes)
                .map_err(|e| format!("Kan afbeelding niet opslaan: {e}"))?;
        }
        project.id = new_id.clone();
        project.branding = local_branding;
        project.save_to_dir(&new_dir)?;
        Ok(())
    })();

    if let Err(e) = write_res {
        let _ = fs::remove_dir_all(&new_dir);
        return Err(e);
    }

    let summary = ManualBundleSummary {
        title: project.title.clone(),
        steps_count: project.steps.len(),
        screenshots_count: staged_shots.len(),
    };

    Ok((project, new_dir, summary))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{CropMode, NormRect, Step, StepKind};

    #[test]
    fn roundtrips_editable_manual_with_all_dias_blurs_kader_and_screenshots() {
        let base = std::env::temp_dir().join(format!(
            "guideslide-manual-bundle-{}",
            uuid::Uuid::new_v4()
        ));
        let pc_a_dir = base.join("pc_a_manual");
        let pc_b_lib = base.join("pc_b_library");
        let bundle_path = base.join("Factuur-versturen.guideslide");
        fs::create_dir_all(pc_a_dir.join("screenshots")).unwrap();

        let shot1 = pc_a_dir.join("screenshots/s1.png");
        let shot2 = pc_a_dir.join("screenshots/s2.jpg");
        fs::write(&shot1, b"\x89PNG-SHOT-ONE-BYTES").unwrap();
        fs::write(&shot2, b"\xFF\xD8-SHOT-TWO-BYTES").unwrap();

        let mut proj = Project::new("Factuur versturen", BrandingConfig::default());
        proj.subtitle = "Voor nieuwe collega's".to_string();
        proj.introduction = "In deze handleiding verstuur je een factuur.".to_string();
        proj.ai_context = "Gebruik altijd de naam FactuurPortaal.".to_string();
        proj.branding.logo_path = Some(r"C:\Users\Alice\secret_logo.png".to_string());

        let mut s1 = Step::new_manual("Vul klantnaam in", "Typ de naam in het veld.");
        s1.kind = StepKind::TypeText;
        s1.screenshot_file = Some("screenshots/s1.png".to_string());
        s1.image_width = 1920;
        s1.image_height = 1080;
        s1.typed_text = Some("Bakkerij De Korenaar".to_string());
        s1.show_field_highlight = Some(true);
        s1.ui_info.element_rect = Some(NormRect::new(0.15, 0.2, 0.35, 0.05));
        s1.blur_rects.push(NormRect::new(0.6, 0.1, 0.2, 0.04));
        s1.tip = "Controleer de spelling.".to_string();

        let mut s2 = Step::new_manual("Kopieer code", "Selecteer '484039' en druk op Ctrl + C.");
        s2.kind = StepKind::Shortcut;
        s2.screenshot_file = Some("screenshots/s2.jpg".to_string());
        s2.typed_text = Some("Ctrl + C".to_string());
        s2.clipboard_text = Some("484039".to_string());
        s2.crop_mode = CropMode::SmartZoom;
        s2.zoom_level = 2.5;
        s2.click_pos = Some((0.45, 0.38));

        proj.steps = vec![s1, s2];

        let exp_sum = export_manual_bundle(&proj, &pc_a_dir, &bundle_path).unwrap();
        assert_eq!(exp_sum.steps_count, 2);
        assert_eq!(exp_sum.screenshots_count, 2);

        // Wipe PC A completely to prove 100% standalone portability!
        fs::remove_dir_all(&pc_a_dir).unwrap();

        let mut bob_branding = BrandingConfig::default();
        bob_branding.company_name = "Bob's Team".to_string();
        let (imported, new_dir, imp_sum) =
            import_manual_bundle_into(&bundle_path, &pc_b_lib, bob_branding).unwrap();

        assert_eq!(imp_sum.steps_count, 2);
        assert_eq!(imp_sum.screenshots_count, 2);
        assert_ne!(imported.id, proj.id); // Fresh unique ID in Bob's library
        assert_eq!(imported.title, "Factuur versturen");
        assert_eq!(imported.ai_context, "Gebruik altijd de naam FactuurPortaal.");
        assert_eq!(imported.branding.company_name, "Bob's Team");
        assert!(imported.branding.logo_path.is_none()); // Never leaked Alice's path
        assert_eq!(imported.steps.len(), 2);
        assert_eq!(imported.steps[0].tip, "Controleer de spelling.");
        assert_eq!(imported.steps[0].blur_rects.len(), 1);
        assert!(imported.steps[0].should_show_field_highlight());
        assert_eq!(imported.steps[1].clipboard_text.as_deref(), Some("484039"));
        assert!((imported.steps[1].zoom_level - 2.5).abs() < 0.01);

        // Verify screenshots exist on disk inside Bob's library folder with exact bytes
        let p1 = Project::resolve_screenshot_path(&new_dir, &imported.steps[0]).unwrap();
        let p2 = Project::resolve_screenshot_path(&new_dir, &imported.steps[1]).unwrap();
        assert_eq!(fs::read(p1).unwrap(), b"\x89PNG-SHOT-ONE-BYTES");
        assert_eq!(fs::read(p2).unwrap(), b"\xFF\xD8-SHOT-TWO-BYTES");

        // Verify saved project.json reloads cleanly from Bob's library
        let (reloaded, _) = Project::load_from_file(&new_dir.join("project.json")).unwrap();
        assert_eq!(reloaded.steps.len(), 2);

        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn rejects_invalid_and_path_traversal_manual_bundles() {
        let base = std::env::temp_dir().join(format!(
            "guideslide-manual-sec-{}",
            uuid::Uuid::new_v4()
        ));
        fs::create_dir_all(&base).unwrap();

        let junk = base.join("junk.guideslide");
        fs::write(&junk, b"not a zip").unwrap();
        assert!(import_manual_bundle_into(&junk, &base.join("lib"), BrandingConfig::default()).is_err());

        let evil = base.join("evil.guideslide");
        {
            let f = File::create(&evil).unwrap();
            let mut z = ZipWriter::new(f);
            let opts = SimpleFileOptions::default();
            let m = ManualBundleManifest {
                app: BUNDLE_APP_ID.to_string(),
                kind: BUNDLE_KIND.to_string(),
                format_version: 1,
                exported_by_version: "0.5.13".to_string(),
                exported_at: "2026-12-02T00:00:00Z".to_string(),
            };
            z.start_file("manifest.json", opts).unwrap();
            z.write_all(serde_json::to_string(&m).unwrap().as_bytes())
                .unwrap();
            let mut bad_proj = Project::new("Evil", BrandingConfig::default());
            let mut st = Step::new_manual("S1", "");
            st.screenshot_file = Some("screenshots/../../evil.png".to_string());
            bad_proj.steps.push(st);
            z.start_file("project.json", opts).unwrap();
            z.write_all(serde_json::to_string(&bad_proj).unwrap().as_bytes())
                .unwrap();
            z.finish().unwrap();
        }
        assert!(import_manual_bundle_into(&evil, &base.join("lib"), BrandingConfig::default()).is_err());

        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn imports_backslash_and_forward_slash_screenshot_paths_cleanly() {
        let base = std::env::temp_dir().join(format!(
            "guideslide-manual-paths-{}",
            uuid::Uuid::new_v4()
        ));
        fs::create_dir_all(&base).unwrap();

        let bundle = base.join("PortablePaths.guideslide");
        {
            let f = File::create(&bundle).unwrap();
            let mut z = ZipWriter::new(f);
            let opts = SimpleFileOptions::default();
            let m = ManualBundleManifest {
                app: BUNDLE_APP_ID.to_string(),
                kind: BUNDLE_KIND.to_string(),
                format_version: 1,
                exported_by_version: "0.7.0".to_string(),
                exported_at: "2026-12-02T00:00:00Z".to_string(),
            };
            z.start_file("manifest.json", opts).unwrap();
            z.write_all(serde_json::to_string(&m).unwrap().as_bytes())
                .unwrap();

            let mut proj = Project::new("Pad-normalisatie Handleiding", BrandingConfig::default());
            let mut s1 = Step::new_manual("Backslash pad", "Pad met backslashes.");
            s1.screenshot_file = Some(r"screenshots\dia_001.png".to_string());
            let mut s2 = Step::new_manual("Forward-slash pad", "Pad met forward slashes.");
            s2.screenshot_file = Some("screenshots/dia_002.png".to_string());
            proj.steps = vec![s1, s2];

            z.start_file("project.json", opts).unwrap();
            z.write_all(serde_json::to_string(&proj).unwrap().as_bytes())
                .unwrap();
            z.start_file("screenshots/dia_001.png", opts).unwrap();
            z.write_all(b"\x89PNG-ONE").unwrap();
            z.start_file("screenshots/dia_002.png", opts).unwrap();
            z.write_all(b"\x89PNG-TWO").unwrap();
            z.finish().unwrap();
        }

        let (imported, new_dir, sum) =
            import_manual_bundle_into(&bundle, &base.join("lib"), BrandingConfig::default())
                .unwrap();
        assert_eq!(sum.screenshots_count, 2);
        assert_eq!(
            imported.steps[0].screenshot_file.as_deref(),
            Some("screenshots/dia_001.png")
        );
        assert_eq!(
            imported.steps[1].screenshot_file.as_deref(),
            Some("screenshots/dia_002.png")
        );
        let p1 = Project::resolve_screenshot_path(&new_dir, &imported.steps[0]).unwrap();
        let p2 = Project::resolve_screenshot_path(&new_dir, &imported.steps[1]).unwrap();
        assert_eq!(fs::read(p1).unwrap(), b"\x89PNG-ONE");
        assert_eq!(fs::read(p2).unwrap(), b"\x89PNG-TWO");

        let _ = fs::remove_dir_all(&base);
    }
}
