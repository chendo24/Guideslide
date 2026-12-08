use crate::model::{BrandingConfig, Project};
use chrono::{DateTime, Local};
use serde::Serialize;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

static RESOLVED_LIBRARY_ROOT: OnceLock<(PathBuf, bool)> = OnceLock::new();

fn is_dir_writable(dir: &Path) -> bool {
    if fs::create_dir_all(dir).is_err() {
        return false;
    }
    let probe = dir.join(format!(".guideslide-write-check-{}.tmp", std::process::id()));
    match fs::write(&probe, b"ok") {
        Ok(()) => {
            let _ = fs::remove_file(&probe);
            true
        }
        Err(_) => false,
    }
}

fn resolve_library_root() -> &'static (PathBuf, bool) {
    RESOLVED_LIBRARY_ROOT.get_or_init(|| {
        // Preferred location: user's Documents\Guideslide-Projecten
        if let Some(docs) = directories::UserDirs::new()
            .and_then(|u| u.document_dir().map(Path::to_path_buf))
        {
            let candidate = docs.join("Guideslide-Projecten");
            if is_dir_writable(&candidate) {
                return (candidate, false);
            }
        }
        // Fallback when Windows Controlled Folder Access (Ransomware Protection) blocks Documents\:
        // %LOCALAPPDATA%\Guideslide-Projecten is exempt from CFA and kept outside app cache so uninstalls never wipe manuals.
        if let Some(local_base) = directories::BaseDirs::new()
            .map(|b| b.data_local_dir().join("Guideslide-Projecten"))
        {
            if is_dir_writable(&local_base) {
                return (local_base, true);
            }
        }
        let fallback = directories::ProjectDirs::from("nl", "Guideslide", "Guideslide")
            .map(|d| d.data_local_dir().join("Guideslide-Projecten"))
            .unwrap_or_else(|| std::env::temp_dir().join("Guideslide-Projecten"));
        let _ = fs::create_dir_all(&fallback);
        (fallback, true)
    })
}

/// Returns true if GuideSlide fell back to `%LOCALAPPDATA%\Guideslide-Projecten`
/// (for instance when Windows Controlled Folder Access blocks writing to `Documents\`).
pub fn is_using_local_fallback_library() -> bool {
    resolve_library_root().1
}

#[derive(Debug, Clone, Serialize)]
pub struct LibraryEntry {
    pub dir_name: String,
    pub path: String,
    pub id: String,
    pub title: String,
    pub subtitle: String,
    pub language: String,
    pub step_count: usize,
    pub updated_at: DateTime<Local>,
    pub updated_label: String,
    pub has_cover: bool,
}

pub fn library_root_dir() -> PathBuf {
    let dir = resolve_library_root().0.clone();
    let _ = fs::create_dir_all(&dir);
    dir
}

/// Path to the single-instance file-handoff queue (used when double-clicking `.guideslide`
/// or `.gsconfig` while GuideSlide is already running).
pub fn pending_open_dir_path() -> PathBuf {
    directories::ProjectDirs::from("nl", "Guideslide", "Guideslide")
        .map(|d| d.data_local_dir().join("pending_open"))
        .unwrap_or_else(|| std::env::temp_dir().join("guideslide-pending-open"))
}

pub fn pending_open_file_path() -> PathBuf {
    directories::ProjectDirs::from("nl", "Guideslide", "Guideslide")
        .map(|d| d.data_local_dir().join("pending_open.txt"))
        .unwrap_or_else(|| std::env::temp_dir().join("guideslide-pending-open.txt"))
}

pub fn enqueue_pending_open_files(paths: &[PathBuf]) {
    if paths.is_empty() {
        return;
    }
    let dir = pending_open_dir_path();
    let _ = fs::create_dir_all(&dir);
    let mut payload = String::new();
    for p in paths {
        let s = p.to_string_lossy();
        if !s.trim().is_empty() {
            payload.push_str(s.trim());
            payload.push('\n');
        }
    }
    if payload.is_empty() {
        return;
    }
    // Each secondary launch writes its own unique file atomically -> zero concurrent overwrite races!
    let dest = dir.join(format!("open_{}.txt", uuid::Uuid::new_v4().simple()));
    let _ = crate::export::atomic_write_bytes(&dest, payload.as_bytes());
}

pub fn take_pending_open_files() -> Vec<PathBuf> {
    let mut out = Vec::new();
    let mut seen: std::collections::HashSet<PathBuf> = std::collections::HashSet::new();
    let mut push_from_content = |content: &str| {
        for line in content.lines().map(str::trim).filter(|s| !s.is_empty()) {
            let p = PathBuf::from(line);
            if p.is_file() && seen.insert(p.clone()) {
                out.push(p);
            }
        }
    };

    // 1. Drain race-free per-handoff queue directory
    let dir = pending_open_dir_path();
    if let Ok(entries) = fs::read_dir(&dir) {
        let mut files: Vec<PathBuf> = entries
            .flatten()
            .map(|e| e.path())
            .filter(|p| p.is_file() && p.extension().and_then(|s| s.to_str()) == Some("txt"))
            .collect();
        files.sort();
        for f in files {
            if let Ok(content) = fs::read_to_string(&f) {
                push_from_content(&content);
            }
            let _ = fs::remove_file(&f);
        }
    }

    // 2. Drain legacy pending_open.txt if present
    let queue_path = pending_open_file_path();
    if queue_path.is_file() {
        if let Ok(content) = fs::read_to_string(&queue_path) {
            push_from_content(&content);
        }
        let _ = fs::remove_file(&queue_path);
    }

    out
}

pub fn list_library() -> Vec<LibraryEntry> {
    let root = library_root_dir();
    let Ok(entries) = fs::read_dir(&root) else {
        return Vec::new();
    };

    let mut items = Vec::new();
    for entry in entries.flatten() {
        let dir = entry.path();
        if !dir.is_dir() {
            continue;
        }
        let dir_name = dir
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("project")
            .to_string();
        if dir_name.starts_with('.') {
            continue;
        }
        let proj_file = dir.join("project.json");
        if !proj_file.exists() {
            continue;
        }
        let Ok((proj, _)) = Project::load_from_file(&proj_file) else {
            continue;
        };
        let has_cover = proj
            .steps
            .iter()
            .any(|s| Project::has_screenshot_fast(&dir, s));
        let updated_label = proj.updated_at.format("%d-%m-%Y %H:%M").to_string();

        let language = proj.effective_language().to_string();
        items.push(LibraryEntry {
            dir_name,
            path: dir.to_string_lossy().to_string(),
            id: proj.id,
            title: proj.title,
            subtitle: proj.subtitle,
            language,
            step_count: proj.steps.len(),
            updated_at: proj.updated_at,
            updated_label,
            has_cover,
        });
    }

    items.sort_by(|a, b| b.updated_at.cmp(&a.updated_at));
    items
}

pub fn create_new_guide(
    title: &str,
    branding: BrandingConfig,
) -> Result<(Project, PathBuf), String> {
    create_new_guide_localized(title, branding, "nl")
}

pub fn create_new_guide_localized(
    title: &str,
    branding: BrandingConfig,
    lang: &str,
) -> Result<(Project, PathBuf), String> {
    let mut proj = Project::new_localized(title, branding, lang);
    let dir = reserve_new_guide_dir(&proj);
    proj.save_to_dir(&dir)?;
    Ok((proj, dir))
}

/// Computes a fresh unique directory path inside `library_root_dir()` WITHOUT creating
/// an empty ghost folder on disk until the guide is actually recorded or saved.
pub fn reserve_new_guide_dir(proj: &Project) -> PathBuf {
    let stamp = Local::now().format("%Y%m%d_%H%M%S");
    let slug = slugify(&proj.title);
    let short_id = &proj.id[..proj.id.len().min(6)];
    library_root_dir().join(format!("{slug}_{stamp}_{short_id}"))
}

pub fn load_guide_by_dir_name(dir_name: &str) -> Result<(Project, PathBuf), String> {
    let safe_name = Path::new(dir_name)
        .file_name()
        .and_then(|s| s.to_str())
        .ok_or_else(|| "Ongeldige projectnaam.".to_string())?;
    let dir = library_root_dir().join(safe_name);
    let proj_file = dir.join("project.json");
    Project::load_from_file(&proj_file)
}

fn copy_screenshots_dir(orig_dir: &Path, new_dir: &Path) -> Result<(), String> {
    fs::create_dir_all(new_dir.join("screenshots")).map_err(|e| e.to_string())?;
    let src_shots = orig_dir.join("screenshots");
    if src_shots.exists() {
        let read = fs::read_dir(&src_shots)
            .map_err(|e| format!("Kon screenshots niet lezen: {e}"))?;
        for ent in read {
            let ent = ent.map_err(|e| format!("Kon screenshot-item niet lezen: {e}"))?;
            let p = ent.path();
            if p.is_file() {
                if let Some(fname) = p.file_name() {
                    fs::copy(&p, new_dir.join("screenshots").join(fname))
                        .map_err(|e| format!("Kon screenshot niet kopiëren: {e}"))?;
                }
            }
        }
        let src_thumbs = src_shots.join(".thumbs");
        if src_thumbs.is_dir() {
            let dst_thumbs = new_dir.join("screenshots").join(".thumbs");
            let _ = fs::create_dir_all(&dst_thumbs);
            if let Ok(read) = fs::read_dir(&src_thumbs) {
                for ent in read.flatten() {
                    let p = ent.path();
                    if p.is_file() {
                        if let Some(fname) = p.file_name() {
                            let _ = fs::copy(&p, dst_thumbs.join(fname));
                        }
                    }
                }
            }
        }
    }
    Ok(())
}

/// Strips a trailing ` (XX)` ISO language tag if `XX` is one of the 20 supported language codes
/// (e.g. `"Factuur versturen (EN)"` -> `"Factuur versturen"`).
pub fn strip_lang_tag_suffix(title: &str) -> &str {
    let trimmed = title.trim_end();
    if let Some(base) = trimmed.strip_suffix(')') {
        if let Some((prefix, tag)) = base.rsplit_once(" (") {
            let tag_low = tag.trim().to_ascii_lowercase();
            if crate::i18n::SUPPORTED_LANGUAGES
                .iter()
                .any(|l| l.code == tag_low)
            {
                let clean = prefix.trim_end();
                if !clean.is_empty() {
                    return clean;
                }
            }
        }
    }
    trimmed
}

/// Appends a clean uppercase ISO language tag (`"Factuur versturen"` + `"en"` -> `"Factuur versturen (EN)"`),
/// replacing any prior language tag so repeated translations never stack ` (EN) (DE)`.
pub fn append_lang_tag_suffix(title: &str, target_lang: &str) -> String {
    let code = crate::i18n::language_meta(target_lang).code;
    let base = strip_lang_tag_suffix(title);
    format!("{base} ({})", code.to_ascii_uppercase())
}

pub fn duplicate_guide(dir_name: &str) -> Result<(Project, PathBuf), String> {
    let (mut orig, orig_dir) = load_guide_by_dir_name(dir_name)?;
    let stamp = Local::now().format("%Y%m%d_%H%M%S");
    let new_title = format!("{} (kopie)", orig.title);
    let new_id = uuid::Uuid::new_v4().to_string();
    let short_id = &new_id[..6];
    let new_dir = library_root_dir().join(format!("{}_{stamp}_{short_id}", slugify(&orig.title)));
    copy_screenshots_dir(&orig_dir, &new_dir)?;

    orig.id = new_id;
    orig.title = new_title;
    orig.created_at = Local::now();
    orig.save_to_dir(&new_dir)?;
    Ok((orig, new_dir))
}

/// Duplicates an in-memory `Project` (plus all screenshots & `.thumbs/` from `source_dir`) into
/// `dest_root` as a new translated copy tagged with ` (XX)` and `language = target_lang`.
pub fn duplicate_project_as_translation_into(
    source_project: &Project,
    source_dir: &Path,
    dest_root: &Path,
    target_lang: &str,
) -> Result<(Project, PathBuf), String> {
    let lang = crate::i18n::language_meta(target_lang).code;
    let mut copy = source_project.clone();
    let stamp = Local::now().format("%Y%m%d_%H%M%S");
    let new_id = uuid::Uuid::new_v4().to_string();
    let short_id = &new_id[..6];
    let base_title = strip_lang_tag_suffix(&copy.title).to_string();
    let new_dir = dest_root.join(format!("{}_{lang}_{stamp}_{short_id}", slugify(&base_title)));
    copy_screenshots_dir(source_dir, &new_dir)?;

    copy.id = new_id;
    copy.title = append_lang_tag_suffix(&base_title, lang);
    copy.language = lang.to_string();
    copy.created_at = Local::now();
    copy.save_to_dir(&new_dir)?;
    Ok((copy, new_dir))
}

/// Duplicates the currently open guide into the user's Library as a translated copy (`Handleiding (EN)`),
/// preserving the original guide completely untouched.
pub fn duplicate_project_as_translation(
    source_project: &Project,
    source_dir: &Path,
    target_lang: &str,
) -> Result<(Project, PathBuf), String> {
    duplicate_project_as_translation_into(source_project, source_dir, &library_root_dir(), target_lang)
}

pub fn delete_guide(dir_name: &str) -> Result<(), String> {
    let safe_name = Path::new(dir_name)
        .file_name()
        .and_then(|s| s.to_str())
        .ok_or_else(|| "Ongeldige projectnaam.".to_string())?;
    let dir = library_root_dir().join(safe_name);
    if dir.exists() && dir.starts_with(library_root_dir()) {
        fs::remove_dir_all(&dir).map_err(|e| format!("Kon handleiding niet verwijderen: {e}"))?;
    }
    Ok(())
}

pub fn find_cover_image_path(dir_name: &str) -> Option<PathBuf> {
    let safe_name = Path::new(dir_name).file_name()?.to_str()?;
    let dir = library_root_dir().join(safe_name);
    let (proj, _) = Project::load_from_file(&dir.join("project.json")).ok()?;
    for step in &proj.steps {
        if let Some(p) = Project::resolve_screenshot_path(&dir, step) {
            if p.exists() {
                return Some(p);
            }
        }
    }
    None
}

pub fn slugify(s: &str) -> String {
    let out: String = s
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() {
                c.to_ascii_lowercase()
            } else if c == ' ' || c == '-' || c == '_' {
                '-'
            } else {
                '_'
            }
        })
        .collect();
    let trimmed = out.trim_matches(|c| c == '-' || c == '_');
    if trimmed.is_empty() {
        "handleiding".to_string()
    } else {
        trimmed.chars().take(40).collect()
    }
}

/// Returns the persistent disk thumbnail path inside `screenshots/.thumbs/<stem><suffix>.jpg`.
pub fn thumbnail_cache_path(shot_path: &Path, suffix: &str) -> Option<PathBuf> {
    let parent = shot_path.parent()?;
    let stem = shot_path.file_stem()?.to_str()?;
    if stem.is_empty() {
        return None;
    }
    Some(parent.join(".thumbs").join(format!("{stem}{suffix}.jpg")))
}

/// Fast aspect-preserving resize (`FilterType::Triangle` — ~15x faster than Lanczos on 4K!)
/// and JPEG encoding into an in-memory buffer + persistent `.thumbs/` cache file.
pub fn encode_and_cache_thumbnail_from_rgba(
    img: &image::RgbaImage,
    shot_path: &Path,
    max_w: u32,
    max_h: u32,
    suffix: &str,
    quality: u8,
) -> Option<Vec<u8>> {
    use image::codecs::jpeg::JpegEncoder;
    let (sw, sh) = img.dimensions();
    if sw == 0 || sh == 0 {
        return None;
    }
    let scale = (max_w as f32 / sw as f32)
        .min(max_h as f32 / sh as f32)
        .min(1.0);
    let tw = ((sw as f32 * scale).round() as u32).max(1);
    let th = ((sh as f32 * scale).round() as u32).max(1);
    let resized = if tw == sw && th == sh {
        img.clone()
    } else {
        image::imageops::resize(img, tw, th, image::imageops::FilterType::Triangle)
    };
    let rgb = image::DynamicImage::ImageRgba8(resized).to_rgb8();
    let mut out = Vec::with_capacity(12 * 1024);
    let mut enc = JpegEncoder::new_with_quality(&mut out, quality);
    enc.encode_image(&rgb).ok()?;

    if let Some(cache_path) = thumbnail_cache_path(shot_path, suffix) {
        static THUMB_TMP_SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
        if let Some(dir) = cache_path.parent() {
            let _ = fs::create_dir_all(dir);
        }
        let seq = THUMB_TMP_SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let tmp_path = cache_path.with_extension(format!("tmp.{}.{seq}", std::process::id()));
        if fs::write(&tmp_path, &out).is_ok() {
            let _ = fs::rename(&tmp_path, &cache_path).or_else(|_| {
                let _ = fs::remove_file(&cache_path);
                fs::rename(&tmp_path, &cache_path)
            });
            let _ = fs::remove_file(&tmp_path);
        }
    }
    Some(out)
}

/// Reads an up-to-date cached JPEG thumbnail from `screenshots/.thumbs/` (~0.2ms, zero PNG decode!).
/// Returns `None` if missing or older than `shot_path`.
pub fn read_cached_thumbnail_jpg(shot_path: &Path, suffix: &str) -> Option<Vec<u8>> {
    let cache_path = thumbnail_cache_path(shot_path, suffix)?;
    let src_meta = fs::metadata(shot_path).ok()?;
    let cache_meta = fs::metadata(&cache_path).ok()?;
    if cache_meta.len() < 128 {
        return None;
    }
    if let (Ok(src_t), Ok(cache_t)) = (src_meta.modified(), cache_meta.modified()) {
        if cache_t < src_t {
            return None;
        }
    }
    fs::read(&cache_path).ok()
}

/// Loads a cached JPEG thumbnail from disk (~0.2ms) or lazily generates & caches it once.
pub fn load_or_generate_thumbnail_jpg(
    shot_path: &Path,
    max_w: u32,
    max_h: u32,
    suffix: &str,
    quality: u8,
) -> Option<Vec<u8>> {
    if let Some(bytes) = read_cached_thumbnail_jpg(shot_path, suffix) {
        return Some(bytes);
    }
    let decoded = image::open(shot_path).ok()?.to_rgba8();
    encode_and_cache_thumbnail_from_rgba(&decoded, shot_path, max_w, max_h, suffix, quality)
}

/// Removes any cached `.thumbs/` variants when a screenshot is replaced or deleted.
pub fn remove_thumbnails_for_shot(shot_path: &Path) {
    for suffix in ["", "_cover"] {
        if let Some(p) = thumbnail_cache_path(shot_path, suffix) {
            let _ = fs::remove_file(p);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn disk_thumbnail_cache_writes_reads_and_invalidates_cleanly() {
        let dir = std::env::temp_dir().join(format!("gs_thumb_cache_{}", uuid::Uuid::new_v4()));
        let shots = dir.join("screenshots");
        fs::create_dir_all(&shots).unwrap();
        let shot = shots.join("step_demo.png");
        let img = image::RgbaImage::from_pixel(640, 360, image::Rgba([43, 89, 240, 255]));
        img.save(&shot).unwrap();

        assert!(read_cached_thumbnail_jpg(&shot, "").is_none());
        let jpg = encode_and_cache_thumbnail_from_rgba(&img, &shot, 320, 200, "", 82)
            .expect("thumbnail generated");
        assert!(jpg.starts_with(&[0xFF, 0xD8]), "valid JPEG header");

        let hit = read_cached_thumbnail_jpg(&shot, "").expect("disk cache hit");
        assert_eq!(hit, jpg);

        remove_thumbnails_for_shot(&shot);
        assert!(read_cached_thumbnail_jpg(&shot, "").is_none());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn duplicate_project_as_translation_copies_screenshots_thumbs_and_replaces_lang_tag() {
        let root = std::env::temp_dir().join(format!("gs_trans_copy_{}", uuid::Uuid::new_v4()));
        let src_dir = root.join("src_guide");
        fs::create_dir_all(src_dir.join("screenshots")).unwrap();

        let mut proj = Project::new_localized("Factuur versturen (EN)", BrandingConfig::default(), "en");
        let shot = src_dir.join("screenshots").join("step_1.png");
        let img = image::RgbaImage::from_pixel(320, 180, image::Rgba([20, 80, 200, 255]));
        img.save(&shot).unwrap();
        encode_and_cache_thumbnail_from_rgba(&img, &shot, 160, 90, "", 82).unwrap();
        let mut s = crate::model::Step::new_manual("Click Save", "Click Save.");
        s.screenshot_file = Some("screenshots/step_1.png".to_string());
        proj.steps.push(s);
        proj.save_to_dir(&src_dir).unwrap();

        let (copy, copy_dir) = duplicate_project_as_translation_into(&proj, &src_dir, &root, "de")
            .expect("translation copy");
        assert_ne!(copy.id, proj.id);
        assert_eq!(copy.title, "Factuur versturen (DE)");
        assert_eq!(copy.language, "de");
        let copied_shot = copy_dir.join("screenshots").join("step_1.png");
        assert!(copied_shot.is_file());
        assert!(read_cached_thumbnail_jpg(&copied_shot, "").is_some());

        // Original remains completely untouched
        assert_eq!(proj.title, "Factuur versturen (EN)");
        assert_eq!(proj.language, "en");
        let _ = fs::remove_dir_all(&root);
    }
}
