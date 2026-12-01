use crate::ai::{self, AiPolishResult, AiStepVisionResult};
use crate::brand_import;
use crate::capture::hooks::{RecorderConfig, RecorderEvent, RecorderSession};
use crate::export::{docx, html, mp4, pdf, pptx};
use crate::library::{self, LibraryEntry};
use crate::model::{
    AppSettings, BuiltInModelPreset, CropMode, Mp4Quality, NormRect, Project, Step, StepKind,
    VideoPace,
};
use crate::render::apply_privacy_blur;
use crate::sample;
use image::codecs::jpeg::JpegEncoder;
use image::codecs::png::{CompressionType, FilterType as PngFilterType, PngEncoder};
use image::{ImageEncoder, RgbaImage};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::borrow::Cow;
use std::collections::HashMap;
use std::io::Cursor;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;

static AI_TASK_RUNNING: AtomicBool = AtomicBool::new(false);
use tao::dpi::{LogicalSize, PhysicalPosition, PhysicalSize};
use tao::event::{Event, WindowEvent};
use tao::event_loop::{ControlFlow, EventLoopBuilder, EventLoopProxy};
use tao::window::{Icon, Window, WindowBuilder};
use wry::http::{header::CONTENT_TYPE, Response, StatusCode};
use wry::{WebContext, WebViewBuilder};

const INDEX_HTML: &str = include_str!("frontend/index.html");
const STYLES_CSS: &str = include_str!("frontend/styles.css");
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

struct SharedState {
    project: Project,
    project_dir: PathBuf,
    settings: AppSettings,
    raw_cache: HashMap<PathBuf, RgbaImage>,
    encoded_shot_cache: HashMap<String, (Vec<u8>, &'static str)>,
    undo_stack: Vec<Project>,
    redo_stack: Vec<Project>,
}

impl SharedState {
    fn record_undo(&mut self) {
        self.undo_stack.push(self.project.clone());
        if self.undo_stack.len() > MAX_UNDO_HISTORY {
            self.undo_stack.remove(0);
        }
        self.redo_stack.clear();
    }

    fn clear_history(&mut self) {
        self.undo_stack.clear();
        self.redo_stack.clear();
    }

    fn clear_caches_and_history(&mut self) {
        self.raw_cache.clear();
        self.encoded_shot_cache.clear();
        self.clear_history();
    }

    fn undo(&mut self) -> bool {
        if let Some(prev) = self.undo_stack.pop() {
            self.redo_stack.push(self.project.clone());
            self.project = prev;
            true
        } else {
            false
        }
    }

    fn redo(&mut self) -> bool {
        if let Some(next) = self.redo_stack.pop() {
            self.undo_stack.push(self.project.clone());
            self.project = next;
            true
        } else {
            false
        }
    }
}

#[derive(Debug)]
enum UserEvent {
    Ipc(String),
    Recorder(RecorderEvent),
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
    BgAiVisionDone {
        project_id: String,
        step_id: String,
        result: AiStepVisionResult,
    },
    BgAiInstallDone {
        preset: BuiltInModelPreset,
        message: String,
    },
    BgAiCancelled(String),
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
    ai_installed: bool,
    ai_installed_presets: Vec<BuiltInModelPreset>,
    can_undo: bool,
    can_redo: bool,
}

#[derive(Deserialize)]
struct IpcMessage {
    cmd: String,
    #[serde(default)]
    payload: Value,
}

pub fn run_app() -> Result<(), String> {
    // Clean up any legacy external llama-server.exe / ggml-*.dll binaries from older versions
    ai::cleanup_legacy_llama_binaries();

    let settings = AppSettings::load();

    // Load newest guide from library, or create the built-in Dutch demo guide on first launch
    let lib = library::list_library();
    let (project, project_dir) = if let Some(first) = lib.first() {
        library::load_guide_by_dir_name(&first.dir_name).unwrap_or_else(|_| {
            let demo_dir = library::library_root_dir().join("demo-factuurportaal");
            let p = sample::create_demo_project(&demo_dir, settings.branding.clone())
                .unwrap_or_else(|_| Project::new("Nieuwe handleiding", settings.branding.clone()));
            (p, demo_dir)
        })
    } else {
        let demo_dir = library::library_root_dir().join("demo-factuurportaal");
        let p = sample::create_demo_project(&demo_dir, settings.branding.clone())
            .unwrap_or_else(|_| Project::new("Nieuwe handleiding", settings.branding.clone()));
        (p, demo_dir)
    };

    let shared = Arc::new(Mutex::new(SharedState {
        project,
        project_dir,
        settings,
        raw_cache: HashMap::new(),
        encoded_shot_cache: HashMap::new(),
        undo_stack: Vec::new(),
        redo_stack: Vec::new(),
    }));

    let event_loop = EventLoopBuilder::<UserEvent>::with_user_event().build();
    let proxy = event_loop.create_proxy();

    let (req_w, req_h) = parse_cli_window_size().unwrap_or((1380.0, 860.0));
    let window = WindowBuilder::new()
        .with_title("GuideSlide — Handleiding Studio")
        .with_window_icon(load_window_icon())
        .with_inner_size(LogicalSize::new(req_w, req_h))
        .with_min_inner_size(LogicalSize::new(660.0, 480.0))
        .build(&event_loop)
        .map_err(|e| format!("Kon venster niet openen: {e}"))?;

    let (init_w, init_h) = clamp_and_center_window(&window, req_w, req_h);

    let proto_shared = Arc::clone(&shared);
    let ipc_proxy = proxy.clone();

    let init_bg = if shared.lock().map(|s| s.settings.dark_mode).unwrap_or(false) {
        (20, 19, 18, 255)
    } else {
        (244, 241, 234, 255)
    };

    // Store WebView2 cache inside %LOCALAPPDATA%\Guideslide\WebView2 so running Guideslide.exe
    // from Downloads or Desktop never creates a stray `Guideslide.exe.WebView2` folder next to it!
    let wv_data_dir = webview2_data_dir();
    let _ = std::fs::create_dir_all(&wv_data_dir);
    let mut web_context = WebContext::new(Some(wv_data_dir));

    let webview = WebViewBuilder::with_web_context(&mut web_context)
        .with_background_color(init_bg)
        .with_devtools(cfg!(debug_assertions))
        .with_custom_protocol("guideslide".into(), move |_wid, request| {
            handle_protocol(&proto_shared, request.uri().path(), request.uri().query())
        })
        .with_ipc_handler(move |req| {
            let _ = ipc_proxy.send_event(UserEvent::Ipc(req.body().clone()));
        })
        .with_url("http://guideslide.localhost/")
        .build(&window)
        .map_err(|e| format!("Kon WebView2 niet starten: {e}"))?;

    let mut recorder: Option<RecorderSession> = None;
    let mut pre_record_size = LogicalSize::new(init_w, init_h);
    let mut pre_record_maximized = false;

    event_loop.run(move |event, _, control_flow| {
        *control_flow = ControlFlow::Wait;

        match event {
            Event::WindowEvent {
                event: WindowEvent::CloseRequested,
                ..
            } => {
                if let Some(rec) = recorder.take() {
                    let drained = rec.stop();
                    if let Ok(mut st) = shared.lock() {
                        for evt in drained {
                            let _ = apply_recorder_event_locked(&mut st, evt);
                        }
                    }
                }
                if let Ok(mut st) = shared.lock() {
                    let dir = st.project_dir.clone();
                    let _ = st.project.save_to_dir(&dir);
                    let _ = st.settings.save();
                }
                ai::shutdown_builtin_ai();
                *control_flow = ControlFlow::Exit;
            }
            Event::UserEvent(user_evt) => match user_evt {
                UserEvent::Ipc(raw_json) => {
                    let Ok(msg) = serde_json::from_str::<IpcMessage>(&raw_json) else {
                        return;
                    };
                    handle_ipc(
                        msg,
                        &shared,
                        &window,
                        &webview,
                        &proxy,
                        &mut recorder,
                        &mut pre_record_size,
                        &mut pre_record_maximized,
                    );
                }
                UserEvent::Recorder(rec_evt) => {
                    handle_recorder_event(rec_evt, &shared, &webview, recorder.as_ref());
                }
                UserEvent::BgProgress {
                    task,
                    progress,
                    text,
                } => {
                    let cancellable = task == "ai_polish" || task == "ai_install";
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
                    let summary = format_polish_summary(&res);
                    let applied = if let Ok(mut st) = shared.lock() {
                        if res.project_id.is_empty() || st.project.id == res.project_id {
                            st.record_undo();
                            apply_ai_polish(&mut st.project, res);
                            let dir = st.project_dir.clone();
                            let _ = st.project.save_to_dir(&dir);
                            true
                        } else {
                            false
                        }
                    } else {
                        false
                    };
                    if applied {
                        push_snapshot(&shared, &webview, recorder.as_ref());
                        push_js(
                            &webview,
                            "toast",
                            json!({
                                "kind": "success",
                                "title": "Handleiding verbeterd!",
                                "message": summary,
                                "clear_progress": true
                            }),
                        );
                    } else {
                        push_js(
                            &webview,
                            "toast",
                            json!({
                                "kind": "info",
                                "title": "Schrijfhulp afgerond",
                                "message": "Je was intussen overgestapt naar een andere handleiding; er is niets overschreven.",
                                "clear_progress": true
                            }),
                        );
                    }
                }
                UserEvent::BgAiVisionDone {
                    project_id,
                    step_id,
                    result,
                } => {
                    let applied = if let Ok(mut st) = shared.lock() {
                        if st.project.id == project_id
                            && st.project.steps.iter().any(|s| s.id == step_id)
                        {
                            st.record_undo();
                            if let Some(s) = st.project.steps.iter_mut().find(|s| s.id == step_id) {
                                s.title = result.title;
                                s.description = result.description;
                                if !result.tip.trim().is_empty() {
                                    s.tip = result.tip;
                                }
                                if let Some(lbl) =
                                    result.detected_label.filter(|l| !l.trim().is_empty())
                                {
                                    s.ui_info.name = lbl;
                                }
                                if let Some(rect) = result.detected_rect {
                                    s.ui_info.element_rect = Some(rect);
                                }
                            }
                            let dir = st.project_dir.clone();
                            let _ = st.project.save_to_dir(&dir);
                            true
                        } else {
                            false
                        }
                    } else {
                        false
                    };
                    if applied {
                        push_snapshot(&shared, &webview, recorder.as_ref());
                        push_js(
                            &webview,
                            "toast",
                            json!({
                                "kind": "success",
                                "title": "Knoptekst herkend",
                                "message": "Titel en uitleg zijn automatisch ingevuld op basis van het scherm.",
                                "clear_progress": true
                            }),
                        );
                    } else {
                        push_js(
                            &webview,
                            "toast",
                            json!({
                                "kind": "info",
                                "title": "Stap gewijzigd",
                                "message": "De oorspronkelijke stap is intussen verwijderd of gewisseld.",
                                "clear_progress": true
                            }),
                        );
                    }
                }
                UserEvent::BgAiInstallDone { preset, message } => {
                    if let Ok(mut st) = shared.lock() {
                        st.settings.ai.builtin_preset = preset;
                        let _ = st.settings.save();
                    }
                    push_snapshot(&shared, &webview, recorder.as_ref());
                    push_js(
                        &webview,
                        "ai_install_done",
                        json!({ "message": message }),
                    );
                }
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

fn handle_protocol(
    shared: &Arc<Mutex<SharedState>>,
    path: &str,
    query: Option<&str>,
) -> Response<Cow<'static, [u8]>> {
    match path {
        "/" | "/index.html" => Response::builder()
            .header(CONTENT_TYPE, "text/html; charset=utf-8")
            .body(Cow::Borrowed(INDEX_HTML.as_bytes()))
            .unwrap(),
        "/styles.css" => Response::builder()
            .header(CONTENT_TYPE, "text/css; charset=utf-8")
            .body(Cow::Borrowed(STYLES_CSS.as_bytes()))
            .unwrap(),
        "/app.js" => Response::builder()
            .header(CONTENT_TYPE, "application/javascript; charset=utf-8")
            .body(Cow::Borrowed(APP_JS.as_bytes()))
            .unwrap(),
        "/favicon.svg" => Response::builder()
            .header(CONTENT_TYPE, "image/svg+xml; charset=utf-8")
            .body(Cow::Borrowed(FAVICON_SVG.as_bytes()))
            .unwrap(),
        "/logo-icon.svg" => Response::builder()
            .header(CONTENT_TYPE, "image/svg+xml; charset=utf-8")
            .body(Cow::Borrowed(LOGO_ICON_SVG.as_bytes()))
            .unwrap(),
        "/logo-icon-blue.svg" => Response::builder()
            .header(CONTENT_TYPE, "image/svg+xml; charset=utf-8")
            .body(Cow::Borrowed(LOGO_ICON_BLUE_SVG.as_bytes()))
            .unwrap(),
        "/logo-full.svg" => Response::builder()
            .header(CONTENT_TYPE, "image/svg+xml; charset=utf-8")
            .body(Cow::Borrowed(LOGO_FULL_SVG.as_bytes()))
            .unwrap(),
        "/logo-full-dark.svg" => Response::builder()
            .header(CONTENT_TYPE, "image/svg+xml; charset=utf-8")
            .body(Cow::Borrowed(LOGO_FULL_DARK_SVG.as_bytes()))
            .unwrap(),
        p if p.starts_with("/api/shot/") => {
            let step_id = p.trim_start_matches("/api/shot/");
            let q = query.unwrap_or("");
            let apply_blur = !q.contains("raw=1");
            let is_thumb = q.contains("thumb=1");
            let has_content_key = q.contains("k=");

            let bytes_opt = (|| -> Option<(Vec<u8>, &'static str)> {
                let (shot_path, blur_rects, cache_key) = {
                    let st = shared.lock().ok()?;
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

                // Fast zero-re-encode path: untouched full-res screenshots are already PNG/JPEG on disk!
                let result: (Vec<u8>, &'static str) = if !is_thumb && blur_rects.is_empty() {
                    let raw_bytes = std::fs::read(&shot_path).ok()?;
                    let mime = if raw_bytes.starts_with(&[0xFF, 0xD8]) {
                        "image/jpeg"
                    } else {
                        "image/png"
                    };
                    (raw_bytes, mime)
                } else {
                    let mut img = {
                        let mut st = shared.lock().ok()?;
                        if !st.raw_cache.contains_key(&shot_path) {
                            let decoded = image::open(&shot_path).ok()?.to_rgba8();
                            if st.raw_cache.len() > 32 {
                                st.raw_cache.clear();
                            }
                            st.raw_cache.insert(shot_path.clone(), decoded);
                        }
                        st.raw_cache.get(&shot_path)?.clone()
                    };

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
                        let rgb = image::DynamicImage::ImageRgba8(img)
                            .thumbnail(280, 200)
                            .to_rgb8();
                        let mut out = Vec::new();
                        let mut enc = JpegEncoder::new_with_quality(&mut out, 80);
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
                    if st.encoded_shot_cache.len() > 96 {
                        st.encoded_shot_cache.clear();
                    }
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
            let bytes_opt = shared.lock().ok().and_then(|st| {
                let p = st.settings.branding.logo_path.as_ref()?;
                std::fs::read(p).ok()
            });
            if let Some(bytes) = bytes_opt {
                Response::builder()
                    .header(CONTENT_TYPE, "image/png")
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
            let bytes_opt = (|| -> Option<Vec<u8>> {
                let cover_path = library::find_cover_image_path(&decoded)?;
                let img = image::open(cover_path).ok()?;
                let rgb = img.thumbnail(560, 380).to_rgb8();
                let mut out = Vec::new();
                let mut enc = JpegEncoder::new_with_quality(&mut out, 82);
                enc.encode_image(&rgb).ok()?;
                Some(out)
            })();

            if let Some(bytes) = bytes_opt {
                Response::builder()
                    .header(CONTENT_TYPE, "image/jpeg")
                    .header("Cache-Control", "no-store")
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
    recorder: &mut Option<RecorderSession>,
    pre_record_size: &mut LogicalSize<f64>,
    pre_record_maximized: &mut bool,
) {
    match msg.cmd.as_str() {
        "init" => {
            push_snapshot(shared, webview, recorder.as_ref());
            for arg in std::env::args() {
                if let Some(target) = arg.strip_prefix("--open=") {
                    match target {
                        "library" => push_js(webview, "switch_view", json!({ "view": "library" })),
                        "document" => push_js(webview, "switch_view", json!({ "view": "editor", "mode": "document" })),
                        "ai-menu" => push_js(webview, "switch_view", json!({ "view": "editor", "popover": "ai" })),
                        "select" => push_js(webview, "switch_view", json!({ "view": "editor", "open_select": "inspKind" })),
                        "typing" => push_js(webview, "switch_view", json!({ "view": "editor", "step_index": 1 })),
                        "progress" => push_js(webview, "progress", json!({ "task": "ai_polish", "progress": 0.48, "text": "Stap 2 van 4 verbeteren…", "cancellable": true })),
                        "export" => push_js(webview, "switch_view", json!({ "view": "editor", "modal": "export" })),
                        "settings" => push_js(webview, "switch_view", json!({ "view": "editor", "modal": "settings", "stab": "branding" })),
                        "settings-ai" => push_js(webview, "switch_view", json!({ "view": "editor", "modal": "settings", "stab": "ai" })),
                        "settings-rec" => push_js(webview, "switch_view", json!({ "view": "editor", "modal": "settings", "stab": "recording" })),
                        "dark" => push_js(webview, "force_theme", json!({ "dark": true })),
                        "recording" => {
                            enter_floating_bar_mode(window, pre_record_size, pre_record_maximized);
                            push_js(webview, "preview_recording_bar", json!({ "active": true }));
                        }
                        _ => {}
                    }
                }
            }
        }
        "drag_window" => {
            let _ = window.drag_window();
        }
        "start_recording" => {
            if recorder.is_some() {
                return;
            }
            let force_new = msg.payload["new_guide"].as_bool().unwrap_or(false);
            let cfg = {
                let Ok(mut st) = shared.lock() else { return };
                let is_demo = st
                    .project_dir
                    .file_name()
                    .and_then(|s| s.to_str())
                    == Some("demo-factuurportaal");
                if force_new || is_demo {
                    let branding = st.settings.branding.clone();
                    if let Ok((proj, dir)) = library::create_new_guide("Nieuwe opname", branding) {
                        st.project = proj;
                        st.project_dir = dir;
                        st.clear_caches_and_history();
                    }
                }
                RecorderConfig {
                    project_dir: st.project_dir.clone(),
                    default_crop_mode: st.settings.default_crop_mode,
                    capture_shortcuts: st.settings.capture_shortcuts,
                }
            };

            match RecorderSession::start(cfg) {
                Ok(mut session) => {
                    // Forward recorder events directly to Tao's event loop on a dedicated lightweight thread
                    let rx = std::mem::replace(&mut session.events_rx, {
                        let (_, dummy_rx) = std::sync::mpsc::channel();
                        dummy_rx
                    });
                    let p = proxy.clone();
                    thread::spawn(move || {
                        while let Ok(evt) = rx.recv() {
                            if p.send_event(UserEvent::Recorder(evt)).is_err() {
                                break;
                            }
                        }
                    });

                    *recorder = Some(session);

                    // Transform smoothly into a compact, always-on-top bar docked at the TOP CENTER of the screen!
                    enter_floating_bar_mode(window, pre_record_size, pre_record_maximized);

                    push_snapshot(shared, webview, recorder.as_ref());
                }
                Err(e) => {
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
            let drained = if let Some(rec) = recorder.take() {
                rec.stop()
            } else {
                Vec::new()
            };
            exit_floating_bar_mode(window, *pre_record_size, *pre_record_maximized);

            let count = {
                let Ok(mut st) = shared.lock() else { return };
                for evt in drained {
                    let _ = apply_recorder_event_locked(&mut st, evt);
                }
                let dir = st.project_dir.clone();
                let _ = st.project.save_to_dir(&dir);
                st.project.steps.len()
            };
            push_snapshot(shared, webview, recorder.as_ref());
            push_js(
                webview,
                "toast",
                json!({
                    "kind": "success",
                    "title": "Opname opgeslagen in Bibliotheek",
                    "message": format!("{count} stappen vastgelegd — klaar om te bewerken of exporteren!")
                }),
            );
        }
        "undo" => {
            let changed = if let Ok(mut st) = shared.lock() {
                if st.undo() {
                    let dir = st.project_dir.clone();
                    let _ = st.project.save_to_dir(&dir);
                    true
                } else {
                    false
                }
            } else {
                false
            };
            if changed {
                push_snapshot(shared, webview, recorder.as_ref());
            }
        }
        "redo" => {
            let changed = if let Ok(mut st) = shared.lock() {
                if st.redo() {
                    let dir = st.project_dir.clone();
                    let _ = st.project.save_to_dir(&dir);
                    true
                } else {
                    false
                }
            } else {
                false
            };
            if changed {
                push_snapshot(shared, webview, recorder.as_ref());
            }
        }
        "cancel_ai" => {
            ai::cancel_active_ai_task();
        }
        "update_project_meta" => {
            if let Ok(mut st) = shared.lock() {
                st.record_undo();
                if let Some(t) = msg.payload["title"].as_str() {
                    st.project.title = t.to_string();
                }
                if let Some(s) = msg.payload["subtitle"].as_str() {
                    st.project.subtitle = s.to_string();
                }
                if let Some(i) = msg.payload["introduction"].as_str() {
                    st.project.introduction = i.to_string();
                }
                let dir = st.project_dir.clone();
                let _ = st.project.save_to_dir(&dir);
            }
            push_library_only(shared, webview);
            push_history_only(shared, webview);
        }
        "update_step" => {
            let Some(step_id) = msg.payload["id"].as_str() else { return };
            let mut needs_snapshot = false;
            if let Ok(mut st) = shared.lock() {
                st.record_undo();
                if let Some(step) = st.project.steps.iter_mut().find(|s| s.id == step_id) {
                    if let Some(v) = msg.payload["title"].as_str() {
                        step.title = v.to_string();
                    }
                    if let Some(v) = msg.payload["description"].as_str() {
                        step.description = v.to_string();
                    }
                    if let Some(v) = msg.payload["tip"].as_str() {
                        step.tip = v.to_string();
                    }
                    if let Some(v) = msg.payload["kind"].as_str() {
                        if let Ok(k) = serde_json::from_value::<StepKind>(json!(v)) {
                            step.kind = k;
                        }
                    }
                    if let Some(v) = msg.payload["crop_mode"].as_str() {
                        if let Ok(cm) = serde_json::from_value::<CropMode>(json!(v)) {
                            step.crop_mode = cm;
                        }
                    }
                    if let Some(v) = msg.payload["zoom_level"].as_f64() {
                        step.zoom_level = (v as f32).clamp(1.0, 3.2);
                    }
                    if let Some(v) = msg.payload["duration_secs"].as_f64() {
                        step.duration_secs = (v as f32).clamp(1.5, 15.0);
                    }
                    if let Some(v) = msg.payload["show_click_indicator"].as_bool() {
                        step.show_click_indicator = v;
                    }
                    if let Some(v) = msg.payload["mask_typed_text"].as_bool() {
                        step.mask_typed_text = v;
                    }
                    if let Some(v) = msg.payload["flagged_misclick"].as_bool() {
                        step.flagged_misclick = v;
                    }
                    if let Some(v) = msg.payload["check_note"].as_str() {
                        step.check_note = v.to_string();
                    }
                    if let Some(v) = msg.payload.get("typed_text") {
                        if v.is_null() {
                            step.typed_text = None;
                        } else if let Some(s) = v.as_str() {
                            step.typed_text = if s.is_empty() { None } else { Some(s.to_string()) };
                        }
                    }
                    if let Some(arr) = msg.payload["click_pos"].as_array() {
                        if arr.len() == 2 {
                            if let (Some(x), Some(y)) = (arr[0].as_f64(), arr[1].as_f64()) {
                                step.click_pos = Some(((x as f32).clamp(0.0, 1.0), (y as f32).clamp(0.0, 1.0)));
                            }
                        }
                    }
                    if let Some(er_val) = msg.payload.get("element_rect") {
                        if er_val.is_null() {
                            step.ui_info.element_rect = None;
                        } else if let Ok(rect) = serde_json::from_value::<NormRect>(er_val.clone()) {
                            step.ui_info.element_rect = Some(rect);
                        }
                    }
                    if let Some(rects_val) = msg.payload.get("blur_rects") {
                        if let Ok(rects) = serde_json::from_value::<Vec<NormRect>>(rects_val.clone()) {
                            step.blur_rects = rects;
                            needs_snapshot = true;
                        }
                    }
                }
                let dir = st.project_dir.clone();
                let _ = st.project.save_to_dir(&dir);
            }
            if needs_snapshot {
                push_snapshot(shared, webview, recorder.as_ref());
            } else {
                push_history_only(shared, webview);
            }
        }
        "add_note_step" => {
            let new_id = {
                let Ok(mut st) = shared.lock() else { return };
                st.record_undo();
                let step = Step::new_manual(
                    "Tussenstap / Uitleg",
                    "Voeg hier extra uitleg toe voor de gebruiker.",
                );
                let id = step.id.clone();
                st.project.steps.push(step);
                let dir = st.project_dir.clone();
                let _ = st.project.save_to_dir(&dir);
                id
            };
            push_snapshot(shared, webview, recorder.as_ref());
            push_js(webview, "select_step", json!({ "id": new_id }));
        }
        "duplicate_step" => {
            let Some(step_id) = msg.payload["id"].as_str() else { return };
            let new_id = {
                let Ok(mut st) = shared.lock() else { return };
                let pos = st.project.steps.iter().position(|s| s.id == step_id);
                let Some(idx) = pos else { return };
                st.record_undo();
                let mut copy = st.project.steps[idx].clone();
                copy.id = uuid::Uuid::new_v4().to_string();
                let id = copy.id.clone();
                st.project.steps.insert(idx + 1, copy);
                let dir = st.project_dir.clone();
                let _ = st.project.save_to_dir(&dir);
                id
            };
            push_snapshot(shared, webview, recorder.as_ref());
            push_js(webview, "select_step", json!({ "id": new_id }));
        }
        "delete_step" => {
            let Some(step_id) = msg.payload["id"].as_str() else { return };
            if let Ok(mut st) = shared.lock() {
                st.record_undo();
                st.project.steps.retain(|s| s.id != step_id);
                let dir = st.project_dir.clone();
                let _ = st.project.save_to_dir(&dir);
            }
            push_snapshot(shared, webview, recorder.as_ref());
        }
        "reorder_steps" => {
            let Ok(ids) = serde_json::from_value::<Vec<String>>(msg.payload["ids"].clone()) else {
                return;
            };
            if let Ok(mut st) = shared.lock() {
                st.record_undo();
                let mut map: HashMap<String, Step> = st
                    .project
                    .steps
                    .drain(..)
                    .map(|s| (s.id.clone(), s))
                    .collect();
                let mut reordered = Vec::with_capacity(ids.len());
                for id in ids {
                    if let Some(s) = map.remove(&id) {
                        reordered.push(s);
                    }
                }
                for (_, leftover) in map {
                    reordered.push(leftover);
                }
                st.project.steps = reordered;
                let dir = st.project_dir.clone();
                let _ = st.project.save_to_dir(&dir);
            }
            push_snapshot(shared, webview, recorder.as_ref());
        }
        "clear_all_steps" => {
            if let Ok(mut st) = shared.lock() {
                st.record_undo();
                st.project.steps.clear();
                st.raw_cache.clear();
                st.encoded_shot_cache.clear();
                let dir = st.project_dir.clone();
                let _ = st.project.save_to_dir(&dir);
            }
            push_snapshot(shared, webview, recorder.as_ref());
            push_js(
                webview,
                "toast",
                json!({
                    "kind": "info",
                    "title": "Alle stappen gewist",
                    "message": "Met Ctrl+Z kun je de stappen direct weer terughalen."
                }),
            );
        }
        // --- Library & Project Management ---
        "save_now" => {
            if let Ok(mut st) = shared.lock() {
                st.project.branding = st.settings.branding.clone();
                let dir = st.project_dir.clone();
                match st.project.save_to_dir(&dir) {
                    Ok(_) => {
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
            let title = msg.payload["title"]
                .as_str()
                .filter(|s| !s.trim().is_empty())
                .unwrap_or("Nieuwe handleiding");
            let ok = {
                let Ok(mut st) = shared.lock() else { return };
                let branding = st.settings.branding.clone();
                match library::create_new_guide(title, branding) {
                    Ok((proj, dir)) => {
                        st.project = proj;
                        st.project_dir = dir;
                        st.clear_caches_and_history();
                        Ok(())
                    }
                    Err(e) => Err(e),
                }
            };
            match ok {
                Ok(()) => {
                    push_snapshot(shared, webview, recorder.as_ref());
                    push_js(webview, "switch_view", json!({ "view": "editor" }));
                }
                Err(e) => push_js(webview, "error", json!({ "message": e })),
            }
        }
        "open_library_guide" => {
            let Some(dir_name) = msg.payload["dir_name"].as_str() else { return };
            let res = library::load_guide_by_dir_name(dir_name);
            match res {
                Ok((proj, dir)) => {
                    if let Ok(mut st) = shared.lock() {
                        st.project = proj;
                        st.project_dir = dir;
                        st.clear_caches_and_history();
                    }
                    push_snapshot(shared, webview, recorder.as_ref());
                    push_js(webview, "switch_view", json!({ "view": "editor" }));
                }
                Err(e) => push_js(webview, "error", json!({ "message": e })),
            }
        }
        "duplicate_library_guide" => {
            let Some(dir_name) = msg.payload["dir_name"].as_str() else { return };
            match library::duplicate_guide(dir_name) {
                Ok((proj, dir)) => {
                    if let Ok(mut st) = shared.lock() {
                        st.project = proj;
                        st.project_dir = dir;
                        st.clear_caches_and_history();
                    }
                    push_snapshot(shared, webview, recorder.as_ref());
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
                            if let Some(next) = lib.first() {
                                if let Ok((p, d)) = library::load_guide_by_dir_name(&next.dir_name) {
                                    st.project = p;
                                    st.project_dir = d;
                                    st.clear_caches_and_history();
                                }
                            } else {
                                let branding = st.settings.branding.clone();
                                if let Ok((p, d)) =
                                    library::create_new_guide("Nieuwe handleiding", branding)
                                {
                                    st.project = p;
                                    st.project_dir = d;
                                    st.clear_caches_and_history();
                                }
                            }
                        }
                    }
                    push_snapshot(shared, webview, recorder.as_ref());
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
            let ok = {
                let Ok(mut st) = shared.lock() else { return };
                let demo_dir = library::library_root_dir().join("demo-factuurportaal");
                match sample::create_demo_project(&demo_dir, st.settings.branding.clone()) {
                    Ok(p) => {
                        st.project = p;
                        st.project_dir = demo_dir;
                        st.clear_caches_and_history();
                        Ok(())
                    }
                    Err(e) => Err(e),
                }
            };
            match ok {
                Ok(()) => {
                    push_snapshot(shared, webview, recorder.as_ref());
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
            if let Some(p) = parented_dialog(window)
                .add_filter("GuideSlide Handleiding", &["json"])
                .pick_file()
            {
                match Project::load_from_file(&p) {
                    Ok((proj, dir)) => {
                        if let Ok(mut st) = shared.lock() {
                            st.project = proj;
                            st.project_dir = dir;
                            st.clear_caches_and_history();
                        }
                        push_snapshot(shared, webview, recorder.as_ref());
                        push_js(webview, "switch_view", json!({ "view": "editor" }));
                    }
                    Err(e) => push_js(webview, "error", json!({ "message": e })),
                }
            }
        }
        // --- Settings ---
        "update_settings" => {
            if let Ok(new_settings) = serde_json::from_value::<AppSettings>(msg.payload) {
                if let Ok(mut st) = shared.lock() {
                    st.project.branding = new_settings.branding.clone();
                    st.settings = new_settings;
                    let _ = st.settings.save();
                    let dir = st.project_dir.clone();
                    let _ = st.project.save_to_dir(&dir);
                }
                push_snapshot(shared, webview, recorder.as_ref());
            }
        }
        // --- AI Actions ---
        "smart_offline_polish" => {
            if AI_TASK_RUNNING.swap(true, Ordering::SeqCst) {
                push_js(
                    webview,
                    "toast",
                    json!({ "kind": "info", "title": "Even geduld", "message": "De schrijfhulp is al bezig. Klik op Annuleren om eerst te stoppen." }),
                );
                return;
            }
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
                    json!({ "message": "Voeg eerst een paar stappen toe voordat je de foto's laat controleren." }),
                );
                return;
            }
            ai::reset_cancel_flag();
            let p = proxy.clone();
            let _ = p.send_event(UserEvent::BgProgress {
                task: "ai_polish".to_string(),
                progress: 0.05,
                text: "Foto's bekijken en controleren…".to_string(),
            });
            thread::spawn(move || {
                let p_prog = p.clone();
                let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    ai::smart_offline_polish_with_progress(&proj, &pdir, move |frac, text| {
                        let _ = p_prog.send_event(UserEvent::BgProgress {
                            task: "ai_polish".to_string(),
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
                            "De controle is gestopt. Je originele teksten zijn ongewijzigd gebleven.".to_string(),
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
        "delete_builtin_ai" => {
            if AI_TASK_RUNNING.load(Ordering::SeqCst) {
                push_js(
                    webview,
                    "toast",
                    json!({ "kind": "info", "title": "Even geduld", "message": "Stop eerst de lopende schrijfhulp-taak voordat je een taalbestand verwijdert." }),
                );
                return;
            }
            let Some(preset) = msg.payload["preset"]
                .as_str()
                .and_then(|s| serde_json::from_value::<BuiltInModelPreset>(json!(s)).ok())
            else {
                return;
            };
            match ai::delete_builtin_ai(preset) {
                Ok(()) => {
                    push_snapshot(shared, webview, recorder.as_ref());
                    push_js(
                        webview,
                        "toast",
                        json!({
                            "kind": "info",
                            "title": "Taalbestand verwijderd",
                            "message": format!("'{}' is verwijderd om schijfruimte vrij te maken.", preset.label())
                        }),
                    );
                }
                Err(e) => push_js(webview, "error", json!({ "message": e })),
            }
        }
        "install_builtin_ai" => {
            if AI_TASK_RUNNING.swap(true, Ordering::SeqCst) {
                push_js(
                    webview,
                    "toast",
                    json!({ "kind": "info", "title": "Even geduld", "message": "De schrijfhulp is al bezig. Klik op Annuleren om eerst te stoppen." }),
                );
                return;
            }
            let preset = msg.payload["preset"]
                .as_str()
                .and_then(|s| serde_json::from_value::<BuiltInModelPreset>(json!(s)).ok())
                .unwrap_or_else(|| {
                    shared
                        .lock()
                        .map(|s| s.settings.ai.builtin_preset)
                        .unwrap_or(BuiltInModelPreset::Qwen15B)
                });

            ai::reset_cancel_flag();
            let p = proxy.clone();
            let _ = p.send_event(UserEvent::BgProgress {
                task: "ai_install".to_string(),
                progress: 0.03,
                text: "Download voorbereiden…".to_string(),
            });
            thread::spawn(move || {
                let p_prog = p.clone();
                let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    ai::install_builtin_ai(preset, move |frac, text| {
                        let _ = p_prog.send_event(UserEvent::BgProgress {
                            task: "ai_install".to_string(),
                            progress: frac,
                            text,
                        });
                    })
                }));
                AI_TASK_RUNNING.store(false, Ordering::SeqCst);
                match outcome {
                    Ok(Ok(())) => {
                        let _ = p.send_event(UserEvent::BgAiInstallDone {
                            preset,
                            message: "De schrijfhulp is klaar voor gebruik!".to_string(),
                        });
                    }
                    Ok(Err(e)) if e == ai::CANCELLED_ERR => {
                        let _ = p.send_event(UserEvent::BgAiCancelled(
                            "Het downloaden van de schrijfhulp is gestopt.".to_string(),
                        ));
                    }
                    Ok(Err(e)) => {
                        let _ = p.send_event(UserEvent::BgError(e));
                    }
                    Err(_) => {
                        let _ = p.send_event(UserEvent::BgError(
                            "Er ging iets onverwachts mis tijdens het downloaden. Probeer het nog een keer.".to_string(),
                        ));
                    }
                }
            });
        }
        "polish_ai" => {
            if AI_TASK_RUNNING.swap(true, Ordering::SeqCst) {
                push_js(
                    webview,
                    "toast",
                    json!({ "kind": "info", "title": "Even geduld", "message": "De schrijfhulp is al bezig. Klik op Annuleren om te stoppen." }),
                );
                return;
            }
            let (proj, pdir, cfg) = {
                let Ok(st) = shared.lock() else {
                    AI_TASK_RUNNING.store(false, Ordering::SeqCst);
                    return;
                };
                (
                    st.project.clone(),
                    st.project_dir.clone(),
                    st.settings.ai.clone(),
                )
            };
            if proj.steps.is_empty() {
                AI_TASK_RUNNING.store(false, Ordering::SeqCst);
                push_js(
                    webview,
                    "error",
                    json!({ "message": "Voeg eerst een paar stappen toe voordat je de teksten laat verbeteren." }),
                );
                return;
            }
            ai::reset_cancel_flag();
            let p = proxy.clone();
            let _ = p.send_event(UserEvent::BgProgress {
                task: "ai_polish".to_string(),
                progress: 0.03,
                text: "Foto's bekijken en schrijfhulp opstarten…".to_string(),
            });
            thread::spawn(move || {
                let p_prog = p.clone();
                let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    ai::polish_project_with_ai_with_progress(&proj, &pdir, &cfg, move |frac, text| {
                        let _ = p_prog.send_event(UserEvent::BgProgress {
                            task: "ai_polish".to_string(),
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
                            "De schrijfhulp is gestopt. Je originele teksten zijn ongewijzigd gebleven.".to_string(),
                        ));
                    }
                    Ok(Err(e)) => {
                        let _ = p.send_event(UserEvent::BgError(e));
                    }
                    Err(_) => {
                        let _ = p.send_event(UserEvent::BgError(
                            "De schrijfhulp liep onverwacht vast. Probeer 'Foto's controleren & snel netjes maken' of kies een snellere schrijfhulp.".to_string(),
                        ));
                    }
                }
            });
        }
        "vision_step" => {
            let Some(step_id) = msg.payload["id"].as_str() else { return };
            let (project_id, step, pdir) = {
                let Ok(st) = shared.lock() else { return };
                let Some(s) = st.project.steps.iter().find(|s| s.id == step_id).cloned() else {
                    return;
                };
                (st.project.id.clone(), s, st.project_dir.clone())
            };
            let p = proxy.clone();
            let _ = p.send_event(UserEvent::BgProgress {
                task: "ai_vision".to_string(),
                progress: 0.35,
                text: "Tekst op de knop wordt herkend…".to_string(),
            });
            let sid = step.id.clone();
            thread::spawn(move || {
                let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    ai::analyze_step_vision(&step, &pdir)
                }));
                match outcome {
                    Ok(Ok(result)) => {
                        let _ = p.send_event(UserEvent::BgAiVisionDone {
                            project_id,
                            step_id: sid,
                            result,
                        });
                    }
                    Ok(Err(e)) => {
                        let _ = p.send_event(UserEvent::BgError(e));
                    }
                    Err(_) => {
                        let _ = p.send_event(UserEvent::BgError(
                            "Kon de tekst op deze afbeelding niet uitlezen.".to_string(),
                        ));
                    }
                }
            });
        }
        "import_brand" => {
            let target = msg.payload["target"].as_str().unwrap_or("all");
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
                    .set_title("Kies een bedrijfslogo (.png, .jpg) of thema (.thmx, .pdf)")
                    .add_filter("Bedrijfslogo (.png, .jpg)", &["png", "jpg", "jpeg"])
                    .add_filter("Office-thema of PDF (.thmx, .pdf)", &["thmx", "pdf"]),
                _ => parented_dialog(window)
                    .set_title("Kies een huisstijl of sjabloon")
                    .add_filter(
                        "Alle huisstijlen & sjablonen (.dotx, .potx, .docx, .pptx, .thmx, .pdf, logo)",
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
                let r = brand_import::import_brand_from_file(&path, &mut st.settings.branding);
                if r.is_ok() {
                    st.project.branding = st.settings.branding.clone();
                    let _ = st.settings.save();
                    let dir = st.project_dir.clone();
                    let _ = st.project.save_to_dir(&dir);
                }
                r
            };

            match res {
                Ok(info) => {
                    push_snapshot(shared, webview, recorder.as_ref());
                    push_js(
                        webview,
                        "toast",
                        json!({
                            "kind": "success",
                            "title": "Huisstijl bijgewerkt",
                            "message": info.summary
                        }),
                    );
                }
                Err(e) => {
                    push_js(webview, "error", json!({ "message": e }));
                }
            }
        }
        "clear_brand" => {
            let target = msg.payload["target"].as_str().unwrap_or("all");
            if let Ok(mut st) = shared.lock() {
                brand_import::clear_brand_target(&mut st.settings.branding, target);
                st.project.branding = st.settings.branding.clone();
                let _ = st.settings.save();
                let dir = st.project_dir.clone();
                let _ = st.project.save_to_dir(&dir);
            }
            let (title, message) = match target {
                "word" => (
                    "Word-sjabloon verwijderd",
                    "Word-exports gebruiken nu weer de standaard opmaak.",
                ),
                "pptx" => (
                    "PowerPoint-sjabloon verwijderd",
                    "PowerPoint-exports gebruiken nu weer het standaard thema.",
                ),
                "logo" | "general" => (
                    "Bedrijfslogo verwijderd",
                    "Je voorblad en exports gebruiken nu geen logo meer.",
                ),
                _ => (
                    "Huisstijl hersteld",
                    "Alle sjablonen, het logo en de accentkleur staan weer op standaard.",
                ),
            };
            push_snapshot(shared, webview, recorder.as_ref());
            push_js(
                webview,
                "toast",
                json!({
                    "kind": "info",
                    "title": title,
                    "message": message
                }),
            );
        }
        // --- Exports ---
        "export_docx" => {
            let (mut proj, pdir) = {
                let Ok(st) = shared.lock() else { return };
                let mut pr = st.project.clone();
                pr.branding = st.settings.branding.clone();
                (pr, st.project_dir.clone())
            };
            if proj.steps.is_empty() {
                push_js(webview, "error", json!({ "message": "Geen stappen om te exporteren." }));
                return;
            }
            let def_name = format!("{}.docx", library::slugify(&proj.title));
            let Some(path) = parented_dialog(window)
                .add_filter("Word Document", &["docx"])
                .set_file_name(&def_name)
                .save_file()
            else {
                return;
            };
            let p = proxy.clone();
            let has_tpl = proj.branding.docx_template_path.is_some();
            let _ = p.send_event(UserEvent::BgProgress {
                task: "export".to_string(),
                progress: 0.35,
                text: if has_tpl {
                    "Word (.docx) genereren in jouw huisstijl-sjabloon...".to_string()
                } else {
                    "Word handleiding (.docx) opbouwen...".to_string()
                },
            });
            proj.updated_at = chrono::Local::now();
            thread::spawn(move || {
                let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    docx::export_docx(&proj, &pdir, &path, 92)
                }));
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
            let (mut proj, pdir) = {
                let Ok(st) = shared.lock() else { return };
                let mut pr = st.project.clone();
                pr.branding = st.settings.branding.clone();
                (pr, st.project_dir.clone())
            };
            if proj.steps.is_empty() {
                push_js(webview, "error", json!({ "message": "Geen stappen om te exporteren." }));
                return;
            }
            let def_name = format!("{}.pdf", library::slugify(&proj.title));
            let Some(path) = parented_dialog(window)
                .add_filter("PDF Handleiding", &["pdf"])
                .set_file_name(&def_name)
                .save_file()
            else {
                return;
            };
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
            let (proj, pdir) = {
                let Ok(st) = shared.lock() else { return };
                let mut pr = st.project.clone();
                pr.branding = st.settings.branding.clone();
                (pr, st.project_dir.clone())
            };
            if proj.steps.is_empty() {
                push_js(webview, "error", json!({ "message": "Geen stappen om te exporteren." }));
                return;
            }
            let def_name = format!("{}.pptx", library::slugify(&proj.title));
            let Some(path) = parented_dialog(window)
                .add_filter("PowerPoint Presentatie", &["pptx"])
                .set_file_name(&def_name)
                .save_file()
            else {
                return;
            };
            let p = proxy.clone();
            let _ = p.send_event(UserEvent::BgProgress {
                task: "export".to_string(),
                progress: 0.35,
                text: "Bewerkbare PowerPoint (.pptx) genereren...".to_string(),
            });
            thread::spawn(move || {
                let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    pptx::export_pptx(&proj, &pdir, &path)
                }));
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
            let (proj, pdir, quality, pace) = {
                let Ok(mut st) = shared.lock() else { return };
                let q = msg.payload["quality"]
                    .as_str()
                    .and_then(|s| serde_json::from_value::<Mp4Quality>(json!(s)).ok())
                    .unwrap_or(st.settings.mp4_quality);
                let pace = msg.payload["video_pace"]
                    .as_str()
                    .and_then(|s| serde_json::from_value::<VideoPace>(json!(s)).ok())
                    .unwrap_or(st.settings.video_pace);
                st.settings.mp4_quality = q;
                st.settings.video_pace = pace;
                let _ = st.settings.save();
                let mut pr = st.project.clone();
                pr.branding = st.settings.branding.clone();
                (pr, st.project_dir.clone(), q, pace)
            };
            if proj.steps.is_empty() {
                push_js(webview, "error", json!({ "message": "Geen stappen om te exporteren." }));
                return;
            }
            let def_name = format!("{}.mp4", library::slugify(&proj.title));
            let Some(path) = parented_dialog(window)
                .add_filter("MP4 Video", &["mp4"])
                .set_file_name(&def_name)
                .save_file()
            else {
                return;
            };
            let p = proxy.clone();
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
            let (proj, pdir) = {
                let Ok(st) = shared.lock() else { return };
                let mut pr = st.project.clone();
                pr.branding = st.settings.branding.clone();
                (pr, st.project_dir.clone())
            };
            if proj.steps.is_empty() {
                push_js(webview, "error", json!({ "message": "Geen stappen om te exporteren." }));
                return;
            }
            let def_name = format!("{}_interactief.html", library::slugify(&proj.title));
            let Some(path) = parented_dialog(window)
                .add_filter("Interactieve HTML Handleiding", &["html"])
                .set_file_name(&def_name)
                .save_file()
            else {
                return;
            };
            let p = proxy.clone();
            let _ = p.send_event(UserEvent::BgProgress {
                task: "export".to_string(),
                progress: 0.4,
                text: "Interactieve webpagina (.html) genereren...".to_string(),
            });
            thread::spawn(move || {
                let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    html::export_interactive_html(&proj, &pdir, &path, 92)
                }));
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
        "open_path" => {
            if let Some(p) = msg.payload["path"].as_str() {
                open_in_windows(Path::new(p));
            }
        }
        _ => {}
    }
}

fn parented_dialog(window: &Window) -> rfd::FileDialog {
    rfd::FileDialog::new().set_parent(window)
}

fn apply_recorder_event_locked(st: &mut SharedState, evt: RecorderEvent) -> Result<Option<String>, String> {
    let mut last_label = None;
    match evt {
        RecorderEvent::NewStep(step) => {
            last_label = Some(step.title.clone());
            st.project.steps.push(step);
            let dir = st.project_dir.clone();
            let _ = st.project.save_to_dir(&dir);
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
                let dir = st.project_dir.clone();
                let _ = st.project.save_to_dir(&dir);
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
                // Hide click bullseye on typing steps so nothing covers the typed text
                s.show_click_indicator = false;

                // Replace the pre-typing empty-field screenshot with the fresh pre-Enter/post-typing shot
                if let Some(new_rel) = screenshot_file {
                    if let Some(old_rel) = s.screenshot_file.as_ref() {
                        if old_rel != &new_rel {
                            let old_abs = pdir.join(old_rel);
                            let _ = std::fs::remove_file(&old_abs);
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

                // Always auto-blur password fields for privacy safety
                if mask_typed {
                    if let Some(er) = s.ui_info.element_rect {
                        if !s.blur_rects.contains(&er) {
                            s.blur_rects.push(er);
                        }
                    }
                }
                last_label = Some(title);
            }
            if let Some(old_abs) = invalidated_old_shot {
                st.raw_cache.remove(&old_abs);
                st.encoded_shot_cache.clear();
            }
            let dir = st.project_dir.clone();
            let _ = st.project.save_to_dir(&dir);
        }
        RecorderEvent::StatusMessage(m) => {
            return Err(m);
        }
    }
    Ok(last_label)
}

fn handle_recorder_event(
    evt: RecorderEvent,
    shared: &Arc<Mutex<SharedState>>,
    webview: &wry::WebView,
    recorder: Option<&RecorderSession>,
) {
    let outcome = if let Ok(mut st) = shared.lock() {
        apply_recorder_event_locked(&mut st, evt)
    } else {
        Ok(None)
    };
    match outcome {
        Ok(last_label) => {
            push_snapshot(shared, webview, recorder);
            if let Some(lbl) = last_label {
                push_js(webview, "recorded_step", json!({ "label": lbl }));
            }
        }
        Err(m) => {
            push_js(webview, "error", json!({ "message": m }));
        }
    }
}

fn push_snapshot(
    shared: &Arc<Mutex<SharedState>>,
    webview: &wry::WebView,
    recorder: Option<&RecorderSession>,
) {
    let Ok(st) = shared.lock() else { return };
    let dir_name = st
        .project_dir
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("")
        .to_string();

    let mut installed_presets = Vec::new();
    for p in [
        BuiltInModelPreset::Qwen05B,
        BuiltInModelPreset::Qwen15B,
        BuiltInModelPreset::Qwen3B,
    ] {
        if ai::is_builtin_ai_installed(p) {
            installed_presets.push(p);
        }
    }
    let ai_installed = ai::is_builtin_ai_installed(st.settings.ai.builtin_preset);

    let snap = FullAppSnapshot {
        project: st.project.clone(),
        project_dir_name: dir_name,
        settings: st.settings.clone(),
        library: library::list_library(),
        recording: recorder.is_some(),
        paused: recorder.is_some_and(|r| r.is_paused()),
        ai_installed,
        ai_installed_presets: installed_presets,
        can_undo: !st.undo_stack.is_empty(),
        can_redo: !st.redo_stack.is_empty(),
    };
    drop(st);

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

fn push_library_only(_shared: &Arc<Mutex<SharedState>>, webview: &wry::WebView) {
    let lib = library::list_library();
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

fn apply_ai_polish(project: &mut Project, res: AiPolishResult) {
    if let Some(t) = res.title.filter(|s| !s.trim().is_empty()) {
        project.title = t;
    }
    if let Some(st) = res.subtitle.filter(|s| !s.trim().is_empty()) {
        project.subtitle = st;
    }
    if let Some(intro) = res.introduction.filter(|s| !s.trim().is_empty()) {
        project.introduction = intro;
    }
    for ps in res.steps {
        let target = if !ps.step_id.is_empty() {
            project.steps.iter_mut().find(|s| s.id == ps.step_id)
        } else {
            project.steps.get_mut(ps.index)
        };
        if let Some(step) = target {
            if !ps.title.trim().is_empty() {
                step.title = ps.title;
            }
            if !ps.description.trim().is_empty() {
                step.description = ps.description;
            }
            if !ps.tip.trim().is_empty() {
                step.tip = ps.tip;
            }
            step.flagged_misclick = ps.flagged_misclick;
            step.check_note = ps.check_note;
        }
    }
}

fn format_polish_summary(res: &AiPolishResult) -> String {
    let mut parts: Vec<String> = Vec::new();
    if res.photos_checked > 0 {
        let lbl = if res.photos_checked == 1 {
            "1 foto gecontroleerd".to_string()
        } else {
            format!("{} foto's gecontroleerd", res.photos_checked)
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
    if res.timed_out_steps > 0 {
        let lbl = if res.timed_out_steps == 1 {
            "1 stap snel aangevuld".to_string()
        } else {
            format!("{} stappen snel aangevuld", res.timed_out_steps)
        };
        parts.push(lbl);
    }
    if parts.is_empty() {
        "Alle teksten, inleiding en tips zijn bijgewerkt. Met Ctrl+Z kun je dit ongedaan maken."
            .to_string()
    } else {
        format!(
            "{}. Met Ctrl+Z kun je wijzigingen ongedaan maken.",
            parts.join(" • ")
        )
    }
}

fn webview2_data_dir() -> PathBuf {
    directories::ProjectDirs::from("nl", "Guideslide", "Guideslide")
        .map(|d| d.data_local_dir().join("WebView2"))
        .unwrap_or_else(|| std::env::temp_dir().join("Guideslide-WebView2"))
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
    pre_record_maximized: &mut bool,
) {
    *pre_record_maximized = window.is_maximized();
    if *pre_record_maximized {
        window.set_maximized(false);
    } else {
        let scale = window.scale_factor();
        let cur = window.inner_size().to_logical::<f64>(scale);
        if cur.width >= 660.0 && cur.height >= 420.0 {
            *pre_record_size = cur;
        }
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
    center_window_on_monitor(window, pre_record_size.width, pre_record_size.height);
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

fn open_in_windows(path: &Path) {
    #[cfg(windows)]
    {
        let _ = std::process::Command::new("explorer").arg(path).spawn();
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
            raw_cache: HashMap::new(),
            encoded_shot_cache: HashMap::new(),
            undo_stack: Vec::new(),
            redo_stack: Vec::new(),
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
