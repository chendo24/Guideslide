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
}

#[derive(Debug, Clone)]
pub struct RecorderConfig {
    pub project_dir: PathBuf,
    pub default_crop_mode: CropMode,
    pub default_zoom_level: f32,
    pub default_step_duration: f32,
    pub auto_blur_passwords: bool,
    pub capture_shortcuts: bool,
}

#[derive(Debug)]
enum RawHookEvent {
    MouseDown {
        x: i32,
        y: i32,
        right_click: bool,
        time: Instant,
        pre_typing_capture: Option<CapturedScreen>,
    },
    KeyChar(char),
    KeyBackspace,
    KeyCommit {
        pre_capture: Option<CapturedScreen>,
    }, // Enter / Tab
    Shortcut(String),
    ManualScreenshot,
    Stop,
}

static GLOBAL_HOOK_TX: OnceLock<Mutex<Option<mpsc::Sender<RawHookEvent>>>> = OnceLock::new();
static HOOK_PAUSED: AtomicBool = AtomicBool::new(false);
static HOOK_CAPTURE_SHORTCUTS: AtomicBool = AtomicBool::new(true);
static HOOK_TYPING_ACTIVE: AtomicBool = AtomicBool::new(false);
static HOOK_MY_PID: AtomicU32 = AtomicU32::new(0);

pub struct RecorderSession {
    paused: Arc<AtomicBool>,
    hook_thread_id: Arc<AtomicU32>,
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
        HOOK_TYPING_ACTIVE.store(false, Ordering::SeqCst);
        HOOK_MY_PID.store(std::process::id(), Ordering::SeqCst);

        let slot = GLOBAL_HOOK_TX.get_or_init(|| Mutex::new(None));
        if let Ok(mut guard) = slot.lock() {
            *guard = Some(raw_tx.clone());
        }

        let hook_thread_id = Arc::new(AtomicU32::new(0));
        let tid_clone = Arc::clone(&hook_thread_id);
        let worker_tx_err = event_tx.clone();

        // Thread 1: Windows Low-Level Mouse & Keyboard Hook Pump
        let hook_join = thread::Builder::new()
            .name("guideslide-hooks".to_string())
            .spawn(move || {
                run_windows_hook_loop(tid_clone, worker_tx_err);
            })
            .map_err(|e| format!("Kon hook-thread niet starten: {e}"))?;

        // Thread 2: Capture & UI Automation STA Worker
        let worker_join = thread::Builder::new()
            .name("guideslide-capture-worker".to_string())
            .spawn(move || {
                run_capture_worker(raw_rx, event_tx, config);
            })
            .map_err(|e| format!("Kon capture-worker niet starten: {e}"))?;

        Ok(Self {
            paused,
            hook_thread_id,
            raw_tx,
            events_rx,
            _hook_join: Some(hook_join),
            _worker_join: Some(worker_join),
        })
    }

    pub fn set_paused(&self, p: bool) {
        self.paused.store(p, Ordering::SeqCst);
        HOOK_PAUSED.store(p, Ordering::SeqCst);
        if p {
            HOOK_TYPING_ACTIVE.store(false, Ordering::SeqCst);
        }
    }

    pub fn is_paused(&self) -> bool {
        self.paused.load(Ordering::SeqCst)
    }

    pub fn trigger_manual_screenshot(&self) {
        let _ = self.raw_tx.send(RawHookEvent::ManualScreenshot);
    }

    pub fn stop(mut self) {
        HOOK_PAUSED.store(true, Ordering::SeqCst);
        HOOK_TYPING_ACTIVE.store(false, Ordering::SeqCst);
        if let Some(slot) = GLOBAL_HOOK_TX.get() {
            if let Ok(mut guard) = slot.lock() {
                *guard = None;
            }
        }
        let _ = self.raw_tx.send(RawHookEvent::Stop);

        #[cfg(windows)]
        {
            let tid = self.hook_thread_id.load(Ordering::SeqCst);
            if tid != 0 {
                unsafe {
                    let _ = windows::Win32::UI::WindowsAndMessaging::PostThreadMessageW(
                        tid,
                        windows::Win32::UI::WindowsAndMessaging::WM_QUIT,
                        windows::Win32::Foundation::WPARAM(0),
                        windows::Win32::Foundation::LPARAM(0),
                    );
                }
            }
        }

        if let Some(h) = self._hook_join.take() {
            let _ = h.join();
        }
        if let Some(w) = self._worker_join.take() {
            let _ = w.join();
        }
    }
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
    let mut typing_buf = String::new();
    let mut typing_last_key: Option<Instant> = None;
    let mut typing_is_password = false;
    let mut typing_focus: Option<(UiElementInfo, MonitorRect)> = None;

    let flush_typing = |typing_buf: &mut String,
                        typing_last_key: &mut Option<Instant>,
                        typing_is_password: &mut bool,
                        typing_focus: &mut Option<(UiElementInfo, MonitorRect)>,
                        last_click: &mut Option<LastClickState>,
                        pre_capture: Option<CapturedScreen>,
                        uia: &UiaInspector,
                        event_tx: &mpsc::Sender<RecorderEvent>,
                        config: &RecorderConfig| {
        HOOK_TYPING_ACTIVE.store(false, Ordering::SeqCst);
        let start_focus = typing_focus.take();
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

        // Use the exact pre-Enter / pre-Click capture (taken BEFORE the app navigated away!)
        // or capture the foreground monitor right now so the typed text is clearly visible inside the field.
        let cap_opt = pre_capture.or_else(|| capture_foreground_monitor().ok());

        // Resolve the sharpest input-field UI info: prefer the focused input captured at the start of typing
        // (before Enter navigation or autocomplete popups shift focus), falling back to current focus.
        let resolve_focus_ui = |monitor: MonitorRect| -> UiElementInfo {
            if let Some((sf, sf_mon)) = &start_focus {
                let same_mon = sf_mon.left == monitor.left && sf_mon.top == monitor.top;
                if same_mon && sf.element_rect.is_some() {
                    return sf.clone();
                }
            }
            let live = uia.inspect_focused(monitor);
            if live.element_rect.is_some() {
                return live;
            }
            if let Some((sf, _)) = &start_focus {
                if !sf.name.is_empty() || !sf.app_name.is_empty() {
                    let mut merged = sf.clone();
                    if merged.window_rect.is_none() {
                        merged.window_rect = live.window_rect;
                    }
                    return merged;
                }
            }
            live
        };

        // If user just clicked an Edit/ComboBox/Document right before typing, upgrade that click step
        // AND replace its screenshot with the fresh post-typing capture so the typed text is visible!
        let can_merge = last_click.as_ref().is_some_and(|lc| {
            !lc.right_click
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
                    if cap.image.save(&full_path).is_ok() {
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
            let _ = cap.image.save(&full_path);

            let click_pos = ui_info.element_rect.map(typing_focus_point);
            let mut blur_rects = Vec::new();
            if mask && config.auto_blur_passwords {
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
                mask_typed_text: mask,
                crop_mode: config.default_crop_mode,
                zoom_level: config.default_zoom_level,
                show_click_indicator: false,
                show_element_highlight: false,
                blur_rects,
                duration_secs: config.default_step_duration,
                flagged_misclick: false,
                check_note: String::new(),
            };
            let _ = event_tx.send(RecorderEvent::NewStep(step));
        }
    };

    loop {
        // Use timeout so idle typing bursts flush automatically after ~1.8 seconds
        match raw_rx.recv_timeout(Duration::from_millis(250)) {
            Ok(RawHookEvent::Stop) => {
                flush_typing(
                    &mut typing_buf,
                    &mut typing_last_key,
                    &mut typing_is_password,
                    &mut typing_focus,
                    &mut last_click,
                    None,
                    &uia,
                    &event_tx,
                    &config,
                );
                break;
            }
            Ok(RawHookEvent::KeyChar(ch)) => {
                if foreground_window_pid() == my_pid {
                    continue;
                }
                // Inspect the focused input field right on the FIRST keystroke of a typing burst
                // (while the input box itself has focus, before autocomplete popups or Enter submit!)
                if typing_buf.is_empty() && typing_focus.is_none() {
                    let mon = foreground_monitor_rect();
                    let focused = uia.inspect_focused(mon);
                    if focused.is_password {
                        typing_is_password = true;
                    }
                    typing_focus = Some((focused, mon));
                } else if last_click.as_ref().is_some_and(|lc| lc.ui_info.is_password) {
                    typing_is_password = true;
                }
                if !typing_is_password {
                    typing_buf.push(ch);
                }
                typing_last_key = Some(Instant::now());
            }
            Ok(RawHookEvent::KeyBackspace) => {
                if !typing_is_password {
                    typing_buf.pop();
                }
                if !typing_buf.is_empty() {
                    typing_last_key = Some(Instant::now());
                } else {
                    HOOK_TYPING_ACTIVE.store(false, Ordering::SeqCst);
                }
            }
            Ok(RawHookEvent::KeyCommit { pre_capture }) => {
                if !typing_buf.is_empty() || typing_is_password {
                    flush_typing(
                        &mut typing_buf,
                        &mut typing_last_key,
                        &mut typing_is_password,
                        &mut typing_focus,
                        &mut last_click,
                        pre_capture,
                        &uia,
                        &event_tx,
                        &config,
                    );
                }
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
                    &mut last_click,
                    None,
                    &uia,
                    &event_tx,
                    &config,
                );
                if let Ok(cap) = capture_foreground_monitor() {
                    let ui_info = uia.inspect_focused(cap.monitor);
                    let (title, description) = Step::build_auto_text_nl(
                        StepKind::Shortcut,
                        &ui_info,
                        Some(&keys),
                        false,
                    );
                    let step_id = Uuid::new_v4().to_string();
                    let rel_path = format!("screenshots/step_{}.png", &step_id[..8]);
                    let _ = cap.image.save(config.project_dir.join(&rel_path));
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
                        click_pos: None,
                        ui_info,
                        typed_text: Some(keys),
                        mask_typed_text: false,
                        crop_mode: CropMode::FullScreen,
                        zoom_level: 1.0,
                        show_click_indicator: false,
                        show_element_highlight: false,
                        blur_rects: Vec::new(),
                        duration_secs: config.default_step_duration,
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
                    &mut last_click,
                    None,
                    &uia,
                    &event_tx,
                    &config,
                );
                if let Ok(cap) = capture_foreground_monitor() {
                    let step_id = Uuid::new_v4().to_string();
                    let rel_path = format!("screenshots/step_{}.png", &step_id[..8]);
                    let _ = cap.image.save(config.project_dir.join(&rel_path));
                    let mut step = Step::new_manual(
                        "Handmatige schermopname",
                        "Voeg hier je uitleg toe voor dit scherm.",
                    );
                    step.id = step_id;
                    step.screenshot_file = Some(rel_path);
                    step.image_width = cap.image.width();
                    step.image_height = cap.image.height();
                    step.duration_secs = config.default_step_duration;
                    let _ = event_tx.send(RecorderEvent::NewStep(step));
                }
            }
            Ok(RawHookEvent::MouseDown {
                x,
                y,
                right_click,
                time,
                pre_typing_capture,
            }) => {
                // Ignore clicks on Guideslide itself!
                if window_pid_at(x, y) == my_pid {
                    continue;
                }

                // Flush any pending typed text BEFORE recording the new click,
                // using the pre-click capture taken right before the button click fired!
                if !typing_buf.is_empty() || typing_is_password {
                    flush_typing(
                        &mut typing_buf,
                        &mut typing_last_key,
                        &mut typing_is_password,
                        &mut typing_focus,
                        &mut last_click,
                        pre_typing_capture,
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
                if let Err(e) = cap.image.save(&full_path) {
                    let _ = event_tx.send(RecorderEvent::StatusMessage(format!(
                        "Kon screenshot niet opslaan: {e}"
                    )));
                    continue;
                }

                let mut blur_rects = Vec::new();
                if ui_info.is_password && config.auto_blur_passwords {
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
                    mask_typed_text: ui_info.is_password,
                    crop_mode: config.default_crop_mode,
                    zoom_level: config.default_zoom_level,
                    show_click_indicator: true,
                    show_element_highlight: false,
                    blur_rects,
                    duration_secs: config.default_step_duration,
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
                if let Some(last_t) = typing_last_key {
                    if last_t.elapsed() > Duration::from_millis(1800) {
                        flush_typing(
                            &mut typing_buf,
                            &mut typing_last_key,
                            &mut typing_is_password,
                            &mut typing_focus,
                            &mut last_click,
                            None,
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
    let box_w = ((monitor.width as f32 * 0.22).round() as i32).clamp(220, 420);
    let box_h = 44;
    let bx = (x - box_w / 2).clamp(monitor.left, monitor.left + monitor.width - box_w);
    let by = (y - box_h / 2).clamp(monitor.top, monitor.top + monitor.height - box_h);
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
    event_tx: mpsc::Sender<RecorderEvent>,
) {
    use windows::Win32::Foundation::HWND;
    use windows::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows::Win32::System::Threading::GetCurrentThreadId;
    use windows::Win32::UI::WindowsAndMessaging::{
        GetMessageW, SetWindowsHookExW, UnhookWindowsHookEx, MSG, WH_KEYBOARD_LL, WH_MOUSE_LL,
    };

    unsafe {
        let tid = GetCurrentThreadId();
        tid_out.store(tid, Ordering::SeqCst);

        let hmod = GetModuleHandleW(None).unwrap_or_default();
        let mouse_hook = SetWindowsHookExW(WH_MOUSE_LL, Some(low_level_mouse_proc), hmod, 0);
        let kb_hook = SetWindowsHookExW(WH_KEYBOARD_LL, Some(low_level_keyboard_proc), hmod, 0);

        if mouse_hook.is_err() {
            let _ = event_tx.send(RecorderEvent::StatusMessage(
                "Kon Windows muishook niet registreren.".to_string(),
            ));
        }

        let mut msg = MSG::default();
        while GetMessageW(&mut msg, HWND::default(), 0, 0).as_bool() {}

        if let Ok(h) = mouse_hook {
            let _ = UnhookWindowsHookEx(h);
        }
        if let Ok(h) = kb_hook {
            let _ = UnhookWindowsHookEx(h);
        }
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
            // If the user was just typing and now clicks a Submit/Search button, capture the screen
            // BEFORE the mouse click reaches the app so the typed text is frozen in the typing step!
            let my_pid = HOOK_MY_PID.load(Ordering::Relaxed);
            let pre_typing_capture = if window_pid_at(info.pt.x, info.pt.y) != my_pid
                && HOOK_TYPING_ACTIVE.swap(false, Ordering::SeqCst)
            {
                capture_foreground_monitor().ok()
            } else {
                None
            };
            let evt = RawHookEvent::MouseDown {
                x: info.pt.x,
                y: info.pt.y,
                right_click: msg == WM_RBUTTONDOWN,
                time: Instant::now(),
                pre_typing_capture,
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
        GetAsyncKeyState, ToUnicode, VK_BACK, VK_CONTROL, VK_DELETE, VK_ESCAPE, VK_F1, VK_F12,
        VK_MENU, VK_RETURN, VK_SHIFT, VK_TAB,
    };
    use windows::Win32::UI::WindowsAndMessaging::{
        CallNextHookEx, KBDLLHOOKSTRUCT, WM_KEYDOWN, WM_SYSKEYDOWN,
    };

    if n_code >= 0 && !HOOK_PAUSED.load(Ordering::Relaxed) {
        let msg = w_param.0 as u32;
        if msg == WM_KEYDOWN || msg == WM_SYSKEYDOWN {
            let info = &*(l_param.0 as *const KBDLLHOOKSTRUCT);
            let vk = info.vkCode as u16;

            let ctrl = (GetAsyncKeyState(VK_CONTROL.0 as i32) as u16 & 0x8000) != 0;
            let alt = (GetAsyncKeyState(VK_MENU.0 as i32) as u16 & 0x8000) != 0;
            let shift = (GetAsyncKeyState(VK_SHIFT.0 as i32) as u16 & 0x8000) != 0;

            if vk == VK_BACK.0 {
                send_hook_event(RawHookEvent::KeyBackspace);
            } else if vk == VK_RETURN.0 || vk == VK_TAB.0 {
                // Capture the exact screen BEFORE Enter/Tab reaches the target app (so typed text like
                // 'hyves' or 'google.com' is cleanly captured before the form submits or browser navigates!)
                let my_pid = HOOK_MY_PID.load(Ordering::Relaxed);
                let pre_capture = if foreground_window_pid() != my_pid
                    && HOOK_TYPING_ACTIVE.swap(false, Ordering::SeqCst)
                {
                    capture_foreground_monitor().ok()
                } else {
                    None
                };
                send_hook_event(RawHookEvent::KeyCommit { pre_capture });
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
                let mut out_buf = [0u16; 4];
                let count = ToUnicode(info.vkCode, info.scanCode, Some(&kb_state), &mut out_buf, 0);
                if count == 1 {
                    if let Some(ch) = char::from_u32(out_buf[0] as u32) {
                        if !ch.is_control() {
                            if foreground_window_pid() != HOOK_MY_PID.load(Ordering::Relaxed) {
                                HOOK_TYPING_ACTIVE.store(true, Ordering::SeqCst);
                            }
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
