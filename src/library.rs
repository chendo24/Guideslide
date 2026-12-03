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
pub fn pending_open_file_path() -> PathBuf {
    directories::ProjectDirs::from("nl", "Guideslide", "Guideslide")
        .map(|d| d.data_local_dir().join("pending_open.txt"))
        .unwrap_or_else(|| std::env::temp_dir().join("guideslide-pending-open.txt"))
}

pub fn enqueue_pending_open_files(paths: &[PathBuf]) {
    if paths.is_empty() {
        return;
    }
    let queue_path = pending_open_file_path();
    if let Some(parent) = queue_path.parent() {
        let _ = fs::create_dir_all(parent);
    }
    let mut existing = fs::read_to_string(&queue_path).unwrap_or_default();
    for p in paths {
        let s = p.to_string_lossy();
        if !s.trim().is_empty() {
            existing.push_str(s.trim());
            existing.push('\n');
        }
    }
    let _ = fs::write(&queue_path, existing);
}

pub fn take_pending_open_files() -> Vec<PathBuf> {
    let queue_path = pending_open_file_path();
    if !queue_path.exists() {
        return Vec::new();
    }
    let content = fs::read_to_string(&queue_path).unwrap_or_default();
    let _ = fs::remove_file(&queue_path);
    content
        .lines()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(PathBuf::from)
        .filter(|p| p.is_file())
        .collect()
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
        let proj_file = dir.join("project.json");
        if !proj_file.exists() {
            continue;
        }
        let Ok((proj, _)) = Project::load_from_file(&proj_file) else {
            continue;
        };
        let dir_name = dir
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("project")
            .to_string();
        let has_cover = proj
            .steps
            .iter()
            .any(|s| Project::resolve_screenshot_path(&dir, s).is_some_and(|p| p.exists()));
        let updated_label = proj.updated_at.format("%d-%m-%Y %H:%M").to_string();

        items.push(LibraryEntry {
            dir_name,
            path: dir.to_string_lossy().to_string(),
            id: proj.id,
            title: proj.title,
            subtitle: proj.subtitle,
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
    let stamp = Local::now().format("%Y%m%d_%H%M%S");
    let slug = slugify(title);
    let mut proj = Project::new_localized(title, branding, lang);
    let short_id = &proj.id[..6];
    let dir = library_root_dir().join(format!("{slug}_{stamp}_{short_id}"));
    proj.save_to_dir(&dir)?;
    Ok((proj, dir))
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

pub fn duplicate_guide(dir_name: &str) -> Result<(Project, PathBuf), String> {
    let (mut orig, orig_dir) = load_guide_by_dir_name(dir_name)?;
    let stamp = Local::now().format("%Y%m%d_%H%M%S");
    let new_title = format!("{} (kopie)", orig.title);
    let new_id = uuid::Uuid::new_v4().to_string();
    let short_id = &new_id[..6];
    let new_dir = library_root_dir().join(format!("{}_{stamp}_{short_id}", slugify(&orig.title)));
    fs::create_dir_all(new_dir.join("screenshots")).map_err(|e| e.to_string())?;

    // Copy screenshots cleanly
    let src_shots = orig_dir.join("screenshots");
    if src_shots.exists() {
        if let Ok(read) = fs::read_dir(&src_shots) {
            for ent in read.flatten() {
                let p = ent.path();
                if p.is_file() {
                    if let Some(fname) = p.file_name() {
                        let _ = fs::copy(&p, new_dir.join("screenshots").join(fname));
                    }
                }
            }
        }
    }

    orig.id = new_id;
    orig.title = new_title;
    orig.created_at = Local::now();
    orig.save_to_dir(&new_dir)?;
    Ok((orig, new_dir))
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
