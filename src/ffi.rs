//! Cross-platform C-ABI bridge (`libguideslide_core.a`) consumed by the native
//! macOS Apple Silicon SwiftUI application (`macos/Sources/GuideSlideApp`).
//!
//! Performance & safety architecture:
//! - Structured commands & snapshots cross as UTF-8 JSON with cached library/AI metadata
//!   (so `select_step` and `update_step` never scan disk directories on the UI thread).
//! - Consecutive text edits coalesce into a single undo entry (1.5s window, matching Windows).
//! - Hot image payloads cross as raw RGBA8888 pixel buffers (`gs_engine_render_step_rgba`)
//!   eliminating double PNG encode/decode overhead on macOS.
//! - Every `extern "C"` entrypoint catches panics via `std::panic::catch_unwind`.

use crate::ai::{self, AiPolishResult};
use crate::brand_import;
use crate::export::{docx, html, mp4, pdf, pptx};
use crate::i18n;
use crate::library::{self, LibraryEntry};
use crate::local_llm;
use crate::local_ocr::ScreenshotAnalysis;
use crate::manual_bundle;
use crate::model::{
    AppSettings, BuiltInModelPreset, CropMode, Mp4Quality, NormRect, Project, Step, StepKind,
    StyleProfile, UiElementInfo, VideoPace,
};
use crate::render;
use crate::sample;
use crate::settings_bundle;
use crate::updater::{self, UpdateCheckResult};
use base64::Engine as _;
use image::codecs::jpeg::JpegEncoder;
use image::codecs::png::{CompressionType, FilterType as PngFilterType, PngEncoder};
use image::{ImageEncoder, RgbaImage};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::{HashMap, VecDeque};
use std::ffi::{c_char, c_void, CStr, CString};
use std::fs;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const MAX_UNDO_HISTORY: usize = 60;
const MAX_RAW_CACHE: usize = 16;
const UNDO_COALESCE_WINDOW: Duration = Duration::from_millis(1500);

/// Opaque engine handle owned by the Swift host process.
pub struct GsEngine {
    state: Mutex<CoreState>,
}

struct CoreState {
    settings: AppSettings,
    project: Project,
    project_dir: PathBuf,
    selected_step_id: Option<String>,
    os_locale: Option<String>,
    undo_stack: Vec<Project>,
    redo_stack: Vec<Project>,
    last_undo_coalesce: Option<(String, Instant)>,
    library_cache: Vec<LibraryEntry>,
    ai_installed_cache: HashMap<String, bool>,
    raw_cache: HashMap<String, (u64, Arc<RgbaImage>)>,
    raw_cache_order: VecDeque<String>,
}

#[derive(Serialize)]
struct CoreSnapshot {
    project: Project,
    project_dir_name: String,
    project_dir_path: String,
    selected_step_id: Option<String>,
    settings: AppSettings,
    library: Vec<LibraryEntry>,
    can_undo: bool,
    can_redo: bool,
    effective_language: String,
    detected_system_language: String,
    ai_backend: String,
    ai_installed: HashMap<String, bool>,
    app_version: String,
}

/// Callback invoked per rendered RGBA frame during MP4 export on macOS (feeds `AVAssetWriter`).
/// Return `true` to continue rendering or `false` to abort early.
pub type GsMp4FrameCallback = extern "C" fn(
    ctx: *mut c_void,
    rgba_ptr: *const u8,
    width: u32,
    height: u32,
    frame_index: u32,
    total_frames: u32,
) -> bool;

/// Generic progress callback (`progress` in `0.0..=1.0`, `message` is a temporary UTF-8 C string).
pub type GsProgressCallback =
    extern "C" fn(ctx: *mut c_void, progress: f32, message: *const c_char);

// ---------------------------------------------------------------------------
// Memory & string helpers
// ---------------------------------------------------------------------------

fn into_c_string(s: String) -> *mut c_char {
    let safe = s.replace('\0', "");
    CString::new(safe)
        .unwrap_or_else(|_| CString::new("{}").expect("static json"))
        .into_raw()
}

fn cstr_to_opt_string(ptr: *const c_char) -> Option<String> {
    if ptr.is_null() {
        return None;
    }
    unsafe { CStr::from_ptr(ptr) }
        .to_str()
        .ok()
        .map(str::to_string)
}

fn ok_json(extra: Value) -> *mut c_char {
    let mut obj = match extra {
        Value::Object(map) => map,
        other => {
            let mut m = serde_json::Map::new();
            m.insert("data".to_string(), other);
            m
        }
    };
    obj.insert("ok".to_string(), Value::Bool(true));
    into_c_string(Value::Object(obj).to_string())
}

fn err_json(msg: impl Into<String>) -> *mut c_char {
    into_c_string(json!({ "ok": false, "error": msg.into() }).to_string())
}

fn vec_into_raw_bytes(bytes: Vec<u8>, out_len: *mut usize) -> *mut u8 {
    let mut boxed = bytes.into_boxed_slice();
    let len = boxed.len();
    let ptr = boxed.as_mut_ptr();
    std::mem::forget(boxed);
    if !out_len.is_null() {
        unsafe {
            *out_len = len;
        }
    }
    ptr
}

#[no_mangle]
pub unsafe extern "C" fn gs_free_string(ptr: *mut c_char) {
    if !ptr.is_null() {
        let _ = CString::from_raw(ptr);
    }
}

#[no_mangle]
pub unsafe extern "C" fn gs_free_bytes(ptr: *mut u8, len: usize) {
    if !ptr.is_null() && len > 0 {
        let slice = std::ptr::slice_from_raw_parts_mut(ptr, len);
        let _ = Box::from_raw(slice);
    }
}

#[no_mangle]
pub extern "C" fn gs_app_version() -> *mut c_char {
    into_c_string(env!("CARGO_PKG_VERSION").to_string())
}

#[no_mangle]
pub extern "C" fn gs_i18n_dictionary_json() -> *mut c_char {
    into_c_string(i18n::TRANSLATIONS_JSON.to_string())
}

#[no_mangle]
pub extern "C" fn gs_ai_backend_label() -> *mut c_char {
    into_c_string(local_llm::active_backend_label().to_string())
}

// ---------------------------------------------------------------------------
// CoreState internal helpers
// ---------------------------------------------------------------------------

fn compute_ai_installed_map() -> HashMap<String, bool> {
    let mut ai_installed = HashMap::new();
    ai_installed.insert(
        "Qwen05B".to_string(),
        ai::is_builtin_ai_installed(BuiltInModelPreset::Qwen05B),
    );
    ai_installed.insert(
        "Qwen15B".to_string(),
        ai::is_builtin_ai_installed(BuiltInModelPreset::Qwen15B),
    );
    ai_installed.insert(
        "Qwen3B".to_string(),
        ai::is_builtin_ai_installed(BuiltInModelPreset::Qwen3B),
    );
    ai_installed
}

impl CoreState {
    fn new(os_locale: Option<String>) -> Self {
        updater::cleanup_old_update_files();
        let settings = AppSettings::load();
        let lib = library::list_library();
        let (project, project_dir) = if let Some(first) = lib.first() {
            library::load_guide_by_dir_name(&first.dir_name).unwrap_or_else(|_| {
                library::create_new_guide("Nieuwe handleiding", settings.branding.clone())
                    .unwrap_or_else(|_| {
                        (
                            Project::new("Nieuwe handleiding", settings.branding.clone()),
                            library::library_root_dir().join("default"),
                        )
                    })
            })
        } else {
            library::create_new_guide("Nieuwe handleiding", settings.branding.clone())
                .unwrap_or_else(|_| {
                    (
                        Project::new("Nieuwe handleiding", settings.branding.clone()),
                        library::library_root_dir().join("default"),
                    )
                })
        };
        let selected_step_id = project.steps.first().map(|s| s.id.clone());
        let final_lib = if lib.is_empty() {
            library::list_library()
        } else {
            lib
        };
        Self {
            settings,
            project,
            project_dir,
            selected_step_id,
            os_locale,
            undo_stack: Vec::new(),
            redo_stack: Vec::new(),
            last_undo_coalesce: None,
            library_cache: final_lib,
            ai_installed_cache: compute_ai_installed_map(),
            raw_cache: HashMap::new(),
            raw_cache_order: VecDeque::new(),
        }
    }

    fn effective_language(&self) -> (&'static str, &'static str) {
        let detected = self
            .os_locale
            .as_deref()
            .filter(|s| !s.trim().is_empty())
            .map(i18n::map_locale_to_lang)
            .unwrap_or_else(i18n::detect_system_language);
        let eff = i18n::resolve_effective_language_with_os_locale(
            &self.settings.language,
            self.os_locale.as_deref(),
        );
        (eff, detected)
    }

    fn push_undo(&mut self) {
        self.last_undo_coalesce = None;
        self.undo_stack.push(self.project.clone());
        if self.undo_stack.len() > MAX_UNDO_HISTORY {
            self.undo_stack.remove(0);
        }
        self.redo_stack.clear();
    }

    fn push_undo_coalesced(&mut self, key: &str, prev: Project) {
        let now = Instant::now();
        let should_coalesce = self
            .last_undo_coalesce
            .as_ref()
            .is_some_and(|(k, ts)| k == key && now.duration_since(*ts) < UNDO_COALESCE_WINDOW);
        if should_coalesce {
            self.last_undo_coalesce = Some((key.to_string(), now));
            return;
        }
        self.undo_stack.push(prev);
        if self.undo_stack.len() > MAX_UNDO_HISTORY {
            self.undo_stack.remove(0);
        }
        self.redo_stack.clear();
        self.last_undo_coalesce = Some((key.to_string(), now));
    }

    fn save_project(&mut self) {
        let dir = self.project_dir.clone();
        let _ = self.project.save_to_dir(&dir);
        self.sync_current_project_in_library_cache();
    }

    /// Updates the current manual's title/step count/timestamp inside `library_cache` in O(N) memory
    /// without rescanning ~/Documents on disk!
    fn sync_current_project_in_library_cache(&mut self) {
        let dir_name = self
            .project_dir
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("")
            .to_string();
        if let Some(entry) = self
            .library_cache
            .iter_mut()
            .find(|e| e.dir_name == dir_name)
        {
            entry.title = self.project.title.clone();
            entry.subtitle = self.project.subtitle.clone();
            entry.step_count = self.project.steps.len();
            entry.updated_at = self.project.updated_at;
            entry.has_cover = self.project.steps.iter().any(|s| s.screenshot_file.is_some());
        }
    }

    fn refresh_library_cache(&mut self) {
        self.library_cache = library::list_library();
    }

    fn refresh_ai_installed_cache(&mut self) {
        self.ai_installed_cache = compute_ai_installed_map();
    }

    fn invalidate_raw_cache_all(&mut self) {
        self.raw_cache.clear();
        self.raw_cache_order.clear();
    }

    fn ensure_selected_valid(&mut self) {
        if let Some(ref sel) = self.selected_step_id {
            if self.project.steps.iter().any(|s| &s.id == sel) {
                return;
            }
        }
        self.selected_step_id = self.project.steps.first().map(|s| s.id.clone());
    }

    fn build_snapshot(&self) -> CoreSnapshot {
        let (eff, detected) = self.effective_language();
        let dir_name = self
            .project_dir
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("")
            .to_string();

        CoreSnapshot {
            project: self.project.clone(),
            project_dir_name: dir_name,
            project_dir_path: self.project_dir.to_string_lossy().to_string(),
            selected_step_id: self.selected_step_id.clone(),
            settings: self.settings.clone(),
            library: self.library_cache.clone(),
            can_undo: !self.undo_stack.is_empty(),
            can_redo: !self.redo_stack.is_empty(),
            effective_language: eff.to_string(),
            detected_system_language: detected.to_string(),
            ai_backend: local_llm::active_backend_label().to_string(),
            ai_installed: self.ai_installed_cache.clone(),
            app_version: env!("CARGO_PKG_VERSION").to_string(),
        }
    }

    fn project_with_profile(&self, profile_id: Option<&str>) -> Project {
        let mut proj = self.project.clone();
        let branding = profile_id
            .filter(|id| !id.trim().is_empty())
            .and_then(|id| self.settings.profile_by_id(id))
            .map(|p| p.branding.clone())
            .unwrap_or_else(|| self.settings.branding.clone());
        proj.branding = branding;
        proj
    }
}

fn lock_state(engine: *mut GsEngine) -> Result<std::sync::MutexGuard<'static, CoreState>, String> {
    if engine.is_null() {
        return Err("Engine pointer is null.".to_string());
    }
    let eng: &'static GsEngine = unsafe { &*engine };
    eng.state
        .lock()
        .map_err(|_| "Engine state mutex was poisoned.".to_string())
}

fn snapshot_value_for(engine: *mut GsEngine) -> Result<Value, String> {
    let st = lock_state(engine)?;
    serde_json::to_value(st.build_snapshot()).map_err(|e| e.to_string())
}

// ---------------------------------------------------------------------------
// Engine lifecycle & snapshot
// ---------------------------------------------------------------------------

#[no_mangle]
pub extern "C" fn gs_engine_create(os_locale: *const c_char) -> *mut GsEngine {
    let res = catch_unwind(AssertUnwindSafe(|| {
        let locale = cstr_to_opt_string(os_locale);
        let engine = Box::new(GsEngine {
            state: Mutex::new(CoreState::new(locale)),
        });
        Box::into_raw(engine)
    }));
    res.unwrap_or(std::ptr::null_mut())
}

#[no_mangle]
pub unsafe extern "C" fn gs_engine_destroy(engine: *mut GsEngine) {
    if !engine.is_null() {
        let _ = catch_unwind(AssertUnwindSafe(|| {
            local_llm::unload_local_llm_nonblocking();
            let _ = Box::from_raw(engine);
        }));
    }
}

#[no_mangle]
pub extern "C" fn gs_engine_snapshot_json(engine: *mut GsEngine) -> *mut c_char {
    let res = catch_unwind(AssertUnwindSafe(|| {
        if let Ok(mut st) = lock_state(engine) {
            st.refresh_ai_installed_cache();
        }
        match snapshot_value_for(engine) {
            Ok(snap) => ok_json(json!({ "snapshot": snap })),
            Err(e) => err_json(e),
        }
    }));
    res.unwrap_or_else(|_| err_json("Onverwachte fout bij lezen van app-status."))
}

// ---------------------------------------------------------------------------
// Unified JSON Command Dispatcher
// ---------------------------------------------------------------------------

#[derive(Deserialize)]
struct DispatchEnvelope {
    cmd: String,
    #[serde(default)]
    payload: Value,
}

fn parse_step_kind(s: &str) -> Option<StepKind> {
    serde_json::from_value::<StepKind>(Value::String(s.to_string())).ok()
}

fn parse_crop_mode(v: &Value) -> Option<CropMode> {
    serde_json::from_value::<CropMode>(v.clone()).ok()
}

fn parse_preset(s: &str) -> BuiltInModelPreset {
    match s {
        "Qwen05B" | "Fast05B" => BuiltInModelPreset::Qwen05B,
        "Qwen3B" | "Best3B" => BuiltInModelPreset::Qwen3B,
        _ => BuiltInModelPreset::Qwen15B,
    }
}

fn save_step_image_bytes(
    project_dir: &Path,
    step_id: &str,
    raw_bytes: &[u8],
) -> Result<(String, u32, u32), String> {
    let img = image::load_from_memory(raw_bytes)
        .map_err(|_| {
            "Kan dit afbeeldingsbestand niet lezen (gebruik PNG, JPG, WebP of BMP).".to_string()
        })?
        .to_rgba8();
    let (w, h) = img.dimensions();
    let shots_dir = project_dir.join("screenshots");
    fs::create_dir_all(&shots_dir).map_err(|e| format!("Kan screenshots-map niet maken: {e}"))?;
    let fname = format!(
        "step_{}_{}.png",
        &step_id[..8.min(step_id.len())],
        chrono::Local::now().timestamp_millis()
    );
    let out_path = shots_dir.join(&fname);
    // Fast path: if bytes are already a valid PNG, write directly without re-encoding!
    if raw_bytes.len() > 8 && &raw_bytes[..8] == b"\x89PNG\r\n\x1a\n" {
        fs::write(&out_path, raw_bytes).map_err(|e| format!("Kon PNG niet schrijven: {e}"))?;
    } else {
        let mut png_bytes = Vec::with_capacity((w * h) as usize / 2);
        let enc = PngEncoder::new_with_quality(
            &mut png_bytes,
            CompressionType::Fast,
            PngFilterType::Sub,
        );
        enc.write_image(img.as_raw(), w, h, image::ExtendedColorType::Rgba8)
            .map_err(|e| format!("Kon PNG niet opslaan: {e}"))?;
        fs::write(&out_path, &png_bytes).map_err(|e| format!("Kon PNG niet schrijven: {e}"))?;
    }
    Ok((format!("screenshots/{fname}"), w, h))
}

#[no_mangle]
pub extern "C" fn gs_engine_dispatch_json(
    engine: *mut GsEngine,
    cmd_json: *const c_char,
) -> *mut c_char {
    let res = catch_unwind(AssertUnwindSafe(|| {
        let Some(raw) = cstr_to_opt_string(cmd_json) else {
            return err_json("Lege opdracht ontvangen.");
        };
        let env: DispatchEnvelope = match serde_json::from_str(&raw) {
            Ok(e) => e,
            Err(e) => return err_json(format!("Ongeldige opdracht-JSON: {e}")),
        };
        match handle_dispatch(engine, &env.cmd, &env.payload) {
            Ok((message, extra)) => match snapshot_value_for(engine) {
                Ok(snap) => ok_json(json!({
                    "snapshot": snap,
                    "message": message,
                    "extra": extra
                })),
                Err(e) => err_json(e),
            },
            Err(e) => err_json(e),
        }
    }));
    res.unwrap_or_else(|_| err_json("Onverwachte fout tijdens uitvoeren van opdracht."))
}

fn handle_dispatch(
    engine: *mut GsEngine,
    cmd: &str,
    p: &Value,
) -> Result<(Option<String>, Value), String> {
    match cmd {
        "set_os_locale" => {
            let mut st = lock_state(engine)?;
            st.os_locale = p["locale"].as_str().map(str::to_string);
            Ok((None, Value::Null))
        }
        "refresh_library" => {
            let fresh = library::list_library();
            let mut st = lock_state(engine)?;
            st.library_cache = fresh;
            Ok((None, Value::Null))
        }
        "create_new_guide" => {
            let mut st = lock_state(engine)?;
            let title = p["title"].as_str().unwrap_or("Nieuwe handleiding");
            let (proj, dir) = library::create_new_guide(title, st.settings.branding.clone())?;
            st.project = proj;
            st.project_dir = dir;
            st.selected_step_id = None;
            st.undo_stack.clear();
            st.redo_stack.clear();
            st.last_undo_coalesce = None;
            st.invalidate_raw_cache_all();
            st.refresh_library_cache();
            Ok((Some("Nieuwe handleiding aangemaakt.".to_string()), Value::Null))
        }
        "open_library_guide" => {
            let dir_name = p["dir_name"]
                .as_str()
                .ok_or_else(|| "dir_name ontbreekt.".to_string())?;
            let (mut proj, dir) = library::load_guide_by_dir_name(dir_name)?;
            let mut st = lock_state(engine)?;
            proj.branding = st.settings.branding.clone();
            st.project = proj;
            st.project_dir = dir;
            st.selected_step_id = st.project.steps.first().map(|s| s.id.clone());
            st.undo_stack.clear();
            st.redo_stack.clear();
            st.last_undo_coalesce = None;
            st.invalidate_raw_cache_all();
            Ok((None, Value::Null))
        }
        "duplicate_library_guide" => {
            let dir_name = p["dir_name"]
                .as_str()
                .ok_or_else(|| "dir_name ontbreekt.".to_string())?;
            let (proj, dir) = library::duplicate_guide(dir_name)?;
            let mut st = lock_state(engine)?;
            st.project = proj;
            st.project_dir = dir;
            st.selected_step_id = st.project.steps.first().map(|s| s.id.clone());
            st.undo_stack.clear();
            st.redo_stack.clear();
            st.last_undo_coalesce = None;
            st.invalidate_raw_cache_all();
            st.refresh_library_cache();
            Ok((Some("Handleiding gedupliceerd.".to_string()), Value::Null))
        }
        "delete_library_guide" => {
            let dir_name = p["dir_name"]
                .as_str()
                .ok_or_else(|| "dir_name ontbreekt.".to_string())?;
            let deleting_current = {
                let st = lock_state(engine)?;
                st.project_dir
                    .file_name()
                    .and_then(|n| n.to_str())
                    .map(|n| n == dir_name)
                    .unwrap_or(false)
            };
            library::delete_guide(dir_name)?;
            let fresh_lib = library::list_library();
            let mut st = lock_state(engine)?;
            st.library_cache = fresh_lib.clone();
            if deleting_current {
                if let Some(first) = fresh_lib.first() {
                    if let Ok((proj, dir)) = library::load_guide_by_dir_name(&first.dir_name) {
                        st.project = proj;
                        st.project_dir = dir;
                        st.selected_step_id = st.project.steps.first().map(|s| s.id.clone());
                    }
                } else if let Ok((proj, dir)) =
                    library::create_new_guide("Nieuwe handleiding", st.settings.branding.clone())
                {
                    st.project = proj;
                    st.project_dir = dir;
                    st.selected_step_id = None;
                    st.refresh_library_cache();
                }
                st.undo_stack.clear();
                st.redo_stack.clear();
                st.last_undo_coalesce = None;
                st.invalidate_raw_cache_all();
            }
            Ok((Some("Handleiding verwijderd.".to_string()), Value::Null))
        }
        "load_demo_guide" => {
            let mut st = lock_state(engine)?;
            let dir = library::library_root_dir().join(format!(
                "voorbeeld_handleiding_{}",
                chrono::Local::now().format("%Y%m%d_%H%M%S")
            ));
            let proj = sample::create_demo_project(&dir, st.settings.branding.clone())?;
            st.project = proj;
            st.project_dir = dir;
            st.selected_step_id = st.project.steps.first().map(|s| s.id.clone());
            st.undo_stack.clear();
            st.redo_stack.clear();
            st.last_undo_coalesce = None;
            st.invalidate_raw_cache_all();
            st.refresh_library_cache();
            Ok((Some("Voorbeeldhandleiding geopend.".to_string()), Value::Null))
        }
        "select_step" => {
            let mut st = lock_state(engine)?;
            st.selected_step_id = p["step_id"].as_str().map(str::to_string);
            Ok((None, Value::Null))
        }
        "update_project_meta" => {
            let mut st = lock_state(engine)?;
            let prev = st.project.clone();
            let mut changed = false;
            if let Some(v) = p["title"].as_str() {
                if st.project.title != v {
                    st.project.title = v.to_string();
                    changed = true;
                }
            }
            if let Some(v) = p["subtitle"].as_str() {
                if st.project.subtitle != v {
                    st.project.subtitle = v.to_string();
                    changed = true;
                }
            }
            if let Some(v) = p["introduction"].as_str() {
                if st.project.introduction != v {
                    st.project.introduction = v.to_string();
                    changed = true;
                }
            }
            if let Some(v) = p["ai_context"].as_str() {
                if st.project.ai_context != v {
                    st.project.ai_context = v.to_string();
                    changed = true;
                }
            }
            if changed {
                st.push_undo_coalesced("project_meta", prev);
                st.save_project();
            }
            Ok((None, Value::Null))
        }
        "update_step" => {
            let step_id = p["step_id"]
                .as_str()
                .ok_or_else(|| "step_id ontbreekt.".to_string())?;
            let mut st = lock_state(engine)?;
            let Some(idx) = st.project.steps.iter().position(|s| s.id == step_id) else {
                return Err("Dia niet gevonden.".to_string());
            };
            let prev = st.project.clone();
            let step = &mut st.project.steps[idx];
            let mut changed = false;
            let mut text_only_change = true;

            if let Some(v) = p["title"].as_str() {
                if step.title != v {
                    step.title = v.to_string();
                    changed = true;
                }
            }
            if let Some(v) = p["description"].as_str() {
                if step.description != v {
                    step.description = v.to_string();
                    changed = true;
                }
            }
            if let Some(v) = p["tip"].as_str() {
                if step.tip != v {
                    step.tip = v.to_string();
                    changed = true;
                }
            }
            if let Some(v) = p["kind"].as_str().and_then(parse_step_kind) {
                if step.kind != v {
                    step.kind = v;
                    changed = true;
                    text_only_change = false;
                }
            }
            if p["clear_click_pos"].as_bool() == Some(true) {
                if step.click_pos.is_some() {
                    step.click_pos = None;
                    step.show_click_indicator = false;
                    changed = true;
                    text_only_change = false;
                }
            } else if let Some(arr) = p["click_pos"].as_array() {
                if arr.len() == 2 {
                    if let (Some(x), Some(y)) = (arr[0].as_f64(), arr[1].as_f64()) {
                        let new_cp =
                            Some(((x as f32).clamp(0.0, 1.0), (y as f32).clamp(0.0, 1.0)));
                        if step.click_pos != new_cp {
                            step.click_pos = new_cp;
                            changed = true;
                            text_only_change = false;
                        }
                    }
                }
            }
            if let Some(v) = p["show_click_indicator"].as_bool() {
                if step.show_click_indicator != v {
                    step.show_click_indicator = v;
                    changed = true;
                    text_only_change = false;
                }
            }
            if let Some(v) = p["show_field_highlight"].as_bool() {
                if step.show_field_highlight != Some(v) {
                    step.show_field_highlight = Some(v);
                    changed = true;
                    text_only_change = false;
                }
            }
            if let Some(cm) = parse_crop_mode(&p["crop_mode"]) {
                if step.crop_mode != cm {
                    step.crop_mode = cm;
                    changed = true;
                    text_only_change = false;
                }
            }
            if let Some(z) = p["zoom_level"].as_f64() {
                let zf = (z as f32).clamp(1.0, 5.0);
                if (step.zoom_level - zf).abs() > 0.001 {
                    step.zoom_level = zf;
                    changed = true;
                    text_only_change = false;
                }
            }
            if let Some(d) = p["duration_secs"].as_f64() {
                let df = (d as f32).clamp(1.5, 15.0);
                if (step.duration_secs - df).abs() > 0.01 {
                    step.duration_secs = df;
                    changed = true;
                    text_only_change = false;
                }
            }
            if let Some(er_val) = p.get("element_rect") {
                if er_val.is_null() {
                    if step.ui_info.element_rect.is_some() {
                        step.ui_info.element_rect = None;
                        changed = true;
                        text_only_change = false;
                    }
                } else if let Ok(r) = serde_json::from_value::<NormRect>(er_val.clone()) {
                    step.ui_info.element_rect = Some(r);
                    changed = true;
                    text_only_change = false;
                }
            }
            if let Some(blurs_val) = p.get("blur_rects") {
                if let Ok(rects) = serde_json::from_value::<Vec<NormRect>>(blurs_val.clone()) {
                    step.blur_rects = rects;
                    changed = true;
                    text_only_change = false;
                }
            }
            if let Some(v) = p["typed_text"].as_str() {
                let opt = if v.is_empty() {
                    None
                } else {
                    Some(v.to_string())
                };
                if step.typed_text != opt {
                    step.typed_text = opt;
                    changed = true;
                }
            }

            if changed {
                if text_only_change {
                    st.push_undo_coalesced(&format!("step_text:{step_id}"), prev);
                } else {
                    st.last_undo_coalesce = None;
                    st.undo_stack.push(prev);
                    if st.undo_stack.len() > MAX_UNDO_HISTORY {
                        st.undo_stack.remove(0);
                    }
                    st.redo_stack.clear();
                }
                st.save_project();
            }
            Ok((None, Value::Null))
        }
        "dismiss_step_warning" => {
            let step_id = p["step_id"]
                .as_str()
                .ok_or_else(|| "step_id ontbreekt.".to_string())?;
            let mut st = lock_state(engine)?;
            if let Some(pos) = st.project.steps.iter().position(|s| s.id == step_id) {
                st.push_undo();
                st.project.steps[pos].flagged_misclick = false;
                st.project.steps[pos].check_note.clear();
                st.save_project();
            }
            Ok((None, Value::Null))
        }
        "add_note_step" => {
            let mut st = lock_state(engine)?;
            st.push_undo();
            let note = Step::new_manual(
                p["title"].as_str().unwrap_or("Notitie"),
                p["description"].as_str().unwrap_or(""),
            );
            let new_id = note.id.clone();
            if let Some(after_id) = p["after_step_id"].as_str().filter(|s| !s.is_empty()) {
                if let Some(pos) = st.project.steps.iter().position(|s| s.id == after_id) {
                    st.project.steps.insert(pos + 1, note);
                } else {
                    st.project.steps.push(note);
                }
            } else {
                st.project.steps.push(note);
            }
            st.selected_step_id = Some(new_id.clone());
            st.save_project();
            Ok((None, json!({ "step_id": new_id })))
        }
        "duplicate_step" => {
            let step_id = p["step_id"]
                .as_str()
                .ok_or_else(|| "step_id ontbreekt.".to_string())?;
            let mut st = lock_state(engine)?;
            let Some(pos) = st.project.steps.iter().position(|s| s.id == step_id) else {
                return Err("Dia niet gevonden.".to_string());
            };
            st.push_undo();
            let mut copy = st.project.steps[pos].clone();
            copy.id = uuid::Uuid::new_v4().to_string();
            let new_id = copy.id.clone();
            st.project.steps.insert(pos + 1, copy);
            st.selected_step_id = Some(new_id.clone());
            st.save_project();
            Ok((None, json!({ "step_id": new_id })))
        }
        "delete_step" => {
            let step_id = p["step_id"]
                .as_str()
                .ok_or_else(|| "step_id ontbreekt.".to_string())?;
            let mut st = lock_state(engine)?;
            let Some(pos) = st.project.steps.iter().position(|s| s.id == step_id) else {
                return Err("Dia niet gevonden.".to_string());
            };
            st.push_undo();
            st.project.steps.remove(pos);
            st.selected_step_id = st
                .project
                .steps
                .get(pos.min(st.project.steps.len().saturating_sub(1)))
                .map(|s| s.id.clone());
            st.save_project();
            Ok((None, Value::Null))
        }
        "reorder_steps" => {
            let from = p["from_index"].as_u64().ok_or("from_index ontbreekt")? as usize;
            let to = p["to_index"].as_u64().ok_or("to_index ontbreekt")? as usize;
            let mut st = lock_state(engine)?;
            if from < st.project.steps.len() && to < st.project.steps.len() && from != to {
                st.push_undo();
                let item = st.project.steps.remove(from);
                st.project.steps.insert(to, item);
                st.save_project();
            }
            Ok((None, Value::Null))
        }
        "undo" => {
            let mut st = lock_state(engine)?;
            if let Some(prev) = st.undo_stack.pop() {
                st.last_undo_coalesce = None;
                let cur = std::mem::replace(&mut st.project, prev);
                st.redo_stack.push(cur);
                st.ensure_selected_valid();
                st.save_project();
            }
            Ok((None, Value::Null))
        }
        "redo" => {
            let mut st = lock_state(engine)?;
            if let Some(next) = st.redo_stack.pop() {
                st.last_undo_coalesce = None;
                let cur = std::mem::replace(&mut st.project, next);
                st.undo_stack.push(cur);
                st.ensure_selected_valid();
                st.save_project();
            }
            Ok((None, Value::Null))
        }
        "save_now" => {
            let mut st = lock_state(engine)?;
            st.save_project();
            Ok((Some("Opgeslagen.".to_string()), Value::Null))
        }
        "replace_step_image_path" => {
            let step_id = p["step_id"].as_str().ok_or("step_id ontbreekt")?;
            let path_str = p["path"].as_str().ok_or("path ontbreekt")?;
            let bytes = fs::read(path_str)
                .map_err(|_| "Kon het gekozen afbeeldingsbestand niet openen.".to_string())?;
            apply_step_image_bytes(engine, step_id, &bytes)?;
            Ok((Some("Afbeelding bijgewerkt.".to_string()), Value::Null))
        }
        "replace_step_image_base64" => {
            let step_id = p["step_id"].as_str().ok_or("step_id ontbreekt")?;
            let b64 = p["png_base64"].as_str().ok_or("png_base64 ontbreekt")?;
            let bytes = base64::engine::general_purpose::STANDARD
                .decode(b64)
                .map_err(|_| "Ongeldige base64-afbeelding.".to_string())?;
            apply_step_image_bytes(engine, step_id, &bytes)?;
            Ok((Some("Afbeelding geplakt op deze dia.".to_string()), Value::Null))
        }
        "append_recorded_step" => {
            let mut st = lock_state(engine)?;
            st.push_undo();
            let kind = p["kind"]
                .as_str()
                .and_then(parse_step_kind)
                .unwrap_or(StepKind::LeftClick);
            let mut ui_info = UiElementInfo::default();
            if let Some(s) = p["app_name"].as_str() {
                ui_info.app_name = s.to_string();
            }
            if let Some(s) = p["window_title"].as_str() {
                ui_info.window_title = s.to_string();
            }
            if let Some(s) = p["element_name"].as_str() {
                ui_info.name = s.to_string();
            }
            if let Some(s) = p["control_type"].as_str() {
                ui_info.control_type = s.to_string();
            }
            if let Ok(er) = serde_json::from_value::<NormRect>(p["element_rect"].clone()) {
                ui_info.element_rect = Some(er);
            }
            if let Ok(wr) = serde_json::from_value::<NormRect>(p["window_rect"].clone()) {
                ui_info.window_rect = Some(wr);
            }

            let typed_text = p["typed_text"].as_str().map(str::to_string);
            let clipboard_text = p["clipboard_text"].as_str().map(str::to_string);
            let mask_typed = p["is_password"].as_bool().unwrap_or(false);
            ui_info.is_password = mask_typed;

            let (auto_title, auto_desc) = if kind == StepKind::Shortcut {
                Step::build_shortcut_text_nl(
                    typed_text.as_deref().unwrap_or(""),
                    &ui_info,
                    clipboard_text.as_deref(),
                    mask_typed,
                )
            } else {
                Step::build_auto_text_nl(kind, &ui_info, typed_text.as_deref(), mask_typed)
            };
            let title = p["title"]
                .as_str()
                .filter(|s| !s.trim().is_empty())
                .map(str::to_string)
                .unwrap_or(auto_title);
            let description = p["description"]
                .as_str()
                .filter(|s| !s.trim().is_empty())
                .map(str::to_string)
                .unwrap_or(auto_desc);

            let mut step = Step::new_manual(title, description);
            step.kind = kind;
            step.ui_info = ui_info;
            step.typed_text = typed_text;
            step.clipboard_text = clipboard_text;
            step.mask_typed_text = mask_typed;
            step.crop_mode = st.settings.default_crop_mode;
            step.zoom_level = 1.55;
            step.show_click_indicator = matches!(
                kind,
                StepKind::LeftClick | StepKind::RightClick | StepKind::DoubleClick
            );
            step.show_field_highlight = Some(kind == StepKind::TypeText);

            if let Some(arr) = p["click_pos"].as_array() {
                if arr.len() == 2 {
                    if let (Some(x), Some(y)) = (arr[0].as_f64(), arr[1].as_f64()) {
                        step.click_pos =
                            Some(((x as f32).clamp(0.0, 1.0), (y as f32).clamp(0.0, 1.0)));
                    }
                }
            }

            if let Some(b64) = p["image_png_base64"].as_str() {
                if let Ok(bytes) = base64::engine::general_purpose::STANDARD.decode(b64) {
                    if let Ok((rel, w, h)) = save_step_image_bytes(&st.project_dir, &step.id, &bytes)
                    {
                        step.screenshot_file = Some(rel);
                        step.image_width = w;
                        step.image_height = h;
                    }
                }
            }

            let step_id = step.id.clone();
            let title_out = step.title.clone();
            st.project.steps.push(step);
            st.selected_step_id = Some(step_id.clone());
            st.save_project();
            Ok((None, json!({ "step_id": step_id, "title": title_out })))
        }
        "upgrade_last_double_click" => {
            let mut st = lock_state(engine)?;
            if st
                .project
                .steps
                .last()
                .is_some_and(|l| l.kind == StepKind::LeftClick)
            {
                st.push_undo();
                if let Some(last) = st.project.steps.last_mut() {
                    last.kind = StepKind::DoubleClick;
                    let (t, d) = Step::build_auto_text_nl(
                        StepKind::DoubleClick,
                        &last.ui_info,
                        last.typed_text.as_deref(),
                        last.mask_typed_text,
                    );
                    last.title = t;
                    last.description = d;
                }
                st.save_project();
            }
            Ok((None, Value::Null))
        }
        "upgrade_last_typed_text" => {
            let mut st = lock_state(engine)?;
            let typed = p["typed_text"].as_str().unwrap_or("").to_string();
            let is_pwd = p["is_password"].as_bool().unwrap_or(false);
            let dir = st.project_dir.clone();

            let can_upgrade_last = st
                .project
                .steps
                .last()
                .is_some_and(|l| l.kind == StepKind::LeftClick);

            st.push_undo();
            if can_upgrade_last {
                if let Some(last) = st.project.steps.last_mut() {
                    last.kind = StepKind::TypeText;
                    last.typed_text = Some(typed.clone());
                    last.mask_typed_text = is_pwd;
                    last.ui_info.is_password = is_pwd;
                    last.show_click_indicator = false;
                    last.show_field_highlight = Some(true);
                    let (t, d) = Step::build_auto_text_nl(
                        StepKind::TypeText,
                        &last.ui_info,
                        Some(&typed),
                        is_pwd,
                    );
                    last.title = t;
                    last.description = d;
                    if let Some(b64) = p["image_png_base64"].as_str() {
                        if let Ok(bytes) = base64::engine::general_purpose::STANDARD.decode(b64) {
                            if let Ok((rel, w, h)) = save_step_image_bytes(&dir, &last.id, &bytes) {
                                last.screenshot_file = Some(rel);
                                last.image_width = w;
                                last.image_height = h;
                            }
                        }
                    }
                }
            } else {
                // Append a clean standalone TypeText step instead of clobbering a prior TypeText/Shortcut!
                let mut ui_info = UiElementInfo::default();
                if let Some(s) = p["app_name"].as_str() {
                    ui_info.app_name = s.to_string();
                }
                ui_info.is_password = is_pwd;
                let (t, d) =
                    Step::build_auto_text_nl(StepKind::TypeText, &ui_info, Some(&typed), is_pwd);
                let mut step = Step::new_manual(t, d);
                step.kind = StepKind::TypeText;
                step.ui_info = ui_info;
                step.typed_text = Some(typed);
                step.mask_typed_text = is_pwd;
                step.crop_mode = st.settings.default_crop_mode;
                step.zoom_level = 1.55;
                step.show_click_indicator = false;
                step.show_field_highlight = Some(true);
                if let Some(b64) = p["image_png_base64"].as_str() {
                    if let Ok(bytes) = base64::engine::general_purpose::STANDARD.decode(b64) {
                        if let Ok((rel, w, h)) = save_step_image_bytes(&dir, &step.id, &bytes) {
                            step.screenshot_file = Some(rel);
                            step.image_width = w;
                            step.image_height = h;
                        }
                    }
                }
                let sid = step.id.clone();
                st.project.steps.push(step);
                st.selected_step_id = Some(sid);
            }
            st.save_project();
            Ok((None, Value::Null))
        }
        "update_settings" => {
            let mut st = lock_state(engine)?;
            if let Some(lang) = p["language"].as_str() {
                st.settings.language = i18n::normalize_language_pref(lang).to_string();
            }
            if let Some(dm) = p["dark_mode"].as_bool() {
                st.settings.dark_mode = dm;
            }
            if let Some(cs) = p["capture_shortcuts"].as_bool() {
                st.settings.capture_shortcuts = cs;
            }
            if let Some(ac) = p["auto_check_updates"].as_bool() {
                st.settings.auto_check_updates = ac;
            }
            if let Some(cm) = parse_crop_mode(&p["default_crop_mode"]) {
                st.settings.default_crop_mode = cm;
            }
            if let Ok(q) = serde_json::from_value::<Mp4Quality>(p["mp4_quality"].clone()) {
                st.settings.mp4_quality = q;
            }
            if let Ok(vp) = serde_json::from_value::<VideoPace>(p["video_pace"].clone()) {
                st.settings.video_pace = vp;
            }
            if let Some(preset_str) = p["builtin_preset"].as_str() {
                st.settings.ai.builtin_preset = parse_preset(preset_str);
            }
            if let Some(tone) = p["ai_tone"].as_str() {
                st.settings.ai.tone = tone.to_string();
            }
            if let Some(ci) = p["custom_instructions"].as_str() {
                st.settings.ai.custom_instructions = ci.to_string();
            }
            let active_pid = st.settings.active_profile_id.clone();
            if let Some(company) = p["company_name"].as_str() {
                if let Some(prof) = st.settings.profile_by_id_mut(&active_pid) {
                    prof.branding.company_name = company.to_string();
                }
            }
            if let Some(font) = p["font_name"].as_str() {
                if let Some(prof) = st.settings.profile_by_id_mut(&active_pid) {
                    prof.branding.font_name = font.to_string();
                }
            }
            if let Some(sn) = p["show_step_numbers"].as_bool() {
                if let Some(prof) = st.settings.profile_by_id_mut(&active_pid) {
                    prof.branding.show_step_numbers = sn;
                }
            }
            if let Some(arr) = p["accent_color"].as_array() {
                if arr.len() == 3 {
                    let c = [
                        arr[0].as_u64().unwrap_or(37) as u8,
                        arr[1].as_u64().unwrap_or(99) as u8,
                        arr[2].as_u64().unwrap_or(235) as u8,
                    ];
                    if let Some(prof) = st.settings.profile_by_id_mut(&active_pid) {
                        prof.branding.accent_color = c;
                    }
                }
            }
            if let Some(prof_name) = p["profile_name"].as_str() {
                let trimmed = prof_name.trim();
                if !trimmed.is_empty() {
                    if let Some(prof) = st.settings.profile_by_id_mut(&active_pid) {
                        prof.name = trimmed.to_string();
                    }
                }
            }
            st.settings.ensure_profiles_consistent();
            st.project.branding = st.settings.branding.clone();
            st.settings.save()?;
            Ok((Some("Instellingen opgeslagen.".to_string()), Value::Null))
        }
        "create_profile" => {
            let mut st = lock_state(engine)?;
            let name = p["name"]
                .as_str()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or("Nieuw sjabloon")
                .to_string();
            let id = format!("prof_{}", &uuid::Uuid::new_v4().to_string()[..8]);
            let mut branding = st.settings.branding.clone();
            branding.logo_path = None;
            branding.logo_source_name = None;
            branding.docx_template_path = None;
            branding.docx_source_name = None;
            branding.pptx_template_path = None;
            branding.pptx_source_name = None;
            st.settings.profiles.push(StyleProfile {
                id: id.clone(),
                name,
                branding,
            });
            st.settings.active_profile_id = id;
            st.settings.ensure_profiles_consistent();
            st.project.branding = st.settings.branding.clone();
            st.settings.save()?;
            Ok((Some("Nieuw sjabloon aangemaakt.".to_string()), Value::Null))
        }
        "select_profile" => {
            let id = p["profile_id"].as_str().ok_or("profile_id ontbreekt")?;
            let mut st = lock_state(engine)?;
            if st.settings.profile_by_id(id).is_some() {
                st.settings.active_profile_id = id.to_string();
                st.settings.ensure_profiles_consistent();
                st.project.branding = st.settings.branding.clone();
                st.settings.save()?;
            }
            Ok((None, Value::Null))
        }
        "delete_profile" => {
            let id = p["profile_id"].as_str().ok_or("profile_id ontbreekt")?;
            let mut st = lock_state(engine)?;
            if st.settings.profiles.len() <= 1 {
                return Err("Je hebt altijd minstens één sjabloon nodig.".to_string());
            }
            if let Some(pos) = st.settings.profiles.iter().position(|pr| pr.id == id) {
                let removed = st.settings.profiles.remove(pos);
                brand_import::delete_profile_assets(&removed.id, &removed.branding);
                st.settings.ensure_profiles_consistent();
                st.project.branding = st.settings.branding.clone();
                st.settings.save()?;
            }
            Ok((Some("Sjabloon verwijderd.".to_string()), Value::Null))
        }
        "import_brand_file" => {
            let path = p["path"].as_str().ok_or("path ontbreekt")?;
            let mut st = lock_state(engine)?;
            let pid = p["profile_id"]
                .as_str()
                .map(str::to_string)
                .unwrap_or_else(|| st.settings.active_profile_id.clone());
            let mut branding = st
                .settings
                .profile_by_id(&pid)
                .map(|pr| pr.branding.clone())
                .unwrap_or_else(|| st.settings.branding.clone());
            let summary = brand_import::import_brand_from_file_for_profile(
                Path::new(path),
                &pid,
                &mut branding,
            )?;
            if let Some(prof) = st.settings.profile_by_id_mut(&pid) {
                prof.branding = branding;
            }
            st.settings.ensure_profiles_consistent();
            st.project.branding = st.settings.branding.clone();
            st.settings.save()?;
            Ok((Some(summary.summary), Value::Null))
        }
        "clear_brand" => {
            let target = p["target"].as_str().unwrap_or("all");
            let mut st = lock_state(engine)?;
            let pid = p["profile_id"]
                .as_str()
                .map(str::to_string)
                .unwrap_or_else(|| st.settings.active_profile_id.clone());
            if let Some(prof) = st.settings.profile_by_id_mut(&pid) {
                brand_import::clear_brand_target_for_profile(&mut prof.branding, &pid, target);
            }
            st.settings.ensure_profiles_consistent();
            st.project.branding = st.settings.branding.clone();
            st.settings.save()?;
            Ok((Some("Sjabloon bijgewerkt.".to_string()), Value::Null))
        }
        "export_settings_bundle" => {
            let out = p["output_path"].as_str().ok_or("output_path ontbreekt")?;
            let st = lock_state(engine)?;
            let summary = settings_bundle::export_settings_bundle(&st.settings, Path::new(out))?;
            let assets = summary.logos_count
                + summary.word_templates_count
                + summary.pptx_templates_count;
            Ok((
                Some(format!(
                    "Instellingen opgeslagen ({} sjabloon(en), {} bestand(en)).",
                    summary.profiles_count, assets
                )),
                Value::Null,
            ))
        }
        "import_settings_bundle" => {
            let inp = p["input_path"].as_str().ok_or("input_path ontbreekt")?;
            let (new_settings, summary) = settings_bundle::import_settings_bundle(Path::new(inp))?;
            let mut st = lock_state(engine)?;
            st.settings = new_settings;
            st.settings.ensure_profiles_consistent();
            st.project.branding = st.settings.branding.clone();
            st.settings.save()?;
            Ok((
                Some(format!(
                    "{} sjabloon(en) geïmporteerd.",
                    summary.profiles_count
                )),
                Value::Null,
            ))
        }
        "export_manual_bundle" => {
            let out = p["output_path"].as_str().ok_or("output_path ontbreekt")?;
            let st = lock_state(engine)?;
            let summary =
                manual_bundle::export_manual_bundle(&st.project, &st.project_dir, Path::new(out))?;
            Ok((
                Some(format!(
                    "Handleiding opgeslagen ({} dia's, {} afbeeldingen) — werkt op Mac én Windows.",
                    summary.steps_count, summary.screenshots_count
                )),
                Value::Null,
            ))
        }
        "import_manual_bundle" => {
            let inp = p["input_path"].as_str().ok_or("input_path ontbreekt")?;
            let branding = lock_state(engine)?.settings.branding.clone();
            let (proj, dir, summary) =
                manual_bundle::import_manual_bundle(Path::new(inp), branding)?;
            let mut st = lock_state(engine)?;
            st.project = proj;
            st.project_dir = dir;
            st.selected_step_id = st.project.steps.first().map(|s| s.id.clone());
            st.undo_stack.clear();
            st.redo_stack.clear();
            st.last_undo_coalesce = None;
            st.invalidate_raw_cache_all();
            st.refresh_library_cache();
            Ok((
                Some(format!(
                    "'{}' geïmporteerd ({} dia's) — klaar om verder te bewerken!",
                    summary.title, summary.steps_count
                )),
                Value::Null,
            ))
        }
        "open_external_file" => {
            let path_str = p["path"].as_str().ok_or("path ontbreekt")?;
            let append_as_new = p["append_as_new"].as_bool().unwrap_or(false);
            let lower = path_str.to_ascii_lowercase();
            if lower.ends_with(".guideslide") {
                return handle_dispatch(
                    engine,
                    "import_manual_bundle",
                    &json!({ "input_path": path_str }),
                );
            } else if lower.ends_with(".gsconfig") {
                return handle_dispatch(
                    engine,
                    "import_settings_bundle",
                    &json!({ "input_path": path_str }),
                );
            } else if lower.ends_with(".png")
                || lower.ends_with(".jpg")
                || lower.ends_with(".jpeg")
                || lower.ends_with(".webp")
                || lower.ends_with(".bmp")
            {
                let step_id = if append_as_new {
                    None
                } else {
                    lock_state(engine)?.selected_step_id.clone()
                };
                if let Some(sid) = step_id {
                    return handle_dispatch(
                        engine,
                        "replace_step_image_path",
                        &json!({ "step_id": sid, "path": path_str }),
                    );
                } else {
                    let mut st = lock_state(engine)?;
                    let bytes = fs::read(path_str)
                        .map_err(|_| "Kon afbeelding niet openen.".to_string())?;
                    st.push_undo();
                    let mut note = Step::new_manual("Afbeelding", "");
                    let (rel, w, h) = save_step_image_bytes(&st.project_dir, &note.id, &bytes)?;
                    note.screenshot_file = Some(rel);
                    note.image_width = w;
                    note.image_height = h;
                    let sid = note.id.clone();
                    st.project.steps.push(note);
                    st.selected_step_id = Some(sid);
                    st.save_project();
                    return Ok((
                        Some("Afbeelding toegevoegd als nieuwe dia.".to_string()),
                        Value::Null,
                    ));
                }
            }
            Err(
                "Onbekend bestandstype. Sleep een .guideslide, .gsconfig of afbeelding in het venster."
                    .to_string(),
            )
        }
        "delete_builtin_ai" => {
            let preset = parse_preset(p["preset"].as_str().unwrap_or("Qwen15B"));
            ai::delete_builtin_ai(preset)?;
            if let Ok(mut st) = lock_state(engine) {
                st.refresh_ai_installed_cache();
            }
            Ok((Some("Taalbestand verwijderd.".to_string()), Value::Null))
        }
        "list_project_screenshot_paths" => {
            let st = lock_state(engine)?;
            let items: Vec<Value> = st
                .project
                .steps
                .iter()
                .enumerate()
                .map(|(i, s)| {
                    let abs = Project::resolve_screenshot_path(&st.project_dir, s)
                        .map(|p| p.to_string_lossy().to_string());
                    json!({
                        "index": i,
                        "step_id": s.id,
                        "path": abs,
                        "kind": s.kind,
                        "click_pos": s.click_pos,
                        "element_rect": s.ui_info.element_rect,
                        "blur_rects": s.blur_rects,
                        "typed_text": s.typed_text,
                        "app_name": s.ui_info.app_name,
                        "element_name": s.ui_info.name,
                    })
                })
                .collect();
            Ok((None, json!({ "steps": items })))
        }
        _ => Err(format!("Onbekende opdracht: {cmd}")),
    }
}

fn apply_step_image_bytes(
    engine: *mut GsEngine,
    step_id: &str,
    raw_bytes: &[u8],
) -> Result<(), String> {
    let mut st = lock_state(engine)?;
    let Some(idx) = st.project.steps.iter().position(|s| s.id == step_id) else {
        return Err("Dia niet gevonden.".to_string());
    };
    let (rel, w, h) = save_step_image_bytes(&st.project_dir, step_id, raw_bytes)?;
    st.push_undo();
    let step = &mut st.project.steps[idx];
    step.screenshot_file = Some(rel);
    step.image_width = w;
    step.image_height = h;
    step.blur_rects.clear();
    st.invalidate_raw_cache_all();
    st.save_project();
    Ok(())
}

/// Direct raw-bytes image replacement (avoids Base64 + JSON overhead for pasted/dropped/recorded images).
#[no_mangle]
pub unsafe extern "C" fn gs_engine_replace_step_image_raw(
    engine: *mut GsEngine,
    step_id: *const c_char,
    bytes_ptr: *const u8,
    bytes_len: usize,
) -> *mut c_char {
    let res = catch_unwind(AssertUnwindSafe(|| {
        if bytes_ptr.is_null() || bytes_len == 0 {
            return err_json("Geen afbeeldingsgegevens ontvangen.");
        }
        let Some(sid) = cstr_to_opt_string(step_id) else {
            return err_json("step_id ontbreekt.");
        };
        let slice = std::slice::from_raw_parts(bytes_ptr, bytes_len);
        match apply_step_image_bytes(engine, &sid, slice) {
            Ok(()) => match snapshot_value_for(engine) {
                Ok(snap) => ok_json(json!({
                    "snapshot": snap,
                    "message": "Afbeelding bijgewerkt."
                })),
                Err(e) => err_json(e),
            },
            Err(e) => err_json(e),
        }
    }));
    res.unwrap_or_else(|_| err_json("Onverwachte fout bij opslaan van afbeelding."))
}

// ---------------------------------------------------------------------------
// Fast Native Image Rendering (zero-PNG raw RGBA8888 + PNG fallback)
// ---------------------------------------------------------------------------

fn load_and_prepare_step_rgba(
    engine: *mut GsEngine,
    sid: &str,
    thumb: bool,
    include_blur: bool,
) -> Option<RgbaImage> {
    let (step, shot_path, branding, idx_one_based) = {
        let Ok(st) = lock_state(engine) else {
            return None;
        };
        let pos = st.project.steps.iter().position(|s| s.id == sid)?;
        let step = st.project.steps[pos].clone();
        let path = Project::resolve_screenshot_path(&st.project_dir, &step)?;
        (step, path, st.settings.branding.clone(), pos + 1)
    };

    let key = shot_path.to_string_lossy().to_string();
    let mtime = fs::metadata(&shot_path)
        .and_then(|m| m.modified())
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|d| d.as_secs())
        .unwrap_or(0);

    let cached = lock_state(engine).ok().and_then(|st| {
        st.raw_cache
            .get(&key)
            .and_then(|(mt, img)| (*mt == mtime).then(|| Arc::clone(img)))
    });

    let raw_img = match cached {
        Some(arc) => arc,
        None => {
            let img = image::open(&shot_path).ok()?.to_rgba8();
            let arc = Arc::new(img);
            if let Ok(mut st) = lock_state(engine) {
                if !st.raw_cache.contains_key(&key) {
                    if st.raw_cache_order.len() >= MAX_RAW_CACHE {
                        if let Some(oldest) = st.raw_cache_order.pop_front() {
                            st.raw_cache.remove(&oldest);
                        }
                    }
                    st.raw_cache_order.push_back(key.clone());
                }
                st.raw_cache.insert(key, (mtime, Arc::clone(&arc)));
            }
            arc
        }
    };

    if thumb {
        let rendered = render::render_step_image(
            &raw_img,
            &step,
            idx_one_based,
            &branding,
            render::FontSet::global(),
            true,
        );
        Some(
            image::DynamicImage::ImageRgba8(rendered.image)
                .thumbnail(240, 156)
                .to_rgba8(),
        )
    } else if include_blur && !step.blur_rects.is_empty() {
        let mut copy = (*raw_img).clone();
        let (ow, oh) = copy.dimensions();
        for br in &step.blur_rects {
            render::apply_privacy_blur(
                &mut copy,
                (br.x * ow as f32).round() as u32,
                (br.y * oh as f32).round() as u32,
                (br.w * ow as f32).round() as u32,
                (br.h * oh as f32).round() as u32,
            );
        }
        Some(copy)
    } else {
        Some((*raw_img).clone())
    }
}

/// Ultra-fast raw RGBA8888 step renderer for macOS SwiftUI (`CGImage` direct wrap, zero PNG roundtrip!).
#[no_mangle]
pub unsafe extern "C" fn gs_engine_render_step_rgba(
    engine: *mut GsEngine,
    step_id: *const c_char,
    thumb: bool,
    include_blur: bool,
    out_w: *mut u32,
    out_h: *mut u32,
    out_len: *mut usize,
) -> *mut u8 {
    let res = catch_unwind(AssertUnwindSafe(|| {
        if !out_w.is_null() {
            *out_w = 0;
        }
        if !out_h.is_null() {
            *out_h = 0;
        }
        if !out_len.is_null() {
            *out_len = 0;
        }
        let Some(sid) = cstr_to_opt_string(step_id) else {
            return std::ptr::null_mut();
        };
        let Some(img) = load_and_prepare_step_rgba(engine, &sid, thumb, include_blur) else {
            return std::ptr::null_mut();
        };
        if !out_w.is_null() {
            *out_w = img.width();
        }
        if !out_h.is_null() {
            *out_h = img.height();
        }
        vec_into_raw_bytes(img.into_raw(), out_len)
    }));
    res.unwrap_or(std::ptr::null_mut())
}

#[no_mangle]
pub unsafe extern "C" fn gs_engine_render_step_png(
    engine: *mut GsEngine,
    step_id: *const c_char,
    thumb: bool,
    include_blur: bool,
    out_len: *mut usize,
) -> *mut u8 {
    let res = catch_unwind(AssertUnwindSafe(|| {
        if !out_len.is_null() {
            *out_len = 0;
        }
        let Some(sid) = cstr_to_opt_string(step_id) else {
            return std::ptr::null_mut();
        };
        let Some(out_img) = load_and_prepare_step_rgba(engine, &sid, thumb, include_blur) else {
            return std::ptr::null_mut();
        };

        let mut buf = Vec::with_capacity((out_img.width() * out_img.height()) as usize / 2);
        let enc = PngEncoder::new_with_quality(
            &mut buf,
            CompressionType::Fast,
            PngFilterType::Sub,
        );
        if enc
            .write_image(
                out_img.as_raw(),
                out_img.width(),
                out_img.height(),
                image::ExtendedColorType::Rgba8,
            )
            .is_err()
        {
            return std::ptr::null_mut();
        }
        vec_into_raw_bytes(buf, out_len)
    }));
    res.unwrap_or(std::ptr::null_mut())
}

#[no_mangle]
pub unsafe extern "C" fn gs_engine_render_cover_jpeg(
    _engine: *mut GsEngine,
    dir_name: *const c_char,
    out_len: *mut usize,
) -> *mut u8 {
    let res = catch_unwind(AssertUnwindSafe(|| {
        if !out_len.is_null() {
            *out_len = 0;
        }
        let Some(dn) = cstr_to_opt_string(dir_name) else {
            return std::ptr::null_mut();
        };
        let Some(path) = library::find_cover_image_path(&dn) else {
            return std::ptr::null_mut();
        };
        let Ok(img) = image::open(&path) else {
            return std::ptr::null_mut();
        };
        let thumb = img.thumbnail(480, 300).to_rgb8();
        let mut buf = Vec::with_capacity(24 * 1024);
        let mut enc = JpegEncoder::new_with_quality(&mut buf, 82);
        if enc
            .encode(
                thumb.as_raw(),
                thumb.width(),
                thumb.height(),
                image::ExtendedColorType::Rgb8,
            )
            .is_err()
        {
            return std::ptr::null_mut();
        }
        vec_into_raw_bytes(buf, out_len)
    }));
    res.unwrap_or(std::ptr::null_mut())
}

// ---------------------------------------------------------------------------
// Document & Bundle Exports (DOCX, PDF, PPTX, HTML, .guideslide)
// ---------------------------------------------------------------------------

#[no_mangle]
pub extern "C" fn gs_engine_export_document(
    engine: *mut GsEngine,
    format: *const c_char,
    output_path: *const c_char,
    profile_id: *const c_char,
) -> *mut c_char {
    let res = catch_unwind(AssertUnwindSafe(|| {
        let Some(fmt) = cstr_to_opt_string(format) else {
            return err_json("Exportformaat ontbreekt.");
        };
        let Some(out) = cstr_to_opt_string(output_path) else {
            return err_json("Uitvoerpad ontbreekt.");
        };
        let prof_id = cstr_to_opt_string(profile_id);

        let (project, project_dir) = {
            let Ok(st) = lock_state(engine) else {
                return err_json("Kan projectstatus niet lezen.");
            };
            (
                st.project_with_profile(prof_id.as_deref()),
                st.project_dir.clone(),
            )
        };

        let out_path = Path::new(&out);
        let result = match fmt.as_str() {
            "docx" => docx::export_docx(&project, &project_dir, out_path, 92),
            "pdf" => pdf::export_pdf(&project, &project_dir, out_path, 92),
            "pptx" => pptx::export_pptx(&project, &project_dir, out_path),
            "html" => html::export_interactive_html(&project, &project_dir, out_path, 92),
            "guideslide" => {
                manual_bundle::export_manual_bundle(&project, &project_dir, out_path).map(|_| ())
            }
            other => Err(format!("Onbekend exportformaat: {other}")),
        };

        match result {
            Ok(()) => ok_json(json!({ "path": out })),
            Err(e) => err_json(e),
        }
    }));
    res.unwrap_or_else(|_| err_json("Onverwachte fout tijdens exporteren."))
}

// ---------------------------------------------------------------------------
// MP4 Frame Streaming (for native macOS AVFoundation hardware H.264 encoder)
// ---------------------------------------------------------------------------

fn parse_mp4_quality(raw: &str) -> Mp4Quality {
    match raw {
        "Standard720p" | "Hd720p" | "720p" => Mp4Quality::Standard720p,
        "Qhd1440p" | "UltraHd4k" | "1440p" | "4k" => Mp4Quality::Qhd1440p,
        _ => Mp4Quality::FullHd1080p,
    }
}

#[no_mangle]
pub extern "C" fn gs_mp4_quality_spec_json(quality: *const c_char) -> *mut c_char {
    let q = cstr_to_opt_string(quality)
        .map(|s| parse_mp4_quality(&s))
        .unwrap_or(Mp4Quality::FullHd1080p);
    let (w, h) = q.resolution();
    ok_json(json!({
        "width": w,
        "height": h,
        "fps": q.fps(),
        "bitrate": q.bitrate()
    }))
}

#[no_mangle]
pub extern "C" fn gs_engine_render_mp4_frames(
    engine: *mut GsEngine,
    quality: *const c_char,
    pace_secs: f32,
    profile_id: *const c_char,
    frame_cb: GsMp4FrameCallback,
    progress_cb: Option<GsProgressCallback>,
    ctx: *mut c_void,
) -> *mut c_char {
    let res = catch_unwind(AssertUnwindSafe(|| {
        let q = cstr_to_opt_string(quality)
            .map(|s| parse_mp4_quality(&s))
            .unwrap_or(Mp4Quality::FullHd1080p);
        let prof_id = cstr_to_opt_string(profile_id);
        let (project, project_dir) = {
            let Ok(st) = lock_state(engine) else {
                return err_json("Kan projectstatus niet lezen.");
            };
            (
                st.project_with_profile(prof_id.as_deref()),
                st.project_dir.clone(),
            )
        };

        let pace = if pace_secs > 0.5 {
            Some(pace_secs)
        } else {
            None
        };

        let r = mp4::render_mp4_frames(
            &project,
            &project_dir,
            q,
            pace,
            |img, idx, total| {
                let keep_going = frame_cb(
                    ctx,
                    img.as_raw().as_ptr(),
                    img.width(),
                    img.height(),
                    idx as u32,
                    total as u32,
                );
                if keep_going {
                    Ok(())
                } else {
                    Err(ai::CANCELLED_ERR.to_string())
                }
            },
            |frac, msg| {
                if let Some(cb) = progress_cb {
                    if let Ok(cmsg) = CString::new(msg.replace('\0', "")) {
                        cb(ctx, frac, cmsg.as_ptr());
                    }
                }
            },
        );

        match r {
            Ok(()) => ok_json(json!({})),
            Err(e) => err_json(e),
        }
    }));
    res.unwrap_or_else(|_| err_json("Onverwachte fout tijdens video maken."))
}

// ---------------------------------------------------------------------------
// Built-in Local AI (Apple Silicon Metal GPU via Candle) + Photo Check
// ---------------------------------------------------------------------------

#[no_mangle]
pub extern "C" fn gs_ai_reset_cancel() {
    ai::reset_cancel_flag();
}

#[no_mangle]
pub extern "C" fn gs_ai_cancel() {
    ai::cancel_active_ai_task();
}

#[no_mangle]
pub extern "C" fn gs_ai_is_cancelled() -> bool {
    local_llm::is_cancelled()
}

#[no_mangle]
pub extern "C" fn gs_ai_install(
    preset: *const c_char,
    progress_cb: Option<GsProgressCallback>,
    ctx: *mut c_void,
) -> *mut c_char {
    let res = catch_unwind(AssertUnwindSafe(|| {
        ai::reset_cancel_flag();
        let pr = parse_preset(
            cstr_to_opt_string(preset)
                .as_deref()
                .unwrap_or("Qwen15B"),
        );
        let r = ai::install_builtin_ai(pr, |frac, msg| {
            if let Some(cb) = progress_cb {
                if let Ok(cmsg) = CString::new(msg.replace('\0', "")) {
                    cb(ctx, frac, cmsg.as_ptr());
                }
            }
        });
        match r {
            Ok(()) => ok_json(json!({ "message": "Schrijfhulp staat klaar op je Mac." })),
            Err(e) => err_json(e),
        }
    }));
    res.unwrap_or_else(|_| err_json("Onverwachte fout tijdens downloaden van schrijfhulp."))
}

#[no_mangle]
pub extern "C" fn gs_engine_ai_polish(
    engine: *mut GsEngine,
    single_step_id: *const c_char,
    analyses_json: *const c_char,
    offline_only: bool,
    progress_cb: Option<GsProgressCallback>,
    ctx: *mut c_void,
) -> *mut c_char {
    let res = catch_unwind(AssertUnwindSafe(|| {
        if local_llm::is_cancelled() {
            return err_json(ai::CANCELLED_ERR);
        }
        let single_id = cstr_to_opt_string(single_step_id).filter(|s| !s.trim().is_empty());
        let analyses: Vec<ScreenshotAnalysis> = cstr_to_opt_string(analyses_json)
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_default();

        let (project, ai_cfg, lang) = {
            let Ok(st) = lock_state(engine) else {
                return err_json("Kan projectstatus niet lezen.");
            };
            let (eff, _) = st.effective_language();
            (st.project.clone(), st.settings.ai.clone(), eff.to_string())
        };

        let polish_res: Result<AiPolishResult, String> = if offline_only {
            Ok(ai::build_offline_polish_from_analyses(&project, &analyses))
        } else {
            let single_idx = single_id
                .as_deref()
                .and_then(|sid| project.steps.iter().position(|s| s.id == sid));
            ai::polish_project_with_precomputed_analyses(
                &project,
                &ai_cfg,
                &lang,
                &analyses,
                single_idx,
                |frac, msg| {
                    if let Some(cb) = progress_cb {
                        if let Ok(cmsg) = CString::new(msg.replace('\0', "")) {
                            cb(ctx, frac, cmsg.as_ptr());
                        }
                    }
                },
            )
        };

        let result = match polish_res {
            Ok(r) => r,
            Err(e) => return err_json(e),
        };

        let mut steps_changed = 0usize;
        if let Ok(mut st) = lock_state(engine) {
            if result.project_id.is_empty() || st.project.id == result.project_id {
                let prev = st.project.clone();
                let mut changed = false;
                if let Some(t) = result.title.as_deref().filter(|s| !s.trim().is_empty()) {
                    if st.project.title != t {
                        st.project.title = t.to_string();
                        changed = true;
                    }
                }
                if let Some(sub) = result.subtitle.as_deref().filter(|s| !s.trim().is_empty()) {
                    if st.project.subtitle != sub {
                        st.project.subtitle = sub.to_string();
                        changed = true;
                    }
                }
                if let Some(intro) = result
                    .introduction
                    .as_deref()
                    .filter(|s| !s.trim().is_empty())
                {
                    if st.project.introduction != intro {
                        st.project.introduction = intro.to_string();
                        changed = true;
                    }
                }
                for ps in &result.steps {
                    let target = if !ps.step_id.is_empty() {
                        st.project.steps.iter_mut().find(|s| s.id == ps.step_id)
                    } else {
                        st.project.steps.get_mut(ps.index)
                    };
                    if let Some(step) = target {
                        let mut sc = false;
                        if !ps.title.trim().is_empty() && step.title != ps.title {
                            step.title = ps.title.clone();
                            sc = true;
                        }
                        if !ps.description.trim().is_empty() && step.description != ps.description {
                            step.description = ps.description.clone();
                            sc = true;
                        }
                        if !ps.tip.trim().is_empty() && step.tip != ps.tip {
                            step.tip = ps.tip.clone();
                            sc = true;
                        }
                        if step.flagged_misclick != ps.flagged_misclick
                            || step.check_note != ps.check_note
                        {
                            step.flagged_misclick = ps.flagged_misclick;
                            step.check_note = ps.check_note.clone();
                            sc = true;
                        }
                        if sc {
                            steps_changed += 1;
                            changed = true;
                        }
                    }
                }
                if changed {
                    st.last_undo_coalesce = None;
                    st.undo_stack.push(prev);
                    if st.undo_stack.len() > MAX_UNDO_HISTORY {
                        st.undo_stack.remove(0);
                    }
                    st.redo_stack.clear();
                    st.save_project();
                }
            }
        }

        match snapshot_value_for(engine) {
            Ok(snap) => ok_json(json!({
                "snapshot": snap,
                "steps_changed": steps_changed,
                "used_llm": result.used_llm,
                "warnings_found": result.warnings_found,
                "photos_checked": result.photos_checked
            })),
            Err(e) => err_json(e),
        }
    }));
    res.unwrap_or_else(|_| err_json("Onverwachte fout tijdens herschrijven."))
}

// ---------------------------------------------------------------------------
// Open-source OTA Updates (chendo24/Guideslide)
// ---------------------------------------------------------------------------

#[no_mangle]
pub extern "C" fn gs_updater_check() -> *mut c_char {
    let res = catch_unwind(AssertUnwindSafe(|| match updater::check_for_update() {
        Ok(info) => ok_json(json!({ "update": info })),
        Err(e) => err_json(e),
    }));
    res.unwrap_or_else(|_| err_json("Kon niet controleren op updates."))
}

#[no_mangle]
pub extern "C" fn gs_updater_cancel() {
    updater::request_cancel();
}

#[no_mangle]
pub extern "C" fn gs_updater_download_and_open(
    info_json: *const c_char,
    progress_cb: Option<GsProgressCallback>,
    ctx: *mut c_void,
) -> *mut c_char {
    let res = catch_unwind(AssertUnwindSafe(|| {
        updater::reset_cancel_flag();
        let Some(raw) = cstr_to_opt_string(info_json) else {
            return err_json("Update-informatie ontbreekt.");
        };
        let info: UpdateCheckResult = match serde_json::from_str(&raw) {
            Ok(v) => v,
            Err(e) => return err_json(format!("Ongeldige update-info: {e}")),
        };
        let prepared = match updater::download_and_verify_update(&info, |frac, msg| {
            if let Some(cb) = progress_cb {
                if let Ok(cmsg) = CString::new(msg.replace('\0', "")) {
                    cb(ctx, frac, cmsg.as_ptr());
                }
            }
        }) {
            Ok(p) => p,
            Err(e) => return err_json(e),
        };
        if let Err(e) = updater::launch_prepared_update(&prepared) {
            return err_json(e);
        }
        ok_json(json!({
            "path": prepared.file_path.to_string_lossy(),
            "version": prepared.version
        }))
    }));
    res.unwrap_or_else(|_| err_json("Onverwachte fout tijdens downloaden van update."))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ffi_metadata_and_i18n_json_are_valid() {
        let ver_ptr = gs_app_version();
        assert!(!ver_ptr.is_null());
        let ver = unsafe { CStr::from_ptr(ver_ptr) }
            .to_str()
            .unwrap()
            .to_string();
        unsafe { gs_free_string(ver_ptr) };
        assert_eq!(ver, env!("CARGO_PKG_VERSION"));

        let dict_ptr = gs_i18n_dictionary_json();
        assert!(!dict_ptr.is_null());
        let dict_str = unsafe { CStr::from_ptr(dict_ptr) }
            .to_str()
            .unwrap()
            .to_string();
        unsafe { gs_free_string(dict_ptr) };
        let parsed: Value = serde_json::from_str(&dict_str).unwrap();
        assert_eq!(parsed["languages"].as_array().unwrap().len(), 20);
        assert!(parsed["dict"]["nl"]["export"].as_str().is_some());
        assert!(parsed["dict"]["en"]["export"].as_str().is_some());

        let q_c = CString::new("FullHd1080p").unwrap();
        let spec_ptr = gs_mp4_quality_spec_json(q_c.as_ptr());
        let spec_str = unsafe { CStr::from_ptr(spec_ptr) }
            .to_str()
            .unwrap()
            .to_string();
        unsafe { gs_free_string(spec_ptr) };
        let spec: Value = serde_json::from_str(&spec_str).unwrap();
        assert_eq!(spec["width"].as_u64(), Some(1920));
        assert_eq!(spec["height"].as_u64(), Some(1080));
        assert_eq!(spec["fps"].as_u64(), Some(30));
    }
}
