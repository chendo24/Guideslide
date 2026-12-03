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
    UpgradeLastToDragDrop {
        step_id: String,
        title: String,
        description: String,
        screenshot_file: Option<String>,
        image_width: Option<u32>,
        image_height: Option<u32>,
        click_pos: Option<(f32, f32)>,
        drag_to_pos: Option<(f32, f32)>,
        crop_mode: CropMode,
        zoom_level: f32,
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
    pub language: String,
}

#[derive(Debug)]
enum RawHookEvent {
    MouseDown {
        x: i32,
        y: i32,
        right_click: bool,
        time: Instant,
    },
    MouseUp {
        x: i32,
        y: i32,
        time: Instant,
    },
    KeyChar(char),
    KeyBackspace,
    KeyCtrlBackspace,
    KeyDelete,
    KeySelectAll,
    KeyCommit, // Enter / Tab
    Pause,
    Shortcut(String),
    ManualScreenshot,
    Stop,
}

static GLOBAL_HOOK_TX: OnceLock<Mutex<Option<mpsc::Sender<RawHookEvent>>>> = OnceLock::new();
static HOOK_PAUSED: AtomicBool = AtomicBool::new(false);
static HOOK_CAPTURE_SHORTCUTS: AtomicBool = AtomicBool::new(true);
// Track modifier keys & dead-key state directly inside WH_KEYBOARD_LL (zero GetAsyncKeyState!)
static MOD_LCTRL: AtomicBool = AtomicBool::new(false);
static MOD_RCTRL: AtomicBool = AtomicBool::new(false);
static MOD_LALT: AtomicBool = AtomicBool::new(false);
static MOD_RALT: AtomicBool = AtomicBool::new(false);
static MOD_LSHIFT: AtomicBool = AtomicBool::new(false);
static MOD_RSHIFT: AtomicBool = AtomicBool::new(false);
static LAST_DEAD_KEY: AtomicU32 = AtomicU32::new(0);

fn reset_hook_modifiers() {
    MOD_LCTRL.store(false, Ordering::Relaxed);
    MOD_RCTRL.store(false, Ordering::Relaxed);
    MOD_LALT.store(false, Ordering::Relaxed);
    MOD_RALT.store(false, Ordering::Relaxed);
    MOD_LSHIFT.store(false, Ordering::Relaxed);
    MOD_RSHIFT.store(false, Ordering::Relaxed);
    LAST_DEAD_KEY.store(0, Ordering::Relaxed);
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
    monitor: MonitorRect,
    ui_info: crate::model::UiElementInfo,
}

struct LastTypedState {
    step_id: String,
    text: String,
    ui_info: UiElementInfo,
    fg_hwnd: usize,
    time: Instant,
    from_idle_flush: bool,
}

#[derive(Clone)]
struct CopiedFilesState {
    item_label: String,
    is_folder: bool,
    from_loc: String,
    time: Instant,
}

struct TypingState {
    buf: String,
    first_key: Option<Instant>,
    last_key: Option<Instant>,
    is_password: bool,
    select_all_armed: bool,
    focus: Option<(UiElementInfo, MonitorRect)>,
    latest_shot: Option<(CapturedScreen, Instant, usize)>, // (screen, captured_at, char_count)
    shot_dirty: bool,
    last_typed: Option<LastTypedState>,
}

impl TypingState {
    fn new() -> Self {
        Self {
            buf: String::new(),
            first_key: None,
            last_key: None,
            is_password: false,
            select_all_armed: false,
            focus: None,
            latest_shot: None,
            shot_dirty: false,
            last_typed: None,
        }
    }

    fn has_pending(&self) -> bool {
        !self.buf.is_empty() || self.is_password
    }

    fn clear_active(&mut self) {
        self.buf.clear();
        self.first_key = None;
        self.last_key = None;
        self.is_password = false;
        self.select_all_armed = false;
        self.focus = None;
        self.latest_shot = None;
        self.shot_dirty = false;
    }

    fn capture_now(&mut self) {
        if HOOK_PAUSED.load(Ordering::SeqCst) {
            return;
        }
        if let Ok(cap) = capture_foreground_monitor() {
            let n = self.buf.chars().count();
            self.latest_shot = Some((cap, Instant::now(), n));
            self.shot_dirty = false;
        }
    }
}

#[cfg(windows)]
fn current_fg_hwnd_usize() -> usize {
    unsafe { windows::Win32::UI::WindowsAndMessaging::GetForegroundWindow().0 as usize }
}

#[cfg(not(windows))]
fn current_fg_hwnd_usize() -> usize {
    0
}

#[cfg(windows)]
fn system_double_click_ms() -> u64 {
    let raw = unsafe { windows::Win32::UI::Input::KeyboardAndMouse::GetDoubleClickTime() } as u64;
    raw.clamp(520, 750)
}

#[cfg(not(windows))]
fn system_double_click_ms() -> u64 {
    550
}

/// Decides whether a live single-line UIA `ValuePattern` value should refine our raw keystroke
/// buffer (for example when Google Search autocomplete completes `githu` -> `github`, or when
/// accents/mid-string edits occurred). Rejects unrelated placeholders or post-navigation text!
fn should_adopt_uia_value(typed: &str, uia_val: &str) -> bool {
    let t = typed.trim();
    let v = uia_val.trim();
    if t.is_empty() || v.is_empty() || v.chars().count() > 120 {
        return false;
    }
    let t_low = t.to_lowercase();
    let v_low = v.to_lowercase();
    if t_low == v_low {
        // Prefer UIA's casing/accents when equivalent
        return true;
    }
    // Autocomplete / suffix extension (e.g. "githu" -> "github", "google" -> "google.com")
    if v_low.starts_with(&t_low) && v.chars().count() <= t.chars().count() + 48 {
        return true;
    }
    // User typed a portion that appears inside the field (e.g. edited middle of URL/value)
    if t.chars().count() >= 3 && v_low.contains(&t_low) && v.chars().count() <= t.chars().count() + 36
    {
        return true;
    }
    // Accent/dead-key difference with same prefix length (e.g. "cafe" vs "café")
    let t_prefix: String = t_low.chars().take(2).collect();
    let v_prefix: String = v_low.chars().take(2).collect();
    t.chars().count() >= 3
        && t_prefix == v_prefix
        && v.chars().count().abs_diff(t.chars().count()) <= 3
}

/// Extracts a clean folder/window location name (e.g. `"Downloads - File Explorer"` -> `"Downloads"`,
/// `"Program Manager"` -> `"Desktop"` / `"Bureaublad"`).
fn clean_location_label(window_title: &str, app_name: &str, lang: &str) -> String {
    let mut t = window_title.trim().to_string();
    if t.eq_ignore_ascii_case("Program Manager") || t.eq_ignore_ascii_case("FolderView") {
        return if lang.to_ascii_lowercase().starts_with("nl") {
            "Bureaublad".to_string()
        } else {
            "Desktop".to_string()
        };
    }
    for suffix in [
        " - File Explorer",
        " - Windows Verkenner",
        " - Verkenner",
        " - Explorer",
        " - Microsoft Edge",
        " - Google Chrome",
        " - Brave",
    ] {
        if let Some(stripped) = t.strip_suffix(suffix) {
            t = stripped.trim().to_string();
            break;
        }
    }
    if t.is_empty() {
        app_name.trim().to_string()
    } else {
        crate::model::truncate_str(&t, 44)
    }
}

fn run_capture_worker(
    raw_rx: mpsc::Receiver<RawHookEvent>,
    event_tx: mpsc::Sender<RecorderEvent>,
    config: RecorderConfig,
) {
    let my_pid = std::process::id();
    let uia = UiaInspector::new();
    let dbl_click_ms = system_double_click_ms();

    let mut last_click: Option<LastClickState> = None;
    let mut last_mouse_down: Option<(Instant, i32, i32)> = None;
    let mut last_active_monitor: Option<MonitorRect> = None;
    let mut typing = TypingState::new();
    let mut last_copied_files: Option<CopiedFilesState> = None;
    let mut last_elevated_app: Option<String> = None;
    let mut last_elev_check = Instant::now() - Duration::from_secs(1);

    let flush_typing = |typing: &mut TypingState,
                        last_click: &mut Option<LastClickState>,
                        prefer_cached_shot: bool,
                        from_idle_flush: bool,
                        allow_uia_value_read: bool,
                        uia: &UiaInspector,
                        event_tx: &mpsc::Sender<RecorderEvent>,
                        config: &RecorderConfig| {
        let start_focus = typing.focus.take();
        let cached_shot = typing
            .latest_shot
            .take()
            .filter(|(_, ts, _)| ts.elapsed() < Duration::from_secs(5))
            .map(|(cap, _, _)| cap);
        typing.shot_dirty = false;
        typing.select_all_armed = false;

        if typing.buf.trim().is_empty() && !typing.is_password {
            typing.clear_active();
            return;
        }
        let raw_entered = typing.buf.trim().to_string();
        let is_pw = typing.is_password;
        typing.buf.clear();
        typing.first_key = None;
        typing.last_key = None;
        typing.is_password = false;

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

        // Read live non-password input value via UIA ValuePattern to capture autocomplete/accents accurately
        let live_uia_value = if allow_uia_value_read && !is_pw && !is_paused_now {
            uia.read_focused_value_if_safe()
        } else {
            None
        };

        let cur_fg_hwnd = current_fg_hwnd_usize();

        // 1. If the user paused >3.5s mid-word (idle flush) and then continued typing in the EXACT
        //    same window & field without clicking/Enter/Tab, merge into that TypeText step instead
        //    of spawning a broken split second slide (e.g. 'githu' + 'b' -> 'github')!
        let can_continue_typed = typing.last_typed.as_ref().is_some_and(|prev| {
            prev.from_idle_flush
                && prev.time.elapsed() < Duration::from_secs(15)
                && prev.fg_hwnd != 0
                && prev.fg_hwnd == cur_fg_hwnd
                && start_focus.as_ref().map_or(true, |(sf, _)| {
                    prev.ui_info.name.is_empty()
                        || sf.name.is_empty()
                        || prev.ui_info.name.eq_ignore_ascii_case(&sf.name)
                })
        });

        if can_continue_typed {
            if let Some(prev) = typing.last_typed.take() {
                let mut ui_info = prev.ui_info.clone();
                let mut new_shot: Option<(String, u32, u32)> = None;
                if let Some(cap) = cap_opt {
                    let focused_ui = resolve_focus_ui(cap.monitor);
                    ui_info.is_password = ui_info.is_password || focused_ui.is_password;
                    if ui_info.element_rect.is_none() {
                        ui_info.element_rect = focused_ui.element_rect;
                    }
                    let rel_path = format!(
                        "screenshots/step_{}_t{}.png",
                        &prev.step_id[..8],
                        Local::now().format("%H%M%S%3f")
                    );
                    let full_path = config.project_dir.join(&rel_path);
                    if save_fast_png(&cap.image, &full_path).is_ok() {
                        new_shot = Some((rel_path, cap.image.width(), cap.image.height()));
                    }
                }
                let mask = is_pw || ui_info.is_password;
                let merged_text = if mask {
                    String::new()
                } else {
                    let naive_joined = format!("{}{}", prev.text, raw_entered);
                    if let Some(ref uv) = live_uia_value {
                        if should_adopt_uia_value(&naive_joined, uv)
                            || should_adopt_uia_value(&prev.text, uv)
                        {
                            uv.clone()
                        } else {
                            naive_joined
                        }
                    } else {
                        naive_joined
                    }
                };
                let stored = if mask { None } else { Some(merged_text.clone()) };
                let (title, description) = Step::build_auto_text_localized(
                    &config.language,
                    StepKind::TypeText,
                    &ui_info,
                    stored.as_deref(),
                    mask,
                );
                let click_pos = ui_info.element_rect.map(typing_focus_point);
                let _ = event_tx.send(RecorderEvent::UpgradeLastToTypedText {
                    step_id: prev.step_id.clone(),
                    typed_text: stored,
                    mask_typed: mask,
                    title,
                    description,
                    screenshot_file: new_shot.as_ref().map(|(p, _, _)| p.clone()),
                    image_width: new_shot.as_ref().map(|(_, w, _)| *w),
                    image_height: new_shot.as_ref().map(|(_, _, h)| *h),
                    ui_info: ui_info.clone(),
                    click_pos,
                });
                if from_idle_flush && !mask {
                    typing.last_typed = Some(LastTypedState {
                        step_id: prev.step_id,
                        text: merged_text,
                        ui_info,
                        fg_hwnd: cur_fg_hwnd,
                        time: Instant::now(),
                        from_idle_flush: true,
                    });
                }
                return;
            }
        }

        let entered = if !is_pw {
            if let Some(ref uv) = live_uia_value {
                if should_adopt_uia_value(&raw_entered, uv) {
                    uv.clone()
                } else {
                    raw_entered
                }
            } else {
                raw_entered
            }
        } else {
            raw_entered
        };

        // 2. Merge into the previous click step if it's on the SAME monitor & SAME app & input control!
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
            let ctrl_ok = matches!(
                lc.ui_info.control_type.as_str(),
                "Edit" | "Document" | "ComboBox" | "Custom" | ""
            ) || (lc.time.elapsed() < Duration::from_secs(5)
                && matches!(lc.ui_info.control_type.as_str(), "Group" | "Text" | "Pane")
                && start_focus.as_ref().is_some_and(|(sf, sf_mon)| {
                    sf.element_rect.is_some_and(|er| {
                        let nx = (lc.x - sf_mon.left) as f32 / sf_mon.width.max(1) as f32;
                        let ny = (lc.y - sf_mon.top) as f32 / sf_mon.height.max(1) as f32;
                        nx >= er.x - 0.03
                            && nx <= er.x + er.w + 0.03
                            && ny >= er.y - 0.04
                            && ny <= er.y + er.h + 0.04
                    })
                }));
            !lc.right_click
                && same_monitor
                && same_app
                && lc.time.elapsed() < Duration::from_secs(30)
                && ctrl_ok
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
                let (title, description) = Step::build_auto_text_localized(
                    &config.language,
                    StepKind::TypeText,
                    &ui_info,
                    stored.as_deref(),
                    mask,
                );
                let step_id = lc.step_id;
                let _ = event_tx.send(RecorderEvent::UpgradeLastToTypedText {
                    step_id: step_id.clone(),
                    typed_text: stored,
                    mask_typed: mask,
                    title,
                    description,
                    screenshot_file: new_shot.as_ref().map(|(p, _, _)| p.clone()),
                    image_width: new_shot.as_ref().map(|(_, w, _)| *w),
                    image_height: new_shot.as_ref().map(|(_, _, h)| *h),
                    ui_info: ui_info.clone(),
                    click_pos,
                });
                if from_idle_flush && !mask {
                    typing.last_typed = Some(LastTypedState {
                        step_id,
                        text: entered,
                        ui_info,
                        fg_hwnd: cur_fg_hwnd,
                        time: Instant::now(),
                        from_idle_flush: true,
                    });
                } else {
                    typing.last_typed = None;
                }
                return;
            }
        }

        // 3. Otherwise capture a fresh typing step (e.g. Edge New Tab auto-focused address bar, or after Tab)
        if let Some(cap) = cap_opt {
            let mut ui_info = resolve_focus_ui(cap.monitor);

            if ui_info.element_rect.is_none() {
                if let Some(ref lc) = last_click {
                    if lc.time.elapsed() < Duration::from_secs(20) {
                        ui_info.element_rect = synth_input_rect_around_click(lc.x, lc.y, cap.monitor);
                    }
                }
            }

            let mask = is_pw || ui_info.is_password;
            let stored = if mask { None } else { Some(entered.clone()) };
            let (title, description) = Step::build_auto_text_localized(
                &config.language,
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
            if mask {
                if let Some(er) = ui_info.element_rect {
                    blur_rects.push(er);
                }
            }
            let step = Step {
                id: step_id.clone(),
                kind: StepKind::TypeText,
                title,
                description,
                tip: String::new(),
                timestamp: Local::now(),
                screenshot_file: Some(rel_path),
                image_width: cap.image.width(),
                image_height: cap.image.height(),
                click_pos,
                drag_to_pos: None,
                ui_info: ui_info.clone(),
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
            if from_idle_flush && !mask {
                typing.last_typed = Some(LastTypedState {
                    step_id,
                    text: entered,
                    ui_info,
                    fg_hwnd: cur_fg_hwnd,
                    time: Instant::now(),
                    from_idle_flush: true,
                });
            } else {
                typing.last_typed = None;
            }
        }
    };

    loop {
        // Snappy 50ms tick ensures screenshots are taken ~85ms AFTER keystrokes paint (never empty!)
        // and flushes idle typing bursts cleanly after 3.5s (with automatic same-field continuation merge).
        match raw_rx.recv_timeout(Duration::from_millis(50)) {
            Ok(RawHookEvent::Stop) => {
                if typing.has_pending() && typing.shot_dirty && !HOOK_PAUSED.load(Ordering::SeqCst) {
                    typing.capture_now();
                }
                flush_typing(
                    &mut typing,
                    &mut last_click,
                    true,
                    false,
                    true,
                    &uia,
                    &event_tx,
                    &config,
                );
                break;
            }
            Ok(RawHookEvent::Pause) => {
                // Immediately flush any in-progress typing using ONLY cached_shot (never captures post-pause screen!)
                if typing.has_pending() {
                    flush_typing(
                        &mut typing,
                        &mut last_click,
                        true,
                        false,
                        false,
                        &uia,
                        &event_tx,
                        &config,
                    );
                }
                last_click = None;
                typing.last_typed = None;
            }
            Ok(RawHookEvent::KeyChar(ch)) => {
                if foreground_window_pid() == my_pid {
                    continue;
                }
                let mon = foreground_monitor_rect();
                last_active_monitor = Some(mon);
                if typing.select_all_armed {
                    typing.buf.clear();
                    typing.select_all_armed = false;
                    typing.latest_shot = None;
                    typing.last_typed = None;
                }
                if last_click.as_ref().is_some_and(|lc| lc.ui_info.is_password) {
                    typing.is_password = true;
                }
                if typing.buf.is_empty() && typing.focus.is_none() {
                    let focused = uia.inspect_focused(mon);
                    if focused.is_password {
                        typing.is_password = true;
                    }
                    typing.focus = Some((focused, mon));
                }
                if !typing.is_password {
                    typing.buf.push(ch);
                }
                let now = Instant::now();
                typing.first_key.get_or_insert(now);
                typing.last_key = Some(now);
                typing.shot_dirty = true;
                // NEVER capture synchronously on keystroke #1 before the target app paints!
                // Refresh periodically during continuous fast typing ONLY after >=90ms since first key
                // and >=220ms since last snapshot so typed characters are visibly rendered!
                let ready_after_first = typing
                    .first_key
                    .is_some_and(|t| t.elapsed() >= Duration::from_millis(90));
                let stale_shot = typing
                    .latest_shot
                    .as_ref()
                    .map_or(true, |(_, ts, _)| ts.elapsed() >= Duration::from_millis(220));
                if ready_after_first && stale_shot {
                    typing.capture_now();
                }
            }
            Ok(RawHookEvent::KeyBackspace) => {
                if typing.select_all_armed {
                    typing.clear_active();
                    typing.last_typed = None;
                    continue;
                }
                if !typing.is_password {
                    typing.buf.pop();
                }
                if typing.has_pending() {
                    typing.last_key = Some(Instant::now());
                    typing.shot_dirty = true;
                } else {
                    typing.clear_active();
                }
            }
            Ok(RawHookEvent::KeyCtrlBackspace) => {
                if typing.select_all_armed {
                    typing.clear_active();
                    typing.last_typed = None;
                    continue;
                }
                if !typing.is_password {
                    while typing.buf.ends_with(char::is_whitespace) {
                        typing.buf.pop();
                    }
                    while typing.buf.chars().last().is_some_and(|c| !c.is_whitespace()) {
                        typing.buf.pop();
                    }
                }
                if typing.has_pending() {
                    typing.last_key = Some(Instant::now());
                    typing.shot_dirty = true;
                } else {
                    typing.clear_active();
                }
            }
            Ok(RawHookEvent::KeyDelete) => {
                if typing.select_all_armed {
                    typing.clear_active();
                    typing.last_typed = None;
                } else if typing.has_pending() {
                    typing.last_key = Some(Instant::now());
                    typing.shot_dirty = true;
                }
            }
            Ok(RawHookEvent::KeySelectAll) => {
                if foreground_window_pid() == my_pid {
                    continue;
                }
                // If user hits Ctrl+A while typing (e.g. to fix a typo), arm clean buffer replacement
                // instead of splitting typing + creating a noisy "Press Ctrl + A" slide!
                if typing.has_pending() || typing.last_typed.as_ref().is_some_and(|t| t.time.elapsed() < Duration::from_secs(10)) {
                    typing.select_all_armed = true;
                    typing.last_key = Some(Instant::now());
                }
            }
            Ok(RawHookEvent::KeyCommit) => {
                if typing.has_pending() {
                    // If user typed fast and pressed Enter/Tab before our 85ms settle snapshot fired
                    // (or typed additional chars since last shot), capture RIGHT NOW before the page navigates!
                    let chars_now = typing.buf.chars().count();
                    let shot_covers = typing
                        .latest_shot
                        .as_ref()
                        .is_some_and(|(_, ts, n)| ts.elapsed() < Duration::from_secs(2) && *n + 1 >= chars_now);
                    if (!shot_covers || typing.shot_dirty) && !HOOK_PAUSED.load(Ordering::SeqCst) {
                        typing.capture_now();
                    }
                    flush_typing(
                        &mut typing,
                        &mut last_click,
                        true,
                        false,
                        true,
                        &uia,
                        &event_tx,
                        &config,
                    );
                }
                // Always clear stale last_click & continuation state on Enter/Tab
                last_click = None;
                typing.last_typed = None;
            }
            Ok(RawHookEvent::Shortcut(keys)) => {
                if foreground_window_pid() == my_pid {
                    continue;
                }
                if typing.has_pending() {
                    if typing.shot_dirty && !HOOK_PAUSED.load(Ordering::SeqCst) {
                        typing.capture_now();
                    }
                    flush_typing(
                        &mut typing,
                        &mut last_click,
                        true,
                        false,
                        true,
                        &uia,
                        &event_tx,
                        &config,
                    );
                }
                typing.last_typed = None;

                let k_low = keys.trim().to_lowercase();
                let is_copy = k_low == "ctrl + c";
                let is_cut = k_low == "ctrl + x";
                let is_copy_or_cut = is_copy || is_cut;
                let is_paste = k_low == "ctrl + v";
                if is_copy_or_cut {
                    thread::sleep(Duration::from_millis(90));
                } else if is_paste {
                    thread::sleep(Duration::from_millis(85));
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
                    let clip_data = if (is_copy_or_cut || is_paste) && !mask_clip {
                        read_clipboard_content()
                    } else {
                        ClipboardContent::None
                    };

                    // Build rich file/folder "from where -> to where" instructions when copying/pasting files/folders!
                    let (title, description, clipboard_text, is_file_op) = match clip_data {
                        ClipboardContent::Files {
                            item_label,
                            is_folder,
                            parent_folder,
                        } => {
                            let win_loc = clean_location_label(
                                &ui_info.window_title,
                                &ui_info.app_name,
                                &config.language,
                            );
                            let from_loc = if !parent_folder.is_empty() {
                                parent_folder.clone()
                            } else {
                                win_loc.clone()
                            };
                            if is_copy_or_cut {
                                last_copied_files = Some(CopiedFilesState {
                                    item_label: item_label.clone(),
                                    is_folder,
                                    from_loc: from_loc.clone(),
                                    time: Instant::now(),
                                });
                                let action = if is_cut { "cut" } else { "copy" };
                                let (t, d) = Step::build_file_clipboard_text_localized(
                                    &config.language,
                                    action,
                                    &item_label,
                                    is_folder,
                                    &from_loc,
                                    "",
                                    &keys,
                                );
                                (t, d, Some(item_label), true)
                            } else {
                                let remembered_from = last_copied_files
                                    .as_ref()
                                    .filter(|f| f.time.elapsed() < Duration::from_secs(300))
                                    .map(|f| f.from_loc.clone())
                                    .unwrap_or(from_loc);
                                let to_loc = if !win_loc.is_empty()
                                    && !win_loc.eq_ignore_ascii_case(&remembered_from)
                                {
                                    win_loc
                                } else {
                                    clean_location_label(
                                        &ui_info.window_title,
                                        &ui_info.app_name,
                                        &config.language,
                                    )
                                };
                                let (t, d) = Step::build_file_clipboard_text_localized(
                                    &config.language,
                                    "paste",
                                    &item_label,
                                    is_folder,
                                    &remembered_from,
                                    &to_loc,
                                    &keys,
                                );
                                (t, d, Some(item_label), true)
                            }
                        }
                        ClipboardContent::Text(txt) => {
                            let (t, d) = Step::build_shortcut_text_localized(
                                &config.language,
                                &keys,
                                &ui_info,
                                Some(&txt),
                                mask_clip,
                            );
                            (t, d, Some(txt), false)
                        }
                        ClipboardContent::None => {
                            // Even if Windows Explorer copied from inside a ZIP (virtual shell folder where
                            // CF_HDROP isn't plain paths), check our remembered copy or focused Explorer item!
                            let is_explorer = ui_info.app_name.eq_ignore_ascii_case("Windows Verkenner")
                                || ui_info.app_name.eq_ignore_ascii_case("File Explorer")
                                || ui_info.app_name.eq_ignore_ascii_case("Explorer");
                            if is_explorer && is_copy_or_cut && !ui_info.name.is_empty() {
                                let from_loc = clean_location_label(
                                    &ui_info.window_title,
                                    &ui_info.app_name,
                                    &config.language,
                                );
                                let item = ui_info.name.clone();
                                let is_folder = !item.contains('.');
                                last_copied_files = Some(CopiedFilesState {
                                    item_label: item.clone(),
                                    is_folder,
                                    from_loc: from_loc.clone(),
                                    time: Instant::now(),
                                });
                                let action = if is_cut { "cut" } else { "copy" };
                                let (t, d) = Step::build_file_clipboard_text_localized(
                                    &config.language,
                                    action,
                                    &item,
                                    is_folder,
                                    &from_loc,
                                    "",
                                    &keys,
                                );
                                (t, d, Some(item), true)
                            } else if is_explorer
                                && is_paste
                                && last_copied_files
                                    .as_ref()
                                    .is_some_and(|f| f.time.elapsed() < Duration::from_secs(300))
                            {
                                let copied = last_copied_files.as_ref().unwrap();
                                let to_loc = clean_location_label(
                                    &ui_info.window_title,
                                    &ui_info.app_name,
                                    &config.language,
                                );
                                let (t, d) = Step::build_file_clipboard_text_localized(
                                    &config.language,
                                    "paste",
                                    &copied.item_label,
                                    copied.is_folder,
                                    &copied.from_loc,
                                    &to_loc,
                                    &keys,
                                );
                                (t, d, Some(copied.item_label.clone()), true)
                            } else {
                                let (t, d) = Step::build_shortcut_text_localized(
                                    &config.language,
                                    &keys,
                                    &ui_info,
                                    None,
                                    mask_clip,
                                );
                                (t, d, None, false)
                            }
                        }
                    };

                    if is_paste && !is_file_op && ui_info.element_rect.is_none() {
                        if let Some(ref lc) = last_click {
                            if lc.time.elapsed() < Duration::from_secs(20) {
                                ui_info.element_rect =
                                    synth_input_rect_around_click(lc.x, lc.y, cap.monitor);
                            }
                        }
                    }

                    let click_pos = if is_paste && !is_file_op {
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

                    let step_id = Uuid::new_v4().to_string();
                    let rel_path = format!("screenshots/step_{}.png", &step_id[..8]);
                    let _ = save_fast_png(&cap.image, &config.project_dir.join(&rel_path));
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
                        drag_to_pos: None,
                        ui_info,
                        typed_text: Some(keys),
                        clipboard_text,
                        mask_typed_text: mask_clip,
                        crop_mode: if is_paste && !is_file_op {
                            config.default_crop_mode
                        } else {
                            CropMode::FullScreen
                        },
                        zoom_level: if is_paste && !is_file_op { 1.55 } else { 1.0 },
                        show_click_indicator: false,
                        show_field_highlight: Some(is_paste && !is_file_op),
                        blur_rects,
                        duration_secs: 4.0,
                        flagged_misclick: false,
                        check_note: String::new(),
                    };
                    let _ = event_tx.send(RecorderEvent::NewStep(step));
                }
            }
            Ok(RawHookEvent::ManualScreenshot) => {
                if typing.has_pending() {
                    if typing.shot_dirty && !HOOK_PAUSED.load(Ordering::SeqCst) {
                        typing.capture_now();
                    }
                    flush_typing(
                        &mut typing,
                        &mut last_click,
                        true,
                        false,
                        true,
                        &uia,
                        &event_tx,
                        &config,
                    );
                }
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
                        let (m_title, m_desc) = Step::default_manual_screenshot_text(&config.language);
                        let mut step = Step::new_manual(m_title, m_desc);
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
            Ok(RawHookEvent::MouseUp { x, y, time }) => {
                if window_pid_at(x, y) == my_pid {
                    continue;
                }
                // Detect genuine Drag & Drop (e.g. dragging a folder from Explorer/ZIP to another folder or Desktop!)
                let should_drag = last_click.as_ref().is_some_and(|prev| {
                    let dt = time.saturating_duration_since(prev.time);
                    let dx = (x - prev.x) as f64;
                    let dy = (y - prev.y) as f64;
                    let dist = (dx * dx + dy * dy).sqrt();
                    let is_scrollbar = matches!(
                        prev.ui_info.control_type.as_str(),
                        "ScrollBar" | "Thumb" | "Slider" | "TitleBar"
                    );
                    !prev.right_click
                        && !is_scrollbar
                        && dist >= 42.0
                        && dt >= Duration::from_millis(110)
                        && dt <= Duration::from_secs(20)
                });
                if !should_drag {
                    continue;
                }
                let Some(prev) = last_click.as_ref() else {
                    continue;
                };
                // Brief settle so Explorer highlights the drop target / renders destination
                thread::sleep(Duration::from_millis(35));
                let Ok(dst_cap) = capture_monitor_at(x, y) else {
                    continue;
                };
                let target_ui = uia.inspect_at(x, y, dst_cap.monitor);

                // Ignore plain text-selection drags inside the exact same Edit/Document outside Explorer
                let is_explorer_or_desktop = prev.ui_info.app_name.eq_ignore_ascii_case("Windows Verkenner")
                    || prev.ui_info.app_name.eq_ignore_ascii_case("File Explorer")
                    || prev.ui_info.app_name.eq_ignore_ascii_case("Explorer")
                    || target_ui.app_name.eq_ignore_ascii_case("Windows Verkenner")
                    || target_ui.app_name.eq_ignore_ascii_case("File Explorer")
                    || target_ui.app_name.eq_ignore_ascii_case("Explorer")
                    || target_ui.window_title.eq_ignore_ascii_case("Program Manager");
                if !is_explorer_or_desktop
                    && matches!(prev.ui_info.control_type.as_str(), "Edit" | "Document")
                    && prev.ui_info.window_title == target_ui.window_title
                    && (prev.ui_info.name == target_ui.name || target_ui.name.is_empty())
                {
                    continue;
                }

                let prev = last_click.take().unwrap();
                last_active_monitor = Some(dst_cap.monitor);

                let item_name = prev.ui_info.name.trim().to_string();
                let from_loc = clean_location_label(
                    &prev.ui_info.window_title,
                    &prev.ui_info.app_name,
                    &config.language,
                );
                let dst_win_loc = clean_location_label(
                    &target_ui.window_title,
                    &target_ui.app_name,
                    &config.language,
                );
                // Prefer dropping onto a named folder/tree item if distinct, else destination window folder
                let to_loc = if !target_ui.name.trim().is_empty()
                    && !target_ui.name.trim().eq_ignore_ascii_case(&item_name)
                    && matches!(
                        target_ui.control_type.as_str(),
                        "TreeItem" | "ListItem" | "DataItem" | "TabItem" | "Button" | "Group"
                    ) {
                    if !dst_win_loc.is_empty()
                        && !dst_win_loc.eq_ignore_ascii_case(target_ui.name.trim())
                    {
                        format!("{} ({})", target_ui.name.trim(), dst_win_loc)
                    } else {
                        target_ui.name.trim().to_string()
                    }
                } else {
                    dst_win_loc
                };

                let (title, description) = Step::build_drag_text_localized(
                    &config.language,
                    &item_name,
                    &from_loc,
                    &to_loc,
                    &target_ui.app_name,
                );

                let same_monitor = prev.monitor.left == dst_cap.monitor.left
                    && prev.monitor.top == dst_cap.monitor.top;
                let tx = ((x - dst_cap.monitor.left) as f32 / dst_cap.monitor.width.max(1) as f32)
                    .clamp(0.0, 1.0);
                let ty = ((y - dst_cap.monitor.top) as f32 / dst_cap.monitor.height.max(1) as f32)
                    .clamp(0.0, 1.0);

                let (start_pos, end_pos) = if same_monitor {
                    let sx = ((prev.x - dst_cap.monitor.left) as f32
                        / dst_cap.monitor.width.max(1) as f32)
                        .clamp(0.0, 1.0);
                    let sy = ((prev.y - dst_cap.monitor.top) as f32
                        / dst_cap.monitor.height.max(1) as f32)
                        .clamp(0.0, 1.0);
                    (Some((sx, sy)), Some((tx, ty)))
                } else {
                    (Some((tx, ty)), None)
                };

                let rel_path = format!("screenshots/step_{}_drag.png", &prev.step_id[..8]);
                let full_path = config.project_dir.join(&rel_path);
                let new_shot = if save_fast_png(&dst_cap.image, &full_path).is_ok() {
                    Some((rel_path, dst_cap.image.width(), dst_cap.image.height()))
                } else {
                    None
                };

                let _ = event_tx.send(RecorderEvent::UpgradeLastToDragDrop {
                    step_id: prev.step_id,
                    title,
                    description,
                    screenshot_file: new_shot.as_ref().map(|(p, _, _)| p.clone()),
                    image_width: new_shot.as_ref().map(|(_, w, _)| *w),
                    image_height: new_shot.as_ref().map(|(_, _, h)| *h),
                    click_pos: start_pos,
                    drag_to_pos: end_pos,
                    crop_mode: CropMode::FullScreen,
                    zoom_level: 1.0,
                });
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
                // Filter hardware mouse switch bounce (<75ms on identical spot)
                if let Some((prev_t, px, py)) = last_mouse_down {
                    if time.saturating_duration_since(prev_t) < Duration::from_millis(75)
                        && (x - px).abs() <= 6
                        && (y - py).abs() <= 6
                    {
                        continue;
                    }
                }
                last_mouse_down = Some((time, x, y));

                if last_elevated_app.take().is_some() {
                    let _ = event_tx.send(RecorderEvent::ElevatedWindowChanged(None));
                }

                // Flush any pending typed text BEFORE recording the new click — refreshing screenshot first
                // so fast typists who immediately click NEVER get an empty input-box screenshot!
                if typing.has_pending() {
                    if (typing.shot_dirty || typing.latest_shot.is_none())
                        && !HOOK_PAUSED.load(Ordering::SeqCst)
                    {
                        if typing
                            .last_key
                            .is_some_and(|t| t.elapsed() < Duration::from_millis(45))
                        {
                            thread::sleep(Duration::from_millis(45));
                        }
                        typing.capture_now();
                    }
                    flush_typing(
                        &mut typing,
                        &mut last_click,
                        true,
                        false,
                        true,
                        &uia,
                        &event_tx,
                        &config,
                    );
                }
                typing.last_typed = None;

                // Detect double-click using Windows' real double-click interval (520..750ms) + HiDPI 18px tolerance
                if !right_click {
                    if let Some(ref prev) = last_click {
                        let dt = time.saturating_duration_since(prev.time);
                        let dx = (x - prev.x).abs();
                        let dy = (y - prev.y).abs();
                        if !prev.right_click
                            && dt < Duration::from_millis(dbl_click_ms)
                            && dx <= 18
                            && dy <= 18
                        {
                            let (title, description) = Step::build_auto_text_localized(
                                &config.language,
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
                let (mut title, mut description) =
                    Step::build_auto_text_localized(&config.language, kind, &ui_info, None, false);
                let mut click_clipboard_text: Option<String> = None;

                // Enrich Explorer context-menu & toolbar Copy / Cut / Paste clicks with exact folder/file + FROM -> TO!
                if !right_click {
                    let btn_low = ui_info.name.trim().to_ascii_lowercase();
                    let is_copy_btn = matches!(
                        btn_low.as_str(),
                        "copy" | "kopiëren" | "kopieren" | "kopieer" | "copier" | "copiar"
                    );
                    let is_cut_btn = matches!(
                        btn_low.as_str(),
                        "cut" | "knippen" | "knip" | "ausschneiden" | "couper" | "cortar"
                    );
                    let is_paste_btn = matches!(
                        btn_low.as_str(),
                        "paste" | "plakken" | "plak" | "einfügen" | "coller" | "pegar"
                    );
                    let in_explorer = ui_info.app_name.eq_ignore_ascii_case("Windows Verkenner")
                        || ui_info.app_name.eq_ignore_ascii_case("File Explorer")
                        || ui_info.app_name.eq_ignore_ascii_case("Explorer")
                        || last_click.as_ref().is_some_and(|lc| {
                            lc.time.elapsed() < Duration::from_secs(15)
                                && (lc.ui_info.app_name.eq_ignore_ascii_case("Windows Verkenner")
                                    || lc.ui_info.app_name.eq_ignore_ascii_case("File Explorer")
                                    || lc.ui_info.app_name.eq_ignore_ascii_case("Explorer"))
                        });
                    if in_explorer && (is_copy_btn || is_cut_btn) {
                        if let Some(ref prev) = last_click {
                            if prev.time.elapsed() < Duration::from_secs(20)
                                && !prev.ui_info.name.trim().is_empty()
                            {
                                let item = prev.ui_info.name.trim().to_string();
                                let from_loc = clean_location_label(
                                    &prev.ui_info.window_title,
                                    &prev.ui_info.app_name,
                                    &config.language,
                                );
                                let is_folder = !item.contains('.');
                                last_copied_files = Some(CopiedFilesState {
                                    item_label: item.clone(),
                                    is_folder,
                                    from_loc: from_loc.clone(),
                                    time: Instant::now(),
                                });
                                let action = if is_cut_btn { "cut" } else { "copy" };
                                let (t, d) = Step::build_file_clipboard_text_localized(
                                    &config.language,
                                    action,
                                    &item,
                                    is_folder,
                                    &from_loc,
                                    "",
                                    "",
                                );
                                title = t;
                                description = d;
                                click_clipboard_text = Some(item);
                            }
                        }
                    } else if in_explorer && is_paste_btn {
                        // On Paste click, CF_HDROP is ALREADY in the clipboard!
                        let win_loc = clean_location_label(
                            &ui_info.window_title,
                            &ui_info.app_name,
                            &config.language,
                        );
                        let fallback_to = last_click
                            .as_ref()
                            .filter(|lc| lc.time.elapsed() < Duration::from_secs(20))
                            .map(|lc| {
                                clean_location_label(
                                    &lc.ui_info.window_title,
                                    &lc.ui_info.app_name,
                                    &config.language,
                                )
                            })
                            .unwrap_or_default();
                        let to_loc = if !win_loc.is_empty() { win_loc } else { fallback_to };
                        match read_clipboard_content() {
                            ClipboardContent::Files {
                                item_label,
                                is_folder,
                                parent_folder,
                            } => {
                                let from_loc = last_copied_files
                                    .as_ref()
                                    .filter(|f| f.time.elapsed() < Duration::from_secs(300))
                                    .map(|f| f.from_loc.clone())
                                    .filter(|s| !s.is_empty())
                                    .unwrap_or(parent_folder);
                                let (t, d) = Step::build_file_clipboard_text_localized(
                                    &config.language,
                                    "paste",
                                    &item_label,
                                    is_folder,
                                    &from_loc,
                                    &to_loc,
                                    "",
                                );
                                title = t;
                                description = d;
                                click_clipboard_text = Some(item_label);
                            }
                            _ => {
                                if let Some(ref copied) = last_copied_files {
                                    if copied.time.elapsed() < Duration::from_secs(300) {
                                        let (t, d) = Step::build_file_clipboard_text_localized(
                                            &config.language,
                                            "paste",
                                            &copied.item_label,
                                            copied.is_folder,
                                            &copied.from_loc,
                                            &to_loc,
                                            "",
                                        );
                                        title = t;
                                        description = d;
                                        click_clipboard_text = Some(copied.item_label.clone());
                                    }
                                }
                            }
                        }
                    }
                }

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
                    drag_to_pos: None,
                    ui_info: ui_info.clone(),
                    typed_text: None,
                    clipboard_text: click_clipboard_text,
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
                    monitor: cap.monitor,
                    ui_info,
                });

                let _ = event_tx.send(RecorderEvent::NewStep(step));
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {
                if HOOK_PAUSED.load(Ordering::SeqCst) {
                    continue;
                }
                if !crate::capture::elevation::is_current_process_elevated()
                    && last_elev_check.elapsed() >= Duration::from_millis(350)
                {
                    last_elev_check = Instant::now();
                    let cur_elev = crate::capture::elevation::foreground_elevated_app_name();
                    if cur_elev.is_some() {
                        last_active_monitor = Some(foreground_monitor_rect());
                        // Prevent stuck Ctrl/Alt/Shift if user released modifier inside an elevated window
                        reset_hook_modifiers();
                    }
                    if cur_elev != last_elevated_app {
                        last_elevated_app = cur_elev.clone();
                        let _ = event_tx.send(RecorderEvent::ElevatedWindowChanged(cur_elev));
                    }
                }
                // Wait >=85ms after the most recent keystroke before snapping so the target app
                // has ACTUALLY rendered the typed characters inside the input box!
                if typing.shot_dirty
                    && typing.has_pending()
                    && typing
                        .last_key
                        .is_some_and(|t| t.elapsed() >= Duration::from_millis(85))
                {
                    typing.capture_now();
                }
                // Generous 3.5s idle timeout prevents mid-word splits (with automatic continuation merge!)
                if let Some(last_t) = typing.last_key {
                    if typing.has_pending() && last_t.elapsed() > Duration::from_millis(3500) {
                        flush_typing(
                            &mut typing,
                            &mut last_click,
                            false,
                            true,
                            true,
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
        CallNextHookEx, MSLLHOOKSTRUCT, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_RBUTTONDOWN,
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
        } else if msg == WM_LBUTTONUP {
            let info = &*(l_param.0 as *const MSLLHOOKSTRUCT);
            send_hook_event(RawHookEvent::MouseUp {
                x: info.pt.x,
                y: info.pt.y,
                time: Instant::now(),
            });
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
            // Also consult LLKHF_ALTDOWN (0x20) in case Alt was held before focus left an elevated window
            let alt = MOD_LALT.load(Ordering::Relaxed)
                || MOD_RALT.load(Ordering::Relaxed)
                || (info.flags.0 & 0x20) != 0;
            let ralt = MOD_RALT.load(Ordering::Relaxed);
            let shift = MOD_LSHIFT.load(Ordering::Relaxed) || MOD_RSHIFT.load(Ordering::Relaxed);
            let caps_on = (GetKeyState(VK_CAPITAL.0 as i32) & 0x0001) != 0;
            // On Dutch/European layouts, AltGr sets Ctrl+Alt (or Right-Alt) to type €, @, é, ë, {, }
            let is_altgr = ralt || (ctrl && alt);
            let fg_tid = GetWindowThreadProcessId(GetForegroundWindow(), None);
            let fg_hkl = GetKeyboardLayout(fg_tid);

            if vk == VK_BACK.0 {
                LAST_DEAD_KEY.store(0, Ordering::Relaxed);
                if ctrl && !alt {
                    send_hook_event(RawHookEvent::KeyCtrlBackspace);
                } else {
                    send_hook_event(RawHookEvent::KeyBackspace);
                }
            } else if vk == VK_DELETE.0 && !ctrl && !alt {
                LAST_DEAD_KEY.store(0, Ordering::Relaxed);
                send_hook_event(RawHookEvent::KeyDelete);
            } else if ctrl && !alt && !shift && vk == 0x41 {
                // Ctrl+A: select-all inside active typing field (never splits typing into bogus Ctrl+A slide!)
                LAST_DEAD_KEY.store(0, Ordering::Relaxed);
                send_hook_event(RawHookEvent::KeySelectAll);
            } else if (vk == VK_RETURN.0 || vk == VK_TAB.0) && !ctrl && !alt {
                LAST_DEAD_KEY.store(0, Ordering::Relaxed);
                // Zero GDI inside WH_KEYBOARD_LL; worker uses fresh rolling pre-Enter capture!
                send_hook_event(RawHookEvent::KeyCommit);
            } else if vk == VK_ESCAPE.0 {
                LAST_DEAD_KEY.store(0, Ordering::Relaxed);
            } else if is_altgr && !is_modifier_vk(vk) {
                LAST_DEAD_KEY.store(0, Ordering::Relaxed);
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
                LAST_DEAD_KEY.store(0, Ordering::Relaxed);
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
                LAST_DEAD_KEY.store(0, Ordering::Relaxed);
                if let Some(name) = vk_to_shortcut_name(vk) {
                    send_hook_event(RawHookEvent::Shortcut(name.to_string()));
                }
            } else if !is_modifier_vk(vk) {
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
                if count == -1 && out_buf[0] != 0 {
                    // Dead key on US-International / Dutch / European keyboard (', ", ^, `, ~)
                    let dead_u32 = out_buf[0] as u32;
                    let prev_dead = LAST_DEAD_KEY.swap(dead_u32, Ordering::Relaxed);
                    if prev_dead != 0 {
                        if let Some(prev_ch) = char::from_u32(prev_dead) {
                            if prev_dead == dead_u32 {
                                // Pressing the same dead key twice emits two literal characters
                                LAST_DEAD_KEY.store(0, Ordering::Relaxed);
                                send_hook_event(RawHookEvent::KeyChar(prev_ch));
                                send_hook_event(RawHookEvent::KeyChar(prev_ch));
                            } else {
                                send_hook_event(RawHookEvent::KeyChar(prev_ch));
                            }
                        }
                    }
                } else if count == 1 {
                    if let Some(ch) = char::from_u32(out_buf[0] as u32) {
                        if !ch.is_control() {
                            let dead = LAST_DEAD_KEY.swap(0, Ordering::Relaxed);
                            if dead != 0 {
                                for out_ch in compose_dead_key(dead, ch) {
                                    send_hook_event(RawHookEvent::KeyChar(out_ch));
                                }
                            } else {
                                send_hook_event(RawHookEvent::KeyChar(ch));
                            }
                        }
                    }
                }
            }
        }
    }

    CallNextHookEx(None, n_code, w_param, l_param)
}

/// Pure-Rust dead-key composer for US-International & European keyboard layouts
/// (e.g. `'` + `e` -> `é`, `"` + `e` -> `ë`, `'` + `t` -> `'t`), allowing us to keep
/// `ToUnicodeEx(..., wFlags = 0x4)` completely side-effect-free on Windows' keyboard state!
fn compose_dead_key(dead: u32, ch: char) -> Vec<char> {
    let Some(dead_ch) = char::from_u32(dead) else {
        return vec![ch];
    };
    let composed = match (dead_ch, ch) {
        // Acute accent (' or ´)
        ('\'' | '´', 'a') => Some('á'),
        ('\'' | '´', 'e') => Some('é'),
        ('\'' | '´', 'i') => Some('í'),
        ('\'' | '´', 'o') => Some('ó'),
        ('\'' | '´', 'u') => Some('ú'),
        ('\'' | '´', 'y') => Some('ý'),
        ('\'' | '´', 'c') => Some('ç'),
        ('\'' | '´', 'A') => Some('Á'),
        ('\'' | '´', 'E') => Some('É'),
        ('\'' | '´', 'I') => Some('Í'),
        ('\'' | '´', 'O') => Some('Ó'),
        ('\'' | '´', 'U') => Some('Ú'),
        ('\'' | '´', 'Y') => Some('Ý'),
        ('\'' | '´', 'C') => Some('Ç'),
        ('\'' | '´', ' ') => Some('\''),
        // Diaeresis / trema (" or ¨)
        ('"' | '¨', 'a') => Some('ä'),
        ('"' | '¨', 'e') => Some('ë'),
        ('"' | '¨', 'i') => Some('ï'),
        ('"' | '¨', 'o') => Some('ö'),
        ('"' | '¨', 'u') => Some('ü'),
        ('"' | '¨', 'y') => Some('ÿ'),
        ('"' | '¨', 'A') => Some('Ä'),
        ('"' | '¨', 'E') => Some('Ë'),
        ('"' | '¨', 'I') => Some('Ï'),
        ('"' | '¨', 'O') => Some('Ö'),
        ('"' | '¨', 'U') => Some('Ü'),
        ('"' | '¨', 'Y') => Some('Ÿ'),
        ('"' | '¨', ' ') => Some('"'),
        // Grave accent (`)
        ('`', 'a') => Some('à'),
        ('`', 'e') => Some('è'),
        ('`', 'i') => Some('ì'),
        ('`', 'o') => Some('ò'),
        ('`', 'u') => Some('ù'),
        ('`', 'A') => Some('À'),
        ('`', 'E') => Some('È'),
        ('`', 'I') => Some('Ì'),
        ('`', 'O') => Some('Ò'),
        ('`', 'U') => Some('Ù'),
        ('`', ' ') => Some('`'),
        // Circumflex (^)
        ('^', 'a') => Some('â'),
        ('^', 'e') => Some('ê'),
        ('^', 'i') => Some('î'),
        ('^', 'o') => Some('ô'),
        ('^', 'u') => Some('û'),
        ('^', 'A') => Some('Â'),
        ('^', 'E') => Some('Ê'),
        ('^', 'I') => Some('Î'),
        ('^', 'O') => Some('Ô'),
        ('^', 'U') => Some('Û'),
        ('^', ' ') => Some('^'),
        // Tilde (~)
        ('~', 'a') => Some('ã'),
        ('~', 'n') => Some('ñ'),
        ('~', 'o') => Some('õ'),
        ('~', 'A') => Some('Ã'),
        ('~', 'N') => Some('Ñ'),
        ('~', 'O') => Some('Õ'),
        ('~', ' ') => Some('~'),
        _ => None,
    };
    if let Some(c) = composed {
        vec![c]
    } else {
        vec![dead_ch, ch]
    }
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

#[derive(Debug, Clone)]
enum ClipboardContent {
    Files {
        item_label: String,
        is_folder: bool,
        parent_folder: String,
    },
    Text(String),
    None,
}

/// Safely reads either copied files/folders (`CF_HDROP` via `DragQueryFileW`) OR plain UTF-16 text
/// (`CF_UNICODETEXT`) from the Windows clipboard, strictly respecting Windows password-manager
/// privacy markers (`ExcludeClipboardContentFromMonitorProcessing`, `CanIncludeInClipboardHistory`,
/// `Clipboard Viewer Ignore`).
#[cfg(windows)]
fn read_clipboard_content() -> ClipboardContent {
    use std::path::Path;
    use windows::core::w;
    use windows::Win32::Foundation::HGLOBAL;
    use windows::Win32::System::DataExchange::{
        CloseClipboard, GetClipboardData, IsClipboardFormatAvailable, OpenClipboard,
        RegisterClipboardFormatW,
    };
    use windows::Win32::System::Memory::{GlobalLock, GlobalUnlock};
    use windows::Win32::UI::Shell::{DragQueryFileW, HDROP};

    const CF_UNICODETEXT: u32 = 13;
    const CF_HDROP: u32 = 15;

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
                        return ClipboardContent::None;
                    }
                }
            } else {
                return ClipboardContent::None;
            }
        }
    }

    for _ in 0..4 {
        let opened = unsafe { OpenClipboard(None).is_ok() };
        if !opened {
            thread::sleep(Duration::from_millis(20));
            continue;
        }
        let result = (|| -> ClipboardContent {
            // 1) Check CF_HDROP (copied/cut files or folders in Windows Explorer) FIRST!
            if let Ok(handle) = unsafe { GetClipboardData(CF_HDROP) } {
                if !handle.is_invalid() && !handle.0.is_null() {
                    let hdrop = HDROP(handle.0);
                    let count = unsafe { DragQueryFileW(hdrop, 0xFFFF_FFFF, None) };
                    if count > 0 {
                        let needed = unsafe { DragQueryFileW(hdrop, 0, None) };
                        if needed > 0 && needed < 4096 {
                            let mut buf = vec![0u16; needed as usize + 1];
                            let written = unsafe { DragQueryFileW(hdrop, 0, Some(&mut buf)) };
                            if written > 0 {
                                let first_str =
                                    String::from_utf16_lossy(&buf[..written as usize]);
                                let p = Path::new(&first_str);
                                let first_name = p
                                    .file_name()
                                    .and_then(|s| s.to_str())
                                    .unwrap_or(&first_str)
                                    .to_string();
                                let is_folder = p.is_dir();
                                let parent_folder = p
                                    .parent()
                                    .and_then(|par| {
                                        par.file_name()
                                            .and_then(|s| s.to_str())
                                            .or_else(|| par.to_str())
                                    })
                                    .unwrap_or("")
                                    .trim_end_matches('\\')
                                    .to_string();
                                let item_label = if count == 1 {
                                    crate::model::truncate_str(&first_name, 80)
                                } else {
                                    crate::model::truncate_str(
                                        &format!("{count} items ({first_name}, …)"),
                                        80,
                                    )
                                };
                                return ClipboardContent::Files {
                                    item_label,
                                    is_folder: is_folder && count == 1,
                                    parent_folder,
                                };
                            }
                        }
                    }
                }
            }

            // 2) Fall back to plain UTF-16 text (CF_UNICODETEXT)
            let Ok(handle) = (unsafe { GetClipboardData(CF_UNICODETEXT) }) else {
                return ClipboardContent::None;
            };
            if handle.is_invalid() || handle.0.is_null() {
                return ClipboardContent::None;
            }
            let hglobal = HGLOBAL(handle.0);
            let ptr = unsafe { GlobalLock(hglobal) } as *const u16;
            if ptr.is_null() {
                return ClipboardContent::None;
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
                ClipboardContent::None
            } else {
                ClipboardContent::Text(crate::model::truncate_str(trimmed, 120))
            }
        })();
        let _ = unsafe { CloseClipboard() };
        return result;
    }
    ClipboardContent::None
}

#[cfg(not(windows))]
fn read_clipboard_content() -> ClipboardContent {
    ClipboardContent::None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dead_keys_compose_dutch_and_international_accents() {
        assert_eq!(compose_dead_key('\'' as u32, 'e'), vec!['é']);
        assert_eq!(compose_dead_key('"' as u32, 'e'), vec!['ë']);
        assert_eq!(compose_dead_key('"' as u32, 'i'), vec!['ï']);
        assert_eq!(compose_dead_key('`' as u32, 'a'), vec!['à']);
        assert_eq!(compose_dead_key('^' as u32, 'o'), vec!['ô']);
        assert_eq!(compose_dead_key('~' as u32, 'n'), vec!['ñ']);
        assert_eq!(compose_dead_key('\'' as u32, ' '), vec!['\'']);
        // Non-combining Dutch contractions ('t, 's) keep both characters intact!
        assert_eq!(compose_dead_key('\'' as u32, 't'), vec!['\'', 't']);
    }

    #[test]
    fn uia_value_adoption_refines_autocomplete_but_rejects_unrelated_placeholders() {
        assert!(should_adopt_uia_value("githu", "github"));
        assert!(should_adopt_uia_value("githu", "github.com"));
        assert!(should_adopt_uia_value("café", "café"));
        assert!(!should_adopt_uia_value("github", "Search Google or type a URL"));
        assert!(!should_adopt_uia_value("githu", ""));
    }

    #[test]
    fn clean_location_label_strips_explorer_chrome_and_handles_desktop() {
        assert_eq!(
            clean_location_label("Downloads - File Explorer", "File Explorer", "en"),
            "Downloads"
        );
        assert_eq!(
            clean_location_label("Documenten - Verkenner", "Windows Verkenner", "nl"),
            "Documenten"
        );
        assert_eq!(
            clean_location_label("Program Manager", "Windows Verkenner", "nl"),
            "Bureaublad"
        );
        assert_eq!(
            clean_location_label("Program Manager", "File Explorer", "en"),
            "Desktop"
        );
    }
}
