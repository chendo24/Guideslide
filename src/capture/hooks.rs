use crate::capture::screen::{
    capture_foreground_monitor, capture_monitor_at, foreground_monitor_rect, foreground_window_pid,
    window_pid_at, CapturedScreen, MonitorRect,
};
use crate::capture::uia::UiaInspector;
use crate::model::{CropMode, NormRect, Step, StepKind, UiElementInfo};
use chrono::Local;
use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{mpsc, Arc, Mutex, OnceLock};
use std::thread;
use std::time::{Duration, Instant};
use uuid::Uuid;

#[derive(Debug, Clone)]
pub enum RecorderEvent {
    NewStep(Step),
    UpgradeLastToDoubleClick {
        step_id: String,
        title: String,
        description: String,
    },
    UpgradeLastToTypedText {
        step_id: String,
        typed_text: Option<String>,
        mask_typed: bool,
        title: String,
        description: String,
        screenshot_file: Option<String>,
        image_width: Option<u32>,
        image_height: Option<u32>,
        ui_info: UiElementInfo,
        click_pos: Option<(f32, f32)>,
    },
    StatusMessage(String),
    ElevatedWindowChanged(Option<String>),
}

#[derive(Debug, Clone)]
pub struct RecorderConfig {
    pub project_dir: PathBuf,
    pub default_crop_mode: CropMode,
    pub capture_shortcuts: bool,
    pub capture_typing: bool,
}

#[derive(Debug)]
enum RawHookEvent {
    MouseDown {
        x: i32,
        y: i32,
        right_click: bool,
        time: Instant,
    },
    KeyChar(char),
    KeyBackspace,
    KeyCommit, // Enter / Tab
    Pause,
    Shortcut(String),
    ManualScreenshot,
    Stop,
}

static GLOBAL_HOOK_TX: OnceLock<Mutex<Option<mpsc::Sender<RawHookEvent>>>> = OnceLock::new();
static HOOK_PAUSED: AtomicBool = AtomicBool::new(false);
static HOOK_CAPTURE_SHORTCUTS: AtomicBool = AtomicBool::new(true);
// Track modifier keys directly inside WH_KEYBOARD_LL so GuideSlide NEVER imports GetAsyncKeyState!
static MOD_LCTRL: AtomicBool = AtomicBool::new(false);
static MOD_RCTRL: AtomicBool = AtomicBool::new(false);
static MOD_LALT: AtomicBool = AtomicBool::new(false);
static MOD_RALT: AtomicBool = AtomicBool::new(false);
static MOD_LSHIFT: AtomicBool = AtomicBool::new(false);
static MOD_RSHIFT: AtomicBool = AtomicBool::new(false);

fn reset_hook_modifiers() {
    MOD_LCTRL.store(false, Ordering::Relaxed);
    MOD_RCTRL.store(false, Ordering::Relaxed);
    MOD_LALT.store(false, Ordering::Relaxed);
    MOD_RALT.store(false, Ordering::Relaxed);
    MOD_LSHIFT.store(false, Ordering::Relaxed);
    MOD_RSHIFT.store(false, Ordering::Relaxed);
}

pub struct RecorderSession {
    paused: Arc<AtomicBool>,
    hook_thread_id: Arc<AtomicU32>,
    hook_abort: Arc<AtomicBool>,
    raw_tx: mpsc::Sender<RawHookEvent>,
    pub events_rx: mpsc::Receiver<RecorderEvent>,
    _hook_join: Option<thread::JoinHandle<()>>,
    _worker_join: Option<thread::JoinHandle<()>>,
}

impl RecorderSession {
    pub fn start(config: RecorderConfig) -> Result<Self, String> {
        let shots_dir = config.project_dir.join("screenshots");
        fs::create_dir_all(&shots_dir).map_err(|e| e.to_string())?;

        let (raw_tx, raw_rx) = mpsc::channel::<RawHookEvent>();
        let (event_tx, events_rx) = mpsc::channel::<RecorderEvent>();

        let paused = Arc::new(AtomicBool::new(false));
        HOOK_PAUSED.store(false, Ordering::SeqCst);
        HOOK_CAPTURE_SHORTCUTS.store(config.capture_shortcuts, Ordering::SeqCst);
        reset_hook_modifiers();

        let slot = GLOBAL_HOOK_TX.get_or_init(|| Mutex::new(None));
        if let Ok(mut guard) = slot.lock() {
            *guard = Some(raw_tx.clone());
        }

        let hook_thread_id = Arc::new(AtomicU32::new(0));
        let hook_abort = Arc::new(AtomicBool::new(false));
        let tid_clone = Arc::clone(&hook_thread_id);
        let abort_clone = Arc::clone(&hook_abort);
        let worker_tx_err = event_tx.clone();
        let (ready_tx, ready_rx) = mpsc::sync_channel::<()>(1);

        let capture_typing = config.capture_typing;

        // Thread 1: Windows Low-Level Mouse Hook (plus optional Keyboard Hook only when user opted in!)
        let hook_join = thread::Builder::new()
            .name("guideslide-hooks".to_string())
            .spawn(move || {
                run_windows_hook_loop(tid_clone, abort_clone, ready_tx, worker_tx_err, capture_typing);
            })
            .map_err(|e| format!("Kon hook-thread niet starten: {e}"))?;

        // Wait until the hook thread has created its Win32 message queue & stored its TID (prevents stop() deadlock!)
        if ready_rx.recv_timeout(Duration::from_secs(3)).is_err() {
            hook_abort.store(true, Ordering::SeqCst);
            if let Ok(mut guard) = slot.lock() {
                *guard = None;
            }
            post_wm_quit_to_tid(hook_thread_id.load(Ordering::SeqCst));
            let _ = hook_join.join();
            return Err("De Windows opname-hook startte niet op tijd.".to_string());
        }

        // Thread 2: Capture & UI Automation STA Worker
        let worker_join = match thread::Builder::new()
            .name("guideslide-capture-worker".to_string())
            .spawn(move || {
                run_capture_worker(raw_rx, event_tx, config);
            }) {
            Ok(h) => h,
            Err(e) => {
                hook_abort.store(true, Ordering::SeqCst);
                if let Ok(mut guard) = slot.lock() {
                    *guard = None;
                }
                post_wm_quit_to_tid(hook_thread_id.load(Ordering::SeqCst));
                let _ = hook_join.join();
                return Err(format!("Kon capture-worker niet starten: {e}"));
            }
        };

        Ok(Self {
            paused,
            hook_thread_id,
            hook_abort,
            raw_tx,
            events_rx,
            _hook_join: Some(hook_join),
            _worker_join: Some(worker_join),
        })
    }

    pub fn set_paused(&self, p: bool) {
        self.paused.store(p, Ordering::SeqCst);
        HOOK_PAUSED.store(p, Ordering::SeqCst);
        reset_hook_modifiers();
        if p {
            let _ = self.raw_tx.send(RawHookEvent::Pause);
        }
    }

    pub fn is_paused(&self) -> bool {
        self.paused.load(Ordering::SeqCst)
    }

    pub fn trigger_manual_screenshot(&self) {
        let _ = self.raw_tx.send(RawHookEvent::ManualScreenshot);
    }

    fn shutdown_internal(&mut self) {
        HOOK_PAUSED.store(true, Ordering::SeqCst);
        self.hook_abort.store(true, Ordering::SeqCst);
        if let Some(slot) = GLOBAL_HOOK_TX.get() {
            if let Ok(mut guard) = slot.lock() {
                *guard = None;
            }
        }
        let _ = self.raw_tx.send(RawHookEvent::Stop);

        let mut tid = self.hook_thread_id.load(Ordering::SeqCst);
        for _ in 0..10 {
            if tid != 0 {
                break;
            }
            thread::sleep(Duration::from_millis(10));
            tid = self.hook_thread_id.load(Ordering::SeqCst);
        }
        post_wm_quit_to_tid(tid);

        if let Some(h) = self._hook_join.take() {
            let _ = h.join();
        }
        if let Some(w) = self._worker_join.take() {
            let _ = w.join();
        }
    }

    /// Stops recording, flushes any pending typing step strictly in FIFO order onto `event_tx`,
    /// joins both worker threads, and returns any events remaining in `self.events_rx`.
    pub fn stop(mut self) -> Vec<RecorderEvent> {
        self.shutdown_internal();
        let mut remaining = Vec::new();
        while let Ok(evt) = self.events_rx.try_recv() {
            remaining.push(evt);
        }
        remaining
    }
}

impl Drop for RecorderSession {
    fn drop(&mut self) {
        if self._hook_join.is_some() || self._worker_join.is_some() {
            self.shutdown_internal();
        }
    }
}

fn post_wm_quit_to_tid(tid: u32) {
    #[cfg(windows)]
    if tid != 0 {
        for _ in 0..5 {
            let ok = unsafe {
                windows::Win32::UI::WindowsAndMessaging::PostThreadMessageW(
                    tid,
                    windows::Win32::UI::WindowsAndMessaging::WM_QUIT,
                    windows::Win32::Foundation::WPARAM(0),
                    windows::Win32::Foundation::LPARAM(0),
                )
                .is_ok()
            };
            if ok {
                break;
            }
            thread::sleep(Duration::from_millis(20));
        }
    }
}

fn save_fast_png(img: &image::RgbaImage, path: &std::path::Path) -> Result<(), String> {
    use image::codecs::png::{CompressionType, FilterType, PngEncoder};
    use image::ImageEncoder;
    let file = fs::File::create(path).map_err(|e| e.to_string())?;
    let writer = std::io::BufWriter::new(file);
    let enc = PngEncoder::new_with_quality(writer, CompressionType::Fast, FilterType::NoFilter);
    enc.write_image(
        img.as_raw(),
        img.width(),
        img.height(),
        image::ExtendedColorType::Rgba8,
    )
    .map_err(|e| e.to_string())
}

struct LastClickState {
    step_id: String,
    x: i32,
    y: i32,
    time: Instant,
    right_click: bool,
    ui_info: crate::model::UiElementInfo,
}

fn run_capture_worker(
    raw_rx: mpsc::Receiver<RawHookEvent>,
    event_tx: mpsc::Sender<RecorderEvent>,
    config: RecorderConfig,
) {
    let my_pid = std::process::id();
    let uia = UiaInspector::new();

    let mut last_click: Option<LastClickState> = None;
    let mut last_active_monitor: Option<MonitorRect> = None;
    let mut typing_buf = String::new();
    let mut typing_last_key: Option<Instant> = None;
    let mut typing_is_password = false;
    let mut typing_focus: Option<(UiElementInfo, MonitorRect)> = None;
    let mut latest_typing_shot: Option<(CapturedScreen, Instant)> = None;
    let mut typing_shot_dirty = false;
    let mut last_elevated_app: Option<String> = None;
    let mut last_elev_check = Instant::now() - Duration::from_secs(1);

    let flush_typing = |typing_buf: &mut String,
                        typing_last_key: &mut Option<Instant>,
                        typing_is_password: &mut bool,
                        typing_focus: &mut Option<(UiElementInfo, MonitorRect)>,
                        latest_typing_shot: &mut Option<(CapturedScreen, Instant)>,
                        typing_shot_dirty: &mut bool,
                        last_click: &mut Option<LastClickState>,
                        prefer_cached_shot: bool,
                        uia: &UiaInspector,
                        event_tx: &mpsc::Sender<RecorderEvent>,
                        config: &RecorderConfig| {
        let start_focus = typing_focus.take();
        let cached_shot = latest_typing_shot
            .take()
            .filter(|(_, ts)| ts.elapsed() < Duration::from_secs(3))
            .map(|(cap, _)| cap);
        *typing_shot_dirty = false;

        if typing_buf.trim().is_empty() && !*typing_is_password {
            typing_buf.clear();
            *typing_last_key = None;
            return;
        }
        let entered = typing_buf.trim().to_string();
        let is_pw = *typing_is_password;
        typing_buf.clear();
        *typing_last_key = None;
        *typing_is_password = false;

        // Never capture a live screen while recording is PAUSED (privacy guard)!
        let is_paused_now = HOOK_PAUSED.load(Ordering::SeqCst);
        let cap_opt = if is_paused_now {
            cached_shot
        } else if prefer_cached_shot {
            cached_shot.or_else(|| capture_foreground_monitor().ok())
        } else {
            capture_foreground_monitor().ok().or(cached_shot)
        };

        // Always inspect live focus too so a Tab-to-password transition is NEVER missed by a stale start_focus!
        let resolve_focus_ui = |monitor: MonitorRect| -> UiElementInfo {
            let live = uia.inspect_focused(monitor);
            if live.is_password {
                return live;
            }
            if let Some((sf, sf_mon)) = &start_focus {
                let same_mon = sf_mon.left == monitor.left && sf_mon.top == monitor.top;
                if same_mon && sf.element_rect.is_some() {
                    let mut merged = sf.clone();
                    merged.is_password = merged.is_password || live.is_password;
                    return merged;
                }
            }
            if live.element_rect.is_some() {
                return live;
            }
            if let Some((sf, _)) = &start_focus {
                if !sf.name.is_empty() || !sf.app_name.is_empty() {
                    let mut merged = sf.clone();
                    if merged.window_rect.is_none() {
                        merged.window_rect = live.window_rect;
                    }
                    merged.is_password = merged.is_password || live.is_password;
                    return merged;
                }
            }
            live
        };

        // Only merge into the previous click step if it's on the SAME monitor & SAME app!
        let cur_mon = cap_opt.as_ref().map(|c| c.monitor);
        let can_merge = last_click.as_ref().is_some_and(|lc| {
            let same_monitor = cur_mon.map_or(true, |m| {
                lc.x >= m.left && lc.x < m.left + m.width && lc.y >= m.top && lc.y < m.top + m.height
            });
            let same_app = start_focus.as_ref().map_or(true, |(sf, _)| {
                lc.ui_info.app_name.is_empty()
                    || sf.app_name.is_empty()
                    || lc.ui_info.app_name.eq_ignore_ascii_case(&sf.app_name)
            });
            !lc.right_click
                && same_monitor
                && same_app
                && lc.time.elapsed() < Duration::from_secs(30)
                && matches!(
                    lc.ui_info.control_type.as_str(),
                    "Edit" | "Document" | "ComboBox" | "Custom" | ""
                )
        });

        if can_merge {
            if let Some(lc) = last_click.take() {
                let mut ui_info = lc.ui_info.clone();
                let mut new_shot: Option<(String, u32, u32)> = None;
                let click_pos: Option<(f32, f32)>;

                if let Some(cap) = cap_opt {
                    let focused_ui = resolve_focus_ui(cap.monitor);
                    // Prefer a tight Edit/ComboBox rect over a missing or generic rect
                    if focused_ui.element_rect.is_some()
                        && (ui_info.element_rect.is_none()
                            || matches!(focused_ui.control_type.as_str(), "Edit" | "ComboBox"))
                    {
                        ui_info.element_rect = focused_ui.element_rect;
                    }
                    if ui_info.name.is_empty() && !focused_ui.name.is_empty() {
                        ui_info.name = focused_ui.name;
                    }
                    if ui_info.app_name.is_empty() && !focused_ui.app_name.is_empty() {
                        ui_info.app_name = focused_ui.app_name;
                    }
                    if ui_info.window_rect.is_none() {
                        ui_info.window_rect = focused_ui.window_rect;
                    }
                    ui_info.is_password = ui_info.is_password || focused_ui.is_password;

                    // If we STILL have no bounding box, synthesize a clean input-field box right around where the user clicked!
                    if ui_info.element_rect.is_none() {
                        ui_info.element_rect = synth_input_rect_around_click(lc.x, lc.y, cap.monitor);
                    }
                    click_pos = ui_info.element_rect.map(typing_focus_point).or_else(|| {
                        Some((
                            ((lc.x - cap.monitor.left) as f32 / cap.monitor.width.max(1) as f32)
                                .clamp(0.0, 1.0),
                            ((lc.y - cap.monitor.top) as f32 / cap.monitor.height.max(1) as f32)
                                .clamp(0.0, 1.0),
                        ))
                    });

                    let rel_path = format!("screenshots/step_{}_typed.png", &lc.step_id[..8]);
                    let full_path = config.project_dir.join(&rel_path);
                    if save_fast_png(&cap.image, &full_path).is_ok() {
                        new_shot = Some((rel_path, cap.image.width(), cap.image.height()));
                    }
                } else {
                    click_pos = ui_info.element_rect.map(typing_focus_point);
                }

                let mask = is_pw || ui_info.is_password;
                let stored = if mask { None } else { Some(entered.clone()) };
                let (title, description) = Step::build_auto_text_nl(
                    StepKind::TypeText,
                    &ui_info,
                    stored.as_deref(),
                    mask,
                );
                let _ = event_tx.send(RecorderEvent::UpgradeLastToTypedText {
                    step_id: lc.step_id,
                    typed_text: stored,
                    mask_typed: mask,
                    title,
                    description,
                    screenshot_file: new_shot.as_ref().map(|(p, _, _)| p.clone()),
                    image_width: new_shot.as_ref().map(|(_, w, _)| *w),
                    image_height: new_shot.as_ref().map(|(_, _, h)| *h),
                    ui_info,
                    click_pos,
                });
                return;
            }
        }

        // Otherwise capture a fresh typing step (e.g. Edge New Tab auto-focused address bar, or after Tab)
        if let Some(cap) = cap_opt {
            let mut ui_info = resolve_focus_ui(cap.monitor);

            // If UIA + caret both failed, anchor near the last click if it was recent and on this monitor
            if ui_info.element_rect.is_none() {
                if let Some(ref lc) = last_click {
                    if lc.time.elapsed() < Duration::from_secs(20) {
                        ui_info.element_rect = synth_input_rect_around_click(lc.x, lc.y, cap.monitor);
                    }
                }
            }

            let mask = is_pw || ui_info.is_password;
            let stored = if mask { None } else { Some(entered) };
            let (title, description) = Step::build_auto_text_nl(
                StepKind::TypeText,
                &ui_info,
                stored.as_deref(),
                mask,
            );
            let step_id = Uuid::new_v4().to_string();
            let rel_path = format!("screenshots/step_{}.png", &step_id[..8]);
            let full_path = config.project_dir.join(&rel_path);
            let _ = save_fast_png(&cap.image, &full_path);

            let click_pos = ui_info.element_rect.map(typing_focus_point);
            let mut blur_rects = Vec::new();
            // Always auto-blur detected password fields for safety
            if mask {
                if let Some(er) = ui_info.element_rect {
                    blur_rects.push(er);
                }
            }
            let step = Step {
                id: step_id,
                kind: StepKind::TypeText,
                title,
                description,
                tip: String::new(),
                timestamp: Local::now(),
                screenshot_file: Some(rel_path),
                image_width: cap.image.width(),
                image_height: cap.image.height(),
                click_pos,
                ui_info,
                typed_text: stored,
                clipboard_text: None,
                mask_typed_text: mask,
                crop_mode: config.default_crop_mode,
                zoom_level: 1.55,
                show_click_indicator: false,
                show_field_highlight: Some(true),
                blur_rects,
                duration_secs: 4.0,
                flagged_misclick: false,
                check_note: String::new(),
            };
            let _ = event_tx.send(RecorderEvent::NewStep(step));
        }
    };

    loop {
        // Fast 140ms tick lets us take an off-hook rolling screenshot while typing (zero GDI inside LL hooks!)
        // and flush idle typing bursts automatically after ~1.8 seconds.
        match raw_rx.recv_timeout(Duration::from_millis(140)) {
            Ok(RawHookEvent::Stop) => {
                // Flush directly onto the SAME `event_tx` so FIFO order is strictly preserved!
                flush_typing(
                    &mut typing_buf,
                    &mut typing_last_key,
                    &mut typing_is_password,
                    &mut typing_focus,
                    &mut latest_typing_shot,
                    &mut typing_shot_dirty,
                    &mut last_click,
                    true,
                    &uia,
                    &event_tx,
                    &config,
                );
                break;
            }
            Ok(RawHookEvent::Pause) => {
                // Immediately flush any in-progress typing using ONLY cached_shot (never captures post-pause screen!)
                if !typing_buf.is_empty() || typing_is_password {
                    flush_typing(
                        &mut typing_buf,
                        &mut typing_last_key,
                        &mut typing_is_password,
                        &mut typing_focus,
                        &mut latest_typing_shot,
                        &mut typing_shot_dirty,
                        &mut last_click,
                        true,
                        &uia,
                        &event_tx,
                        &config,
                    );
                }
                last_click = None;
            }
            Ok(RawHookEvent::KeyChar(ch)) => {
                if foreground_window_pid() == my_pid {
                    continue;
                }
                let mon = foreground_monitor_rect();
                last_active_monitor = Some(mon);
                // Check last-clicked password field INDEPENDENTLY (even on keystroke #1!)
                if last_click.as_ref().is_some_and(|lc| lc.ui_info.is_password) {
                    typing_is_password = true;
                }
                if typing_buf.is_empty() && typing_focus.is_none() {
                    let focused = uia.inspect_focused(mon);
                    if focused.is_password {
                        typing_is_password = true;
                    }
                    typing_focus = Some((focused, mon));
                }
                if !typing_is_password {
                    typing_buf.push(ch);
                }
                typing_last_key = Some(Instant::now());
                typing_shot_dirty = true;
                // Refresh off-hook rolling snapshot if >250ms old so rapid typists who hit Enter
                // without pausing still have a clean pre-Enter capture ready!
                if latest_typing_shot
                    .as_ref()
                    .map_or(true, |(_, ts)| ts.elapsed() > Duration::from_millis(250))
                {
                    if let Ok(cap) = capture_foreground_monitor() {
                        latest_typing_shot = Some((cap, Instant::now()));
                        typing_shot_dirty = false;
                    }
                }
            }
            Ok(RawHookEvent::KeyBackspace) => {
                if !typing_is_password {
                    typing_buf.pop();
                }
                if !typing_buf.is_empty() || typing_is_password {
                    typing_last_key = Some(Instant::now());
                    typing_shot_dirty = true;
                } else {
                    typing_focus = None;
                    typing_last_key = None;
                    latest_typing_shot = None;
                    typing_shot_dirty = false;
                }
            }
            Ok(RawHookEvent::KeyCommit) => {
                if !typing_buf.is_empty() || typing_is_password {
                    // Refresh one quick off-hook capture if user typed since last rolling snapshot
                    if typing_shot_dirty && !HOOK_PAUSED.load(Ordering::SeqCst) {
                        if let Ok(cap) = capture_foreground_monitor() {
                            latest_typing_shot = Some((cap, Instant::now()));
                        }
                    }
                    flush_typing(
                        &mut typing_buf,
                        &mut typing_last_key,
                        &mut typing_is_password,
                        &mut typing_focus,
                        &mut latest_typing_shot,
                        &mut typing_shot_dirty,
                        &mut last_click,
                        true,
                        &uia,
                        &event_tx,
                        &config,
                    );
                }
                // Always clear stale last_click on Enter/Tab so Tabbing out of a field never mis-merges!
                last_click = None;
            }
            Ok(RawHookEvent::Shortcut(keys)) => {
                if foreground_window_pid() == my_pid {
                    continue;
                }
                flush_typing(
                    &mut typing_buf,
                    &mut typing_last_key,
                    &mut typing_is_password,
                    &mut typing_focus,
                    &mut latest_typing_shot,
                    &mut typing_shot_dirty,
                    &mut last_click,
                    false,
                    &uia,
                    &event_tx,
                    &config,
                );
                let k_low = keys.trim().to_lowercase();
                let is_copy_or_cut = k_low == "ctrl + c" || k_low == "ctrl + x";
                let is_paste = k_low == "ctrl + v";
                if is_copy_or_cut {
                    // Let the target app populate the Windows clipboard before reading it
                    thread::sleep(Duration::from_millis(85));
                } else if is_paste {
                    // Let the target app render the pasted value inside the field before screenshot
                    thread::sleep(Duration::from_millis(75));
                }

                if let Ok(cap) = capture_foreground_monitor() {
                    last_active_monitor = Some(cap.monitor);
                    let mut ui_info = uia.inspect_focused(cap.monitor);
                    let last_was_pw = last_click.as_ref().is_some_and(|lc| {
                        lc.time.elapsed() < Duration::from_secs(20) && lc.ui_info.is_password
                    });
                    if is_paste && last_was_pw {
                        ui_info.is_password = true;
                    }
                    let mask_clip = ui_info.is_password;
                    let clipboard_text = if (is_copy_or_cut || is_paste) && !mask_clip {
                        read_clipboard_text_trimmed()
                    } else {
                        None
                    };

                    if is_paste && ui_info.element_rect.is_none() {
                        if let Some(ref lc) = last_click {
                            if lc.time.elapsed() < Duration::from_secs(20) {
                                ui_info.element_rect =
                                    synth_input_rect_around_click(lc.x, lc.y, cap.monitor);
                            }
                        }
                    }

                    let click_pos = if is_paste {
                        ui_info.element_rect.map(typing_focus_point)
                    } else if is_copy_or_cut {
                        ui_info.element_rect.map(|r| r.center()).or_else(|| {
                            last_click
                                .as_ref()
                                .filter(|lc| lc.time.elapsed() < Duration::from_secs(20))
                                .and_then(|lc| {
                                    let mon = cap.monitor;
                                    if lc.x >= mon.left
                                        && lc.x < mon.left + mon.width
                                        && lc.y >= mon.top
                                        && lc.y < mon.top + mon.height
                                    {
                                        Some((
                                            ((lc.x - mon.left) as f32 / mon.width.max(1) as f32)
                                                .clamp(0.0, 1.0),
                                            ((lc.y - mon.top) as f32 / mon.height.max(1) as f32)
                                                .clamp(0.0, 1.0),
                                        ))
                                    } else {
                                        None
                                    }
                                })
                        })
                    } else {
                        None
                    };

                    let (title, description) = Step::build_shortcut_text_nl(
                        &keys,
                        &ui_info,
                        clipboard_text.as_deref(),
                        mask_clip,
                    );
                    let step_id = Uuid::new_v4().to_string();
                    let rel_path = format!("screenshots/step_{}.png", &step_id[..8]);
                    let _ = cap.image.save(config.project_dir.join(&rel_path));
                    let mut blur_rects = Vec::new();
                    if mask_clip {
                        if let Some(er) = ui_info.element_rect {
                            blur_rects.push(er);
                        }
                    }
                    let step = Step {
                        id: step_id,
                        kind: StepKind::Shortcut,
                        title,
                        description,
                        tip: String::new(),
                        timestamp: Local::now(),
                        screenshot_file: Some(rel_path),
                        image_width: cap.image.width(),
                        image_height: cap.image.height(),
                        click_pos,
                        ui_info,
                        typed_text: Some(keys),
                        clipboard_text,
                        mask_typed_text: mask_clip,
                        crop_mode: if is_paste {
                            config.default_crop_mode
                        } else {
                            CropMode::FullScreen
                        },
                        zoom_level: if is_paste { 1.55 } else { 1.0 },
                        show_click_indicator: false,
                        show_field_highlight: Some(is_paste),
                        blur_rects,
                        duration_secs: 4.0,
                        flagged_misclick: false,
                        check_note: String::new(),
                    };
                    let _ = event_tx.send(RecorderEvent::NewStep(step));
                }
            }
            Ok(RawHookEvent::ManualScreenshot) => {
                flush_typing(
                    &mut typing_buf,
                    &mut typing_last_key,
                    &mut typing_is_password,
                    &mut typing_focus,
                    &mut latest_typing_shot,
                    &mut typing_shot_dirty,
                    &mut last_click,
                    false,
                    &uia,
                    &event_tx,
                    &config,
                );
                // Capture the last non-GuideSlide working monitor (clicking the floating bar focuses GuideSlide!)
                let cap_res = if let Some(mon) = last_active_monitor {
                    capture_monitor_at(mon.left + mon.width / 2, mon.top + mon.height / 2)
                } else {
                    capture_foreground_monitor()
                };
                match cap_res {
                    Ok(cap) => {
                        let step_id = Uuid::new_v4().to_string();
                        let rel_path = format!("screenshots/step_{}.png", &step_id[..8]);
                        let _ = save_fast_png(&cap.image, &config.project_dir.join(&rel_path));
                        let mut step = Step::new_manual(
                            "Handmatige schermopname",
                            "Voeg hier je uitleg toe voor dit scherm.",
                        );
                        step.id = step_id;
                        step.screenshot_file = Some(rel_path);
                        step.image_width = cap.image.width();
                        step.image_height = cap.image.height();
                        step.duration_secs = 4.0;
                        let _ = event_tx.send(RecorderEvent::NewStep(step));
                    }
                    Err(e) => {
                        let _ = event_tx.send(RecorderEvent::StatusMessage(format!(
                            "Kon geen schermopname maken (mogelijk een beveiligd Windows-scherm): {e}"
                        )));
                    }
                }
            }
            Ok(RawHookEvent::MouseDown {
                x,
                y,
                right_click,
                time,
            }) => {
                // Ignore clicks on Guideslide itself!
                if window_pid_at(x, y) == my_pid {
                    continue;
                }
                if last_elevated_app.take().is_some() {
                    let _ = event_tx.send(RecorderEvent::ElevatedWindowChanged(None));
                }

                // Flush any pending typed text BEFORE recording the new click
                if !typing_buf.is_empty() || typing_is_password {
                    flush_typing(
                        &mut typing_buf,
                        &mut typing_last_key,
                        &mut typing_is_password,
                        &mut typing_focus,
                        &mut latest_typing_shot,
                        &mut typing_shot_dirty,
                        &mut last_click,
                        true,
                        &uia,
                        &event_tx,
                        &config,
                    );
                }

                // Detect double-click on the same spot within 450ms
                if !right_click {
                    if let Some(ref prev) = last_click {
                        let dt = time.saturating_duration_since(prev.time);
                        let dx = (x - prev.x).abs();
                        let dy = (y - prev.y).abs();
                        if !prev.right_click && dt < Duration::from_millis(450) && dx <= 10 && dy <= 10
                        {
                            let (title, description) = Step::build_auto_text_nl(
                                StepKind::DoubleClick,
                                &prev.ui_info,
                                None,
                                false,
                            );
                            let _ = event_tx.send(RecorderEvent::UpgradeLastToDoubleClick {
                                step_id: prev.step_id.clone(),
                                title,
                                description,
                            });
                            last_click = None;
                            continue;
                        }
                    }
                }

                // Capture screenshot + inspect UI Automation element at (x, y)
                let cap = match capture_monitor_at(x, y) {
                    Ok(c) => c,
                    Err(e) => {
                        let _ = event_tx.send(RecorderEvent::StatusMessage(format!(
                            "Screenshot fout: {e}"
                        )));
                        continue;
                    }
                };
                last_active_monitor = Some(cap.monitor);

                let ui_info = uia.inspect_at(x, y, cap.monitor);
                let nx = ((x - cap.monitor.left) as f32 / cap.monitor.width as f32).clamp(0.0, 1.0);
                let ny = ((y - cap.monitor.top) as f32 / cap.monitor.height as f32).clamp(0.0, 1.0);

                let kind = if right_click {
                    StepKind::RightClick
                } else {
                    StepKind::LeftClick
                };
                let (title, description) = Step::build_auto_text_nl(kind, &ui_info, None, false);

                let step_id = Uuid::new_v4().to_string();
                let rel_path = format!("screenshots/step_{}.png", &step_id[..8]);
                let full_path = config.project_dir.join(&rel_path);
                if let Err(e) = save_fast_png(&cap.image, &full_path) {
                    let _ = event_tx.send(RecorderEvent::StatusMessage(format!(
                        "Kon screenshot niet opslaan: {e}"
                    )));
                    continue;
                }

                let mut blur_rects = Vec::new();
                // Always auto-blur detected password fields
                if ui_info.is_password {
                    if let Some(er) = ui_info.element_rect {
                        blur_rects.push(er);
                    }
                }

                let step = Step {
                    id: step_id.clone(),
                    kind,
                    title,
                    description,
                    tip: String::new(),
                    timestamp: Local::now(),
                    screenshot_file: Some(rel_path),
                    image_width: cap.image.width(),
                    image_height: cap.image.height(),
                    click_pos: Some((nx, ny)),
                    ui_info: ui_info.clone(),
                    typed_text: None,
                    clipboard_text: None,
                    mask_typed_text: ui_info.is_password,
                    crop_mode: config.default_crop_mode,
                    zoom_level: 1.55,
                    show_click_indicator: true,
                    show_field_highlight: Some(false),
                    blur_rects,
                    duration_secs: 4.0,
                    flagged_misclick: false,
                    check_note: String::new(),
                };

                last_click = Some(LastClickState {
                    step_id,
                    x,
                    y,
                    time,
                    right_click,
                    ui_info,
                });

                let _ = event_tx.send(RecorderEvent::NewStep(step));
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {
                if HOOK_PAUSED.load(Ordering::SeqCst) {
                    continue;
                }
                // Detect when the user focuses an elevated (Administrator) window while GuideSlide
                // runs as a standard user — Windows UIPI blocks low-level hooks on elevated apps,
                // so we show a calm live hint and keep `last_active_monitor` updated for manual shots!
                if !crate::capture::elevation::is_current_process_elevated()
                    && last_elev_check.elapsed() >= Duration::from_millis(350)
                {
                    last_elev_check = Instant::now();
                    let cur_elev = crate::capture::elevation::foreground_elevated_app_name();
                    if cur_elev.is_some() {
                        last_active_monitor = Some(foreground_monitor_rect());
                    }
                    if cur_elev != last_elevated_app {
                        last_elevated_app = cur_elev.clone();
                        let _ = event_tx.send(RecorderEvent::ElevatedWindowChanged(cur_elev));
                    }
                }
                if typing_shot_dirty && (!typing_buf.is_empty() || typing_is_password) {
                    if let Ok(cap) = capture_foreground_monitor() {
                        latest_typing_shot = Some((cap, Instant::now()));
                        typing_shot_dirty = false;
                    }
                }
                if let Some(last_t) = typing_last_key {
                    if last_t.elapsed() > Duration::from_millis(1800) {
                        flush_typing(
                            &mut typing_buf,
                            &mut typing_last_key,
                            &mut typing_is_password,
                            &mut typing_focus,
                            &mut latest_typing_shot,
                            &mut typing_shot_dirty,
                            &mut last_click,
                            false,
                            &uia,
                            &event_tx,
                            &config,
                        );
                    }
                }
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => break,
        }
    }
}

/// Anchors SmartZoom near the LEFT side of an input field (where LTR typed text actually appears)
/// so wide fields like Edge's address bar never crop off the typed text on the left!
fn typing_focus_point(r: NormRect) -> (f32, f32) {
    let fx = (r.x + (r.w * 0.5).min(0.14)).clamp(0.0, 1.0);
    let fy = (r.y + r.h * 0.5).clamp(0.0, 1.0);
    (fx, fy)
}

/// Fallback tight input-field highlight centered on a recent click point when UIA + caret are unavailable.
fn synth_input_rect_around_click(x: i32, y: i32, monitor: MonitorRect) -> Option<NormRect> {
    if x < monitor.left
        || x >= monitor.left + monitor.width
        || y < monitor.top
        || y >= monitor.top + monitor.height
    {
        return None;
    }
    let box_w = ((monitor.width as f32 * 0.22).round() as i32)
        .clamp(1, monitor.width.max(1))
        .min(420)
        .max(220.min(monitor.width.max(1)));
    let box_h = 44.min(monitor.height.max(1));
    let max_x = (monitor.left + monitor.width - box_w).max(monitor.left);
    let max_y = (monitor.top + monitor.height - box_h).max(monitor.top);
    let bx = (x - box_w / 2).clamp(monitor.left, max_x);
    let by = (y - box_h / 2).clamp(monitor.top, max_y);
    NormRect::from_pixels(
        bx - monitor.left,
        by - monitor.top,
        box_w,
        box_h,
        monitor.width as u32,
        monitor.height as u32,
    )
}

#[cfg(windows)]
fn run_windows_hook_loop(
    tid_out: Arc<AtomicU32>,
    abort_flag: Arc<AtomicBool>,
    ready_tx: mpsc::SyncSender<()>,
    event_tx: mpsc::Sender<RecorderEvent>,
    capture_typing: bool,
) {
    use windows::Win32::Foundation::HWND;
    use windows::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows::Win32::System::Threading::GetCurrentThreadId;
    use windows::Win32::UI::WindowsAndMessaging::{
        GetMessageW, PeekMessageW, SetWindowsHookExW, UnhookWindowsHookEx, HHOOK, MSG, PM_NOREMOVE,
        WH_KEYBOARD_LL, WH_MOUSE_LL,
    };

    struct HookGuard(Option<HHOOK>);
    impl Drop for HookGuard {
        fn drop(&mut self) {
            if let Some(h) = self.0.take() {
                unsafe {
                    let _ = UnhookWindowsHookEx(h);
                }
            }
        }
    }

    unsafe {
        let mut msg = MSG::default();
        // Force Win32 message queue creation BEFORE storing TID & signaling ready so PostThreadMessageW never races!
        let _ = PeekMessageW(&mut msg, HWND::default(), 0, 0, PM_NOREMOVE);

        let tid = GetCurrentThreadId();
        tid_out.store(tid, Ordering::SeqCst);

        let hmod = GetModuleHandleW(None).unwrap_or_default();
        let mouse_hook = SetWindowsHookExW(WH_MOUSE_LL, Some(low_level_mouse_proc), hmod, 0);
        let _mouse_guard = HookGuard(mouse_hook.as_ref().ok().copied());
        // Only register WH_KEYBOARD_LL when the user explicitly consented to typing/shortcut recognition!
        let kb_hook = if capture_typing {
            Some(SetWindowsHookExW(
                WH_KEYBOARD_LL,
                Some(low_level_keyboard_proc),
                hmod,
                0,
            ))
        } else {
            None
        };
        let _kb_guard = HookGuard(kb_hook.and_then(|r| r.ok()));
        let _ = ready_tx.try_send(());

        if mouse_hook.is_err() {
            let _ = event_tx.send(RecorderEvent::StatusMessage(
                "Kon Windows muishook niet registreren.".to_string(),
            ));
        }

        // Strict `> 0` check: GetMessageW returns -1 on error (which `.as_bool()` treated as true -> 100% CPU spin!)
        while !abort_flag.load(Ordering::SeqCst)
            && GetMessageW(&mut msg, HWND::default(), 0, 0).0 > 0
        {}
    }
}

#[cfg(windows)]
unsafe extern "system" fn low_level_mouse_proc(
    n_code: i32,
    w_param: windows::Win32::Foundation::WPARAM,
    l_param: windows::Win32::Foundation::LPARAM,
) -> windows::Win32::Foundation::LRESULT {
    use windows::Win32::UI::WindowsAndMessaging::{
        CallNextHookEx, MSLLHOOKSTRUCT, WM_LBUTTONDOWN, WM_RBUTTONDOWN,
    };

    if n_code >= 0 && !HOOK_PAUSED.load(Ordering::Relaxed) {
        let msg = w_param.0 as u32;
        if msg == WM_LBUTTONDOWN || msg == WM_RBUTTONDOWN {
            let info = &*(l_param.0 as *const MSLLHOOKSTRUCT);
            // Zero GDI inside WH_MOUSE_LL (<0.05ms) so Windows never unhooks GuideSlide!
            let evt = RawHookEvent::MouseDown {
                x: info.pt.x,
                y: info.pt.y,
                right_click: msg == WM_RBUTTONDOWN,
                time: Instant::now(),
            };
            send_hook_event(evt);
        }
    }

    CallNextHookEx(None, n_code, w_param, l_param)
}

#[cfg(windows)]
unsafe extern "system" fn low_level_keyboard_proc(
    n_code: i32,
    w_param: windows::Win32::Foundation::WPARAM,
    l_param: windows::Win32::Foundation::LPARAM,
) -> windows::Win32::Foundation::LRESULT {
    use windows::Win32::UI::Input::KeyboardAndMouse::{
        GetKeyState, GetKeyboardLayout, ToUnicodeEx, VK_BACK, VK_CAPITAL, VK_CONTROL, VK_DELETE,
        VK_ESCAPE, VK_F1, VK_F12, VK_LCONTROL, VK_LMENU, VK_LSHIFT, VK_MENU, VK_RCONTROL,
        VK_RETURN, VK_RMENU, VK_RSHIFT, VK_SHIFT, VK_TAB,
    };
    use windows::Win32::UI::WindowsAndMessaging::{
        CallNextHookEx, GetForegroundWindow, GetWindowThreadProcessId, KBDLLHOOKSTRUCT, WM_KEYDOWN,
        WM_KEYUP, WM_SYSKEYDOWN, WM_SYSKEYUP,
    };

    if n_code >= 0 {
        let msg = w_param.0 as u32;
        let info = &*(l_param.0 as *const KBDLLHOOKSTRUCT);
        let vk = info.vkCode as u16;
        let is_down = msg == WM_KEYDOWN || msg == WM_SYSKEYDOWN;
        let is_up = msg == WM_KEYUP || msg == WM_SYSKEYUP;

        // Always keep modifier tracking in sync even across pause toggles (zero GetAsyncKeyState import!)
        if is_down || is_up {
            match vk {
                v if v == VK_LCONTROL.0 => MOD_LCTRL.store(is_down, Ordering::Relaxed),
                v if v == VK_RCONTROL.0 => MOD_RCTRL.store(is_down, Ordering::Relaxed),
                v if v == VK_CONTROL.0 => {
                    MOD_LCTRL.store(is_down, Ordering::Relaxed);
                    MOD_RCTRL.store(is_down, Ordering::Relaxed);
                }
                v if v == VK_LMENU.0 => MOD_LALT.store(is_down, Ordering::Relaxed),
                v if v == VK_RMENU.0 => MOD_RALT.store(is_down, Ordering::Relaxed),
                v if v == VK_MENU.0 => {
                    MOD_LALT.store(is_down, Ordering::Relaxed);
                    MOD_RALT.store(is_down, Ordering::Relaxed);
                }
                v if v == VK_LSHIFT.0 => MOD_LSHIFT.store(is_down, Ordering::Relaxed),
                v if v == VK_RSHIFT.0 => MOD_RSHIFT.store(is_down, Ordering::Relaxed),
                v if v == VK_SHIFT.0 => {
                    MOD_LSHIFT.store(is_down, Ordering::Relaxed);
                    MOD_RSHIFT.store(is_down, Ordering::Relaxed);
                }
                _ => {}
            }
        }

        if is_down && !HOOK_PAUSED.load(Ordering::Relaxed) {
            let ctrl = MOD_LCTRL.load(Ordering::Relaxed) || MOD_RCTRL.load(Ordering::Relaxed);
            let alt = MOD_LALT.load(Ordering::Relaxed) || MOD_RALT.load(Ordering::Relaxed);
            let ralt = MOD_RALT.load(Ordering::Relaxed);
            let shift = MOD_LSHIFT.load(Ordering::Relaxed) || MOD_RSHIFT.load(Ordering::Relaxed);
            let caps_on = (GetKeyState(VK_CAPITAL.0 as i32) & 0x0001) != 0;
            // On Dutch/European layouts, AltGr sets Ctrl+Alt (or Right-Alt) to type €, @, é, ë, {, }
            let is_altgr = ralt || (ctrl && alt);
            let fg_tid = GetWindowThreadProcessId(GetForegroundWindow(), None);
            let fg_hkl = GetKeyboardLayout(fg_tid);

            if vk == VK_BACK.0 {
                send_hook_event(RawHookEvent::KeyBackspace);
            } else if (vk == VK_RETURN.0 || vk == VK_TAB.0) && !ctrl && !alt {
                // Zero GDI inside WH_KEYBOARD_LL; worker uses fresh rolling pre-Enter capture!
                send_hook_event(RawHookEvent::KeyCommit);
            } else if is_altgr && !is_modifier_vk(vk) {
                // First test whether AltGr produces a printable character (wFlags=0x4 preserves dead-key state!)
                let mut kb_state = [0u8; 256];
                kb_state[VK_CONTROL.0 as usize] = 0x80;
                kb_state[VK_MENU.0 as usize] = 0x80;
                if shift {
                    kb_state[VK_SHIFT.0 as usize] = 0x80;
                }
                if caps_on {
                    kb_state[VK_CAPITAL.0 as usize] = 0x01;
                }
                let mut out_buf = [0u16; 4];
                let count = ToUnicodeEx(
                    info.vkCode,
                    info.scanCode,
                    &kb_state,
                    &mut out_buf,
                    0x4,
                    fg_hkl,
                );
                let mut produced_char = false;
                if count == 1 {
                    if let Some(ch) = char::from_u32(out_buf[0] as u32) {
                        if !ch.is_control() {
                            send_hook_event(RawHookEvent::KeyChar(ch));
                            produced_char = true;
                        }
                    }
                }
                // Fall back to shortcut capture for non-character Ctrl+Alt combos (e.g. Ctrl+Alt+V Paste Special)
                if !produced_char && HOOK_CAPTURE_SHORTCUTS.load(Ordering::Relaxed) {
                    if let Some(key_name) = vk_to_shortcut_name(vk) {
                        let mut parts = Vec::new();
                        if ctrl {
                            parts.push("Ctrl");
                        }
                        if alt || ralt {
                            parts.push("Alt");
                        }
                        if shift {
                            parts.push("Shift");
                        }
                        parts.push(key_name);
                        send_hook_event(RawHookEvent::Shortcut(parts.join(" + ")));
                    }
                }
            } else if (ctrl || alt) && !is_modifier_vk(vk) {
                if HOOK_CAPTURE_SHORTCUTS.load(Ordering::Relaxed) {
                    if let Some(key_name) = vk_to_shortcut_name(vk) {
                        let mut parts = Vec::new();
                        if ctrl {
                            parts.push("Ctrl");
                        }
                        if alt {
                            parts.push("Alt");
                        }
                        if shift {
                            parts.push("Shift");
                        }
                        parts.push(key_name);
                        send_hook_event(RawHookEvent::Shortcut(parts.join(" + ")));
                    }
                }
            } else if vk >= VK_F1.0 && vk <= VK_F12.0 && HOOK_CAPTURE_SHORTCUTS.load(Ordering::Relaxed)
            {
                if let Some(name) = vk_to_shortcut_name(vk) {
                    send_hook_event(RawHookEvent::Shortcut(name.to_string()));
                }
            } else if vk != VK_ESCAPE.0 && vk != VK_DELETE.0 && !is_modifier_vk(vk) {
                let mut kb_state = [0u8; 256];
                if shift {
                    kb_state[VK_SHIFT.0 as usize] = 0x80;
                }
                if caps_on {
                    kb_state[VK_CAPITAL.0 as usize] = 0x01;
                }
                let mut out_buf = [0u16; 4];
                // wFlags = 0x4: never mutate Windows' global dead-key keyboard state!
                let count = ToUnicodeEx(
                    info.vkCode,
                    info.scanCode,
                    &kb_state,
                    &mut out_buf,
                    0x4,
                    fg_hkl,
                );
                if count == 1 {
                    if let Some(ch) = char::from_u32(out_buf[0] as u32) {
                        if !ch.is_control() {
                            send_hook_event(RawHookEvent::KeyChar(ch));
                        }
                    }
                }
            }
        }
    }

    CallNextHookEx(None, n_code, w_param, l_param)
}

fn send_hook_event(evt: RawHookEvent) {
    if let Some(slot) = GLOBAL_HOOK_TX.get() {
        if let Ok(guard) = slot.try_lock() {
            if let Some(ref tx) = *guard {
                let _ = tx.send(evt);
            }
        }
    }
}

fn is_modifier_vk(vk: u16) -> bool {
    matches!(vk, 0x10..=0x12 | 0xA0..=0xA5 | 0x5B | 0x5C | 0x14)
}

fn vk_to_shortcut_name(vk: u16) -> Option<&'static str> {
    match vk {
        0x41 => Some("A"),
        0x42 => Some("B"),
        0x43 => Some("C"),
        0x44 => Some("D"),
        0x45 => Some("E"),
        0x46 => Some("F"),
        0x47 => Some("G"),
        0x48 => Some("H"),
        0x49 => Some("I"),
        0x4A => Some("J"),
        0x4B => Some("K"),
        0x4C => Some("L"),
        0x4D => Some("M"),
        0x4E => Some("N"),
        0x4F => Some("O"),
        0x50 => Some("P"),
        0x51 => Some("Q"),
        0x52 => Some("R"),
        0x53 => Some("S"),
        0x54 => Some("T"),
        0x55 => Some("U"),
        0x56 => Some("V"),
        0x57 => Some("W"),
        0x58 => Some("X"),
        0x59 => Some("Y"),
        0x5A => Some("Z"),
        0x70 => Some("F1"),
        0x71 => Some("F2"),
        0x72 => Some("F3"),
        0x73 => Some("F4"),
        0x74 => Some("F5"),
        0x75 => Some("F6"),
        0x76 => Some("F7"),
        0x77 => Some("F8"),
        0x78 => Some("F9"),
        0x79 => Some("F10"),
        0x7A => Some("F11"),
        0x7B => Some("F12"),
        0x0D => Some("Enter"),
        0x20 => Some("Spatie"),
        0x2E => Some("Delete"),
        _ => None,
    }
}

/// Safely reads plain UTF-16 text from the Windows clipboard (`CF_UNICODETEXT`),
/// strictly respecting Windows password-manager privacy markers
/// (`ExcludeClipboardContentFromMonitorProcessing`, `CanIncludeInClipboardHistory`, `Clipboard Viewer Ignore`).
#[cfg(windows)]
fn read_clipboard_text_trimmed() -> Option<String> {
    use windows::core::w;
    use windows::Win32::Foundation::HGLOBAL;
    use windows::Win32::System::DataExchange::{
        CloseClipboard, GetClipboardData, IsClipboardFormatAvailable, OpenClipboard,
        RegisterClipboardFormatW,
    };
    use windows::Win32::System::Memory::{GlobalLock, GlobalUnlock};

    const CF_UNICODETEXT: u32 = 13;

    // Respect password managers (1Password, KeePass, Bitwarden, Windows Credential Manager)
    let sensitive_formats = unsafe {
        [
            RegisterClipboardFormatW(w!("ExcludeClipboardContentFromMonitorProcessing")),
            RegisterClipboardFormatW(w!("CanIncludeInClipboardHistory")),
            RegisterClipboardFormatW(w!("Clipboard Viewer Ignore")),
        ]
    };
    for fmt in sensitive_formats {
        if fmt != 0 && unsafe { IsClipboardFormatAvailable(fmt).is_ok() } {
            // For `CanIncludeInClipboardHistory`, check if the DWORD value is 0 (disallowed)
            if fmt == sensitive_formats[1] {
                if unsafe { OpenClipboard(None).is_ok() } {
                    let blocked = (|| -> bool {
                        let Ok(handle) = (unsafe { GetClipboardData(fmt) }) else {
                            return false;
                        };
                        if handle.is_invalid() || handle.0.is_null() {
                            return false;
                        }
                        let ptr = unsafe { GlobalLock(HGLOBAL(handle.0)) } as *const u32;
                        if ptr.is_null() {
                            return false;
                        }
                        let allowed = unsafe { *ptr } != 0;
                        let _ = unsafe { GlobalUnlock(HGLOBAL(handle.0)) };
                        !allowed
                    })();
                    let _ = unsafe { CloseClipboard() };
                    if blocked {
                        return None;
                    }
                }
            } else {
                return None;
            }
        }
    }

    for _ in 0..4 {
        let opened = unsafe { OpenClipboard(None).is_ok() };
        if !opened {
            thread::sleep(Duration::from_millis(20));
            continue;
        }
        let result = (|| -> Option<String> {
            let handle = unsafe { GetClipboardData(CF_UNICODETEXT).ok()? };
            if handle.is_invalid() || handle.0.is_null() {
                return None;
            }
            let hglobal = HGLOBAL(handle.0);
            let ptr = unsafe { GlobalLock(hglobal) } as *const u16;
            if ptr.is_null() {
                return None;
            }
            let mut len = 0usize;
            const MAX_U16: usize = 512;
            while len < MAX_U16 && unsafe { *ptr.add(len) } != 0 {
                len += 1;
            }
            let slice = unsafe { std::slice::from_raw_parts(ptr, len) };
            let raw = String::from_utf16_lossy(slice);
            let _ = unsafe { GlobalUnlock(hglobal) };
            let collapsed = raw.split_whitespace().collect::<Vec<_>>().join(" ");
            let trimmed = collapsed.trim();
            if trimmed.is_empty() {
                None
            } else {
                Some(crate::model::truncate_str(trimmed, 120))
            }
        })();
        let _ = unsafe { CloseClipboard() };
        return result;
    }
    None
}

#[cfg(not(windows))]
fn read_clipboard_text_trimmed() -> Option<String> {
    None
}
