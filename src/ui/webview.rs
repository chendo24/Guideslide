use crate::ai::{self, AiPolishResult, AiStepVisionResult};
use crate::brand_import;
use crate::capture::elevation;
use crate::capture::hooks::{RecorderConfig, RecorderEvent, RecorderSession};
use crate::export::{docx, html, mp4, pdf, pptx};
use crate::i18n;
use crate::library::{self, LibraryEntry};
use crate::manual_bundle;
use crate::model::{
    AppSettings, BrandingConfig, CropMode, Mp4Quality, NormRect, Project, Step, StepKind,
    StyleProfile, VideoPace,
};
use crate::render::apply_privacy_blur;
use crate::sample;
use crate::settings_bundle;
use crate::updater::{self, PreparedUpdate, UpdateCheckResult};
use base64::Engine as _;
use image::codecs::jpeg::JpegEncoder;
use image::codecs::png::{CompressionType, FilterType as PngFilterType, PngEncoder};
use image::{ImageEncoder, RgbaImage};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::borrow::Cow;
use std::collections::{HashMap, VecDeque};
use std::ffi::OsString;
use std::io::Cursor;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread;

static AI_TASK_RUNNING: AtomicBool = AtomicBool::new(false);
static EXPORT_TASK_RUNNING: AtomicBool = AtomicBool::new(false);
static UPDATE_TASK_RUNNING: AtomicBool = AtomicBool::new(false);
static STARTUP_UPDATE_CHECKED: AtomicBool = AtomicBool::new(false);
use tao::dpi::{LogicalSize, PhysicalPosition, PhysicalSize};
use tao::event::{Event, WindowEvent};
use tao::event_loop::{ControlFlow, EventLoopBuilder, EventLoopProxy};
use tao::window::{Icon, Window, WindowBuilder};
use wry::http::{header::CONTENT_TYPE, Response, StatusCode};
use wry::{DragDropEvent, RequestAsyncResponder, WebContext, WebViewBuilder};

const INDEX_HTML: &str = include_str!("frontend/index.html");
const STYLES_CSS: &str = include_str!("frontend/styles.css");
const I18N_JS: &str = include_str!("frontend/i18n.js");
const APP_JS: &str = include_str!("frontend/app.js");
const APP_ICON_PNG: &[u8] = include_bytes!("../../assets/guideslide-icon-256.png");
const FAVICON_SVG: &str = include_str!("../../assets/favicon.svg");
const LOGO_ICON_SVG: &str = include_str!("../../assets/guideslide-icon.svg");
const LOGO_ICON_BLUE_SVG: &str = include_str!("../../assets/guideslide-icon-blue.svg");
const LOGO_FULL_SVG: &str = include_str!("../../assets/guideslide-logo.svg");
const LOGO_FULL_DARK_SVG: &str = include_str!("../../assets/guideslide-logo-dark.svg");

fn load_window_icon() -> Option<Icon> {
    let img = image::load_from_memory(APP_ICON_PNG).ok()?.to_rgba8();
    let (w, h) = img.dimensions();
    Icon::from_rgba(img.into_raw(), w, h).ok()
}

const MAX_UNDO_HISTORY: usize = 50;

/// Simple bounded LRU cache avoiding `.clear()` thrashing cliffs when scrolling slides/covers.
struct LruMap<K, V> {
    map: HashMap<K, V>,
    order: VecDeque<K>,
    cap: usize,
}

impl<K: Eq + std::hash::Hash + Clone, V> LruMap<K, V> {
    fn new(cap: usize) -> Self {
        Self {
            map: HashMap::new(),
            order: VecDeque::new(),
            cap: cap.max(1),
        }
    }

    fn get(&mut self, key: &K) -> Option<&V> {
        if self.map.contains_key(key) {
            if let Some(pos) = self.order.iter().position(|k| k == key) {
                self.order.remove(pos);
            }
            self.order.push_back(key.clone());
            self.map.get(key)
        } else {
            None
        }
    }

    fn insert(&mut self, key: K, val: V) {
        if self.map.contains_key(&key) {
            if let Some(pos) = self.order.iter().position(|k| k == &key) {
                self.order.remove(pos);
            }
        } else if self.map.len() >= self.cap {
            if let Some(oldest) = self.order.pop_front() {
                self.map.remove(&oldest);
            }
        }
        self.order.push_back(key.clone());
        self.map.insert(key, val);
    }

    fn remove(&mut self, key: &K) {
        if self.map.remove(key).is_some() {
            if let Some(pos) = self.order.iter().position(|k| k == key) {
                self.order.remove(pos);
            }
        }
    }

    fn clear(&mut self) {
        self.map.clear();
        self.order.clear();
    }
}

struct AutoSaveState {
    pending: Option<(Project, PathBuf)>,
    writing: bool,
    shutdown: bool,
}

/// Coalesced background `project.json` writer so typing, dragging markers, and live clicks
/// NEVER stall the Windows UI thread on synchronous `File::sync_all()` disk barriers!
struct AutoSaver {
    inner: Arc<(Mutex<AutoSaveState>, Condvar)>,
    worker: Mutex<Option<thread::JoinHandle<()>>>,
}

impl AutoSaver {
    fn start() -> Self {
        let inner = Arc::new((
            Mutex::new(AutoSaveState {
                pending: None,
                writing: false,
                shutdown: false,
            }),
            Condvar::new(),
        ));
        let st_arc = Arc::clone(&inner);
        let handle = thread::Builder::new()
            .name("guideslide-autosave".to_string())
            .spawn(move || {
                let (lock, cvar) = &*st_arc;
                loop {
                    let job = {
                        let Ok(mut st) = lock.lock() else { return };
                        while st.pending.is_none() && !st.shutdown {
                            st = match cvar.wait(st) {
                                Ok(g) => g,
                                Err(_) => return,
                            };
                        }
                        if let Some(j) = st.pending.take() {
                            st.writing = true;
                            j
                        } else if st.shutdown {
                            return;
                        } else {
                            continue;
                        }
                    };
                    let (mut proj, dir) = job;
                    let _ = proj.save_to_dir(&dir);
                    if let Ok(mut st) = lock.lock() {
                        st.writing = false;
                        cvar.notify_all();
                    }
                }
            })
            .ok();
        Self {
            inner,
            worker: Mutex::new(handle),
        }
    }

    fn schedule(&self, project: Project, dir: PathBuf) {
        let (lock, cvar) = &*self.inner;
        if let Ok(mut st) = lock.lock() {
            st.pending = Some((project, dir));
            cvar.notify_one();
        }
    }

    fn flush(&self) {
        let (lock, cvar) = &*self.inner;
        if let Ok(mut st) = lock.lock() {
            while st.pending.is_some() || st.writing {
                st = match cvar.wait(st) {
                    Ok(g) => g,
                    Err(_) => return,
                };
            }
        }
    }

    fn shutdown(&self) {
        self.flush();
        let (lock, cvar) = &*self.inner;
        if let Ok(mut st) = lock.lock() {
            st.shutdown = true;
            cvar.notify_all();
        }
        if let Ok(mut h) = self.worker.lock() {
            if let Some(join) = h.take() {
                let _ = join.join();
            }
        }
    }
}

/// Watches the named Win32 event `GuideSlidePendingOpenEvent` so double-clicking `.guideslide`
/// or `.gsconfig` files in Explorer is received instantaneously even when GuideSlide is already
/// focused or Windows blocks `SetForegroundWindow`!
struct PendingOpenWatcher {
    stop: Arc<AtomicBool>,
    handle: Option<thread::JoinHandle<()>>,
}

impl PendingOpenWatcher {
    fn start(proxy: EventLoopProxy<UserEvent>) -> Self {
        let stop = Arc::new(AtomicBool::new(false));
        let stop_c = Arc::clone(&stop);
        let handle = thread::Builder::new()
            .name("guideslide-open-watcher".to_string())
            .spawn(move || {
                #[cfg(windows)]
                {
                    use windows::core::w;
                    use windows::Win32::Foundation::{CloseHandle, WAIT_OBJECT_0};
                    use windows::Win32::System::Threading::{
                        CreateEventW, WaitForSingleObject, INFINITE,
                    };
                    let Ok(ev) = (unsafe {
                        CreateEventW(None, false, false, w!("GuideSlidePendingOpenEvent"))
                    }) else {
                        return;
                    };
                    loop {
                        let res = unsafe { WaitForSingleObject(ev, INFINITE) };
                        if stop_c.load(Ordering::SeqCst) {
                            break;
                        }
                        if res == WAIT_OBJECT_0 {
                            if proxy.send_event(UserEvent::PendingOpenFiles).is_err() {
                                break;
                            }
                        } else {
                            break;
                        }
                    }
                    unsafe {
                        let _ = CloseHandle(ev);
                    }
                }
                #[cfg(not(windows))]
                {
                    let _ = (stop_c, proxy);
                }
            })
            .ok();
        Self { stop, handle }
    }

    fn shutdown(mut self) {
        self.stop.store(true, Ordering::SeqCst);
        #[cfg(windows)]
        {
            use windows::core::w;
            use windows::Win32::Foundation::CloseHandle;
            use windows::Win32::System::Threading::{
                OpenEventW, SetEvent, EVENT_MODIFY_STATE,
            };
            unsafe {
                if let Ok(ev) = OpenEventW(EVENT_MODIFY_STATE, false, w!("GuideSlidePendingOpenEvent")) {
                    let _ = SetEvent(ev);
                    let _ = CloseHandle(ev);
                }
            }
        }
        if let Some(h) = self.handle.take() {
            let _ = h.join();
        }
    }
}

struct SharedState {
    project: Project,
    project_dir: PathBuf,
    settings: AppSettings,
    project_dirty: bool,
    settings_dirty: bool,
    raw_cache: LruMap<PathBuf, Arc<RgbaImage>>,
    encoded_shot_cache: LruMap<String, (Vec<u8>, &'static str)>,
    cover_cache: LruMap<String, Vec<u8>>,
    cached_library: Vec<LibraryEntry>,
    active_step_id: Option<String>,
    undo_stack: Vec<Project>,
    redo_stack: Vec<Project>,
    last_undo_coalesce: Option<(String, std::time::Instant)>,
    latest_update: Option<UpdateCheckResult>,
    startup_toast: Option<(String, String, String)>,
    encountered_elevated_app: Option<String>,
}

impl SharedState {
    /// Incrementally updates the active project's entry in `cached_library` in O(N) microseconds
    /// so we NEVER stall the UI thread scanning `Documents/GuideSlide` on every edit or step click!
    fn sync_active_in_cached_library(&mut self) {
        let dir_name = self
            .project_dir
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("project")
            .to_string();
        let has_cover = self
            .project
            .steps
            .iter()
            .any(|s| Project::has_screenshot_fast(&self.project_dir, s));
        let now = chrono::Local::now();
        self.project.updated_at = now;
        let updated_label = now.format("%d-%m-%Y %H:%M").to_string();
        let language = self.project.effective_language().to_string();
        let entry = LibraryEntry {
            dir_name: dir_name.clone(),
            path: self.project_dir.to_string_lossy().to_string(),
            id: self.project.id.clone(),
            title: self.project.title.clone(),
            subtitle: self.project.subtitle.clone(),
            language,
            step_count: self.project.steps.len(),
            updated_at: now,
            updated_label,
            has_cover,
        };
        if let Some(pos) = self
            .cached_library
            .iter()
            .position(|e| e.dir_name == dir_name)
        {
            self.cached_library.remove(pos);
        }
        self.cached_library.insert(0, entry);
    }

    fn record_undo(&mut self) {
        self.last_undo_coalesce = None;
        self.undo_stack.push(self.project.clone());
        if self.undo_stack.len() > MAX_UNDO_HISTORY {
            self.undo_stack.remove(0);
        }
        self.redo_stack.clear();
    }

    /// Coalesces rapid typing saves on the same field/step within 2s into a single clean undo entry.
    fn record_undo_coalesced(&mut self, tag: &str) {
        let now = std::time::Instant::now();
        if let Some((ref prev_tag, prev_time)) = self.last_undo_coalesce {
            if prev_tag == tag && now.duration_since(prev_time) < std::time::Duration::from_secs(2) {
                self.last_undo_coalesce = Some((tag.to_string(), now));
                self.redo_stack.clear();
                return;
            }
        }
        self.undo_stack.push(self.project.clone());
        if self.undo_stack.len() > MAX_UNDO_HISTORY {
            self.undo_stack.remove(0);
        }
        self.redo_stack.clear();
        self.last_undo_coalesce = Some((tag.to_string(), now));
    }

    fn clear_history(&mut self) {
        self.undo_stack.clear();
        self.redo_stack.clear();
        self.last_undo_coalesce = None;
    }

    fn clear_caches_and_history(&mut self) {
        self.raw_cache.clear();
        self.encoded_shot_cache.clear();
        self.cover_cache.clear();
        self.clear_history();
    }

    fn undo(&mut self) -> bool {
        self.last_undo_coalesce = None;
        if let Some(prev) = self.undo_stack.pop() {
            self.redo_stack.push(self.project.clone());
            self.project = prev;
            true
        } else {
            false
        }
    }

    fn redo(&mut self) -> bool {
        self.last_undo_coalesce = None;
        if let Some(next) = self.redo_stack.pop() {
            self.undo_stack.push(self.project.clone());
            self.project = next;
            true
        } else {
            false
        }
    }
}

struct ActiveRecorder {
    session: RecorderSession,
    forwarder_join: Option<thread::JoinHandle<()>>,
    queue: Arc<Mutex<VecDeque<RecorderEvent>>>,
}

impl ActiveRecorder {
    fn start(cfg: RecorderConfig, proxy: &EventLoopProxy<UserEvent>) -> Result<Self, String> {
        let mut session = RecorderSession::start(cfg)?;
        let queue = Arc::new(Mutex::new(VecDeque::new()));
        let rx = std::mem::replace(&mut session.events_rx, {
            let (_, dummy_rx) = std::sync::mpsc::channel();
            dummy_rx
        });
        let q_clone = Arc::clone(&queue);
        let p = proxy.clone();
        let forwarder_join = thread::Builder::new()
            .name("guideslide-rec-forwarder".to_string())
            .spawn(move || {
                while let Ok(evt) = rx.recv() {
                    if let Ok(mut q) = q_clone.lock() {
                        q.push_back(evt);
                    }
                    if p.send_event(UserEvent::RecorderWake).is_err() {
                        break;
                    }
                }
            })
            .ok();
        Ok(Self {
            session,
            forwarder_join,
            queue,
        })
    }

    fn is_paused(&self) -> bool {
        self.session.is_paused()
    }

    fn set_paused(&self, p: bool) {
        self.session.set_paused(p);
    }

    fn trigger_manual_screenshot(&self) {
        self.session.trigger_manual_screenshot();
    }

    fn drain_live_events(&self) -> Vec<RecorderEvent> {
        let Ok(mut q) = self.queue.lock() else {
            return Vec::new();
        };
        q.drain(..).collect()
    }

    /// Stops hooks & capture worker, waits for the forwarder thread to drain every last event,
    /// and returns all unapplied events in strict FIFO order.
    fn stop_and_drain(mut self) -> Vec<RecorderEvent> {
        let leftover = self.session.stop();
        if let Some(h) = self.forwarder_join.take() {
            let _ = h.join();
        }
        let mut out = if let Ok(mut q) = self.queue.lock() {
            q.drain(..).collect::<Vec<_>>()
        } else {
            Vec::new()
        };
        out.extend(leftover);
        out
    }
}

#[derive(Debug)]
enum UserEvent {
    Ipc(String),
    EnsureWindowVisible,
    PendingOpenFiles,
    RecorderWake,
    RecordingStopped {
        drained: Vec<RecorderEvent>,
    },
    DragHover(bool),
    ExternalFiles(Vec<PathBuf>),
    BgLibraryRefreshed(Vec<LibraryEntry>),
    BgProgress {
        task: String,
        progress: f32,
        text: String,
    },
    BgExportDone {
        label: String,
        path: PathBuf,
    },
    BgAiPolishDone(AiPolishResult),
    BgRecognizeStepDone {
        project_id: String,
        step_id: String,
        result: Result<AiStepVisionResult, String>,
    },
    BgAiCancelled(String),
    BgUpdateChecked {
        manual: bool,
        result: Result<UpdateCheckResult, String>,
    },
    BgUpdateReady(PreparedUpdate),
    BgUpdateCancelled,
    BgError(String),
}

#[derive(Serialize)]
struct FullAppSnapshot {
    project: Project,
    project_dir_name: String,
    settings: AppSettings,
    library: Vec<LibraryEntry>,
    recording: bool,
    paused: bool,
    can_undo: bool,
    can_redo: bool,
    app_version: String,
    install_mode_label: String,
    is_msix: bool,
    is_elevated: bool,
    using_fallback_library: bool,
    latest_update: Option<UpdateCheckResult>,
    effective_language: String,
    detected_system_language: String,
    force_sync_inputs: bool,
}

#[derive(Deserialize)]
struct IpcMessage {
    cmd: String,
    #[serde(default)]
    payload: Value,
}

pub fn run_app() -> Result<(), String> {
    // Clean up legacy local-ai models/binaries and old OTA temp files off the startup critical path!
    thread::spawn(|| {
        ai::cleanup_legacy_llama_binaries();
        updater::cleanup_old_update_files();
    });

    let settings_existed = AppSettings::settings_file_exists();
    let mut settings = AppSettings::load();
    let mut startup_toast: Option<(String, String, String)> = None;
    let mut imported_startup_guide: Option<(Project, PathBuf)> = None;

    // Handle double-clicked `.guideslide` manual or `.gsconfig` settings bundle passed via CLI args
    for arg in std::env::args().skip(1) {
        if arg.starts_with("--") {
            continue;
        }
        let path = PathBuf::from(&arg);
        if !path.is_file() {
            continue;
        }
        let ext = path
            .extension()
            .and_then(|s| s.to_str())
            .unwrap_or("")
            .to_ascii_lowercase();
        if ext == "gsconfig" {
            match settings_bundle::import_settings_bundle(&path) {
                Ok((imported, summary)) => {
                    settings = imported;
                    let _ = settings.save();
                    startup_toast = Some((
                        "success".to_string(),
                        "Instellingen overgenomen".to_string(),
                        format!("Geïmporteerd: {}.", summary.summary_nl()),
                    ));
                }
                Err(e) => {
                    startup_toast = Some(("error".to_string(), "Kon instellingen niet openen".to_string(), e));
                }
            }
        } else if ext == "guideslide" {
            match manual_bundle::import_manual_bundle(&path, settings.branding.clone()) {
                Ok((proj, dir, summary)) => {
                    startup_toast = Some((
                        "success".to_string(),
                        "Handleiding geïmporteerd".to_string(),
                        format!(
                            "'{}' ({}) is toegevoegd aan je bibliotheek en klaar om te bewerken.",
                            summary.title,
                            summary.summary_nl()
                        ),
                    ));
                    imported_startup_guide = Some((proj, dir));
                }
                Err(e) => {
                    startup_toast = Some(("error".to_string(), "Kon handleiding niet openen".to_string(), e));
                }
            }
        }
    }

    // Load imported guide, or newest guide from library; only seed demo guide on truly fresh first launch!
    // If the user already used GuideSlide and intentionally deleted all guides, keep the library cleanly empty.
    let lib = library::list_library();
    let (project, project_dir) = if let Some((proj, dir)) = imported_startup_guide {
        (proj, dir)
    } else if let Some(first) = lib.first() {
        library::load_guide_by_dir_name(&first.dir_name).unwrap_or_else(|_| {
            let eff_lang = i18n::resolve_effective_language(&settings.language).to_string();
            let p = Project::new_localized(
                Step::default_new_guide_title(&eff_lang),
                settings.branding.clone(),
                &eff_lang,
            );
            let dir = library::reserve_new_guide_dir(&p);
            (p, dir)
        })
    } else if !settings_existed {
        let demo_dir = library::library_root_dir().join("demo-factuurportaal");
        let p = sample::create_demo_project(&demo_dir, settings.branding.clone())
            .unwrap_or_else(|_| Project::new("Nieuwe handleiding", settings.branding.clone()));
        (p, demo_dir)
    } else {
        let eff_lang = i18n::resolve_effective_language(&settings.language).to_string();
        let p = Project::new_localized(
            Step::default_new_guide_title(&eff_lang),
            settings.branding.clone(),
            &eff_lang,
        );
        let dir = library::reserve_new_guide_dir(&p);
        (p, dir)
    };

    if startup_toast.is_none() && library::is_using_local_fallback_library() {
        startup_toast = Some((
            "info".to_string(),
            "Veilige opslagmap actief".to_string(),
            "Windows beschermt je map Documenten tegen wijzigingen. GuideSlide slaat je handleidingen daarom automatisch veilig op in je lokale app-map."
                .to_string(),
        ));
    }

    let shared = Arc::new(Mutex::new(SharedState {
        project,
        project_dir,
        settings,
        project_dirty: false,
        settings_dirty: false,
        raw_cache: LruMap::new(8),
        encoded_shot_cache: LruMap::new(32),
        cover_cache: LruMap::new(32),
        cached_library: lib,
        active_step_id: None,
        undo_stack: Vec::new(),
        redo_stack: Vec::new(),
        last_undo_coalesce: None,
        latest_update: None,
        startup_toast,
        encountered_elevated_app: None,
    }));

    let event_loop = EventLoopBuilder::<UserEvent>::with_user_event().build();
    let proxy = event_loop.create_proxy();

    let init_dark = shared.lock().map(|s| s.settings.dark_mode).unwrap_or(false);
    let (req_w, req_h) = parse_cli_window_size().unwrap_or((1380.0, 860.0));
    // Flashless startup: create hidden, clamp/center & set dark titlebar + background BEFORE first reveal!
    let window = WindowBuilder::new()
        .with_title("GuideSlide — Handleiding Studio")
        .with_window_icon(load_window_icon())
        .with_inner_size(LogicalSize::new(req_w, req_h))
        .with_min_inner_size(LogicalSize::new(660.0, 480.0))
        .with_visible(false)
        .build(&event_loop)
        .map_err(|e| format!("Kon venster niet openen: {e}"))?;

    let (init_w, init_h) = clamp_and_center_window(&window, req_w, req_h);
    apply_window_dark_titlebar(&window, init_dark);

    let proto_shared = Arc::clone(&shared);
    let ipc_proxy = proxy.clone();
    let drop_proxy = proxy.clone();

    let init_bg = if init_dark {
        (20, 19, 18, 255)
    } else {
        (244, 241, 234, 255)
    };
    let init_theme_script = format!(
        "(function(){{var d=document.documentElement;d.dataset.theme='{}';d.style.colorScheme='{}';}})();",
        if init_dark { "dark" } else { "light" },
        if init_dark { "dark" } else { "light" },
    );

    // Store WebView2 cache inside %LOCALAPPDATA%\Guideslide\WebView2 so running Guideslide.exe
    // from Downloads or Desktop never creates a stray `Guideslide.exe.WebView2` folder next to it!
    let wv_data_dir = webview2_data_dir();
    let _ = std::fs::create_dir_all(&wv_data_dir);
    let mut web_context = WebContext::new(Some(wv_data_dir));

    // Bounded 2-lane async protocol worker pool + background coalesced project autosaver + Explorer handoff watcher
    let proto_pool = Arc::new(ProtocolWorkerPool::start(Arc::clone(&proto_shared)));
    let proto_pool_cb = Arc::clone(&proto_pool);
    let auto_saver = Arc::new(AutoSaver::start());
    let mut pending_open_watcher = Some(PendingOpenWatcher::start(proxy.clone()));

    let webview = WebViewBuilder::with_web_context(&mut web_context)
        .with_background_color(init_bg)
        .with_initialization_script(&init_theme_script)
        .with_devtools(cfg!(debug_assertions))
        .with_asynchronous_custom_protocol("guideslide".into(), move |_wid, request, responder| {
            let path = request.uri().path();
            if let Some(static_resp) = try_serve_static_asset(path) {
                responder.respond(static_resp);
                return;
            }
            let path_owned = path.to_string();
            let query_owned = request.uri().query().map(str::to_string);
            let high_prio = is_high_priority_protocol_request(&path_owned, query_owned.as_deref());
            proto_pool_cb.enqueue(high_prio, path_owned, query_owned, responder);
        })
        .with_ipc_handler(move |req| {
            let _ = ipc_proxy.send_event(UserEvent::Ipc(req.body().clone()));
        })
        .with_drag_drop_handler(move |evt| match evt {
            DragDropEvent::Enter { paths, .. } => {
                if !paths.is_empty() {
                    let _ = drop_proxy.send_event(UserEvent::DragHover(true));
                    true
                } else {
                    false
                }
            }
            DragDropEvent::Over { .. } => false,
            DragDropEvent::Drop { paths, .. } => {
                let _ = drop_proxy.send_event(UserEvent::DragHover(false));
                if !paths.is_empty() {
                    let _ = drop_proxy.send_event(UserEvent::ExternalFiles(paths));
                    true
                } else {
                    false
                }
            }
            DragDropEvent::Leave => {
                let _ = drop_proxy.send_event(UserEvent::DragHover(false));
                false
            }
            _ => false,
        })
        .with_url("http://guideslide.localhost/")
        .build(&window)
        .map_err(|e| format!("Kon WebView2 niet starten: {e}"))?;

    let mut recorder: Option<ActiveRecorder> = None;
    let mut stopping_recording = false;
    let mut rec_stop_join: Option<thread::JoinHandle<()>> = None;
    let rec_stop_drained: Arc<Mutex<Option<Vec<RecorderEvent>>>> = Arc::new(Mutex::new(None));
    let mut pre_record_size = LogicalSize::new(init_w, init_h);
    let mut pre_record_pos: Option<PhysicalPosition<i32>> = None;
    let mut pre_record_maximized = false;
    let mut window_shown = false;

    // Safety fallback: guarantee the window becomes visible after 450ms even if WebView2 init is slow!
    {
        let vis_proxy = proxy.clone();
        thread::spawn(move || {
            thread::sleep(std::time::Duration::from_millis(450));
            let _ = vis_proxy.send_event(UserEvent::EnsureWindowVisible);
        });
    }

    event_loop.run(move |event, _, control_flow| {
        *control_flow = ControlFlow::Wait;

        match event {
            Event::WindowEvent {
                event: WindowEvent::Focused(true),
                ..
            } => {
                // Only dequeue pending Explorer-opened files when NOT recording, so files are never discarded mid-recording!
                if recorder.is_none() && !stopping_recording {
                    let pending = library::take_pending_open_files();
                    if !pending.is_empty() {
                        auto_saver.flush();
                        handle_external_files(&pending, &shared, &window, &webview, recorder.as_ref());
                    }
                }
            }
            Event::WindowEvent {
                event: WindowEvent::CloseRequested,
                ..
            } => {
                // Instant ~0ms perceived close: hide the HWND immediately before flushing any pending I/O!
                window.set_visible(false);
                if let Some(rec) = recorder.take() {
                    let drained = rec.stop_and_drain();
                    if let Ok(mut st) = shared.lock() {
                        for evt in drained {
                            let _ = apply_recorder_event_locked(&mut st, evt, None);
                        }
                        st.project_dirty = true;
                        st.cover_cache.clear();
                    }
                } else if stopping_recording {
                    if let Some(h) = rec_stop_join.take() {
                        let _ = h.join();
                    }
                    stopping_recording = false;
                    if let Some(drained) = rec_stop_drained.lock().ok().and_then(|mut g| g.take()) {
                        if let Ok(mut st) = shared.lock() {
                            for evt in drained {
                                let _ = apply_recorder_event_locked(&mut st, evt, None);
                            }
                            st.project_dirty = true;
                            st.cover_cache.clear();
                        }
                    }
                }
                auto_saver.shutdown();
                if let Ok(mut st) = shared.lock() {
                    if st.project_dirty {
                        let dir = st.project_dir.clone();
                        let _ = st.project.save_to_dir(&dir);
                        st.project_dirty = false;
                    }
                    if st.settings_dirty {
                        let _ = st.settings.save();
                        st.settings_dirty = false;
                    }
                }
                ai::cancel_active_ai_task();
                updater::request_cancel();
                if let Some(w) = pending_open_watcher.take() {
                    w.shutdown();
                }
                proto_pool.shutdown();
                *control_flow = ControlFlow::Exit;
            }
            Event::UserEvent(user_evt) => match user_evt {
                UserEvent::EnsureWindowVisible => {
                    if !window_shown {
                        window.set_visible(true);
                        window_shown = true;
                    }
                }
                UserEvent::PendingOpenFiles => {
                    if recorder.is_none() && !stopping_recording {
                        let pending = library::take_pending_open_files();
                        if !pending.is_empty() {
                            auto_saver.flush();
                            handle_external_files(&pending, &shared, &window, &webview, recorder.as_ref());
                        }
                    }
                }
                UserEvent::BgLibraryRefreshed(fresh) => {
                    if let Ok(mut st) = shared.lock() {
                        st.cached_library = fresh.clone();
                    }
                    if let Ok(val) = serde_json::to_value(fresh) {
                        push_js(&webview, "library", val);
                    }
                }
                UserEvent::DragHover(active) => {
                    if recorder.is_none() && !stopping_recording {
                        push_js(&webview, "drag_hover", json!({ "active": active }));
                    }
                }
                UserEvent::ExternalFiles(paths) => {
                    push_js(&webview, "drag_hover", json!({ "active": false }));
                    if recorder.is_none() && !stopping_recording {
                        auto_saver.flush();
                        handle_external_files(&paths, &shared, &window, &webview, recorder.as_ref());
                    }
                }
                UserEvent::Ipc(raw_json) => {
                    let Ok(msg) = serde_json::from_str::<IpcMessage>(&raw_json) else {
                        return;
                    };
                    if msg.cmd == "init" && !window_shown {
                        window.set_visible(true);
                        window_shown = true;
                    }
                    let mut should_exit = false;
                    handle_ipc(
                        msg,
                        &shared,
                        &window,
                        &webview,
                        &proxy,
                        &auto_saver,
                        &mut recorder,
                        &mut stopping_recording,
                        &mut rec_stop_join,
                        &rec_stop_drained,
                        &mut pre_record_size,
                        &mut pre_record_pos,
                        &mut pre_record_maximized,
                        &mut should_exit,
                    );
                    if should_exit {
                        window.set_visible(false);
                        auto_saver.shutdown();
                        if let Some(w) = pending_open_watcher.take() {
                            w.shutdown();
                        }
                        proto_pool.shutdown();
                        *control_flow = ControlFlow::Exit;
                    }
                }
                UserEvent::RecorderWake => {
                    if let Some(ref rec) = recorder {
                        let events = rec.drain_live_events();
                        if !events.is_empty() {
                            handle_recorder_events(
                                events,
                                &shared,
                                &auto_saver,
                                &webview,
                                recorder.as_ref(),
                            );
                        }
                    }
                }
                UserEvent::RecordingStopped { drained } => {
                    stopping_recording = false;
                    if let Some(h) = rec_stop_join.take() {
                        let _ = h.join();
                    }
                    // Consume the shared slot if still present (prevents double-application vs exit path)
                    let final_drained = rec_stop_drained
                        .lock()
                        .ok()
                        .and_then(|mut g| g.take())
                        .unwrap_or(drained);
                    exit_floating_bar_mode(
                        &window,
                        pre_record_size,
                        pre_record_pos,
                        pre_record_maximized,
                    );
                    auto_saver.flush();

                    let (count, save_err, elev_app) = {
                        let Ok(mut st) = shared.lock() else { return };
                        for evt in final_drained {
                            let _ = apply_recorder_event_locked(&mut st, evt, None);
                        }
                        let elev = st.encountered_elevated_app.take();
                        st.cover_cache.clear();
                        let dir = st.project_dir.clone();
                        let err = st.project.save_to_dir(&dir).err();
                        st.project_dirty = false;
                        st.sync_active_in_cached_library();
                        (st.project.steps.len(), err, elev)
                    };
                    push_snapshot_with_sync(&shared, &webview, recorder.as_ref(), true);
                    if let Some(e) = save_err {
                        push_js(
                            &webview,
                            "error",
                            json!({ "message": format!("Opname opslaan mislukt: {e}") }),
                        );
                    } else if let Some(app_name) = elev_app {
                        push_js(
                            &webview,
                            "recording_elevated_notice",
                            json!({ "app": app_name, "count": count }),
                        );
                    } else {
                        push_js(
                            &webview,
                            "toast",
                            json!({
                                "kind": "success",
                                "title": "Opname opgeslagen in Bibliotheek",
                                "message": format!(
                                    "{count} {} vastgelegd — klaar om te bewerken of exporteren!",
                                    if count == 1 { "dia" } else { "dia's" }
                                )
                            }),
                        );
                    }
                    let pending = library::take_pending_open_files();
                    if !pending.is_empty() {
                        handle_external_files(&pending, &shared, &window, &webview, recorder.as_ref());
                    }
                }
                UserEvent::BgProgress {
                    task,
                    progress,
                    text,
                } => {
                    let cancellable = task == "photo_check" || task == "ota_update";
                    push_js(
                        &webview,
                        "progress",
                        json!({
                            "task": task,
                            "progress": progress,
                            "text": text,
                            "cancellable": cancellable
                        }),
                    );
                }
                UserEvent::BgExportDone { label, path } => {
                    push_js(
                        &webview,
                        "export_done",
                        json!({
                            "label": label,
                            "path": path.to_string_lossy(),
                            "folder": path.parent().map(|p| p.to_string_lossy().to_string()).unwrap_or_default()
                        }),
                    );
                }
                UserEvent::BgAiPolishDone(res) => {
                    let mut save_err: Option<String> = None;
                    let outcome = if let Ok(mut st) = shared.lock() {
                        if res.project_id.is_empty() || st.project.id == res.project_id {
                            let prev_snapshot = st.project.clone();
                            let stats = apply_ai_polish(&mut st.project, &res);
                            if stats.anything_changed() {
                                st.last_undo_coalesce = None;
                                st.undo_stack.push(prev_snapshot);
                                if st.undo_stack.len() > MAX_UNDO_HISTORY {
                                    st.undo_stack.remove(0);
                                }
                                st.redo_stack.clear();
                                st.cover_cache.clear();
                                if stats.passwords_blurred > 0 {
                                    st.encoded_shot_cache.clear();
                                }
                                st.sync_active_in_cached_library();
                                let dir = st.project_dir.clone();
                                if let Err(e) = st.project.save_to_dir(&dir) {
                                    save_err = Some(e);
                                } else {
                                    st.project_dirty = false;
                                }
                            }
                            Some(stats)
                        } else {
                            None
                        }
                    } else {
                        None
                    };
                    if let Some(stats) = outcome {
                        push_snapshot_with_sync(&shared, &webview, recorder.as_ref(), true);
                        let (kind, title, summary) = format_polish_toast(&res, &stats);
                        push_js(
                            &webview,
                            "toast",
                            json!({
                                "kind": kind,
                                "title": title,
                                "message": summary,
                                "clear_progress": true
                            }),
                        );
                        if let Some(e) = save_err {
                            push_js(&webview, "error", json!({ "message": format!("Opslaan mislukt: {e}") }));
                        }
                    } else {
                        push_js(
                            &webview,
                            "toast",
                            json!({
                                "kind": "info",
                                "title": "Foto-controle afgerond",
                                "message": "Je was intussen overgestapt naar een andere handleiding; er is niets overschreven.",
                                "clear_progress": true
                            }),
                        );
                    }
                }
                UserEvent::BgRecognizeStepDone {
                    project_id,
                    step_id,
                    result,
                } => match result {
                    Ok(ocr) => {
                        let applied = if let Ok(mut st) = shared.lock() {
                            if st.project.id == project_id {
                                if let Some(idx) =
                                    st.project.steps.iter().position(|s| s.id == step_id)
                                {
                                    st.record_undo();
                                    let s = &mut st.project.steps[idx];
                                    if let Some(ref lbl) = ocr.detected_label {
                                        s.ui_info.name = lbl.clone();
                                    }
                                    if s.ui_info.control_type.is_empty() {
                                        s.ui_info.control_type = "Button".to_string();
                                    }
                                    if let Some(rect) = ocr.detected_rect {
                                        s.ui_info.element_rect = Some(rect);
                                        if matches!(
                                            s.kind,
                                            StepKind::LeftClick
                                                | StepKind::RightClick
                                                | StepKind::DoubleClick
                                        ) && s
                                            .click_pos
                                            .is_none_or(|cp| crate::model::is_clear_click_frame_rect(rect, cp))
                                        {
                                            s.highlight_rects = vec![rect];
                                            s.show_field_highlight = Some(true);
                                            s.show_click_indicator = false;
                                        }
                                    }
                                    s.title = ocr.title.clone();
                                    s.description = ocr.description.clone();
                                    st.sync_active_in_cached_library();
                                    st.project_dirty = false;
                                    let dir = st.project_dir.clone();
                                    let _ = st.project.save_to_dir(&dir);
                                    Some(ocr.detected_label.unwrap_or_default())
                                } else {
                                    None
                                }
                            } else {
                                None
                            }
                        } else {
                            None
                        };
                        if let Some(lbl) = applied {
                            push_snapshot_with_sync(&shared, &webview, recorder.as_ref(), true);
                            push_js(
                                &webview,
                                "toast",
                                json!({
                                    "kind": "success",
                                    "title": "Knop herkend via Windows OCR",
                                    "message": format!("Herkend: '{}'. Met Ctrl+Z maak je dit ongedaan.", lbl),
                                    "clear_progress": true
                                }),
                            );
                        }
                    }
                    Err(e) => {
                        push_js(
                            &webview,
                            "toast",
                            json!({
                                "kind": "info",
                                "title": "Geen knoptekst gevonden",
                                "message": e,
                                "clear_progress": true
                            }),
                        );
                    }
                },
                UserEvent::BgAiCancelled(msg) => {
                    push_snapshot(&shared, &webview, recorder.as_ref());
                    push_js(
                        &webview,
                        "toast",
                        json!({
                            "kind": "info",
                            "title": "Geannuleerd",
                            "message": msg,
                            "clear_progress": true
                        }),
                    );
                }
                UserEvent::BgUpdateChecked { manual, result } => match result {
                    Ok(info) => {
                        if let Ok(mut st) = shared.lock() {
                            st.latest_update = Some(info.clone());
                        }
                        push_snapshot(&shared, &webview, recorder.as_ref());
                        push_js(
                            &webview,
                            "update_status",
                            json!({
                                "checking": false,
                                "info": info,
                                "error": Value::Null,
                                "manual": manual
                            }),
                        );
                        if info.update_available {
                            if recorder.is_none() {
                                push_js(
                                    &webview,
                                    "update_available",
                                    json!({ "info": info, "manual": manual }),
                                );
                            }
                        } else if manual {
                            push_js(
                                &webview,
                                "toast",
                                json!({
                                    "kind": "success",
                                    "title": "Je bent up-to-date",
                                    "message": format!("Je gebruikt al de nieuwste versie van GuideSlide (v{}).", info.current_version)
                                }),
                            );
                        }
                    }
                    Err(e) => {
                        push_js(
                            &webview,
                            "update_status",
                            json!({
                                "checking": false,
                                "info": Value::Null,
                                "error": e,
                                "manual": manual
                            }),
                        );
                        if manual {
                            push_js(
                                &webview,
                                "error",
                                json!({ "message": e, "clear_progress": false }),
                            );
                        }
                    }
                },
                UserEvent::BgUpdateReady(prepared) => {
                    window.set_visible(false);
                    if let Some(rec) = recorder.take() {
                        let drained = rec.stop_and_drain();
                        exit_floating_bar_mode(
                            &window,
                            pre_record_size,
                            pre_record_pos,
                            pre_record_maximized,
                        );
                        if let Ok(mut st) = shared.lock() {
                            for evt in drained {
                                let _ = apply_recorder_event_locked(&mut st, evt, None);
                            }
                            st.project_dirty = true;
                            st.cover_cache.clear();
                        }
                    } else if stopping_recording {
                        if let Some(h) = rec_stop_join.take() {
                            let _ = h.join();
                        }
                        stopping_recording = false;
                        if let Some(drained) =
                            rec_stop_drained.lock().ok().and_then(|mut g| g.take())
                        {
                            if let Ok(mut st) = shared.lock() {
                                for evt in drained {
                                    let _ = apply_recorder_event_locked(&mut st, evt, None);
                                }
                                st.project_dirty = true;
                                st.cover_cache.clear();
                            }
                        }
                    }
                    auto_saver.flush();
                    if let Ok(mut st) = shared.lock() {
                        if st.project_dirty {
                            let dir = st.project_dir.clone();
                            let _ = st.project.save_to_dir(&dir);
                            st.project_dirty = false;
                        }
                        if st.settings_dirty {
                            let _ = st.settings.save();
                            st.settings_dirty = false;
                        }
                    }
                    match updater::launch_prepared_update(&prepared) {
                        Ok(()) => {
                            auto_saver.shutdown();
                            if let Some(w) = pending_open_watcher.take() {
                                w.shutdown();
                            }
                            proto_pool.shutdown();
                            *control_flow = ControlFlow::Exit;
                        }
                        Err(e) => {
                            window.set_visible(true);
                            push_js(
                                &webview,
                                "error",
                                json!({ "message": e, "clear_progress": true }),
                            );
                        }
                    }
                }
                UserEvent::BgUpdateCancelled => {
                    push_js(
                        &webview,
                        "toast",
                        json!({
                            "kind": "info",
                            "title": "Update geannuleerd",
                            "message": "Het downloaden van de update is gestopt.",
                            "clear_progress": true
                        }),
                    );
                }
                UserEvent::BgError(err) => {
                    push_snapshot(&shared, &webview, recorder.as_ref());
                    push_js(
                        &webview,
                        "error",
                        json!({ "message": err, "clear_progress": true }),
                    );
                }
            },
            _ => {}
        }
    });
}

struct ProtocolJob {
    path: String,
    query: Option<String>,
    responder: RequestAsyncResponder,
}

struct ProtocolPoolState {
    high: VecDeque<ProtocolJob>,
    bg: VecDeque<ProtocolJob>,
    shutdown: bool,
}

/// Bounded 2-lane async worker pool for WebView2 `guideslide://` image requests.
/// Hero stage images (`high` lane) ALWAYS run ahead of thumbnails & library covers (`bg` lane),
/// and multiple 4K images decode concurrently off the Windows UI thread!
struct ProtocolWorkerPool {
    inner: Arc<(Mutex<ProtocolPoolState>, Condvar)>,
    workers: Mutex<Vec<thread::JoinHandle<()>>>,
}

impl ProtocolWorkerPool {
    fn start(shared: Arc<Mutex<SharedState>>) -> Self {
        let inner = Arc::new((
            Mutex::new(ProtocolPoolState {
                high: VecDeque::new(),
                bg: VecDeque::new(),
                shutdown: false,
            }),
            Condvar::new(),
        ));
        let n_workers = thread::available_parallelism()
            .map(|n| n.get().clamp(2, 6))
            .unwrap_or(4);
        let mut workers = Vec::with_capacity(n_workers);
        for idx in 0..n_workers {
            let st_arc = Arc::clone(&inner);
            let sh_arc = Arc::clone(&shared);
            if let Ok(h) = thread::Builder::new()
                .name(format!("guideslide-proto-{idx}"))
                .spawn(move || {
                    let (lock, cvar) = &*st_arc;
                    loop {
                        let job = {
                            let Ok(mut st) = lock.lock() else { break };
                            while st.high.is_empty() && st.bg.is_empty() && !st.shutdown {
                                st = match cvar.wait(st) {
                                    Ok(g) => g,
                                    Err(_) => return,
                                };
                            }
                            if let Some(j) = st.high.pop_front() {
                                j
                            } else if let Some(j) = st.bg.pop_front() {
                                j
                            } else if st.shutdown {
                                break;
                            } else {
                                continue;
                            }
                        };
                        let resp = handle_protocol(&sh_arc, &job.path, job.query.as_deref());
                        job.responder.respond(resp);
                    }
                })
            {
                workers.push(h);
            }
        }
        Self {
            inner,
            workers: Mutex::new(workers),
        }
    }

    fn enqueue(
        &self,
        high_prio: bool,
        path: String,
        query: Option<String>,
        responder: RequestAsyncResponder,
    ) {
        let (lock, cvar) = &*self.inner;
        if let Ok(mut st) = lock.lock() {
            if st.shutdown {
                responder.respond(
                    Response::builder()
                        .status(StatusCode::SERVICE_UNAVAILABLE)
                        .body(Cow::Borrowed(&b"Shutting down"[..]))
                        .unwrap(),
                );
                return;
            }
            let job = ProtocolJob {
                path,
                query,
                responder,
            };
            if high_prio {
                st.high.push_back(job);
            } else {
                st.bg.push_back(job);
            }
            cvar.notify_one();
        }
    }

    fn shutdown(&self) {
        let (lock, cvar) = &*self.inner;
        let cancelled: Vec<ProtocolJob> = if let Ok(mut st) = lock.lock() {
            st.shutdown = true;
            let mut dropped = Vec::with_capacity(st.high.len() + st.bg.len());
            dropped.extend(st.high.drain(..));
            dropped.extend(st.bg.drain(..));
            cvar.notify_all();
            dropped
        } else {
            Vec::new()
        };
        // Immediately drop queued thumbnail/cover requests on shutdown so exit never stalls!
        for job in cancelled {
            job.responder.respond(
                Response::builder()
                    .status(StatusCode::SERVICE_UNAVAILABLE)
                    .body(Cow::Borrowed(&b"Shutting down"[..]))
                    .unwrap(),
            );
        }
        if let Ok(mut ws) = self.workers.lock() {
            for h in ws.drain(..) {
                let _ = h.join();
            }
        }
    }
}

fn is_high_priority_protocol_request(path: &str, query: Option<&str>) -> bool {
    if path.starts_with("/api/shot/") {
        return !query.unwrap_or("").contains("thumb=1");
    }
    !path.starts_with("/api/cover/")
}

fn try_serve_static_asset(path: &str) -> Option<Response<Cow<'static, [u8]>>> {
    let (mime, bytes): (&str, &'static [u8]) = match path {
        "/" | "/index.html" => ("text/html; charset=utf-8", INDEX_HTML.as_bytes()),
        "/styles.css" => ("text/css; charset=utf-8", STYLES_CSS.as_bytes()),
        "/i18n.js" => ("application/javascript; charset=utf-8", I18N_JS.as_bytes()),
        "/app.js" => ("application/javascript; charset=utf-8", APP_JS.as_bytes()),
        "/favicon.svg" => ("image/svg+xml; charset=utf-8", FAVICON_SVG.as_bytes()),
        "/logo-icon.svg" => ("image/svg+xml; charset=utf-8", LOGO_ICON_SVG.as_bytes()),
        "/logo-icon-blue.svg" => ("image/svg+xml; charset=utf-8", LOGO_ICON_BLUE_SVG.as_bytes()),
        "/logo-full.svg" => ("image/svg+xml; charset=utf-8", LOGO_FULL_SVG.as_bytes()),
        "/logo-full-dark.svg" => ("image/svg+xml; charset=utf-8", LOGO_FULL_DARK_SVG.as_bytes()),
        _ => return None,
    };
    Some(
        Response::builder()
            .header(CONTENT_TYPE, mime)
            .body(Cow::Borrowed(bytes))
            .unwrap(),
    )
}

fn handle_protocol(
    shared: &Arc<Mutex<SharedState>>,
    path: &str,
    query: Option<&str>,
) -> Response<Cow<'static, [u8]>> {
    if let Some(static_resp) = try_serve_static_asset(path) {
        return static_resp;
    }
    match path {
        p if p.starts_with("/api/shot/") => {
            let step_id = p.trim_start_matches("/api/shot/");
            let q = query.unwrap_or("");
            let apply_blur = !q.contains("raw=1");
            let is_thumb = q.contains("thumb=1");
            let has_content_key = q.contains("k=");

            let bytes_opt = (|| -> Option<(Vec<u8>, &'static str)> {
                let (shot_path, blur_rects, cache_key) = {
                    let mut st = shared.lock().ok()?;
                    let step = st.project.steps.iter().find(|s| s.id == step_id)?.clone();
                    let shot_path = Project::resolve_screenshot_path(&st.project_dir, &step)?;
                    if !shot_path.exists() {
                        return None;
                    }
                    let blur_sig = if apply_blur && !step.blur_rects.is_empty() {
                        step.blur_rects
                            .iter()
                            .map(|b| format!("{:.3},{:.3},{:.3},{:.3}", b.x, b.y, b.w, b.h))
                            .collect::<Vec<_>>()
                            .join(";")
                    } else {
                        String::new()
                    };
                    let key = format!(
                        "{}|{}|{}",
                        shot_path.display(),
                        if is_thumb { "T" } else { "F" },
                        blur_sig
                    );
                    if let Some(hit) = st.encoded_shot_cache.get(&key) {
                        return Some(hit.clone());
                    }
                    (shot_path, if apply_blur { step.blur_rects } else { Vec::new() }, key)
                };

                // Fast zero-re-encode paths:
                // 1) Untouched full-res stage screenshots -> straight from disk!
                // 2) Untouched thumbnails -> persistent 8KB `.thumbs/<stem>.jpg` disk cache (~0.2ms, zero 4K PNG decode!)
                let result: (Vec<u8>, &'static str) = if !is_thumb && blur_rects.is_empty() {
                    let raw_bytes = std::fs::read(&shot_path).ok()?;
                    let mime = if raw_bytes.starts_with(&[0xFF, 0xD8]) {
                        "image/jpeg"
                    } else if raw_bytes.len() > 12 && &raw_bytes[0..4] == b"RIFF" && &raw_bytes[8..12] == b"WEBP" {
                        "image/webp"
                    } else {
                        "image/png"
                    };
                    return Some((raw_bytes, mime));
                } else if is_thumb && blur_rects.is_empty() {
                    let jpg = library::load_or_generate_thumbnail_jpg(&shot_path, 320, 200, "", 82)?;
                    (jpg, "image/jpeg")
                } else {
                    // Check raw_cache under brief lock, decode OUTSIDE the mutex so parallel requests never stall!
                    let cached_arc = shared
                        .lock()
                        .ok()
                        .and_then(|mut st| st.raw_cache.get(&shot_path).cloned());
                    let img_arc = match cached_arc {
                        Some(a) => a,
                        None => {
                            let decoded = Arc::new(image::open(&shot_path).ok()?.to_rgba8());
                            if let Ok(mut st) = shared.lock() {
                                st.raw_cache.insert(shot_path.clone(), Arc::clone(&decoded));
                            }
                            decoded
                        }
                    };

                    let mut img = (*img_arc).clone();
                    if !blur_rects.is_empty() {
                        let (ow, oh) = (img.width(), img.height());
                        for br in &blur_rects {
                            apply_privacy_blur(
                                &mut img,
                                (br.x * ow as f32).round() as u32,
                                (br.y * oh as f32).round() as u32,
                                (br.w * ow as f32).round() as u32,
                                (br.h * oh as f32).round() as u32,
                            );
                        }
                    }

                    if is_thumb {
                        let (sw, sh) = img.dimensions();
                        let scale = (320.0 / sw.max(1) as f32)
                            .min(200.0 / sh.max(1) as f32)
                            .min(1.0);
                        let tw = ((sw as f32 * scale).round() as u32).max(1);
                        let th = ((sh as f32 * scale).round() as u32).max(1);
                        let small = image::imageops::resize(
                            &img,
                            tw,
                            th,
                            image::imageops::FilterType::Triangle,
                        );
                        let rgb = image::DynamicImage::ImageRgba8(small).to_rgb8();
                        let mut out = Vec::new();
                        let mut enc = JpegEncoder::new_with_quality(&mut out, 82);
                        enc.encode_image(&rgb).ok()?;
                        (out, "image/jpeg")
                    } else {
                        let mut out = Vec::new();
                        let enc = PngEncoder::new_with_quality(
                            Cursor::new(&mut out),
                            CompressionType::Fast,
                            PngFilterType::NoFilter,
                        );
                        enc.write_image(
                            img.as_raw(),
                            img.width(),
                            img.height(),
                            image::ExtendedColorType::Rgba8,
                        )
                        .ok()?;
                        (out, "image/png")
                    }
                };

                if let Ok(mut st) = shared.lock() {
                    st.encoded_shot_cache.insert(cache_key, result.clone());
                }
                Some(result)
            })();

            if let Some((bytes, mime)) = bytes_opt {
                let cc = if has_content_key {
                    "private, max-age=3600, immutable"
                } else {
                    "no-store"
                };
                Response::builder()
                    .header(CONTENT_TYPE, mime)
                    .header("Cache-Control", cc)
                    .body(Cow::Owned(bytes))
                    .unwrap()
            } else {
                Response::builder()
                    .status(StatusCode::NOT_FOUND)
                    .body(Cow::Borrowed(&b"Not found"[..]))
                    .unwrap()
            }
        }
        "/api/brand/logo" => {
            let requested_profile = query.and_then(|q| {
                q.split('&')
                    .find_map(|pair| pair.strip_prefix("profile="))
                    .map(url_decode_simple)
                    .filter(|s| !s.is_empty())
            });
            // Resolve path briefly under lock, then read from disk OUTSIDE the mutex!
            let logo_path_opt = shared.lock().ok().and_then(|st| {
                if let Some(ref pid) = requested_profile {
                    st.settings
                        .profile_by_id(pid)
                        .and_then(|pr| pr.branding.logo_path.clone())
                } else {
                    st.settings.branding.logo_path.clone()
                }
            });
            let bytes_opt = logo_path_opt
                .filter(|p| brand_import::is_inside_brand_assets_dir(Path::new(p)))
                .and_then(|p| std::fs::read(p).ok());
            if let Some(bytes) = bytes_opt {
                let mime = if bytes.starts_with(&[0xFF, 0xD8]) {
                    "image/jpeg"
                } else if bytes.len() > 12 && &bytes[0..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
                    "image/webp"
                } else {
                    "image/png"
                };
                Response::builder()
                    .header(CONTENT_TYPE, mime)
                    .header("Cache-Control", "no-store")
                    .body(Cow::Owned(bytes))
                    .unwrap()
            } else {
                Response::builder()
                    .status(StatusCode::NOT_FOUND)
                    .body(Cow::Borrowed(&b"No logo"[..]))
                    .unwrap()
            }
        }
        p if p.starts_with("/api/cover/") => {
            let dir_name = p.trim_start_matches("/api/cover/");
            let decoded = url_decode_simple(dir_name);
            let cache_key = format!("{}|{}", decoded, query.unwrap_or(""));
            let cached = shared
                .lock()
                .ok()
                .and_then(|mut st| st.cover_cache.get(&cache_key).cloned());
            let bytes_opt = cached.or_else(|| {
                let cover_path = library::find_cover_image_path(&decoded)?;
                let out = library::load_or_generate_thumbnail_jpg(
                    &cover_path,
                    560,
                    380,
                    "_cover",
                    82,
                )?;
                if let Ok(mut st) = shared.lock() {
                    st.cover_cache.insert(cache_key, out.clone());
                }
                Some(out)
            });

            if let Some(bytes) = bytes_opt {
                Response::builder()
                    .header(CONTENT_TYPE, "image/jpeg")
                    .header("Cache-Control", "private, max-age=300")
                    .body(Cow::Owned(bytes))
                    .unwrap()
            } else {
                Response::builder()
                    .status(StatusCode::NOT_FOUND)
                    .body(Cow::Borrowed(&b"No cover"[..]))
                    .unwrap()
            }
        }
        _ => Response::builder()
            .status(StatusCode::NOT_FOUND)
            .body(Cow::Borrowed(&b"Not found"[..]))
            .unwrap(),
    }
}

#[allow(clippy::too_many_arguments)]
fn handle_ipc(
    msg: IpcMessage,
    shared: &Arc<Mutex<SharedState>>,
    window: &Window,
    webview: &wry::WebView,
    proxy: &EventLoopProxy<UserEvent>,
    auto_saver: &Arc<AutoSaver>,
    recorder: &mut Option<ActiveRecorder>,
    stopping_recording: &mut bool,
    rec_stop_join: &mut Option<thread::JoinHandle<()>>,
    rec_stop_drained: &Arc<Mutex<Option<Vec<RecorderEvent>>>>,
    pre_record_size: &mut LogicalSize<f64>,
    pre_record_pos: &mut Option<PhysicalPosition<i32>>,
    pre_record_maximized: &mut bool,
    should_exit: &mut bool,
) {
    match msg.cmd.as_str() {
        "init" => {
            push_snapshot(shared, webview, recorder.as_ref());
            if let Some((kind, title, message)) =
                shared.lock().ok().and_then(|mut s| s.startup_toast.take())
            {
                push_js(
                    webview,
                    "toast",
                    json!({ "kind": kind, "title": title, "message": message }),
                );
            }
            let mut has_preview_arg = false;
            for arg in std::env::args() {
                if let Some(target) = arg.strip_prefix("--open=") {
                    has_preview_arg = true;
                    match target {
                        "library" => push_js(webview, "switch_view", json!({ "view": "library" })),
                        "document" => push_js(webview, "switch_view", json!({ "view": "editor", "mode": "document" })),
                        "select" => push_js(webview, "switch_view", json!({ "view": "editor", "open_select": "inspKind" })),
                        "typing" => push_js(webview, "switch_view", json!({ "view": "editor", "step_index": 1 })),
                        "progress" => push_js(webview, "progress", json!({ "task": "photo_check", "progress": 0.48, "text": "Foto 2 van 4 controleren…", "cancellable": true })),
                        "export" => push_js(webview, "switch_view", json!({ "view": "editor", "modal": "export" })),
                        "settings" => push_js(webview, "switch_view", json!({ "view": "editor", "modal": "settings", "stab": "branding" })),
                        "settings-rec" => push_js(webview, "switch_view", json!({ "view": "editor", "modal": "settings", "stab": "recording" })),
                        "settings-updates" => push_js(webview, "switch_view", json!({ "view": "editor", "modal": "settings", "stab": "updates" })),
                        "dark" => {
                            apply_window_dark_titlebar(window, true);
                            push_js(webview, "force_theme", json!({ "dark": true }));
                        }
                        "recording" => {
                            push_js(webview, "preview_recording_bar", json!({ "active": true }));
                            enter_floating_bar_mode(window, pre_record_size, pre_record_pos, pre_record_maximized);
                        }
                        _ => {}
                    }
                }
            }
            let auto_check = !updater::is_running_as_msix()
                && shared
                    .lock()
                    .map(|s| s.settings.auto_check_updates)
                    .unwrap_or(true);
            if !has_preview_arg && auto_check && !STARTUP_UPDATE_CHECKED.swap(true, Ordering::SeqCst)
            {
                let p = proxy.clone();
                thread::spawn(move || {
                    thread::sleep(std::time::Duration::from_millis(1400));
                    let result = updater::check_for_update();
                    let _ = p.send_event(UserEvent::BgUpdateChecked {
                        manual: false,
                        result,
                    });
                });
            }
        }
        "drag_window" => {
            let _ = window.drag_window();
        }
        "refresh_library" => {
            if recorder.is_some() || *stopping_recording {
                return;
            }
            let p = proxy.clone();
            thread::spawn(move || {
                let fresh = library::list_library();
                let _ = p.send_event(UserEvent::BgLibraryRefreshed(fresh));
            });
        }
        "start_recording" => {
            if recorder.is_some() || *stopping_recording {
                return;
            }
            if UPDATE_TASK_RUNNING.load(Ordering::SeqCst)
                || AI_TASK_RUNNING.load(Ordering::SeqCst)
                || EXPORT_TASK_RUNNING.load(Ordering::SeqCst)
            {
                push_js(
                    webview,
                    "toast",
                    json!({
                        "kind": "info",
                        "title": "Even geduld",
                        "message": "Er loopt nog een achtergrondtaak (foto-controle, export of update). Wacht even tot deze klaar is of klik op Annuleren."
                    }),
                );
                return;
            }
            auto_saver.flush();
            let force_new = msg.payload["new_guide"].as_bool().unwrap_or(false);
            // Prepare any new project on disk WITHOUT mutating live AppState yet so a failed
            // ActiveRecorder::start never destroys Undo history or leaves UI/backend desynced!
            let staged: Result<(RecorderConfig, Option<(Project, PathBuf)>), String> = {
                let Ok(st) = shared.lock() else { return };
                let is_demo = st
                    .project_dir
                    .file_name()
                    .and_then(|s| s.to_str())
                    == Some("demo-factuurportaal");
                let is_unsaved_scratch = !st.project_dir.join("project.json").exists();
                let eff_lang = i18n::resolve_effective_language(&st.settings.language).to_string();
                if force_new || is_demo || is_unsaved_scratch {
                    let branding = st.settings.branding.clone();
                    let default_title = Step::default_new_recording_title(&eff_lang);
                    match library::create_new_guide_localized(default_title, branding, &eff_lang) {
                        Ok((proj, dir)) => Ok((
                            RecorderConfig {
                                project_dir: dir.clone(),
                                default_crop_mode: st.settings.default_crop_mode,
                                capture_shortcuts: st.settings.capture_shortcuts,
                                capture_typing: st.settings.capture_typing,
                                language: eff_lang,
                            },
                            Some((proj, dir)),
                        )),
                        Err(e) => Err(format!("Kon geen nieuwe handleiding aanmaken: {e}")),
                    }
                } else {
                    let guide_lang = if !st.project.language.trim().is_empty() {
                        st.project.effective_language().to_string()
                    } else {
                        eff_lang
                    };
                    Ok((
                        RecorderConfig {
                            project_dir: st.project_dir.clone(),
                            default_crop_mode: st.settings.default_crop_mode,
                            capture_shortcuts: st.settings.capture_shortcuts,
                            capture_typing: st.settings.capture_typing,
                            language: guide_lang,
                        },
                        None,
                    ))
                }
            };
            let (cfg, staged_new) = match staged {
                Ok(v) => v,
                Err(e) => {
                    push_js(webview, "error", json!({ "message": e }));
                    return;
                }
            };

            let rec_lang = cfg.language.clone();
            match ActiveRecorder::start(cfg, proxy) {
                Ok(active) => {
                    let created_new = staged_new.is_some();
                    if let Ok(mut st) = shared.lock() {
                        st.encountered_elevated_app = None;
                        if let Some((proj, dir)) = staged_new {
                            st.project = proj;
                            st.project_dir = dir;
                            st.clear_caches_and_history();
                            st.sync_active_in_cached_library();
                        } else {
                            if st.project.language.trim().is_empty() && st.project.steps.is_empty() {
                                st.project.language = rec_lang;
                            }
                            st.record_undo();
                        }
                    }
                    *recorder = Some(active);

                    // Notify WebView BEFORE resizing so CSS immediately enters floating-bar layout (zero full-editor squish frame!)
                    push_snapshot_with_sync(shared, webview, recorder.as_ref(), created_new);
                    enter_floating_bar_mode(window, pre_record_size, pre_record_pos, pre_record_maximized);
                }
                Err(e) => {
                    if let Some((_, orphan_dir)) = staged_new {
                        let _ = std::fs::remove_dir_all(&orphan_dir);
                    }
                    push_js(webview, "error", json!({ "message": format!("Opname mislukt: {e}") }));
                }
            }
        }
        "toggle_pause" => {
            if let Some(ref rec) = recorder {
                rec.set_paused(!rec.is_paused());
                push_snapshot(shared, webview, recorder.as_ref());
            }
        }
        "manual_screenshot" => {
            if let Some(ref rec) = recorder {
                rec.trigger_manual_screenshot();
            }
        }
        "stop_recording" => {
            if *stopping_recording {
                return;
            }
            if let Some(rec) = recorder.take() {
                *stopping_recording = true;
                if let Ok(mut slot) = rec_stop_drained.lock() {
                    *slot = None;
                }
                // Offload hook teardown + last PNG flush onto a background thread so the
                // floating top bar stays 100% responsive and smoothly animates its spinner!
                let p = proxy.clone();
                let slot_c = Arc::clone(rec_stop_drained);
                match thread::Builder::new()
                    .name("guideslide-rec-stop".to_string())
                    .spawn(move || {
                        let drained = rec.stop_and_drain();
                        if let Ok(mut slot) = slot_c.lock() {
                            *slot = Some(drained);
                        }
                        let _ = p.send_event(UserEvent::RecordingStopped {
                            drained: Vec::new(),
                        });
                    }) {
                    Ok(h) => {
                        *rec_stop_join = Some(h);
                    }
                    Err(_) => {
                        let _ = proxy.send_event(UserEvent::RecordingStopped {
                            drained: Vec::new(),
                        });
                    }
                }
            } else {
                // Already stopped — ignore duplicate stop_recording IPC so we don't fire a spurious toast!
                return;
            }
        }
        "undo" => {
            if recorder.is_some() || *stopping_recording {
                return;
            }
            let changed = if let Ok(mut st) = shared.lock() {
                if st.undo() {
                    st.cover_cache.clear();
                    st.project_dirty = true;
                    st.sync_active_in_cached_library();
                    auto_saver.schedule(st.project.clone(), st.project_dir.clone());
                    true
                } else {
                    false
                }
            } else {
                false
            };
            if changed {
                push_snapshot_with_sync(shared, webview, recorder.as_ref(), true);
            }
        }
        "redo" => {
            if recorder.is_some() || *stopping_recording {
                return;
            }
            let changed = if let Ok(mut st) = shared.lock() {
                if st.redo() {
                    st.cover_cache.clear();
                    st.project_dirty = true;
                    st.sync_active_in_cached_library();
                    auto_saver.schedule(st.project.clone(), st.project_dir.clone());
                    true
                } else {
                    false
                }
            } else {
                false
            };
            if changed {
                push_snapshot_with_sync(shared, webview, recorder.as_ref(), true);
            }
        }
        "cancel_ai" | "cancel_task" => {
            ai::cancel_active_ai_task();
            updater::request_cancel();
        }
        "update_project_meta" => {
            if recorder.is_some() || *stopping_recording {
                return;
            }
            if let Ok(mut st) = shared.lock() {
                let mut changed = false;
                if let Some(t) = msg.payload["title"].as_str() {
                    if st.project.title != t {
                        changed = true;
                    }
                }
                if let Some(s) = msg.payload["subtitle"].as_str() {
                    if st.project.subtitle != s {
                        changed = true;
                    }
                }
                if let Some(i) = msg.payload["introduction"].as_str() {
                    if st.project.introduction != i {
                        changed = true;
                    }
                }
                if !changed {
                    return;
                }
                st.record_undo_coalesced("meta");
                if let Some(t) = msg.payload["title"].as_str() {
                    st.project.title = t.to_string();
                }
                if let Some(s) = msg.payload["subtitle"].as_str() {
                    st.project.subtitle = s.to_string();
                }
                if let Some(i) = msg.payload["introduction"].as_str() {
                    st.project.introduction = i.to_string();
                }
                st.project_dirty = true;
                st.sync_active_in_cached_library();
                auto_saver.schedule(st.project.clone(), st.project_dir.clone());
            }
            push_library_only(shared, webview);
            push_history_only(shared, webview);
        }
        "select_step_sync" => {
            if let Ok(mut st) = shared.lock() {
                st.active_step_id = msg.payload["id"].as_str().map(str::to_string);
            }
        }
        "update_step" => {
            if recorder.is_some() || *stopping_recording {
                return;
            }
            let Some(step_id) = msg.payload["id"].as_str() else { return };
            let mut needs_snapshot = false;
            if let Ok(mut st) = shared.lock() {
                let Some(step_idx) = st.project.steps.iter().position(|s| s.id == step_id) else {
                    return;
                };
                let prev_step_snapshot = st.project.steps[step_idx].clone();
                let mut mutated_step = prev_step_snapshot.clone();

                if let Some(v) = msg.payload["title"].as_str() {
                    mutated_step.title = v.to_string();
                }
                if let Some(v) = msg.payload["description"].as_str() {
                    mutated_step.description = v.to_string();
                }
                if let Some(v) = msg.payload["tip"].as_str() {
                    mutated_step.tip = v.to_string();
                }
                if let Some(v) = msg.payload["kind"].as_str() {
                    if let Ok(k) = serde_json::from_value::<StepKind>(json!(v)) {
                        if mutated_step.kind == StepKind::DragDrop && k != StepKind::DragDrop {
                            mutated_step.drag_to_pos = None;
                        }
                        mutated_step.kind = k;
                    }
                }
                if let Some(v) = msg.payload["crop_mode"].as_str() {
                    if let Ok(cm) = serde_json::from_value::<CropMode>(json!(v)) {
                        mutated_step.crop_mode = cm;
                    }
                }
                if let Some(v) = msg.payload["zoom_level"].as_f64() {
                    if v.is_finite() {
                        mutated_step.zoom_level = (v as f32).clamp(1.0, 5.0);
                    }
                }
                if let Some(v) = msg.payload["duration_secs"].as_f64() {
                    if v.is_finite() {
                        mutated_step.duration_secs = (v as f32).clamp(1.5, 15.0);
                    }
                }
                if let Some(v) = msg.payload["show_click_indicator"].as_bool() {
                    mutated_step.show_click_indicator = v;
                }
                if let Some(v) = msg.payload["show_field_highlight"].as_bool() {
                    mutated_step.show_field_highlight = Some(v);
                }
                if let Some(v) = msg.payload.get("clipboard_text") {
                    if v.is_null() {
                        mutated_step.clipboard_text = None;
                    } else if let Some(s) = v.as_str() {
                        mutated_step.clipboard_text = if s.is_empty() { None } else { Some(s.to_string()) };
                    }
                }
                if let Some(v) = msg.payload["mask_typed_text"].as_bool() {
                    mutated_step.mask_typed_text = v;
                }
                if let Some(v) = msg.payload["flagged_misclick"].as_bool() {
                    mutated_step.flagged_misclick = v;
                }
                if let Some(v) = msg.payload["check_note"].as_str() {
                    mutated_step.check_note = v.to_string();
                }
                if let Some(v) = msg.payload.get("typed_text") {
                    if v.is_null() {
                        mutated_step.typed_text = None;
                    } else if let Some(s) = v.as_str() {
                        mutated_step.typed_text = if s.is_empty() { None } else { Some(s.to_string()) };
                    }
                }
                if let Some(arr) = msg.payload["click_pos"].as_array() {
                    if arr.len() == 2 {
                        if let (Some(x), Some(y)) = (arr[0].as_f64(), arr[1].as_f64()) {
                            if x.is_finite() && y.is_finite() {
                                mutated_step.click_pos = Some(((x as f32).clamp(0.0, 1.0), (y as f32).clamp(0.0, 1.0)));
                            }
                        }
                    }
                }
                if let Some(dp_val) = msg.payload.get("drag_to_pos") {
                    if dp_val.is_null() {
                        mutated_step.drag_to_pos = None;
                    } else if let Some(arr) = dp_val.as_array() {
                        if arr.len() == 2 {
                            if let (Some(x), Some(y)) = (arr[0].as_f64(), arr[1].as_f64()) {
                                if x.is_finite() && y.is_finite() {
                                    mutated_step.drag_to_pos = Some(((x as f32).clamp(0.0, 1.0), (y as f32).clamp(0.0, 1.0)));
                                }
                            }
                        }
                    }
                }
                if let Some(er_val) = msg.payload.get("element_rect") {
                    if er_val.is_null() {
                        mutated_step.ui_info.element_rect = None;
                    } else if let Ok(rect) = serde_json::from_value::<NormRect>(er_val.clone()) {
                        if let Some(clean) = sanitize_norm_rect(rect) {
                            mutated_step.ui_info.element_rect = Some(clean);
                        }
                    }
                }
                if let Some(hr_val) = msg.payload.get("highlight_rects") {
                    if let Ok(rects) = serde_json::from_value::<Vec<NormRect>>(hr_val.clone()) {
                        let clean_rects: Vec<NormRect> =
                            rects.into_iter().filter_map(sanitize_norm_rect).collect();
                        mutated_step.highlight_rects = clean_rects.clone();
                        mutated_step.ui_info.element_rect = clean_rects.first().copied();
                        if msg.payload.get("show_field_highlight").is_none() {
                            mutated_step.show_field_highlight = Some(!clean_rects.is_empty());
                        }
                    }
                }
                if let Some(rects_val) = msg.payload.get("blur_rects") {
                    if let Ok(rects) = serde_json::from_value::<Vec<NormRect>>(rects_val.clone()) {
                        let clean_rects: Vec<NormRect> =
                            rects.into_iter().filter_map(sanitize_norm_rect).collect();
                        if mutated_step.blur_rects != clean_rects {
                            mutated_step.blur_rects = clean_rects;
                            needs_snapshot = true;
                        }
                    }
                }

                // Skip no-op updates so clicking the active crop button never destroys redo history!
                let unchanged = serde_json::to_string(&prev_step_snapshot).ok()
                    == serde_json::to_string(&mutated_step).ok();
                if unchanged {
                    return;
                }

                let is_text_only = msg.payload.get("kind").is_none()
                    && msg.payload.get("crop_mode").is_none()
                    && msg.payload.get("zoom_level").is_none()
                    && msg.payload.get("show_click_indicator").is_none()
                    && msg.payload.get("show_field_highlight").is_none()
                    && msg.payload.get("click_pos").is_none()
                    && msg.payload.get("drag_to_pos").is_none()
                    && msg.payload.get("element_rect").is_none()
                    && msg.payload.get("highlight_rects").is_none()
                    && msg.payload.get("blur_rects").is_none()
                    && msg.payload.get("flagged_misclick").is_none();
                if is_text_only {
                    st.record_undo_coalesced(&format!("step-text:{step_id}"));
                } else {
                    st.record_undo();
                }
                st.project.steps[step_idx] = mutated_step;
                st.project_dirty = true;
                auto_saver.schedule(st.project.clone(), st.project_dir.clone());
            }
            if needs_snapshot {
                push_snapshot(shared, webview, recorder.as_ref());
            } else {
                push_history_only(shared, webview);
            }
        }
        "replace_step_image" => {
            if recorder.is_some() || *stopping_recording {
                return;
            }
            let step_id = msg.payload["id"].as_str().map(str::to_string);
            let Some(img_path) = parented_dialog(window)
                .set_title("Kies een afbeelding voor deze dia")
                .add_filter("Afbeeldingen (*.png, *.jpg, *.webp, *.bmp)", &["png", "jpg", "jpeg", "webp", "bmp"])
                .pick_file()
            else {
                return;
            };
            match read_image_file_capped(&img_path) {
                Ok(bytes) => {
                    match apply_image_bytes_to_step(shared, step_id.as_deref(), &bytes, false) {
                        Ok(target_id) => {
                            push_snapshot(shared, webview, recorder.as_ref());
                            push_js(webview, "select_step", json!({ "id": target_id }));
                            push_js(
                                webview,
                                "toast",
                                json!({
                                    "kind": "success",
                                    "title": "Afbeelding bijgewerkt",
                                    "message": "De nieuwe afbeelding staat direct op deze dia (Ctrl+Z om ongedaan te maken)."
                                }),
                            );
                        }
                        Err(e) => push_js(webview, "error", json!({ "message": e })),
                    }
                }
                Err(e) => push_js(webview, "error", json!({ "message": e })),
            }
        }
        "paste_step_image" => {
            if recorder.is_some() || *stopping_recording {
                return;
            }
            let step_id = msg.payload["id"].as_str().map(str::to_string);
            let Some(b64) = msg.payload["image_base64"].as_str() else { return };
            let raw_b64 = b64.split_once(',').map(|(_, rest)| rest).unwrap_or(b64);
            match base64::engine::general_purpose::STANDARD.decode(raw_b64) {
                Ok(bytes) => match apply_image_bytes_to_step(shared, step_id.as_deref(), &bytes, false) {
                    Ok(target_id) => {
                        push_snapshot(shared, webview, recorder.as_ref());
                        push_js(webview, "select_step", json!({ "id": target_id }));
                        push_js(
                            webview,
                            "toast",
                            json!({
                                "kind": "success",
                                "title": "Afbeelding geplakt",
                                "message": "De gekopieerde schermafbeelding staat nu op deze dia."
                            }),
                        );
                    }
                    Err(e) => push_js(webview, "error", json!({ "message": e })),
                },
                Err(_) => push_js(webview, "error", json!({ "message": "Kon de geplakte afbeelding niet verwerken." })),
            }
        }
        "add_note_step" => {
            if recorder.is_some() || *stopping_recording {
                return;
            }
            let (new_id, save_err) = {
                let Ok(mut st) = shared.lock() else { return };
                st.record_undo();
                let step = Step::new_manual(
                    "Notitie / Uitleg",
                    "Voeg hier extra uitleg toe voor de gebruiker.",
                );
                let id = step.id.clone();
                st.project.steps.push(step);
                st.cover_cache.clear();
                st.sync_active_in_cached_library();
                st.project_dirty = false;
                let dir = st.project_dir.clone();
                (id, st.project.save_to_dir(&dir).err())
            };
            push_snapshot(shared, webview, recorder.as_ref());
            push_js(webview, "select_step", json!({ "id": new_id }));
            if let Some(e) = save_err {
                push_js(webview, "error", json!({ "message": format!("Opslaan mislukt: {e}") }));
            }
        }
        "duplicate_step" => {
            if recorder.is_some() || *stopping_recording {
                return;
            }
            let Some(step_id) = msg.payload["id"].as_str() else { return };
            let (new_id, save_err) = {
                let Ok(mut st) = shared.lock() else { return };
                let pos = st.project.steps.iter().position(|s| s.id == step_id);
                let Some(idx) = pos else { return };
                st.record_undo();
                let mut copy = st.project.steps[idx].clone();
                copy.id = uuid::Uuid::new_v4().to_string();
                let id = copy.id.clone();
                st.project.steps.insert(idx + 1, copy);
                st.cover_cache.clear();
                st.sync_active_in_cached_library();
                st.project_dirty = false;
                let dir = st.project_dir.clone();
                (id, st.project.save_to_dir(&dir).err())
            };
            push_snapshot(shared, webview, recorder.as_ref());
            push_js(webview, "select_step", json!({ "id": new_id }));
            if let Some(e) = save_err {
                push_js(webview, "error", json!({ "message": format!("Opslaan mislukt: {e}") }));
            }
        }
        "delete_step" => {
            if recorder.is_some() || *stopping_recording {
                return;
            }
            let Some(step_id) = msg.payload["id"].as_str() else { return };
            let (deleted, save_err) = if let Ok(mut st) = shared.lock() {
                if st.project.steps.iter().any(|s| s.id == step_id) {
                    st.record_undo();
                    st.project.steps.retain(|s| s.id != step_id);
                    st.cover_cache.clear();
                    st.sync_active_in_cached_library();
                    st.project_dirty = false;
                    let dir = st.project_dir.clone();
                    (true, st.project.save_to_dir(&dir).err())
                } else {
                    (false, None)
                }
            } else {
                (false, None)
            };
            if deleted {
                push_snapshot(shared, webview, recorder.as_ref());
                if let Some(e) = save_err {
                    push_js(webview, "error", json!({ "message": format!("Opslaan mislukt: {e}") }));
                }
            }
        }
        "reorder_steps" => {
            if recorder.is_some() || *stopping_recording {
                return;
            }
            let Ok(ids) = serde_json::from_value::<Vec<String>>(msg.payload["ids"].clone()) else {
                return;
            };
            let (changed, save_err) = if let Ok(mut st) = shared.lock() {
                let original_order: Vec<String> =
                    st.project.steps.iter().map(|s| s.id.clone()).collect();
                let mut reordered_indices: Vec<usize> = Vec::with_capacity(original_order.len());
                let mut seen = std::collections::HashSet::with_capacity(original_order.len());
                for id in &ids {
                    if let Some(idx) = original_order.iter().position(|orig| orig == id) {
                        if seen.insert(idx) {
                            reordered_indices.push(idx);
                        }
                    }
                }
                // Preserve deterministic original order for any step omitted from `ids`
                for idx in 0..original_order.len() {
                    if seen.insert(idx) {
                        reordered_indices.push(idx);
                    }
                }
                let is_noop = reordered_indices
                    .iter()
                    .enumerate()
                    .all(|(pos, &idx)| pos == idx);
                if is_noop {
                    (false, None)
                } else {
                    st.record_undo();
                    let old_steps = std::mem::take(&mut st.project.steps);
                    let mut slots: Vec<Option<Step>> = old_steps.into_iter().map(Some).collect();
                    let mut reordered = Vec::with_capacity(slots.len());
                    for idx in reordered_indices {
                        if let Some(s) = slots[idx].take() {
                            reordered.push(s);
                        }
                    }
                    st.project.steps = reordered;
                    st.cover_cache.clear();
                    let dir = st.project_dir.clone();
                    (true, st.project.save_to_dir(&dir).err())
                }
            } else {
                (false, None)
            };
            if changed {
                push_snapshot(shared, webview, recorder.as_ref());
                if let Some(e) = save_err {
                    push_js(webview, "error", json!({ "message": format!("Opslaan mislukt: {e}") }));
                }
            }
        }
        "clear_all_steps" => {
            if recorder.is_some() || *stopping_recording {
                return;
            }
            let (cleared, save_err) = if let Ok(mut st) = shared.lock() {
                if st.project.steps.is_empty() {
                    (false, None)
                } else {
                    st.record_undo();
                    st.project.steps.clear();
                    st.raw_cache.clear();
                    st.encoded_shot_cache.clear();
                    st.cover_cache.clear();
                    st.sync_active_in_cached_library();
                    st.project_dirty = false;
                    let dir = st.project_dir.clone();
                    (true, st.project.save_to_dir(&dir).err())
                }
            } else {
                (false, None)
            };
            if !cleared {
                return;
            }
            push_snapshot(shared, webview, recorder.as_ref());
            if let Some(e) = save_err {
                push_js(webview, "error", json!({ "message": format!("Opslaan mislukt: {e}") }));
            } else {
                push_js(
                    webview,
                    "toast",
                    json!({
                        "kind": "info",
                        "title": "Alle dia's gewist",
                        "message": "Met Ctrl+Z kun je de dia's direct weer terughalen."
                    }),
                );
            }
        }
        // --- Library & Project Management ---
        "save_now" => {
            if recorder.is_some() || *stopping_recording {
                return;
            }
            auto_saver.flush();
            if let Ok(mut st) = shared.lock() {
                st.project.branding = st.settings.branding.clone();
                let dir = st.project_dir.clone();
                match st.project.save_to_dir(&dir) {
                    Ok(_) => {
                        st.project_dirty = false;
                        st.sync_active_in_cached_library();
                        drop(st);
                        push_snapshot(shared, webview, recorder.as_ref());
                        push_js(
                            webview,
                            "toast",
                            json!({
                                "kind": "success",
                                "title": "Opgeslagen in Bibliotheek",
                                "message": "Je handleiding is veilig lokaal opgeslagen."
                            }),
                        );
                    }
                    Err(e) => {
                        push_js(webview, "error", json!({ "message": format!("Opslaan mislukt: {e}") }));
                    }
                }
            }
        }
        "create_new_guide" => {
            if recorder.is_some() || *stopping_recording {
                return;
            }
            auto_saver.flush();
            let custom_title = msg.payload["title"]
                .as_str()
                .filter(|s| !s.trim().is_empty())
                .map(str::to_string);
            let ok = {
                let Ok(mut st) = shared.lock() else { return };
                let eff_lang = i18n::resolve_effective_language(&st.settings.language).to_string();
                let title = custom_title
                    .unwrap_or_else(|| Step::default_new_guide_title(&eff_lang).to_string());
                let branding = st.settings.branding.clone();
                match library::create_new_guide_localized(&title, branding, &eff_lang) {
                    Ok((proj, dir)) => {
                        st.project = proj;
                        st.project_dir = dir;
                        st.project_dirty = false;
                        st.clear_caches_and_history();
                        st.sync_active_in_cached_library();
                        Ok(())
                    }
                    Err(e) => Err(e),
                }
            };
            match ok {
                Ok(()) => {
                    push_snapshot_with_sync(shared, webview, recorder.as_ref(), true);
                    push_js(webview, "switch_view", json!({ "view": "editor" }));
                }
                Err(e) => push_js(webview, "error", json!({ "message": e })),
            }
        }
        "open_library_guide" => {
            if recorder.is_some() || *stopping_recording {
                return;
            }
            auto_saver.flush();
            let Some(dir_name) = msg.payload["dir_name"].as_str() else { return };
            let res = library::load_guide_by_dir_name(dir_name);
            match res {
                Ok((proj, dir)) => {
                    if let Ok(mut st) = shared.lock() {
                        st.project = proj;
                        st.project_dir = dir;
                        st.project_dirty = false;
                        st.clear_caches_and_history();
                    }
                    push_snapshot_with_sync(shared, webview, recorder.as_ref(), true);
                    push_js(webview, "switch_view", json!({ "view": "editor" }));
                }
                Err(e) => push_js(webview, "error", json!({ "message": e })),
            }
        }
        "duplicate_library_guide" => {
            if recorder.is_some() || *stopping_recording {
                return;
            }
            auto_saver.flush();
            let Some(dir_name) = msg.payload["dir_name"].as_str() else { return };
            match library::duplicate_guide(dir_name) {
                Ok((proj, dir)) => {
                    if let Ok(mut st) = shared.lock() {
                        st.project = proj;
                        st.project_dir = dir;
                        st.project_dirty = false;
                        st.clear_caches_and_history();
                        st.sync_active_in_cached_library();
                    }
                    push_snapshot_with_sync(shared, webview, recorder.as_ref(), true);
                    push_js(
                        webview,
                        "toast",
                        json!({ "kind": "success", "title": "Handleiding gedupliceerd", "message": "Kopie toegevoegd aan je bibliotheek." }),
                    );
                }
                Err(e) => push_js(webview, "error", json!({ "message": e })),
            }
        }
        "delete_library_guide" => {
            if recorder.is_some() || *stopping_recording {
                return;
            }
            auto_saver.flush();
            let Some(dir_name) = msg.payload["dir_name"].as_str() else { return };
            let deleting_current = {
                let Ok(st) = shared.lock() else { return };
                st.project_dir
                    .file_name()
                    .and_then(|s| s.to_str())
                    == Some(dir_name)
            };
            match library::delete_guide(dir_name) {
                Ok(()) => {
                    if deleting_current {
                        let lib = library::list_library();
                        if let Ok(mut st) = shared.lock() {
                            st.cached_library = lib.clone();
                            if let Some(next) = lib.first() {
                                if let Ok((p, d)) = library::load_guide_by_dir_name(&next.dir_name) {
                                    st.project = p;
                                    st.project_dir = d;
                                    st.project_dirty = false;
                                    st.clear_caches_and_history();
                                }
                            } else {
                                // Keep the library genuinely empty (0 guides) instead of spawning a ghost empty card on disk!
                                let eff_lang = i18n::resolve_effective_language(&st.settings.language).to_string();
                                let branding = st.settings.branding.clone();
                                let p = Project::new_localized(
                                    Step::default_new_guide_title(&eff_lang),
                                    branding,
                                    &eff_lang,
                                );
                                let d = library::reserve_new_guide_dir(&p);
                                st.project = p;
                                st.project_dir = d;
                                st.project_dirty = false;
                                st.clear_caches_and_history();
                                st.cached_library.clear();
                            }
                        }
                    } else if let Ok(mut st) = shared.lock() {
                        st.cached_library.retain(|e| e.dir_name != dir_name);
                        st.cover_cache.clear();
                    }
                    push_snapshot_with_sync(shared, webview, recorder.as_ref(), deleting_current);
                    push_js(
                        webview,
                        "toast",
                        json!({ "kind": "info", "title": "Verwijderd uit bibliotheek", "message": "De handleiding is verwijderd." }),
                    );
                }
                Err(e) => push_js(webview, "error", json!({ "message": e })),
            }
        }
        "load_demo_guide" => {
            if recorder.is_some() || *stopping_recording {
                return;
            }
            auto_saver.flush();
            let ok = {
                let Ok(mut st) = shared.lock() else { return };
                let demo_dir = library::library_root_dir().join("demo-factuurportaal");
                match sample::create_demo_project(&demo_dir, st.settings.branding.clone()) {
                    Ok(p) => {
                        st.project = p;
                        st.project_dir = demo_dir;
                        st.project_dirty = false;
                        st.clear_caches_and_history();
                        st.sync_active_in_cached_library();
                        Ok(())
                    }
                    Err(e) => Err(e),
                }
            };
            match ok {
                Ok(()) => {
                    push_snapshot_with_sync(shared, webview, recorder.as_ref(), true);
                    push_js(webview, "switch_view", json!({ "view": "editor" }));
                    push_js(
                        webview,
                        "toast",
                        json!({ "kind": "success", "title": "Voorbeeldhandleiding geladen", "message": "FactuurPortaal staat klaar om te bewerken of te exporteren." }),
                    );
                }
                Err(e) => push_js(webview, "error", json!({ "message": e })),
            }
        }
        "open_project_file" => {
            if recorder.is_some() || *stopping_recording {
                return;
            }
            auto_saver.flush();
            if let Some(p) = parented_dialog(window)
                .add_filter("GuideSlide Handleiding (*.guideslide)", &["guideslide", "json"])
                .add_filter("GuideSlide Instellingen (*.gsconfig)", &["gsconfig"])
                .pick_file()
            {
                let ext = p
                    .extension()
                    .and_then(|s| s.to_str())
                    .unwrap_or("")
                    .to_ascii_lowercase();
                if ext == "guideslide" {
                    let local_branding = shared
                        .lock()
                        .map(|st| st.settings.branding.clone())
                        .unwrap_or_default();
                    match manual_bundle::import_manual_bundle(&p, local_branding) {
                        Ok((proj, dir, summary)) => {
                            if let Ok(mut st) = shared.lock() {
                                st.project = proj;
                                st.project_dir = dir;
                                st.project_dirty = false;
                                st.clear_caches_and_history();
                                st.sync_active_in_cached_library();
                            }
                            push_snapshot_with_sync(shared, webview, recorder.as_ref(), true);
                            push_js(webview, "switch_view", json!({ "view": "editor" }));
                            push_js(
                                webview,
                                "toast",
                                json!({
                                    "kind": "success",
                                    "title": "Handleiding geïmporteerd",
                                    "message": format!("'{}' ({}) staat nu in je bibliotheek en is klaar om te bewerken.", summary.title, summary.summary_nl())
                                }),
                            );
                        }
                        Err(e) => push_js(webview, "error", json!({ "message": e })),
                    }
                } else if ext == "gsconfig" {
                    match settings_bundle::import_settings_bundle(&p) {
                        Ok((imported, summary)) => {
                            let new_dark = imported.dark_mode;
                            if let Ok(mut st) = shared.lock() {
                                st.project.branding = imported.branding.clone();
                                st.settings = imported;
                                let _ = st.settings.save();
                                st.settings_dirty = false;
                                let dir = st.project_dir.clone();
                                let _ = st.project.save_to_dir(&dir);
                                st.project_dirty = false;
                            }
                            apply_window_dark_titlebar(window, new_dark);
                            push_snapshot(shared, webview, recorder.as_ref());
                            push_js(
                                webview,
                                "toast",
                                json!({
                                    "kind": "success",
                                    "title": "Instellingen overgenomen",
                                    "message": format!("Geïmporteerd: {}.", summary.summary_nl())
                                }),
                            );
                        }
                        Err(e) => push_js(webview, "error", json!({ "message": e })),
                    }
                } else {
                    match Project::load_from_file(&p) {
                        Ok((proj, dir)) => {
                            if let Ok(mut st) = shared.lock() {
                                st.project = proj;
                                st.project_dir = dir;
                                st.project_dirty = false;
                                st.clear_caches_and_history();
                                st.sync_active_in_cached_library();
                            }
                            push_snapshot_with_sync(shared, webview, recorder.as_ref(), true);
                            push_js(webview, "switch_view", json!({ "view": "editor" }));
                        }
                        Err(e) => push_js(webview, "error", json!({ "message": e })),
                    }
                }
            }
        }
        // --- Settings & Style Profiles ---
        "update_settings" => {
            if let Ok(mut new_settings) = serde_json::from_value::<AppSettings>(msg.payload) {
                sanitize_branding_paths(&mut new_settings.branding);
                for prof in &mut new_settings.profiles {
                    sanitize_branding_paths(&mut prof.branding);
                }
                new_settings.ensure_profiles_consistent();
                let new_dark = new_settings.dark_mode;
                let mut save_err: Option<String> = None;
                if let Ok(mut st) = shared.lock() {
                    st.project.branding = new_settings.branding.clone();
                    st.settings = new_settings;
                    if let Err(e) = st.settings.save() {
                        save_err = Some(e);
                    }
                    st.settings_dirty = false;
                    if st.project_dir.join("project.json").exists() {
                        st.project_dirty = true;
                        auto_saver.schedule(st.project.clone(), st.project_dir.clone());
                    }
                }
                apply_window_dark_titlebar(window, new_dark);
                push_snapshot(shared, webview, recorder.as_ref());
                if let Some(err) = save_err {
                    push_js(
                        webview,
                        "toast",
                        json!({
                            "kind": "error",
                            "title": "Instellingen konden niet worden opgeslagen",
                            "message": err
                        }),
                    );
                }
            }
        }
        "create_profile" => {
            let new_id = uuid::Uuid::new_v4().to_string();
            let created_name = {
                let Ok(mut st) = shared.lock() else { return };
                st.settings.ensure_profiles_consistent();
                let next_num = st.settings.profiles.len() + 1;
                let name = msg.payload["name"]
                    .as_str()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_string)
                    .unwrap_or_else(|| format!("Sjabloon {next_num}"));
                let branding = BrandingConfig::default();
                st.settings.profiles.push(StyleProfile {
                    id: new_id.clone(),
                    name: name.clone(),
                    branding,
                });
                st.settings.active_profile_id = new_id.clone();
                st.settings.ensure_profiles_consistent();
                st.project.branding = st.settings.branding.clone();
                let _ = st.settings.save();
                if st.project_dir.join("project.json").exists() {
                    let dir = st.project_dir.clone();
                    let _ = st.project.save_to_dir(&dir);
                }
                name
            };
            push_snapshot(shared, webview, recorder.as_ref());
            push_js(
                webview,
                "toast",
                json!({
                    "kind": "success",
                    "title": "Sjabloon aangemaakt",
                    "message": format!("'{created_name}' is nu actief. Pas naam, kleur, logo of bestanden aan.")
                }),
            );
        }
        "select_profile" => {
            let Some(pid) = msg.payload["id"].as_str() else { return };
            if let Ok(mut st) = shared.lock() {
                if st.settings.profiles.iter().any(|p| p.id == pid) {
                    st.settings.active_profile_id = pid.to_string();
                    st.settings.ensure_profiles_consistent();
                    st.project.branding = st.settings.branding.clone();
                    let _ = st.settings.save();
                    let dir = st.project_dir.clone();
                    let _ = st.project.save_to_dir(&dir);
                }
            }
            push_snapshot(shared, webview, recorder.as_ref());
        }
        "delete_profile" => {
            let Some(pid) = msg.payload["id"].as_str() else { return };
            let deleted = {
                let Ok(mut st) = shared.lock() else { return };
                st.settings.ensure_profiles_consistent();
                if st.settings.profiles.len() <= 1 {
                    None
                } else if let Some(idx) = st.settings.profiles.iter().position(|p| p.id == pid) {
                    let removed = st.settings.profiles.remove(idx);
                    brand_import::delete_profile_assets(&removed.id, &removed.branding);
                    st.settings.ensure_profiles_consistent();
                    st.project.branding = st.settings.branding.clone();
                    let _ = st.settings.save();
                    let dir = st.project_dir.clone();
                    let _ = st.project.save_to_dir(&dir);
                    Some(removed.name)
                } else {
                    None
                }
            };
            if let Some(name) = deleted {
                push_snapshot(shared, webview, recorder.as_ref());
                push_js(
                    webview,
                    "toast",
                    json!({
                        "kind": "info",
                        "title": "Sjabloon verwijderd",
                        "message": format!("'{name}' en de gekoppelde bestanden zijn verwijderd.")
                    }),
                );
            }
        }
        "export_settings_bundle" => {
            let candidate_settings = serde_json::from_value::<AppSettings>(msg.payload.clone())
                .ok()
                .map(|mut s| {
                    s.ensure_profiles_consistent();
                    s
                })
                .or_else(|| shared.lock().ok().map(|st| st.settings.clone()));
            let Some(settings_to_export) = candidate_settings else {
                return;
            };
            let default_name = settings_bundle::suggested_export_filename(&settings_to_export);
            if let Some(dest) = parented_dialog(window)
                .set_file_name(&default_name)
                .add_filter("GuideSlide Instellingen", &["gsconfig"])
                .save_file()
            {
                let dest = ensure_extension(dest, "gsconfig");
                match settings_bundle::export_settings_bundle(&settings_to_export, &dest) {
                    Ok(summary) => {
                        let folder = dest
                            .parent()
                            .map(|p| p.to_string_lossy().to_string())
                            .unwrap_or_default();
                        let filename = dest
                            .file_name()
                            .and_then(|s| s.to_str())
                            .unwrap_or("GuideSlide-Instellingen.gsconfig")
                            .to_string();
                        push_js(
                            webview,
                            "settings_bundle_done",
                            json!({
                                "action": "export",
                                "ok": true,
                                "filename": filename,
                                "path": dest.to_string_lossy(),
                                "folder": folder,
                                "summary": summary.summary_nl(),
                            }),
                        );
                    }
                    Err(e) => {
                        push_js(
                            webview,
                            "settings_bundle_done",
                            json!({ "action": "export", "ok": false, "error": e }),
                        );
                    }
                }
            }
        }
        "import_settings_bundle" => {
            if recorder.is_some() || *stopping_recording {
                return;
            }
            if let Some(src) = parented_dialog(window)
                .add_filter("GuideSlide Instellingen", &["gsconfig"])
                .pick_file()
            {
                match settings_bundle::import_settings_bundle(&src) {
                    Ok((imported, summary)) => {
                        let new_dark = imported.dark_mode;
                        if let Ok(mut st) = shared.lock() {
                            st.project.branding = imported.branding.clone();
                            st.settings = imported;
                            let _ = st.settings.save();
                            st.settings_dirty = false;
                            let dir = st.project_dir.clone();
                            let _ = st.project.save_to_dir(&dir);
                            st.project_dirty = false;
                        }
                        apply_window_dark_titlebar(window, new_dark);
                        push_snapshot(shared, webview, recorder.as_ref());
                        let filename = src
                            .file_name()
                            .and_then(|s| s.to_str())
                            .unwrap_or("instellingen.gsconfig")
                            .to_string();
                        push_js(
                            webview,
                            "settings_bundle_done",
                            json!({
                                "action": "import",
                                "ok": true,
                                "filename": filename,
                                "summary": summary.summary_nl(),
                            }),
                        );
                    }
                    Err(e) => {
                        push_js(
                            webview,
                            "settings_bundle_done",
                            json!({ "action": "import", "ok": false, "error": e }),
                        );
                    }
                }
            }
        }
        // --- 100% Local Windows OCR & Screenshot Inspection (zero AI models) ---
        "smart_offline_polish" => {
            if recorder.is_some() || *stopping_recording {
                return;
            }
            if EXPORT_TASK_RUNNING.load(Ordering::SeqCst) {
                push_js(webview, "toast", json!({ "kind": "info", "title": "Even geduld", "message": "Er loopt nog een export. Wacht even tot deze klaar is." }));
                return;
            }
            if AI_TASK_RUNNING.swap(true, Ordering::SeqCst) {
                push_js(
                    webview,
                    "toast",
                    json!({ "kind": "info", "title": "Even geduld", "message": "De foto-controle loopt al. Klik op Annuleren om eerst te stoppen." }),
                );
                return;
            }
            auto_saver.flush();
            let (proj, pdir) = {
                let Ok(st) = shared.lock() else {
                    AI_TASK_RUNNING.store(false, Ordering::SeqCst);
                    return;
                };
                (st.project.clone(), st.project_dir.clone())
            };
            if proj.steps.is_empty() {
                AI_TASK_RUNNING.store(false, Ordering::SeqCst);
                push_js(
                    webview,
                    "error",
                    json!({ "message": "Voeg eerst een paar dia's toe voordat je de foto's laat controleren." }),
                );
                return;
            }
            ai::reset_cancel_flag();
            let p = proxy.clone();
            let _ = p.send_event(UserEvent::BgProgress {
                task: "photo_check".to_string(),
                progress: 0.05,
                text: "Foto's bekijken en controleren…".to_string(),
            });
            thread::spawn(move || {
                let p_prog = p.clone();
                let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    ai::smart_offline_polish_with_progress(&proj, &pdir, move |frac, text| {
                        let _ = p_prog.send_event(UserEvent::BgProgress {
                            task: "photo_check".to_string(),
                            progress: frac,
                            text,
                        });
                    })
                }));
                AI_TASK_RUNNING.store(false, Ordering::SeqCst);
                match outcome {
                    Ok(Ok(res)) => {
                        let _ = p.send_event(UserEvent::BgAiPolishDone(res));
                    }
                    Ok(Err(e)) if e == ai::CANCELLED_ERR => {
                        let _ = p.send_event(UserEvent::BgAiCancelled(
                            "De foto-controle is gestopt. Je originele teksten zijn ongewijzigd gebleven.".to_string(),
                        ));
                    }
                    Ok(Err(e)) => {
                        let _ = p.send_event(UserEvent::BgError(e));
                    }
                    Err(_) => {
                        let _ = p.send_event(UserEvent::BgError(
                            "Er ging iets onverwachts mis tijdens het controleren van de foto's.".to_string(),
                        ));
                    }
                }
            });
        }
        "recognize_step_button" => {
            if recorder.is_some() || *stopping_recording {
                return;
            }
            let Some(step_id) = msg.payload["id"].as_str().map(str::to_string) else {
                return;
            };
            if AI_TASK_RUNNING.swap(true, Ordering::SeqCst) {
                return;
            }
            auto_saver.flush();
            let req = {
                let Ok(st) = shared.lock() else {
                    AI_TASK_RUNNING.store(false, Ordering::SeqCst);
                    return;
                };
                let step = st.project.steps.iter().find(|s| s.id == step_id).cloned();
                let lang = if !st.project.language.trim().is_empty() {
                    st.project.effective_language().to_string()
                } else {
                    i18n::resolve_effective_language(&st.settings.language).to_string()
                };
                step.map(|s| (st.project.id.clone(), s, st.project_dir.clone(), lang))
            };
            let Some((project_id, step, pdir, lang)) = req else {
                AI_TASK_RUNNING.store(false, Ordering::SeqCst);
                return;
            };
            let p = proxy.clone();
            thread::spawn(move || {
                let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    ai::analyze_step_vision_for_lang(&step, &pdir, &lang)
                }));
                AI_TASK_RUNNING.store(false, Ordering::SeqCst);
                let result = match outcome {
                    Ok(r) => r,
                    Err(_) => Err("Windows OCR liep onverwacht vast bij deze dia.".to_string()),
                };
                let _ = p.send_event(UserEvent::BgRecognizeStepDone {
                    project_id,
                    step_id,
                    result,
                });
            });
        }
        "set_guide_language" => {
            if recorder.is_some() || *stopping_recording {
                return;
            }
            auto_saver.flush();
            let raw_lang = msg.payload["language"].as_str().unwrap_or("en");
            let meta = i18n::language_meta(raw_lang);
            let convert_steps = msg.payload["convert_steps"].as_bool().unwrap_or(true);
            let create_copy = msg.payload["create_copy"].as_bool().unwrap_or(false);

            let res: Result<(usize, String, bool), String> = {
                let Ok(mut st) = shared.lock() else { return };
                if create_copy {
                    match library::duplicate_project_as_translation(
                        &st.project,
                        &st.project_dir,
                        meta.code,
                    ) {
                        Ok((mut copy, copy_dir)) => {
                            let base_no_tag = library::strip_lang_tag_suffix(&copy.title).to_string();
                            copy.title = base_no_tag;
                            let changed = copy.convert_language_quick(meta.code, convert_steps);
                            copy.title = library::append_lang_tag_suffix(&copy.title, meta.code);
                            match copy.save_to_dir(&copy_dir) {
                                Ok(_) => {
                                    let new_title = copy.title.clone();
                                    st.project = copy;
                                    st.project_dir = copy_dir;
                                    st.project_dirty = false;
                                    st.clear_caches_and_history();
                                    st.sync_active_in_cached_library();
                                    Ok((changed, new_title, true))
                                }
                                Err(e) => Err(format!("Kon de vertaalde kopie niet opslaan: {e}")),
                            }
                        }
                        Err(e) => Err(format!("Kon geen vertaalde kopie maken: {e}")),
                    }
                } else {
                    st.record_undo();
                    let changed = st.project.convert_language_quick(meta.code, convert_steps);
                    st.cover_cache.clear();
                    st.sync_active_in_cached_library();
                    let dir = st.project_dir.clone();
                    let title = st.project.title.clone();
                    match st.project.save_to_dir(&dir) {
                        Ok(_) => {
                            st.project_dirty = false;
                            Ok((changed, title, false))
                        }
                        Err(e) => Err(format!("Kon taalwijziging niet opslaan: {e}")),
                    }
                }
            };

            match res {
                Ok((changed, new_title, copied)) => {
                    push_snapshot_with_sync(shared, webview, recorder.as_ref(), true);
                    let message = if copied {
                        if convert_steps {
                            format!(
                                "Opgeslagen als '{}' in je Bibliotheek ({} opgenomen stappen omgezet).",
                                new_title, changed
                            )
                        } else {
                            format!(
                                "Opgeslagen als '{}' met export- en opnametaal {}.",
                                new_title, meta.native_name
                            )
                        }
                    } else if convert_steps {
                        format!(
                            "Taal ingesteld op {} en {} opgenomen stappen omgezet. Met Ctrl+Z maak je dit ongedaan.",
                            meta.native_name, changed
                        )
                    } else {
                        format!(
                            "Export- en opnametaal ingesteld op {} (bestaande teksten ongewijzigd).",
                            meta.native_name
                        )
                    };
                    push_js(
                        webview,
                        "toast",
                        json!({
                            "kind": "success",
                            "title": format!("Taal: {}", meta.native_name),
                            "message": message
                        }),
                    );
                }
                Err(e) => push_js(webview, "error", json!({ "message": e })),
            }
        }
        // --- OTA Updates (disabled in Microsoft Store MSIX builds per Store Policy 10.2.5) ---
        "check_updates" => {
            if updater::is_running_as_msix() {
                push_js(
                    webview,
                    "toast",
                    json!({
                        "kind": "info",
                        "title": "Microsoft Store",
                        "message": "Updates worden automatisch beheerd via de Microsoft Store."
                    }),
                );
                return;
            }
            push_js(
                webview,
                "update_status",
                json!({ "checking": true, "info": Value::Null, "error": Value::Null, "manual": true }),
            );
            let p = proxy.clone();
            thread::spawn(move || {
                let result = updater::check_for_update();
                let _ = p.send_event(UserEvent::BgUpdateChecked {
                    manual: true,
                    result,
                });
            });
        }
        "install_update" => {
            if updater::is_running_as_msix() {
                push_js(
                    webview,
                    "toast",
                    json!({
                        "kind": "info",
                        "title": "Microsoft Store",
                        "message": "Updates worden automatisch beheerd via de Microsoft Store."
                    }),
                );
                return;
            }
            if recorder.is_some() || *stopping_recording {
                push_js(
                    webview,
                    "error",
                    json!({ "message": "Stop eerst je opname voordat je een update installeert.", "clear_progress": false }),
                );
                return;
            }
            if AI_TASK_RUNNING.load(Ordering::SeqCst) {
                push_js(
                    webview,
                    "toast",
                    json!({
                        "kind": "info",
                        "title": "Even geduld",
                        "message": "Wacht eerst tot de foto-controle klaar is of klik op Annuleren."
                    }),
                );
                return;
            }
            if UPDATE_TASK_RUNNING.swap(true, Ordering::SeqCst) {
                push_js(
                    webview,
                    "toast",
                    json!({
                        "kind": "info",
                        "title": "Update loopt al",
                        "message": "De update wordt al gedownload."
                    }),
                );
                return;
            }
            let info_opt = shared
                .lock()
                .ok()
                .and_then(|s| s.latest_update.clone())
                .filter(|u| u.update_available);
            let Some(info) = info_opt else {
                UPDATE_TASK_RUNNING.store(false, Ordering::SeqCst);
                push_js(
                    webview,
                    "error",
                    json!({ "message": "Er staat op dit moment geen update klaar. Controleer eerst opnieuw op updates.", "clear_progress": false }),
                );
                return;
            };
            updater::reset_cancel_flag();
            let p = proxy.clone();
            let _ = p.send_event(UserEvent::BgProgress {
                task: "ota_update".to_string(),
                progress: 0.03,
                text: format!("Update v{} voorbereiden…", info.latest_version),
            });
            thread::spawn(move || {
                let p_prog = p.clone();
                let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    updater::download_and_verify_update(&info, move |frac, text| {
                        let _ = p_prog.send_event(UserEvent::BgProgress {
                            task: "ota_update".to_string(),
                            progress: frac,
                            text,
                        });
                    })
                }));
                UPDATE_TASK_RUNNING.store(false, Ordering::SeqCst);
                match outcome {
                    Ok(Ok(prepared)) => {
                        let _ = p.send_event(UserEvent::BgUpdateReady(prepared));
                    }
                    Ok(Err(e)) if e == updater::UPDATE_CANCELLED_ERR => {
                        let _ = p.send_event(UserEvent::BgUpdateCancelled);
                    }
                    Ok(Err(e)) => {
                        let _ = p.send_event(UserEvent::BgError(e));
                    }
                    Err(_) => {
                        let _ = p.send_event(UserEvent::BgError(
                            "Er ging iets onverwachts mis tijdens het downloaden van de update.".to_string(),
                        ));
                    }
                }
            });
        }
        "open_url" => {
            if let Some(url) = msg.payload["url"].as_str() {
                let blocked_for_store =
                    updater::is_running_as_msix() && url.to_ascii_lowercase().contains("/releases");
                if !blocked_for_store
                    && url.starts_with("https://github.com/chendo24/Guideslide")
                    && !url.chars().any(|c| c.is_whitespace() || c.is_control())
                {
                    open_url_in_browser(url);
                }
            }
        }
        "import_brand" => {
            let target = msg.payload["target"].as_str().unwrap_or("all");
            let req_profile_id = msg.payload["profile_id"]
                .as_str()
                .map(str::to_string);
            let dialog = match target {
                "word" => parented_dialog(window)
                    .set_title("Kies een Word-sjabloon (.dotx, .dotm, .docx)")
                    .add_filter(
                        "Word-sjabloon of document (.dotx, .dotm, .docx, .docm)",
                        &["dotx", "dotm", "docx", "docm"],
                    ),
                "pptx" => parented_dialog(window)
                    .set_title("Kies een PowerPoint-sjabloon (.potx, .potm, .pptx)")
                    .add_filter(
                        "PowerPoint-sjabloon of presentatie (.potx, .potm, .pptx, .pptm)",
                        &["potx", "potm", "pptx", "pptm"],
                    ),
                "logo" | "general" => parented_dialog(window)
                    .set_title("Kies een logo (.png, .jpg) of thema (.thmx, .pdf)")
                    .add_filter("Logo (.png, .jpg)", &["png", "jpg", "jpeg"])
                    .add_filter("Office-thema of PDF (.thmx, .pdf)", &["thmx", "pdf"]),
                _ => parented_dialog(window)
                    .set_title("Kies een sjabloonbestand of logo")
                    .add_filter(
                        "Alle sjablonen & logo's (.dotx, .potx, .docx, .pptx, .thmx, .pdf, logo)",
                        &[
                            "dotx", "dotm", "docx", "docm", "potx", "potm", "pptx", "pptm", "thmx",
                            "pdf", "png", "jpg", "jpeg",
                        ],
                    ),
            };
            let Some(path) = dialog.pick_file() else {
                return;
            };

            let res = {
                let Ok(mut st) = shared.lock() else { return };
                st.settings.ensure_profiles_consistent();
                let pid = req_profile_id
                    .filter(|id| st.settings.profiles.iter().any(|p| &p.id == id))
                    .unwrap_or_else(|| st.settings.active_profile_id.clone());
                let r = if let Some(prof) = st.settings.profile_by_id_mut(&pid) {
                    brand_import::import_brand_from_file_for_profile(
                        &path,
                        &pid,
                        &mut prof.branding,
                    )
                } else {
                    Err("Sjabloon niet gevonden.".to_string())
                };
                if r.is_ok() {
                    st.settings.ensure_profiles_consistent();
                    st.project.branding = st.settings.branding.clone();
                    let _ = st.settings.save();
                    if st.project_dir.join("project.json").exists() {
                        let dir = st.project_dir.clone();
                        let _ = st.project.save_to_dir(&dir);
                    }
                }
                r
            };

            match res {
                Ok(info) => {
                    push_snapshot(shared, webview, recorder.as_ref());
                    push_js(
                        webview,
                        "brand_action_done",
                        json!({
                            "ok": true,
                            "action": "import",
                            "target": target,
                            "title": "Sjabloon bijgewerkt",
                            "message": info.summary
                        }),
                    );
                }
                Err(e) => {
                    push_js(
                        webview,
                        "brand_action_done",
                        json!({
                            "ok": false,
                            "action": "import",
                            "target": target,
                            "title": "Kon bestand niet laden",
                            "message": e
                        }),
                    );
                }
            }
        }
        "clear_brand" => {
            let target = msg.payload["target"].as_str().unwrap_or("all");
            let req_profile_id = msg.payload["profile_id"]
                .as_str()
                .map(str::to_string);
            if let Ok(mut st) = shared.lock() {
                st.settings.ensure_profiles_consistent();
                let pid = req_profile_id
                    .filter(|id| st.settings.profiles.iter().any(|p| &p.id == id))
                    .unwrap_or_else(|| st.settings.active_profile_id.clone());
                if let Some(prof) = st.settings.profile_by_id_mut(&pid) {
                    brand_import::clear_brand_target_for_profile(&mut prof.branding, &pid, target);
                }
                st.settings.ensure_profiles_consistent();
                st.project.branding = st.settings.branding.clone();
                let _ = st.settings.save();
                if st.project_dir.join("project.json").exists() {
                    let dir = st.project_dir.clone();
                    let _ = st.project.save_to_dir(&dir);
                }
            }
            let (title, message) = match target {
                "word" => (
                    "Word-bestand verwijderd",
                    "Word-exports voor dit sjabloon gebruiken nu weer de standaard opmaak.",
                ),
                "pptx" => (
                    "PowerPoint-bestand verwijderd",
                    "PowerPoint-exports voor dit sjabloon gebruiken nu weer het standaard thema.",
                ),
                "logo" | "general" => (
                    "Logo verwijderd",
                    "Dit sjabloon gebruikt nu geen logo meer.",
                ),
                _ => (
                    "Sjabloon hersteld",
                    "Alle gekoppelde bestanden, het logo en de accentkleur van dit sjabloon staan weer op standaard.",
                ),
            };
            push_snapshot(shared, webview, recorder.as_ref());
            push_js(
                webview,
                "brand_action_done",
                json!({
                    "ok": true,
                    "action": "clear",
                    "target": target,
                    "title": title,
                    "message": message
                }),
            );
        }
        // --- Exports ---
        "export_docx" => {
            if recorder.is_some() || *stopping_recording {
                return;
            }
            if UPDATE_TASK_RUNNING.load(Ordering::SeqCst) {
                push_js(webview, "toast", json!({ "kind": "info", "title": "Even geduld", "message": "Er wordt een update gedownload. Wacht even tot deze klaar is." }));
                return;
            }
            if AI_TASK_RUNNING.load(Ordering::SeqCst) {
                push_js(webview, "toast", json!({ "kind": "info", "title": "Even geduld", "message": "De foto-controle is nog bezig. Wacht even tot deze klaar is of klik op Annuleren." }));
                return;
            }
            auto_saver.flush();
            if EXPORT_TASK_RUNNING.swap(true, Ordering::SeqCst) {
                push_js(webview, "toast", json!({ "kind": "info", "title": "Even geduld", "message": "Er loopt al een export. Wacht even tot deze klaar is." }));
                return;
            }
            let Some((mut proj, pdir)) = resolve_export_project(shared, &msg.payload) else {
                EXPORT_TASK_RUNNING.store(false, Ordering::SeqCst);
                return;
            };
            if proj.steps.is_empty() {
                EXPORT_TASK_RUNNING.store(false, Ordering::SeqCst);
                push_js(webview, "error", json!({ "message": "Geen dia's om te exporteren." }));
                return;
            }
            let def_name = format!("{}.docx", library::slugify(&proj.title));
            let Some(raw_path) = parented_dialog(window)
                .add_filter("Word Document", &["docx"])
                .set_file_name(&def_name)
                .save_file()
            else {
                EXPORT_TASK_RUNNING.store(false, Ordering::SeqCst);
                return;
            };
            let path = ensure_extension(raw_path, "docx");
            let p = proxy.clone();
            let has_tpl = proj.branding.docx_template_path.is_some();
            let _ = p.send_event(UserEvent::BgProgress {
                task: "export".to_string(),
                progress: 0.35,
                text: if has_tpl {
                    "Word (.docx) genereren in jouw sjabloon...".to_string()
                } else {
                    "Word handleiding (.docx) opbouwen...".to_string()
                },
            });
            proj.updated_at = chrono::Local::now();
            thread::spawn(move || {
                let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    docx::export_docx(&proj, &pdir, &path, 92)
                }));
                EXPORT_TASK_RUNNING.store(false, Ordering::SeqCst);
                match outcome {
                    Ok(Ok(())) => {
                        let _ = p.send_event(UserEvent::BgExportDone {
                            label: "Word document (.docx)".to_string(),
                            path,
                        });
                    }
                    Ok(Err(e)) => {
                        let _ = p.send_event(UserEvent::BgError(format!("Word export mislukt: {e}")));
                    }
                    Err(_) => {
                        let _ = p.send_event(UserEvent::BgError("Word export liep onverwacht vast.".to_string()));
                    }
                }
            });
        }
        "export_pdf" => {
            if recorder.is_some() || *stopping_recording {
                return;
            }
            if UPDATE_TASK_RUNNING.load(Ordering::SeqCst) {
                push_js(webview, "toast", json!({ "kind": "info", "title": "Even geduld", "message": "Er wordt een update gedownload. Wacht even tot deze klaar is." }));
                return;
            }
            if AI_TASK_RUNNING.load(Ordering::SeqCst) {
                push_js(webview, "toast", json!({ "kind": "info", "title": "Even geduld", "message": "De foto-controle is nog bezig. Wacht even tot deze klaar is of klik op Annuleren." }));
                return;
            }
            auto_saver.flush();
            if EXPORT_TASK_RUNNING.swap(true, Ordering::SeqCst) {
                push_js(webview, "toast", json!({ "kind": "info", "title": "Even geduld", "message": "Er loopt al een export. Wacht even tot deze klaar is." }));
                return;
            }
            let Some((mut proj, pdir)) = resolve_export_project(shared, &msg.payload) else {
                EXPORT_TASK_RUNNING.store(false, Ordering::SeqCst);
                return;
            };
            if proj.steps.is_empty() {
                EXPORT_TASK_RUNNING.store(false, Ordering::SeqCst);
                push_js(webview, "error", json!({ "message": "Geen dia's om te exporteren." }));
                return;
            }
            let def_name = format!("{}.pdf", library::slugify(&proj.title));
            let Some(raw_path) = parented_dialog(window)
                .add_filter("PDF Handleiding", &["pdf"])
                .set_file_name(&def_name)
                .save_file()
            else {
                EXPORT_TASK_RUNNING.store(false, Ordering::SeqCst);
                return;
            };
            let path = ensure_extension(raw_path, "pdf");
            let p = proxy.clone();
            let _ = p.send_event(UserEvent::BgProgress {
                task: "export".to_string(),
                progress: 0.35,
                text: "PDF handleiding opbouwen...".to_string(),
            });
            proj.updated_at = chrono::Local::now();
            thread::spawn(move || {
                let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    pdf::export_pdf(&proj, &pdir, &path, 92)
                }));
                EXPORT_TASK_RUNNING.store(false, Ordering::SeqCst);
                match outcome {
                    Ok(Ok(())) => {
                        let _ = p.send_event(UserEvent::BgExportDone {
                            label: "PDF handleiding".to_string(),
                            path,
                        });
                    }
                    Ok(Err(e)) => {
                        let _ = p.send_event(UserEvent::BgError(format!("PDF export mislukt: {e}")));
                    }
                    Err(_) => {
                        let _ = p.send_event(UserEvent::BgError("PDF export liep onverwacht vast.".to_string()));
                    }
                }
            });
        }
        "export_pptx" => {
            if recorder.is_some() || *stopping_recording {
                return;
            }
            if UPDATE_TASK_RUNNING.load(Ordering::SeqCst) {
                push_js(webview, "toast", json!({ "kind": "info", "title": "Even geduld", "message": "Er wordt een update gedownload. Wacht even tot deze klaar is." }));
                return;
            }
            if AI_TASK_RUNNING.load(Ordering::SeqCst) {
                push_js(webview, "toast", json!({ "kind": "info", "title": "Even geduld", "message": "De foto-controle is nog bezig. Wacht even tot deze klaar is of klik op Annuleren." }));
                return;
            }
            auto_saver.flush();
            if EXPORT_TASK_RUNNING.swap(true, Ordering::SeqCst) {
                push_js(webview, "toast", json!({ "kind": "info", "title": "Even geduld", "message": "Er loopt al een export. Wacht even tot deze klaar is." }));
                return;
            }
            let Some((mut proj, pdir)) = resolve_export_project(shared, &msg.payload) else {
                EXPORT_TASK_RUNNING.store(false, Ordering::SeqCst);
                return;
            };
            if proj.steps.is_empty() {
                EXPORT_TASK_RUNNING.store(false, Ordering::SeqCst);
                push_js(webview, "error", json!({ "message": "Geen dia's om te exporteren." }));
                return;
            }
            let def_name = format!("{}.pptx", library::slugify(&proj.title));
            let Some(raw_path) = parented_dialog(window)
                .add_filter("PowerPoint Presentatie", &["pptx"])
                .set_file_name(&def_name)
                .save_file()
            else {
                EXPORT_TASK_RUNNING.store(false, Ordering::SeqCst);
                return;
            };
            let path = ensure_extension(raw_path, "pptx");
            let p = proxy.clone();
            let _ = p.send_event(UserEvent::BgProgress {
                task: "export".to_string(),
                progress: 0.35,
                text: "Bewerkbare PowerPoint (.pptx) genereren...".to_string(),
            });
            proj.updated_at = chrono::Local::now();
            thread::spawn(move || {
                let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    pptx::export_pptx(&proj, &pdir, &path)
                }));
                EXPORT_TASK_RUNNING.store(false, Ordering::SeqCst);
                match outcome {
                    Ok(Ok(())) => {
                        let _ = p.send_event(UserEvent::BgExportDone {
                            label: "PowerPoint presentatie".to_string(),
                            path,
                        });
                    }
                    Ok(Err(e)) => {
                        let _ = p.send_event(UserEvent::BgError(format!("PowerPoint export mislukt: {e}")));
                    }
                    Err(_) => {
                        let _ = p.send_event(UserEvent::BgError("PowerPoint export liep onverwacht vast.".to_string()));
                    }
                }
            });
        }
        "export_mp4" => {
            if recorder.is_some() || *stopping_recording {
                return;
            }
            if UPDATE_TASK_RUNNING.load(Ordering::SeqCst) {
                push_js(webview, "toast", json!({ "kind": "info", "title": "Even geduld", "message": "Er wordt een update gedownload. Wacht even tot deze klaar is." }));
                return;
            }
            if AI_TASK_RUNNING.load(Ordering::SeqCst) {
                push_js(webview, "toast", json!({ "kind": "info", "title": "Even geduld", "message": "De foto-controle is nog bezig. Wacht even tot deze klaar is of klik op Annuleren." }));
                return;
            }
            auto_saver.flush();
            if EXPORT_TASK_RUNNING.swap(true, Ordering::SeqCst) {
                push_js(webview, "toast", json!({ "kind": "info", "title": "Even geduld", "message": "Er loopt al een export. Wacht even tot deze klaar is." }));
                return;
            }
            let (mut proj, pdir, quality, pace) = {
                let Ok(mut st) = shared.lock() else { EXPORT_TASK_RUNNING.store(false, Ordering::SeqCst); return };
                let q = msg.payload["quality"]
                    .as_str()
                    .and_then(|s| serde_json::from_value::<Mp4Quality>(json!(s)).ok())
                    .unwrap_or(st.settings.mp4_quality);
                let pace = msg.payload["video_pace"]
                    .as_str()
                    .and_then(|s| serde_json::from_value::<VideoPace>(json!(s)).ok())
                    .unwrap_or(st.settings.video_pace);
                if let Some(req_pid) = msg.payload["profile_id"].as_str() {
                    if st.settings.profiles.iter().any(|p| p.id == req_pid) {
                        st.settings.active_profile_id = req_pid.to_string();
                    }
                }
                st.settings.ensure_profiles_consistent();
                st.settings.mp4_quality = q;
                st.settings.video_pace = pace;
                let _ = st.settings.save();
                let mut pr = st.project.clone();
                pr.branding = st.settings.branding.clone();
                if pr.language.trim().is_empty() {
                    pr.language = i18n::resolve_effective_language(&st.settings.language).to_string();
                }
                (pr, st.project_dir.clone(), q, pace)
            };
            if proj.steps.is_empty() {
                EXPORT_TASK_RUNNING.store(false, Ordering::SeqCst);
                push_js(webview, "error", json!({ "message": "Geen dia's om te exporteren." }));
                return;
            }
            let def_name = format!("{}.mp4", library::slugify(&proj.title));
            let Some(raw_path) = parented_dialog(window)
                .add_filter("MP4 Video", &["mp4"])
                .set_file_name(&def_name)
                .save_file()
            else {
                EXPORT_TASK_RUNNING.store(false, Ordering::SeqCst);
                return;
            };
            let path = ensure_extension(raw_path, "mp4");
            proj.updated_at = chrono::Local::now();
            let p = proxy.clone();
            let _ = p.send_event(UserEvent::BgProgress {
                task: "export".to_string(),
                progress: 0.05,
                text: "MP4-video voorbereiden…".to_string(),
            });
            thread::spawn(move || {
                let p_prog = p.clone();
                let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    mp4::export_mp4(
                        &proj,
                        &pdir,
                        &path,
                        quality,
                        Some(pace.seconds_per_step()),
                        move |frac, text| {
                            let _ = p_prog.send_event(UserEvent::BgProgress {
                                task: "export".to_string(),
                                progress: frac,
                                text,
                            });
                        },
                    )
                }));
                EXPORT_TASK_RUNNING.store(false, Ordering::SeqCst);
                match outcome {
                    Ok(Ok(())) => {
                        let _ = p.send_event(UserEvent::BgExportDone {
                            label: "MP4 Video".to_string(),
                            path,
                        });
                    }
                    Ok(Err(e)) => {
                        let _ = p.send_event(UserEvent::BgError(format!("MP4 export mislukt: {e}")));
                    }
                    Err(_) => {
                        let _ = p.send_event(UserEvent::BgError("MP4 export liep onverwacht vast.".to_string()));
                    }
                }
            });
        }
        "export_html" => {
            if recorder.is_some() || *stopping_recording {
                return;
            }
            if UPDATE_TASK_RUNNING.load(Ordering::SeqCst) {
                push_js(webview, "toast", json!({ "kind": "info", "title": "Even geduld", "message": "Er wordt een update gedownload. Wacht even tot deze klaar is." }));
                return;
            }
            if AI_TASK_RUNNING.load(Ordering::SeqCst) {
                push_js(webview, "toast", json!({ "kind": "info", "title": "Even geduld", "message": "De foto-controle is nog bezig. Wacht even tot deze klaar is of klik op Annuleren." }));
                return;
            }
            auto_saver.flush();
            if EXPORT_TASK_RUNNING.swap(true, Ordering::SeqCst) {
                push_js(webview, "toast", json!({ "kind": "info", "title": "Even geduld", "message": "Er loopt al een export. Wacht even tot deze klaar is." }));
                return;
            }
            let Some((mut proj, pdir)) = resolve_export_project(shared, &msg.payload) else {
                EXPORT_TASK_RUNNING.store(false, Ordering::SeqCst);
                return;
            };
            if proj.steps.is_empty() {
                EXPORT_TASK_RUNNING.store(false, Ordering::SeqCst);
                push_js(webview, "error", json!({ "message": "Geen dia's om te exporteren." }));
                return;
            }
            let def_name = format!("{}_interactief.html", library::slugify(&proj.title));
            let Some(raw_path) = parented_dialog(window)
                .add_filter("Interactieve HTML Handleiding", &["html"])
                .set_file_name(&def_name)
                .save_file()
            else {
                EXPORT_TASK_RUNNING.store(false, Ordering::SeqCst);
                return;
            };
            let path = ensure_extension(raw_path, "html");
            let p = proxy.clone();
            let _ = p.send_event(UserEvent::BgProgress {
                task: "export".to_string(),
                progress: 0.4,
                text: "Interactieve webpagina (.html) genereren...".to_string(),
            });
            proj.updated_at = chrono::Local::now();
            thread::spawn(move || {
                let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    html::export_interactive_html(&proj, &pdir, &path, 92)
                }));
                EXPORT_TASK_RUNNING.store(false, Ordering::SeqCst);
                match outcome {
                    Ok(Ok(())) => {
                        let _ = p.send_event(UserEvent::BgExportDone {
                            label: "Webpagina (.html)".to_string(),
                            path,
                        });
                    }
                    Ok(Err(e)) => {
                        let _ = p.send_event(UserEvent::BgError(format!("HTML export mislukt: {e}")));
                    }
                    Err(_) => {
                        let _ = p.send_event(UserEvent::BgError("HTML export liep onverwacht vast.".to_string()));
                    }
                }
            });
        }
        "export_guideslide" => {
            if recorder.is_some() || *stopping_recording {
                return;
            }
            if UPDATE_TASK_RUNNING.load(Ordering::SeqCst) {
                push_js(webview, "toast", json!({ "kind": "info", "title": "Even geduld", "message": "Er wordt een update gedownload. Wacht even tot deze klaar is." }));
                return;
            }
            if AI_TASK_RUNNING.load(Ordering::SeqCst) {
                push_js(webview, "toast", json!({ "kind": "info", "title": "Even geduld", "message": "De foto-controle is nog bezig. Wacht even tot deze klaar is of klik op Annuleren." }));
                return;
            }
            auto_saver.flush();
            if EXPORT_TASK_RUNNING.swap(true, Ordering::SeqCst) {
                push_js(webview, "toast", json!({ "kind": "info", "title": "Even geduld", "message": "Er loopt al een export. Wacht even tot deze klaar is." }));
                return;
            }
            let Some((mut proj, pdir)) = resolve_export_project(shared, &msg.payload) else {
                EXPORT_TASK_RUNNING.store(false, Ordering::SeqCst);
                return;
            };
            if proj.steps.is_empty() {
                EXPORT_TASK_RUNNING.store(false, Ordering::SeqCst);
                push_js(webview, "error", json!({ "message": "Geen dia's om te exporteren." }));
                return;
            }
            let def_name = format!("{}.guideslide", library::slugify(&proj.title));
            let Some(raw_path) = parented_dialog(window)
                .add_filter("GuideSlide Handleiding (*.guideslide)", &["guideslide"])
                .set_file_name(&def_name)
                .save_file()
            else {
                EXPORT_TASK_RUNNING.store(false, Ordering::SeqCst);
                return;
            };
            let path = ensure_extension(raw_path, "guideslide");
            let p = proxy.clone();
            let _ = p.send_event(UserEvent::BgProgress {
                task: "export".to_string(),
                progress: 0.4,
                text: "Bewerkbaar GuideSlide-bestand (.guideslide) inpakken…".to_string(),
            });
            proj.updated_at = chrono::Local::now();
            thread::spawn(move || {
                let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    manual_bundle::export_manual_bundle(&proj, &pdir, &path)
                }));
                EXPORT_TASK_RUNNING.store(false, Ordering::SeqCst);
                match outcome {
                    Ok(Ok(_summary)) => {
                        let _ = p.send_event(UserEvent::BgExportDone {
                            label: "GuideSlide-bestand (.guideslide)".to_string(),
                            path,
                        });
                    }
                    Ok(Err(e)) => {
                        let _ = p.send_event(UserEvent::BgError(format!(
                            "GuideSlide-export mislukt: {e}"
                        )));
                    }
                    Err(_) => {
                        let _ = p.send_event(UserEvent::BgError(
                            "GuideSlide-export liep onverwacht vast.".to_string(),
                        ));
                    }
                }
            });
        }
        "open_path" => {
            if let Some(p) = msg.payload["path"].as_str() {
                open_in_windows(Path::new(p));
            }
        }
        "relaunch_as_admin" => {
            if updater::is_running_as_msix() {
                push_js(
                    webview,
                    "toast",
                    json!({
                        "kind": "info",
                        "title": "Beheerdersmodus in Microsoft Store-app",
                        "message": "Klik in het Startmenu met rechts op GuideSlide en kies 'Als administrator uitvoeren' als je Windows-beheerprogramma's wilt opnemen."
                    }),
                );
                return;
            }
            if elevation::is_current_process_elevated() {
                push_js(
                    webview,
                    "toast",
                    json!({
                        "kind": "info",
                        "title": "Al actief als administrator",
                        "message": "GuideSlide draait nu al met beheerdersrechten."
                    }),
                );
                return;
            }
            if let Some(rec) = recorder.take() {
                let drained = rec.stop_and_drain();
                exit_floating_bar_mode(window, *pre_record_size, *pre_record_pos, *pre_record_maximized);
                if let Ok(mut st) = shared.lock() {
                    for evt in drained {
                        let _ = apply_recorder_event_locked(&mut st, evt, None);
                    }
                    st.project_dirty = true;
                    st.cover_cache.clear();
                }
            } else if *stopping_recording {
                if let Some(h) = rec_stop_join.take() {
                    let _ = h.join();
                }
                *stopping_recording = false;
                if let Some(drained) = rec_stop_drained.lock().ok().and_then(|mut g| g.take()) {
                    if let Ok(mut st) = shared.lock() {
                        for evt in drained {
                            let _ = apply_recorder_event_locked(&mut st, evt, None);
                        }
                        st.project_dirty = true;
                        st.cover_cache.clear();
                    }
                }
            }
            auto_saver.flush();
            if let Ok(mut st) = shared.lock() {
                if st.project_dirty {
                    let dir = st.project_dir.clone();
                    let _ = st.project.save_to_dir(&dir);
                    st.project_dirty = false;
                }
                if st.settings_dirty {
                    let _ = st.settings.save();
                    st.settings_dirty = false;
                }
            }
            match elevation::relaunch_as_administrator(std::process::id()) {
                Ok(()) => {
                    *should_exit = true;
                }
                Err(e) if e == elevation::UAC_CANCELLED_ERR => {
                    push_js(
                        webview,
                        "toast",
                        json!({
                            "kind": "info",
                            "title": "Niet opnieuw gestart",
                            "message": "De Windows-toestemming is geannuleerd. Je werkt gewoon veilig verder in de normale modus."
                        }),
                    );
                }
                Err(e) => {
                    push_js(webview, "error", json!({ "message": e }));
                }
            }
        }
        _ => {}
    }
}

fn ensure_extension(path: PathBuf, ext: &str) -> PathBuf {
    let already_matches = path
        .extension()
        .and_then(|s| s.to_str())
        .is_some_and(|e| e.eq_ignore_ascii_case(ext));
    if already_matches {
        return path;
    }
    let mut os: OsString = path.into_os_string();
    os.push(".");
    os.push(ext);
    PathBuf::from(os)
}

/// Ensures the active (or explicitly requested) template profile is synchronized onto
/// a cloned `Project` before running any export so logo, accent, company name & templates
/// are ALWAYS 100% respected with zero race conditions!
fn resolve_export_project(
    shared: &Arc<Mutex<SharedState>>,
    payload: &Value,
) -> Option<(Project, PathBuf)> {
    let mut st = shared.lock().ok()?;
    if let Some(req_pid) = payload["profile_id"].as_str() {
        if st.settings.profiles.iter().any(|p| p.id == req_pid)
            && st.settings.active_profile_id != req_pid
        {
            st.settings.active_profile_id = req_pid.to_string();
            let _ = st.settings.save();
        }
    }
    st.settings.ensure_profiles_consistent();
    let mut pr = st.project.clone();
    pr.branding = st.settings.branding.clone();
    if pr.language.trim().is_empty() {
        pr.language = i18n::resolve_effective_language(&st.settings.language).to_string();
    }
    Some((pr, st.project_dir.clone()))
}

fn sanitize_branding_paths(branding: &mut BrandingConfig) {
    for slot in [
        &mut branding.logo_path,
        &mut branding.docx_template_path,
        &mut branding.pptx_template_path,
    ] {
        if let Some(ref p) = *slot {
            if !brand_import::is_inside_brand_assets_dir(Path::new(p)) {
                *slot = None;
            }
        }
    }
}

const MAX_IMPORT_IMAGE_BYTES: u64 = 30 * 1024 * 1024;

fn read_image_file_capped(path: &Path) -> Result<Vec<u8>, String> {
    let meta = std::fs::metadata(path)
        .map_err(|_| "Kon de gekozen afbeelding niet lezen.".to_string())?;
    if meta.len() > MAX_IMPORT_IMAGE_BYTES {
        return Err("De afbeelding is groter dan 30 MB.".to_string());
    }
    std::fs::read(path).map_err(|_| "Kon de gekozen afbeelding niet lezen.".to_string())
}

/// Decodes PNG/JPEG/WebP/BMP bytes, saves a crisp PNG into `project_dir/screenshots`,
/// and attaches it to the specified (or active) dia, or appends a new dia if `append_new` is true or none exists.
fn apply_image_bytes_to_step(
    shared: &Arc<Mutex<SharedState>>,
    step_id: Option<&str>,
    raw_bytes: &[u8],
    append_new: bool,
) -> Result<String, String> {
    if raw_bytes.len() as u64 > MAX_IMPORT_IMAGE_BYTES {
        return Err("De afbeelding is groter dan 30 MB.".to_string());
    }
    let decoded = image::load_from_memory(raw_bytes)
        .map_err(|_| "Ongeldig of niet-ondersteund afbeeldingstype (gebruik PNG, JPG of WebP).".to_string())?
        .to_rgba8();
    let (iw, ih) = decoded.dimensions();
    if iw < 8 || ih < 8 {
        return Err("De gekozen afbeelding is te klein.".to_string());
    }
    let mut png_bytes = Vec::new();
    let enc = PngEncoder::new_with_quality(
        Cursor::new(&mut png_bytes),
        CompressionType::Fast,
        PngFilterType::NoFilter,
    );
    enc.write_image(decoded.as_raw(), iw, ih, image::ExtendedColorType::Rgba8)
        .map_err(|e| format!("Kon afbeelding niet omzetten: {e}"))?;

    let mut st = shared
        .lock()
        .map_err(|_| "Kon projectstatus niet vergrendelen.".to_string())?;
    st.record_undo();
    let pdir = st.project_dir.clone();
    let shots_dir = pdir.join("screenshots");
    std::fs::create_dir_all(&shots_dir).map_err(|e| e.to_string())?;

    let chosen_id = if append_new {
        None
    } else {
        step_id
            .map(str::to_string)
            .or_else(|| st.active_step_id.clone())
            .filter(|id| st.project.steps.iter().any(|s| &s.id == id))
            .or_else(|| st.project.steps.last().map(|s| s.id.clone()))
    };

    let target_id = if let Some(id) = chosen_id {
        id
    } else {
        let mut s = Step::new_manual("Nieuwe afbeelding", "Voeg hier uitleg toe bij deze afbeelding.");
        s.crop_mode = CropMode::FullScreen;
        let id = s.id.clone();
        st.project.steps.push(s);
        id
    };

    let stamp = chrono::Local::now().format("%Y%m%d_%H%M%S_%3f");
    let id_frag: String = target_id.chars().filter(|c| c.is_ascii_alphanumeric()).take(8).collect();
    let rel_path = format!("screenshots/step_{id_frag}_{stamp}.png");
    let full_path = pdir.join(&rel_path);
    std::fs::write(&full_path, &png_bytes)
        .map_err(|e| format!("Kon afbeelding niet opslaan: {e}"))?;
    let _ = library::encode_and_cache_thumbnail_from_rgba(&decoded, &full_path, 320, 200, "", 82);

    if let Some(step) = st.project.steps.iter_mut().find(|s| s.id == target_id) {
        if let Some(old_path) = Project::resolve_screenshot_path(&pdir, step) {
            library::remove_thumbnails_for_shot(&old_path);
        }
        step.screenshot_file = Some(rel_path);
        step.image_width = iw;
        step.image_height = ih;
        step.blur_rects.clear();
        step.highlight_rects.clear();
        step.show_field_highlight = Some(false);
        if step.click_pos.is_none() {
            step.click_pos = Some((0.5, 0.5));
        }
    }
    st.encoded_shot_cache.clear();
    st.cover_cache.clear();
    st.sync_active_in_cached_library();
    st.project_dirty = false;
    st.project.save_to_dir(&pdir)?;
    Ok(target_id)
}

/// Validates and clamps a `NormRect` coming from JS IPC, rejecting NaN/Inf or empty rects.
fn sanitize_norm_rect(r: NormRect) -> Option<NormRect> {
    if !r.x.is_finite() || !r.y.is_finite() || !r.w.is_finite() || !r.h.is_finite() {
        return None;
    }
    let x0 = r.x.clamp(0.0, 1.0);
    let y0 = r.y.clamp(0.0, 1.0);
    let x1 = (r.x + r.w).clamp(0.0, 1.0);
    let y1 = (r.y + r.h).clamp(0.0, 1.0);
    let w = x1 - x0;
    let h = y1 - y0;
    if w <= 0.001 || h <= 0.001 {
        return None;
    }
    Some(NormRect { x: x0, y: y0, w, h })
}

/// Applies Windows 10/11 dark/light DWM title bar (`DWMWA_USE_IMMERSIVE_DARK_MODE`) so the native
/// window chrome matches the active theme from the very first frame (zero bright white titlebar flash!).
fn apply_window_dark_titlebar(window: &Window, dark: bool) {
    #[cfg(windows)]
    {
        use tao::platform::windows::WindowExtWindows;
        use windows::Win32::Foundation::HWND;
        use windows::Win32::Graphics::Dwm::{DwmSetWindowAttribute, DWMWINDOWATTRIBUTE};
        let hwnd = HWND(window.hwnd() as *mut core::ffi::c_void);
        let val: i32 = if dark { 1 } else { 0 };
        unsafe {
            // DWMWA_USE_IMMERSIVE_DARK_MODE = 20 (Win10 2004+ / Win11), fallback 19 (older Win10)
            let _ = DwmSetWindowAttribute(
                hwnd,
                DWMWINDOWATTRIBUTE(20),
                &val as *const i32 as *const core::ffi::c_void,
                std::mem::size_of::<i32>() as u32,
            )
            .or_else(|_| {
                DwmSetWindowAttribute(
                    hwnd,
                    DWMWINDOWATTRIBUTE(19),
                    &val as *const i32 as *const core::ffi::c_void,
                    std::mem::size_of::<i32>() as u32,
                )
            });
        }
    }
    #[cfg(not(windows))]
    {
        let _ = (window, dark);
    }
}

/// Unified handler for files opened via Explorer double-click handoff OR native Drag & Drop!
fn handle_external_files(
    paths: &[PathBuf],
    shared: &Arc<Mutex<SharedState>>,
    window: &Window,
    webview: &wry::WebView,
    recorder: Option<&ActiveRecorder>,
) {
    let image_count = paths
        .iter()
        .filter(|p| {
            p.is_file()
                && matches!(
                    p.extension()
                        .and_then(|s| s.to_str())
                        .unwrap_or("")
                        .to_ascii_lowercase()
                        .as_str(),
                    "png" | "jpg" | "jpeg" | "webp" | "bmp"
                )
        })
        .count();
    let append_each_image = image_count > 1;
    let mut added_images = 0usize;
    let mut unsupported_count = 0usize;
    let mut last_image_step_id: Option<String> = None;

    for p in paths {
        if !p.is_file() {
            continue;
        }
        let ext = p
            .extension()
            .and_then(|s| s.to_str())
            .unwrap_or("")
            .to_ascii_lowercase();
        if ext == "guideslide" {
            let local_branding = shared
                .lock()
                .map(|st| st.settings.branding.clone())
                .unwrap_or_default();
            match manual_bundle::import_manual_bundle(p, local_branding) {
                Ok((proj, dir, summary)) => {
                    if let Ok(mut st) = shared.lock() {
                        st.project = proj;
                        st.project_dir = dir;
                        st.project_dirty = false;
                        st.clear_caches_and_history();
                        st.sync_active_in_cached_library();
                    }
                    push_snapshot_with_sync(shared, webview, recorder, true);
                    push_js(webview, "switch_view", json!({ "view": "editor" }));
                    push_js(
                        webview,
                        "toast",
                        json!({
                            "kind": "success",
                            "title": "Handleiding geïmporteerd",
                            "message": format!("'{}' ({}) staat nu in je bibliotheek en is klaar om te bewerken.", summary.title, summary.summary_nl())
                        }),
                    );
                }
                Err(e) => push_js(webview, "error", json!({ "message": e })),
            }
        } else if ext == "gsconfig" {
            match settings_bundle::import_settings_bundle(p) {
                Ok((imported, summary)) => {
                    let new_dark = imported.dark_mode;
                    if let Ok(mut st) = shared.lock() {
                        st.project.branding = imported.branding.clone();
                        st.settings = imported;
                        let _ = st.settings.save();
                        st.settings_dirty = false;
                        let dir = st.project_dir.clone();
                        let _ = st.project.save_to_dir(&dir);
                        st.project_dirty = false;
                    }
                    apply_window_dark_titlebar(window, new_dark);
                    push_snapshot(shared, webview, recorder);
                    let filename = p
                        .file_name()
                        .and_then(|s| s.to_str())
                        .unwrap_or("instellingen.gsconfig")
                        .to_string();
                    push_js(
                        webview,
                        "settings_bundle_done",
                        json!({
                            "action": "import",
                            "ok": true,
                            "filename": filename,
                            "summary": summary.summary_nl(),
                        }),
                    );
                }
                Err(e) => push_js(webview, "error", json!({ "message": e })),
            }
        } else if matches!(ext.as_str(), "png" | "jpg" | "jpeg" | "webp" | "bmp") {
            match read_image_file_capped(p) {
                Ok(bytes) => match apply_image_bytes_to_step(shared, None, &bytes, append_each_image) {
                    Ok(target_id) => {
                        added_images += 1;
                        last_image_step_id = Some(target_id);
                    }
                    Err(e) => push_js(webview, "error", json!({ "message": e })),
                },
                Err(e) => push_js(webview, "error", json!({ "message": e })),
            }
        } else {
            unsupported_count += 1;
        }
    }

    if added_images > 0 {
        push_snapshot(shared, webview, recorder);
        if let Some(target_id) = last_image_step_id {
            push_js(webview, "select_step", json!({ "id": target_id }));
        }
        let msg = if added_images == 1 {
            "De neergezette afbeelding staat nu op je dia.".to_string()
        } else {
            format!("{added_images} afbeeldingen toegevoegd als nieuwe dia's.")
        };
        push_js(
            webview,
            "toast",
            json!({
                "kind": "success",
                "title": if added_images == 1 { "Afbeelding toegevoegd" } else { "Afbeeldingen toegevoegd" },
                "message": msg
            }),
        );
    } else if unsupported_count > 0 {
        push_js(
            webview,
            "toast",
            json!({
                "kind": "info",
                "title": "Bestandstype niet ondersteund",
                "message": "Sleep een afbeelding (.png, .jpg, .webp, .bmp), .guideslide of .gsconfig bestand."
            }),
        );
    }
}

fn parented_dialog(window: &Window) -> rfd::FileDialog {
    rfd::FileDialog::new().set_parent(window)
}

fn apply_recorder_event_locked(
    st: &mut SharedState,
    evt: RecorderEvent,
    auto_saver: Option<&AutoSaver>,
) -> Result<Option<String>, String> {
    let mut last_label = None;
    let mut mutated = false;
    match evt {
        RecorderEvent::NewStep(step) => {
            last_label = Some(step.title.clone());
            st.project.steps.push(step);
            mutated = true;
        }
        RecorderEvent::UpgradeLastToDoubleClick {
            step_id,
            title,
            description,
        } => {
            if let Some(s) = st.project.steps.iter_mut().find(|s| s.id == step_id) {
                s.kind = StepKind::DoubleClick;
                s.title = title.clone();
                s.description = description;
                last_label = Some(title);
                mutated = true;
            }
        }
        RecorderEvent::UpgradeLastToTypedText {
            step_id,
            typed_text,
            mask_typed,
            title,
            description,
            screenshot_file,
            image_width,
            image_height,
            ui_info,
            click_pos,
        } => {
            let pdir = st.project_dir.clone();
            let mut invalidated_old_shot = None;
            let mut blur_added = false;
            if let Some(s) = st.project.steps.iter_mut().find(|s| s.id == step_id) {
                s.kind = StepKind::TypeText;
                s.typed_text = typed_text;
                s.mask_typed_text = mask_typed;
                s.title = title.clone();
                s.description = description;
                s.ui_info = ui_info;
                if let Some(cp) = click_pos {
                    s.click_pos = Some(cp);
                }
                s.show_click_indicator = false;
                s.show_field_highlight = Some(true);
                s.highlight_rects = s.ui_info.element_rect.into_iter().collect();

                if let Some(new_rel) = screenshot_file {
                    if let Some(old_rel) = s.screenshot_file.as_ref() {
                        if old_rel != &new_rel {
                            let old_abs = pdir.join(old_rel);
                            let _ = std::fs::remove_file(&old_abs);
                            library::remove_thumbnails_for_shot(&old_abs);
                            invalidated_old_shot = Some(old_abs);
                        }
                    }
                    s.screenshot_file = Some(new_rel);
                    if let Some(iw) = image_width {
                        s.image_width = iw;
                    }
                    if let Some(ih) = image_height {
                        s.image_height = ih;
                    }
                }

                if mask_typed {
                    if let Some(er) = s.ui_info.element_rect {
                        let padded = crate::local_ocr::pad_password_blur_rect(er);
                        if crate::local_ocr::merge_blur_rects(&mut s.blur_rects, &[padded]) > 0 {
                            blur_added = true;
                        }
                    }
                }
                last_label = Some(title);
                mutated = true;
            }
            if let Some(old_abs) = invalidated_old_shot {
                st.raw_cache.remove(&old_abs);
                st.encoded_shot_cache.clear();
            } else if blur_added {
                st.encoded_shot_cache.clear();
            }
        }
        RecorderEvent::UpgradeLastToDragDrop {
            step_id,
            title,
            description,
            screenshot_file,
            image_width,
            image_height,
            click_pos,
            drag_to_pos,
            crop_mode,
            zoom_level,
        } => {
            let pdir = st.project_dir.clone();
            let mut invalidated_old_shot = None;
            if let Some(s) = st.project.steps.iter_mut().find(|s| s.id == step_id) {
                s.kind = StepKind::DragDrop;
                s.title = title.clone();
                s.description = description;
                if let Some(cp) = click_pos {
                    s.click_pos = Some(cp);
                }
                s.drag_to_pos = drag_to_pos;
                s.crop_mode = crop_mode;
                s.zoom_level = zoom_level;
                s.show_click_indicator = true;
                s.show_field_highlight = Some(false);
                s.highlight_rects.clear();

                if let Some(new_rel) = screenshot_file {
                    if let Some(old_rel) = s.screenshot_file.as_ref() {
                        if old_rel != &new_rel {
                            let old_abs = pdir.join(old_rel);
                            let _ = std::fs::remove_file(&old_abs);
                            library::remove_thumbnails_for_shot(&old_abs);
                            invalidated_old_shot = Some(old_abs);
                        }
                    }
                    s.screenshot_file = Some(new_rel);
                    if let Some(iw) = image_width {
                        s.image_width = iw;
                    }
                    if let Some(ih) = image_height {
                        s.image_height = ih;
                    }
                }
                last_label = Some(title);
                mutated = true;
            }
            if let Some(old_abs) = invalidated_old_shot {
                st.raw_cache.remove(&old_abs);
                st.encoded_shot_cache.clear();
            }
        }
        RecorderEvent::EnrichStepLabel {
            step_id,
            name,
            control_type,
            element_rect,
            title,
            description,
        } => {
            if let Some(s) = st.project.steps.iter_mut().find(|s| s.id == step_id) {
                let is_click = matches!(
                    s.kind,
                    StepKind::LeftClick | StepKind::RightClick | StepKind::DoubleClick
                );
                if is_click && s.ui_info.name.is_empty() && !name.is_empty() {
                    s.ui_info.name = name;
                    s.ui_info.control_type = control_type;
                    if s.ui_info.element_rect.is_none() {
                        s.ui_info.element_rect = element_rect;
                    }
                    // If OCR discovered a crisp button bounding box on a click that fell back to
                    // the focus circle, upgrade it automatically to a readable button frame!
                    if s.highlight_rects.is_empty()
                        && s.show_field_highlight != Some(true)
                        && s.show_click_indicator
                    {
                        if let Some(rect) = s.ui_info.element_rect {
                            if s.click_pos
                                .is_none_or(|cp| crate::model::is_clear_click_frame_rect(rect, cp))
                            {
                                s.highlight_rects = vec![rect];
                                s.show_field_highlight = Some(true);
                                s.show_click_indicator = false;
                            }
                        }
                    }
                    s.title = title.clone();
                    s.description = description;
                    last_label = Some(title);
                    mutated = true;
                }
            }
        }
        RecorderEvent::AddAutoBlurRects {
            step_id,
            blur_rects,
        } => {
            let mut added_any = false;
            if let Some(s) = st.project.steps.iter_mut().find(|s| s.id == step_id) {
                if crate::local_ocr::merge_blur_rects(&mut s.blur_rects, &blur_rects) > 0 {
                    added_any = true;
                    mutated = true;
                }
            }
            if added_any {
                st.encoded_shot_cache.clear();
            }
        }
        RecorderEvent::StatusMessage(m) => {
            return Err(m);
        }
        RecorderEvent::ElevatedWindowChanged(app_opt) => {
            if let Some(app) = app_opt {
                st.encountered_elevated_app = Some(app);
            }
        }
    }
    if mutated {
        st.project_dirty = true;
        if let Some(saver) = auto_saver {
            saver.schedule(st.project.clone(), st.project_dir.clone());
        }
    }
    Ok(last_label)
}

fn handle_recorder_events(
    events: Vec<RecorderEvent>,
    shared: &Arc<Mutex<SharedState>>,
    auto_saver: &Arc<AutoSaver>,
    webview: &wry::WebView,
    recorder: Option<&ActiveRecorder>,
) {
    let mut last_label: Option<String> = None;
    let mut errors: Vec<String> = Vec::new();
    let mut elev_update: Option<Option<String>> = None;
    let mut any_applied = false;
    if let Ok(mut st) = shared.lock() {
        for evt in events {
            match evt {
                RecorderEvent::ElevatedWindowChanged(app_opt) => {
                    if let Some(ref app) = app_opt {
                        st.encountered_elevated_app = Some(app.clone());
                    }
                    elev_update = Some(app_opt);
                }
                other => match apply_recorder_event_locked(&mut st, other, Some(auto_saver.as_ref())) {
                    Ok(lbl) => {
                        any_applied = true;
                        if lbl.is_some() {
                            last_label = lbl;
                        }
                    }
                    Err(m) => errors.push(m),
                },
            }
        }
        if any_applied {
            st.cover_cache.clear();
        }
    }
    if any_applied {
        push_snapshot(shared, webview, recorder);
        if let Some(lbl) = last_label {
            push_js(webview, "recorded_step", json!({ "label": lbl }));
        }
    }
    if let Some(app_opt) = elev_update {
        push_js(webview, "elevated_window", json!({ "app": app_opt }));
    }
    for err in errors {
        push_js(webview, "error", json!({ "message": err }));
    }
}

fn push_snapshot(
    shared: &Arc<Mutex<SharedState>>,
    webview: &wry::WebView,
    recorder: Option<&ActiveRecorder>,
) {
    push_snapshot_with_sync(shared, webview, recorder, false);
}

fn push_snapshot_with_sync(
    shared: &Arc<Mutex<SharedState>>,
    webview: &wry::WebView,
    recorder: Option<&ActiveRecorder>,
    force_sync_inputs: bool,
) {
    // Serve in-memory `cached_library` directly (zero blocking filesystem scans on the UI thread!).
    let (project, dir_name, settings, can_undo, can_redo, latest_update, library) = {
        let Ok(st) = shared.lock() else { return };
        let dir_name = st
            .project_dir
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("")
            .to_string();
        (
            st.project.clone(),
            dir_name,
            st.settings.clone(),
            !st.undo_stack.is_empty(),
            !st.redo_stack.is_empty(),
            st.latest_update.clone(),
            st.cached_library.clone(),
        )
    };

    let detected_system_language = i18n::detect_system_language().to_string();
    let effective_language = i18n::resolve_effective_language(&settings.language).to_string();

    let snap = FullAppSnapshot {
        project,
        project_dir_name: dir_name,
        settings,
        library,
        recording: recorder.is_some(),
        paused: recorder.is_some_and(|r| r.is_paused()),
        can_undo,
        can_redo,
        app_version: updater::CURRENT_VERSION.to_string(),
        install_mode_label: updater::detect_install_mode().label_nl().to_string(),
        is_msix: updater::is_running_as_msix(),
        is_elevated: elevation::is_current_process_elevated(),
        using_fallback_library: library::is_using_local_fallback_library(),
        latest_update,
        effective_language,
        detected_system_language,
        force_sync_inputs,
    };

    if let Ok(val) = serde_json::to_value(snap) {
        push_js(webview, "state", val);
    }
}

fn push_history_only(shared: &Arc<Mutex<SharedState>>, webview: &wry::WebView) {
    if let Ok(st) = shared.lock() {
        push_js(
            webview,
            "history",
            json!({
                "can_undo": !st.undo_stack.is_empty(),
                "can_redo": !st.redo_stack.is_empty(),
            }),
        );
    }
}

fn push_library_only(shared: &Arc<Mutex<SharedState>>, webview: &wry::WebView) {
    let lib = shared
        .lock()
        .map(|st| st.cached_library.clone())
        .unwrap_or_default();
    if let Ok(val) = serde_json::to_value(lib) {
        push_js(webview, "library", val);
    }
}

fn push_js(webview: &wry::WebView, event_type: &str, data: Value) {
    let payload = json!({ "type": event_type, "data": data });
    if let Ok(serialized) = serde_json::to_string(&payload) {
        let script = format!("window.__gs_receive && window.__gs_receive({serialized});");
        let _ = webview.evaluate_script(&script);
    }
}

struct PolishApplyStats {
    total_steps: usize,
    steps_changed: usize,
    passwords_blurred: usize,
    cover_changed: bool,
}

impl PolishApplyStats {
    fn anything_changed(&self) -> bool {
        self.steps_changed > 0 || self.passwords_blurred > 0 || self.cover_changed
    }
}

fn apply_ai_polish(project: &mut Project, res: &AiPolishResult) -> PolishApplyStats {
    let mut cover_changed = false;
    if let Some(t) = res.title.as_deref().filter(|s| !s.trim().is_empty()) {
        if project.title != t {
            project.title = t.to_string();
            cover_changed = true;
        }
    }
    if let Some(st) = res.subtitle.as_deref().filter(|s| !s.trim().is_empty()) {
        if project.subtitle != st {
            project.subtitle = st.to_string();
            cover_changed = true;
        }
    }
    if let Some(intro) = res.introduction.as_deref().filter(|s| !s.trim().is_empty()) {
        if project.introduction != intro {
            project.introduction = intro.to_string();
            cover_changed = true;
        }
    }
    let total_steps = project.steps.len();
    let mut steps_changed = 0usize;
    let mut passwords_blurred = 0usize;
    for ps in &res.steps {
        let target = if !ps.step_id.is_empty() {
            project.steps.iter_mut().find(|s| s.id == ps.step_id)
        } else {
            project.steps.get_mut(ps.index)
        };
        if let Some(step) = target {
            let mut changed = false;
            if !ps.title.trim().is_empty() && step.title != ps.title {
                step.title = ps.title.clone();
                changed = true;
            }
            if !ps.description.trim().is_empty() && step.description != ps.description {
                step.description = ps.description.clone();
                changed = true;
            }
            if !step.tip.trim().is_empty() && !ps.tip.trim().is_empty() && step.tip != ps.tip {
                step.tip = ps.tip.clone();
                changed = true;
            }
            if step.flagged_misclick != ps.flagged_misclick {
                step.flagged_misclick = ps.flagged_misclick;
                changed = true;
            }
            if step.check_note != ps.check_note {
                step.check_note = ps.check_note.clone();
                changed = true;
            }
            if !ps.auto_blur_rects.is_empty() {
                let added = crate::local_ocr::merge_blur_rects(
                    &mut step.blur_rects,
                    &ps.auto_blur_rects,
                );
                if added > 0 {
                    passwords_blurred += added;
                    changed = true;
                }
            }
            if changed {
                steps_changed += 1;
            }
        }
    }
    PolishApplyStats {
        total_steps,
        steps_changed,
        passwords_blurred,
        cover_changed,
    }
}

fn format_polish_toast(res: &AiPolishResult, stats: &PolishApplyStats) -> (&'static str, &'static str, String) {
    if !stats.anything_changed() {
        let msg = if res.photos_checked > 0 {
            format!(
                "{} {} gecontroleerd — alle teksten stonden al netjes en hoefden niet aangepast te worden.",
                res.photos_checked,
                if res.photos_checked == 1 { "foto" } else { "foto's" }
            )
        } else {
            "Alle teksten stonden al netjes en hoefden niet aangepast te worden.".to_string()
        };
        return ("info", "Alles stond al netjes", msg);
    }

    let mut parts: Vec<String> = Vec::new();
    let total_noun = if stats.total_steps == 1 { "dia" } else { "dia's" };
    if stats.steps_changed > 0 {
        parts.push(format!(
            "{} van {} {} opgeschoond",
            stats.steps_changed, stats.total_steps, total_noun
        ));
    } else {
        parts.push("Voorblad en inleiding bijgewerkt".to_string());
    }

    if stats.passwords_blurred > 0 {
        let lbl = if stats.passwords_blurred == 1 {
            "1 zichtbaar wachtwoord automatisch vervaagd".to_string()
        } else {
            format!("{} zichtbare wachtwoorden automatisch vervaagd", stats.passwords_blurred)
        };
        parts.push(lbl);
    }
    if res.labels_from_photos > 0 {
        let lbl = if res.labels_from_photos == 1 {
            "1 knopnaam uit foto gelezen".to_string()
        } else {
            format!("{} knopnamen uit foto's gelezen", res.labels_from_photos)
        };
        parts.push(lbl);
    }
    if res.warnings_found > 0 {
        let lbl = if res.warnings_found == 1 {
            "1 aandachtspunt gevonden".to_string()
        } else {
            format!("{} aandachtspunten gevonden", res.warnings_found)
        };
        parts.push(lbl);
    }

    (
        "success",
        "Foto's gecontroleerd & opgeschoond",
        format!(
            "{}. Met Ctrl+Z kun je dit ongedaan maken.",
            parts.join(" • ")
        ),
    )
}

fn webview2_data_dir() -> PathBuf {
    if std::env::args().any(|a| a.starts_with("--open=")) {
        return std::env::temp_dir().join(format!("Guideslide-Preview-WV2-{}", std::process::id()));
    }
    // Separate WebView2 user-data folder when running elevated (Administrator) so High-IL
    // ACLs/lockfiles never break subsequent standard-user launches (0x80070005 / 0x80004005).
    let folder = if elevation::is_current_process_elevated() {
        "WebView2-Admin"
    } else {
        "WebView2"
    };
    directories::ProjectDirs::from("nl", "Guideslide", "Guideslide")
        .map(|d| d.data_local_dir().join(folder))
        .unwrap_or_else(|| std::env::temp_dir().join(format!("Guideslide-{folder}")))
}

fn parse_cli_window_size() -> Option<(f64, f64)> {
    for arg in std::env::args() {
        if let Some(sz) = arg.strip_prefix("--size=") {
            if let Some((w, h)) = sz.split_once('x') {
                if let (Ok(wf), Ok(hf)) = (w.parse::<f64>(), h.parse::<f64>()) {
                    return Some((wf.clamp(660.0, 3840.0), hf.clamp(480.0, 2160.0)));
                }
            }
        }
    }
    None
}

fn enter_floating_bar_mode(
    window: &Window,
    pre_record_size: &mut LogicalSize<f64>,
    pre_record_pos: &mut Option<PhysicalPosition<i32>>,
    pre_record_maximized: &mut bool,
) {
    *pre_record_maximized = window.is_maximized();
    if *pre_record_maximized {
        *pre_record_pos = None;
        window.set_maximized(false);
    } else {
        let scale = window.scale_factor();
        let cur = window.inner_size().to_logical::<f64>(scale);
        if cur.width >= 660.0 && cur.height >= 420.0 {
            *pre_record_size = cur;
        }
        *pre_record_pos = window.outer_position().ok();
    }

    let mon = window.current_monitor().or_else(|| window.primary_monitor());
    let scale = mon
        .as_ref()
        .map(|m| m.scale_factor())
        .unwrap_or_else(|| window.scale_factor());

    let pill_w_logical = 620.0;
    let pill_h_logical = 56.0;
    let (x, y, phys_w, phys_h) = if let Some(ref m) = mon {
        let mon_pos = m.position();
        let mon_size = m.size();
        let max_w_phys = (mon_size.width as i32 - (24.0 * scale).round() as i32).max(360);
        let pw = ((pill_w_logical * scale).round() as i32).min(max_w_phys);
        let ph = (pill_h_logical * scale).round() as i32;
        let px = mon_pos.x + ((mon_size.width as i32 - pw) / 2).max(12);
        let py = mon_pos.y + (12.0 * scale).round() as i32;
        (px, py, pw, ph)
    } else {
        let pw = (pill_w_logical * scale).round() as i32;
        let ph = (pill_h_logical * scale).round() as i32;
        (100, (12.0 * scale).round() as i32, pw, ph)
    };

    // Lift minimum size constraint first so Win32 WM_GETMINMAXINFO never blocks shrinking!
    window.set_min_inner_size(None::<LogicalSize<f64>>);
    window.set_decorations(false);
    window.set_always_on_top(true);
    window.set_inner_size(PhysicalSize::new(phys_w as u32, phys_h as u32));
    window.set_outer_position(PhysicalPosition::new(x, y));

    // Synchronously enforce exact compact top-center rect via Win32 SetWindowPos so Windows
    // immediately shrinks the HWND and notifies WebView2 even after decorations/maximize changes,
    // and exclude the floating bar from all screen captures (WDA_EXCLUDEFROMCAPTURE) so the bar
    // stays 100% visible to the user while every screenshot cleanly shows what is behind it!
    #[cfg(windows)]
    {
        use tao::platform::windows::WindowExtWindows;
        use windows::Win32::Foundation::HWND;
        use windows::Win32::UI::WindowsAndMessaging::{
            SetWindowDisplayAffinity, SetWindowPos, HWND_TOPMOST, SWP_FRAMECHANGED,
            SWP_SHOWWINDOW, WDA_EXCLUDEFROMCAPTURE,
        };
        let hwnd = HWND(window.hwnd() as *mut core::ffi::c_void);
        unsafe {
            let _ = SetWindowDisplayAffinity(hwnd, WDA_EXCLUDEFROMCAPTURE);
            let _ = SetWindowPos(
                hwnd,
                HWND_TOPMOST,
                x,
                y,
                phys_w,
                phys_h,
                SWP_FRAMECHANGED | SWP_SHOWWINDOW,
            );
        }
    }
}

fn exit_floating_bar_mode(
    window: &Window,
    pre_record_size: LogicalSize<f64>,
    pre_record_pos: Option<PhysicalPosition<i32>>,
    pre_record_maximized: bool,
) {
    #[cfg(windows)]
    {
        use tao::platform::windows::WindowExtWindows;
        use windows::Win32::Foundation::HWND;
        use windows::Win32::UI::WindowsAndMessaging::{SetWindowDisplayAffinity, WDA_NONE};
        let hwnd = HWND(window.hwnd() as *mut core::ffi::c_void);
        unsafe {
            let _ = SetWindowDisplayAffinity(hwnd, WDA_NONE);
        }
    }
    window.set_always_on_top(false);
    window.set_decorations(true);
    window.set_min_inner_size(Some(LogicalSize::new(660.0, 480.0)));
    window.set_inner_size(pre_record_size);
    if let Some(pos) = pre_record_pos {
        window.set_outer_position(pos);
    } else {
        center_window_on_monitor(window, pre_record_size.width, pre_record_size.height);
    }
    if pre_record_maximized {
        window.set_maximized(true);
    }
}

fn clamp_and_center_window(window: &Window, req_w: f64, req_h: f64) -> (f64, f64) {
    let (w, h) = if let Some(mon) = window.current_monitor().or_else(|| window.primary_monitor()) {
        let scale = mon.scale_factor().max(0.5);
        let mon_w = mon.size().width as f64 / scale;
        let mon_h = mon.size().height as f64 / scale;
        let cw = req_w.min((mon_w * 0.90).max(660.0));
        let ch = req_h.min((mon_h * 0.88).max(480.0));
        if (cw - req_w).abs() > 1.0 || (ch - req_h).abs() > 1.0 {
            window.set_inner_size(LogicalSize::new(cw, ch));
        }
        (cw, ch)
    } else {
        (req_w, req_h)
    };
    center_window_on_monitor(window, w, h);
    (w, h)
}

fn center_window_on_monitor(window: &Window, w: f64, h: f64) {
    if let Some(mon) = window.current_monitor().or_else(|| window.primary_monitor()) {
        let scale = mon.scale_factor();
        let phys_w = (w * scale).round() as i32;
        let phys_h = (h * scale).round() as i32;
        let mon_pos = mon.position();
        let mon_size = mon.size();
        let x = mon_pos.x + ((mon_size.width as i32 - phys_w) / 2).max(12);
        let y = mon_pos.y + ((mon_size.height as i32 - phys_h) / 2).max(12);
        window.set_outer_position(PhysicalPosition::new(x, y));
    }
}

fn url_decode_simple(s: &str) -> String {
    let mut out = Vec::with_capacity(s.len());
    let bytes = s.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let Ok(hex) = std::str::from_utf8(&bytes[i + 1..i + 3]) {
                if let Ok(b) = u8::from_str_radix(hex, 16) {
                    out.push(b);
                    i += 3;
                    continue;
                }
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).to_string()
}

fn is_blocked_shell_extension(path: &Path) -> bool {
    let ext = path
        .extension()
        .and_then(|s| s.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    matches!(
        ext.as_str(),
        "exe"
            | "bat"
            | "cmd"
            | "com"
            | "msi"
            | "msp"
            | "ps1"
            | "psm1"
            | "vbs"
            | "vbe"
            | "js"
            | "jse"
            | "wsf"
            | "wsh"
            | "hta"
            | "scr"
            | "pif"
            | "reg"
            | "lnk"
            | "cpl"
            | "msc"
            | "dll"
            | "jar"
    )
}

#[cfg(windows)]
fn shell_execute_open(target: &std::ffi::OsStr) {
    use std::os::windows::ffi::OsStrExt;
    use windows::core::{w, PCWSTR};
    use windows::Win32::Foundation::HWND;
    use windows::Win32::UI::Shell::ShellExecuteW;
    use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;

    let wide: Vec<u16> = target.encode_wide().chain(Some(0)).collect();
    unsafe {
        let _ = ShellExecuteW(
            HWND::default(),
            w!("open"),
            PCWSTR(wide.as_ptr()),
            PCWSTR::null(),
            PCWSTR::null(),
            SW_SHOWNORMAL,
        );
    }
}

fn open_in_windows(path: &Path) {
    if !path.exists() {
        return;
    }
    if path.is_file() && is_blocked_shell_extension(path) {
        return;
    }
    #[cfg(windows)]
    {
        shell_execute_open(path.as_os_str());
    }
}

fn open_url_in_browser(url: &str) {
    #[cfg(windows)]
    {
        shell_execute_open(std::ffi::OsStr::new(url));
    }
    #[cfg(not(windows))]
    {
        let _ = url;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::BrandingConfig;

    #[test]
    fn undo_and_redo_restore_click_pos_blurs_and_steps() {
        let mut proj = Project::new("Test", BrandingConfig::default());
        let mut step = Step::new_manual("Stap 1", "Origineel");
        step.click_pos = Some((0.20, 0.30));
        proj.steps.push(step);

        let mut st = SharedState {
            project: proj,
            project_dir: PathBuf::new(),
            settings: AppSettings::default(),
            project_dirty: false,
            settings_dirty: false,
            raw_cache: LruMap::new(8),
            encoded_shot_cache: LruMap::new(32),
            cover_cache: LruMap::new(32),
            cached_library: Vec::new(),
            active_step_id: None,
            undo_stack: Vec::new(),
            redo_stack: Vec::new(),
            last_undo_coalesce: None,
            latest_update: None,
            startup_toast: None,
            encountered_elevated_app: None,
        };

        // Change 1: move click point
        st.record_undo();
        st.project.steps[0].click_pos = Some((0.75, 0.80));

        // Change 2: add blur rect
        st.record_undo();
        st.project.steps[0].blur_rects.push(NormRect {
            x: 0.1,
            y: 0.1,
            w: 0.2,
            h: 0.1,
        });

        assert_eq!(st.undo_stack.len(), 2);
        assert!(st.redo_stack.is_empty());

        // Undo blur rect
        assert!(st.undo());
        assert!(st.project.steps[0].blur_rects.is_empty());
        assert_eq!(st.project.steps[0].click_pos, Some((0.75, 0.80)));

        // Undo click move
        assert!(st.undo());
        assert_eq!(st.project.steps[0].click_pos, Some((0.20, 0.30)));
        assert!(!st.undo());

        // Redo click move
        assert!(st.redo());
        assert_eq!(st.project.steps[0].click_pos, Some((0.75, 0.80)));

        // New edit clears redo stack
        st.record_undo();
        st.project.steps[0].title = "Nieuwe titel".to_string();
        assert!(st.redo_stack.is_empty());
        assert!(!st.redo());
    }
}
