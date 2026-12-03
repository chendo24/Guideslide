use crate::capture::screen::{
    capture_foreground_monitor, capture_foreground_two_stage, capture_monitor_at,
    capture_monitor_at_two_stage, foreground_monitor_rect, foreground_window_pid,
    get_monitor_rect_at, localize_app_name, localize_caption_button, pre_click_window_snapshot,
    root_hwnd_at, window_pid_at, CapturedScreen, MonitorRect, PreClickWindowSnap, RawBgraFrame,
};
use crate::capture::uia::UiaInspector;
use crate::model::{CropMode, NormRect, Step, StepKind, UiElementInfo};
use chrono::Local;
use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicU32, AtomicU64, Ordering};
use std::sync::{mpsc, Arc, Condvar, Mutex, OnceLock};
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

/// Two-stage asynchronous pre-commit screenshot handle:
/// - Stage 1 (`wait_frozen`): unblocks `WH_MOUSE_LL` / `WH_KEYBOARD_LL` the millisecond the GPU
///   `CopyResource` or GDI `BitBlt(CAPTUREBLT)` has frozen the screen (~1-4ms on DXGI!).
/// - Stage 2 (`take_frame`): awaited by `run_capture_worker` completely OFF the hook thread so
///   4K (33MB) CPU readback NEVER breaches hook deadlines AND NEVER throws away a pre-click menu frame!
#[derive(Clone, Debug)]
struct PendingFrame {
    inner: Arc<(Mutex<PendingFrameState>, Condvar)>,
}

#[derive(Debug)]
struct PendingFrameState {
    frozen: bool,
    frame: Option<Option<RawBgraFrame>>,
}

impl PendingFrame {
    fn new() -> Self {
        Self {
            inner: Arc::new((
                Mutex::new(PendingFrameState {
                    frozen: false,
                    frame: None,
                }),
                Condvar::new(),
            )),
        }
    }

    #[cfg(test)]
    fn ready(frame: RawBgraFrame) -> Self {
        Self {
            inner: Arc::new((
                Mutex::new(PendingFrameState {
                    frozen: true,
                    frame: Some(Some(frame)),
                }),
                Condvar::new(),
            )),
        }
    }

    fn mark_frozen(&self) {
        let (lock, cvar) = &*self.inner;
        if let Ok(mut st) = lock.lock() {
            if !st.frozen {
                st.frozen = true;
                cvar.notify_all();
            }
        }
    }

    fn finish(&self, frame: Option<RawBgraFrame>) {
        let (lock, cvar) = &*self.inner;
        if let Ok(mut st) = lock.lock() {
            st.frozen = true;
            st.frame = Some(frame);
            cvar.notify_all();
        }
    }

    fn wait_frozen(&self, deadline: Instant) -> bool {
        let (lock, cvar) = &*self.inner;
        let Ok(mut st) = lock.lock() else {
            return false;
        };
        while !st.frozen {
            let rem = deadline.saturating_duration_since(Instant::now());
            if rem.is_zero() {
                return false;
            }
            let Ok((next, wait_res)) = cvar.wait_timeout(st, rem) else {
                return false;
            };
            st = next;
            if wait_res.timed_out() {
                return st.frozen;
            }
        }
        true
    }

    fn take_frame(&self, timeout: Duration) -> Option<RawBgraFrame> {
        let (lock, cvar) = &*self.inner;
        let Ok(mut st) = lock.lock() else {
            return None;
        };
        let deadline = Instant::now() + timeout;
        while st.frame.is_none() {
            let rem = deadline.saturating_duration_since(Instant::now());
            if rem.is_zero() {
                return None;
            }
            let Ok((next, wait_res)) = cvar.wait_timeout(st, rem) else {
                return None;
            };
            st = next;
            if wait_res.timed_out() {
                break;
            }
        }
        st.frame.take().flatten()
    }
}

#[derive(Debug)]
enum RawHookEvent {
    MouseDown {
        x: i32,
        y: i32,
        right_click: bool,
        time: Instant,
        pre_shot: Option<PendingFrame>,
        pre_win: Option<PreClickWindowSnap>,
        pre_ui: Option<UiElementInfo>,
    },
    MouseUp {
        x: i32,
        y: i32,
        time: Instant,
        pre_drop_shot: Option<PendingFrame>,
        pre_drop_win: Option<PreClickWindowSnap>,
        pre_drop_ui: Option<UiElementInfo>,
    },
    DragHover {
        x: i32,
        y: i32,
        time: Instant,
    },
    KeyChar(char),
    KeyBackspace,
    KeyCtrlBackspace,
    KeyDelete,
    KeySelectAll,
    KeyCommit {
        pre_shot: Option<PendingFrame>,
    }, // Enter / Tab
    Pause,
    Shortcut {
        keys: String,
        pre_typing_shot: Option<PendingFrame>,
    },
    ManualScreenshot,
    Stop,
}

#[derive(Debug, Clone, Copy)]
enum GateTarget {
    Foreground,
    Point(i32, i32),
}

struct GateRequest {
    target: GateTarget,
    settle_delay_ms: u64,
    pending: PendingFrame,
}

struct GateState {
    request: Option<GateRequest>,
    shutdown: bool,
}

/// Dedicated 2-stage Freeze-then-Readback capture gate + live idle DXGI GPU pump.
///
/// While recording is active, keeps `latest_gpu` warm via ~0.2ms GPU-only `CopyResource` ticks
/// (zero CPU readback while idle!). When `WH_MOUSE_LL` or `WH_KEYBOARD_LL` submits a capture:
/// 1. Stage 1 freezes the exact pre-click DWM pixels (including Windows 11 right-click menus!)
///    in ~1–4ms and IMMEDIATELY signals `pending.mark_frozen()` to unblock `CallNextHookEx`!
/// 2. Stage 2 performs the 33MB 4K CPU readback off the hook thread into `pending`, which
///    `run_capture_worker` consumes without EVER losing an in-flight pre-click frame!
struct PreCommitCaptureGate {
    inner: Arc<(Mutex<GateState>, Condvar)>,
    join: Mutex<Option<thread::JoinHandle<()>>>,
}

impl PreCommitCaptureGate {
    fn start() -> Arc<Self> {
        Self::start_two_stage(
            |target, on_frozen| match target {
                GateTarget::Foreground => capture_foreground_two_stage(on_frozen).ok(),
                GateTarget::Point(x, y) => capture_monitor_at_two_stage(x, y, on_frozen).ok(),
            },
            true,
        )
    }

    #[cfg(test)]
    fn start_with_fn<F>(capture_fn: F) -> Arc<Self>
    where
        F: Fn(GateTarget) -> Option<RawBgraFrame> + Send + 'static,
    {
        Self::start_two_stage(
            move |target, on_frozen| {
                let res = capture_fn(target);
                on_frozen();
                res
            },
            false,
        )
    }

    fn start_two_stage<F>(capture_fn: F, enable_live_pump: bool) -> Arc<Self>
    where
        F: Fn(GateTarget, Box<dyn FnOnce() + Send>) -> Option<RawBgraFrame> + Send + 'static,
    {
        let inner = Arc::new((
            Mutex::new(GateState {
                request: None,
                shutdown: false,
            }),
            Condvar::new(),
        ));
        let worker_inner = Arc::clone(&inner);
        let handle = thread::Builder::new()
            .name("guideslide-precommit-cap".to_string())
            .spawn(move || {
                let mut dxgi_backoff_until: Option<Instant> = None;
                let mut last_target_mon = foreground_monitor_rect();
                if enable_live_pump {
                    if !crate::capture::dxgi::pump_monitor_gpu(last_target_mon, 20) {
                        dxgi_backoff_until = Some(Instant::now() + Duration::from_secs(3));
                    }
                }
                let (lock, cvar) = &*worker_inner;
                loop {
                    let req = {
                        let Ok(mut st) = lock.lock() else { break };
                        while st.request.is_none() && !st.shutdown {
                            if enable_live_pump
                                && dxgi_backoff_until.map_or(true, |t| Instant::now() >= t)
                            {
                                // Brief 12ms condvar wait wakes INSTANTLY on clicks; otherwise pumps 1 GPU frame!
                                let Ok((next, wait_res)) =
                                    cvar.wait_timeout(st, Duration::from_millis(12))
                                else {
                                    return;
                                };
                                st = next;
                                if st.request.is_some() || st.shutdown {
                                    break;
                                }
                                if wait_res.timed_out() {
                                    drop(st);
                                    if !crate::capture::dxgi::pump_monitor_gpu(last_target_mon, 8) {
                                        dxgi_backoff_until =
                                            Some(Instant::now() + Duration::from_secs(3));
                                    } else {
                                        dxgi_backoff_until = None;
                                    }
                                    st = match lock.lock() {
                                        Ok(g) => g,
                                        Err(_) => return,
                                    };
                                }
                            } else {
                                st = match cvar.wait(st) {
                                    Ok(g) => g,
                                    Err(_) => return,
                                };
                            }
                        }
                        if st.shutdown {
                            break;
                        }
                        st.request.take()
                    };
                    let Some(req) = req else { continue };
                    if enable_live_pump {
                        last_target_mon = match req.target {
                            GateTarget::Foreground => foreground_monitor_rect(),
                            GateTarget::Point(x, y) => get_monitor_rect_at(x, y),
                        };
                    }
                    if req.settle_delay_ms > 0 {
                        thread::sleep(Duration::from_millis(req.settle_delay_ms.min(25)));
                    }
                    let pending_freeze = req.pending.clone();
                    let frame = capture_fn(
                        req.target,
                        Box::new(move || {
                            pending_freeze.mark_frozen();
                        }),
                    );
                    req.pending.finish(frame);
                }
                if enable_live_pump {
                    crate::capture::dxgi::shutdown_pool();
                    crate::capture::screen::shutdown_gdi_cache();
                }
            })
            .ok();
        Arc::new(Self {
            inner,
            join: Mutex::new(handle),
        })
    }

    fn submit(&self, target: GateTarget, settle_delay_ms: u64) -> Option<PendingFrame> {
        let (lock, cvar) = &*self.inner;
        let Ok(mut st) = lock.lock() else {
            return None;
        };
        if st.shutdown {
            return None;
        }
        let pending = PendingFrame::new();
        if let Some(prev) = st.request.replace(GateRequest {
            target,
            settle_delay_ms,
            pending: pending.clone(),
        }) {
            // Superseded unstarted request: unblock cleanly with None so no waiter stalls
            prev.pending.finish(None);
        }
        cvar.notify_all();
        Some(pending)
    }

    fn capture_freeze(&self, target: GateTarget, settle_delay_ms: u64, timeout: Duration) -> Option<PendingFrame> {
        let pending = self.submit(target, settle_delay_ms)?;
        let _ = pending.wait_frozen(Instant::now() + timeout);
        Some(pending)
    }

    #[cfg(test)]
    fn capture_blocking(
        &self,
        target: GateTarget,
        settle_delay_ms: u64,
        timeout: Duration,
    ) -> Option<RawBgraFrame> {
        let pending = self.submit(target, settle_delay_ms)?;
        let deadline = Instant::now() + timeout;
        if !pending.wait_frozen(deadline) {
            return None;
        }
        pending.take_frame(deadline.saturating_duration_since(Instant::now()).max(Duration::from_millis(1)))
    }

    fn shutdown(&self) {
        let (lock, cvar) = &*self.inner;
        if let Ok(mut st) = lock.lock() {
            st.shutdown = true;
            if let Some(prev) = st.request.take() {
                prev.pending.finish(None);
            }
            cvar.notify_all();
        }
        if let Ok(mut j) = self.join.lock() {
            if let Some(h) = j.take() {
                let _ = h.join();
            }
        }
    }
}

struct UiaGateRequest {
    seq: u64,
    x: i32,
    y: i32,
}

struct UiaGateState {
    seq: u64,
    request: Option<UiaGateRequest>,
    win_response: Option<(u64, PreClickWindowSnap)>,
    ui_response: Option<(u64, UiElementInfo)>,
    shutdown: bool,
}

/// Dedicated COM-STA pre-click / pre-drop UIA + Win32 window snapshot gate that runs **in parallel**
/// with `PreCommitCaptureGate` BEFORE `CallNextHookEx` delivers a click or drop!
/// Guarantees closing windows (`×` Close), context menus, dialogs, dropdowns, and Explorer drop rows
/// are inspected WHILE STILL ALIVE — and even if a slow legacy app stalls UIA past the 65ms deadline,
/// the ~0.1ms `PreClickWindowSnap` (`root_hwnd`, `app_name`, `window_rect`, `caption_button`) is
/// ALREADY captured so clicks NEVER bleed into background windows!
struct PreCommitUiaGate {
    inner: Arc<(Mutex<UiaGateState>, Condvar)>,
    join: Mutex<Option<thread::JoinHandle<()>>>,
}

impl PreCommitUiaGate {
    fn start() -> Arc<Self> {
        let inner = Arc::new((
            Mutex::new(UiaGateState {
                seq: 0,
                request: None,
                win_response: None,
                ui_response: None,
                shutdown: false,
            }),
            Condvar::new(),
        ));
        let worker_inner = Arc::clone(&inner);
        let handle = thread::Builder::new()
            .name("guideslide-precommit-uia".to_string())
            .spawn(move || {
                let uia = UiaInspector::new();
                let (lock, cvar) = &*worker_inner;
                loop {
                    let req = {
                        let Ok(mut st) = lock.lock() else { break };
                        while st.request.is_none() && !st.shutdown {
                            st = match cvar.wait(st) {
                                Ok(g) => g,
                                Err(_) => return,
                            };
                        }
                        if st.shutdown {
                            break;
                        }
                        st.request.take()
                    };
                    let Some(req) = req else { continue };
                    let mon = get_monitor_rect_at(req.x, req.y);
                    // Step 1 (~0.1ms): publish Win32 window + caption-button snap immediately!
                    let win_snap = pre_click_window_snapshot(req.x, req.y, mon);
                    if let Ok(mut st) = lock.lock() {
                        st.win_response = Some((req.seq, win_snap));
                        cvar.notify_all();
                    }
                    // Step 2 (~6-20ms): inspect exact UIA control BEFORE click/drop mutates the UI!
                    let ui_info = uia.inspect_at(req.x, req.y, mon);
                    if let Ok(mut st) = lock.lock() {
                        st.ui_response = Some((req.seq, ui_info));
                        cvar.notify_all();
                    }
                }
            })
            .ok();
        Arc::new(Self {
            inner,
            join: Mutex::new(handle),
        })
    }

    #[cfg(test)]
    fn start_with_fns<Fw, Fu>(win_fn: Fw, ui_fn: Fu) -> Arc<Self>
    where
        Fw: Fn(i32, i32) -> PreClickWindowSnap + Send + 'static,
        Fu: Fn(i32, i32) -> UiElementInfo + Send + 'static,
    {
        let inner = Arc::new((
            Mutex::new(UiaGateState {
                seq: 0,
                request: None,
                win_response: None,
                ui_response: None,
                shutdown: false,
            }),
            Condvar::new(),
        ));
        let worker_inner = Arc::clone(&inner);
        let handle = thread::Builder::new()
            .name("guideslide-precommit-uia-test".to_string())
            .spawn(move || {
                let (lock, cvar) = &*worker_inner;
                loop {
                    let req = {
                        let Ok(mut st) = lock.lock() else { break };
                        while st.request.is_none() && !st.shutdown {
                            st = match cvar.wait(st) {
                                Ok(g) => g,
                                Err(_) => return,
                            };
                        }
                        if st.shutdown {
                            break;
                        }
                        st.request.take()
                    };
                    let Some(req) = req else { continue };
                    let win_snap = win_fn(req.x, req.y);
                    if let Ok(mut st) = lock.lock() {
                        st.win_response = Some((req.seq, win_snap));
                        cvar.notify_all();
                    }
                    let ui_info = ui_fn(req.x, req.y);
                    if let Ok(mut st) = lock.lock() {
                        st.ui_response = Some((req.seq, ui_info));
                        cvar.notify_all();
                    }
                }
            })
            .ok();
        Arc::new(Self {
            inner,
            join: Mutex::new(handle),
        })
    }

    fn submit(&self, x: i32, y: i32) -> Option<u64> {
        let (lock, cvar) = &*self.inner;
        let Ok(mut st) = lock.lock() else {
            return None;
        };
        if st.shutdown {
            return None;
        }
        st.seq = st.seq.wrapping_add(1).max(1);
        let my_seq = st.seq;
        st.request = Some(UiaGateRequest { seq: my_seq, x, y });
        cvar.notify_all();
        Some(my_seq)
    }

    fn wait_until(
        &self,
        my_seq: u64,
        deadline: Instant,
    ) -> (Option<PreClickWindowSnap>, Option<UiElementInfo>) {
        let (lock, cvar) = &*self.inner;
        let Ok(mut st) = lock.lock() else {
            return (None, None);
        };
        let mut win_out = None;
        while !st.shutdown {
            if win_out.is_none() && st.win_response.as_ref().is_some_and(|(s, _)| *s == my_seq) {
                win_out = st.win_response.take().map(|(_, w)| w);
            }
            if st.ui_response.as_ref().is_some_and(|(s, _)| *s == my_seq) {
                let ui_out = st.ui_response.take().map(|(_, u)| u);
                if win_out.is_none()
                    && st.win_response.as_ref().is_some_and(|(s, _)| *s == my_seq)
                {
                    win_out = st.win_response.take().map(|(_, w)| w);
                }
                return (win_out, ui_out);
            }
            let rem = deadline.saturating_duration_since(Instant::now());
            if rem.is_zero() {
                return (win_out, None);
            }
            let Ok((next, wait_res)) = cvar.wait_timeout(st, rem) else {
                return (win_out, None);
            };
            st = next;
            if wait_res.timed_out() {
                if win_out.is_none()
                    && st.win_response.as_ref().is_some_and(|(s, _)| *s == my_seq)
                {
                    win_out = st.win_response.take().map(|(_, w)| w);
                }
                let ui_out = if st.ui_response.as_ref().is_some_and(|(s, _)| *s == my_seq) {
                    st.ui_response.take().map(|(_, u)| u)
                } else {
                    None
                };
                return (win_out, ui_out);
            }
        }
        (win_out, None)
    }

    fn shutdown(&self) {
        let (lock, cvar) = &*self.inner;
        if let Ok(mut st) = lock.lock() {
            st.shutdown = true;
            st.request = None;
            cvar.notify_all();
        }
        if let Ok(mut j) = self.join.lock() {
            if let Some(h) = j.take() {
                let _ = h.join();
            }
        }
    }
}

static GLOBAL_HOOK_TX: OnceLock<Mutex<Option<mpsc::Sender<RawHookEvent>>>> = OnceLock::new();
static GLOBAL_CAPTURE_GATE: OnceLock<Mutex<Option<Arc<PreCommitCaptureGate>>>> = OnceLock::new();
static GLOBAL_UIA_GATE: OnceLock<Mutex<Option<Arc<PreCommitUiaGate>>>> = OnceLock::new();
static SESSION_EPOCH: OnceLock<Instant> = OnceLock::new();
static HOOK_MY_PID: AtomicU32 = AtomicU32::new(0);
static HOOK_PAUSED: AtomicBool = AtomicBool::new(false);
static HOOK_CAPTURE_SHORTCUTS: AtomicBool = AtomicBool::new(true);
// Lock-free typing & drag tracking inside hooks so pre-Enter & pre-Drop captures fire ONLY when needed!
static HOOK_TYPING_ACTIVE: AtomicBool = AtomicBool::new(false);
static HOOK_LAST_KEY_MS: AtomicU64 = AtomicU64::new(0);
static HOOK_LBUTTON_DOWN: AtomicBool = AtomicBool::new(false);
static HOOK_LBUTTON_X: AtomicI32 = AtomicI32::new(0);
static HOOK_LBUTTON_Y: AtomicI32 = AtomicI32::new(0);
static HOOK_LBUTTON_MS: AtomicU64 = AtomicU64::new(0);
static HOOK_LAST_DRAG_HOVER_MS: AtomicU64 = AtomicU64::new(0);
// Track modifier keys & dead-key state directly inside WH_KEYBOARD_LL (zero GetAsyncKeyState!)
static MOD_LCTRL: AtomicBool = AtomicBool::new(false);
static MOD_RCTRL: AtomicBool = AtomicBool::new(false);
static MOD_LALT: AtomicBool = AtomicBool::new(false);
static MOD_RALT: AtomicBool = AtomicBool::new(false);
static MOD_LSHIFT: AtomicBool = AtomicBool::new(false);
static MOD_RSHIFT: AtomicBool = AtomicBool::new(false);
static LAST_DEAD_KEY: AtomicU32 = AtomicU32::new(0);

fn hook_now_ms() -> u64 {
    let epoch = SESSION_EPOCH.get_or_init(Instant::now);
    epoch.elapsed().as_millis() as u64
}

fn capture_pre_commit(
    target: GateTarget,
    settle_delay_ms: u64,
    timeout: Duration,
) -> Option<PendingFrame> {
    let gate = GLOBAL_CAPTURE_GATE
        .get()
        .and_then(|m| m.try_lock().ok())
        .and_then(|g| g.clone())?;
    gate.capture_freeze(target, settle_delay_ms, timeout)
}

/// Runs 2-stage Freeze-then-Readback capture AND COM-STA pre-click UIA + Win32 window snapshot
/// **simultaneously in parallel** BEFORE `CallNextHookEx` delivers a click or drop!
/// The hook ONLY waits for Stage 1 GPU/BitBlt freeze (~1-4ms on DXGI), returning a `PendingFrame`
/// that NEVER discards an in-flight pre-click capture even on 4K fallback!
#[cfg(windows)]
fn capture_pre_commit_parallel(
    x: i32,
    y: i32,
    settle_delay_ms: u64,
    timeout: Duration,
) -> (
    Option<PendingFrame>,
    Option<PreClickWindowSnap>,
    Option<UiElementInfo>,
) {
    let cap_gate = GLOBAL_CAPTURE_GATE
        .get()
        .and_then(|m| m.try_lock().ok())
        .and_then(|g| g.clone());
    let uia_gate = GLOBAL_UIA_GATE
        .get()
        .and_then(|m| m.try_lock().ok())
        .and_then(|g| g.clone());

    let deadline = Instant::now() + timeout;
    let pending = cap_gate
        .as_ref()
        .and_then(|g| g.submit(GateTarget::Point(x, y), settle_delay_ms));
    let uia_seq = uia_gate.as_ref().and_then(|g| g.submit(x, y));

    if let Some(ref p) = pending {
        let _ = p.wait_frozen(deadline);
    }
    let (win_snap, ui_info) = match (uia_gate.as_ref(), uia_seq) {
        (Some(g), Some(s)) => g.wait_until(s, deadline),
        _ => (None, None),
    };
    (pending, win_snap, ui_info)
}

/// Pure, unit-testable click-target resolver fusing pre-click UIA, pre-click Win32 window snap
/// (`root_hwnd` + titlebar caption buttons `Close`/`Maximize`/`Minimize`), and a safe post-click
/// fallback that NEVER inspects a background window if the clicked window/menu already closed!
fn resolve_click_target(
    pre_ui: Option<UiElementInfo>,
    pre_win: Option<&PreClickWindowSnap>,
    live_root_hwnd: usize,
    live_uia_fn: impl FnOnce() -> UiElementInfo,
    lang: &str,
) -> UiElementInfo {
    let window_changed_or_closed = pre_win.is_some_and(|pw| {
        pw.root_hwnd != 0 && live_root_hwnd != 0 && live_root_hwnd != pw.root_hwnd
    });

    let mut ui = if let Some(u) = pre_ui {
        u
    } else if window_changed_or_closed {
        let pw = pre_win.unwrap();
        UiElementInfo {
            app_name: pw.app_name.clone(),
            window_title: pw.window_title.clone(),
            window_rect: pw.window_rect,
            ..Default::default()
        }
    } else {
        live_uia_fn()
    };

    if let Some(pw) = pre_win {
        // Never allow a post-close background window to overwrite pre-click window identity!
        if !pw.app_name.is_empty() && (ui.app_name.is_empty() || window_changed_or_closed) {
            ui.app_name = pw.app_name.clone();
            if !pw.window_title.is_empty() {
                ui.window_title = pw.window_title.clone();
            }
            if pw.window_rect.is_some() {
                ui.window_rect = pw.window_rect;
            }
        } else if ui.window_rect.is_none() && pw.window_rect.is_some() {
            ui.window_rect = pw.window_rect;
        }

        // Rescue titlebar caption buttons (Close × / Maximize □ / Minimize ─) cleanly!
        if let Some(cap_btn) = pw.caption_button {
            let ui_mismatched_app =
                !pw.app_name.is_empty() && !ui.app_name.eq_ignore_ascii_case(&pw.app_name);
            let ui_missing_or_container = ui.name.is_empty()
                || matches!(
                    ui.control_type.as_str(),
                    "" | "Document" | "Pane" | "Window" | "TitleBar"
                );
            if ui_mismatched_app || ui_missing_or_container {
                if !pw.app_name.is_empty() {
                    ui.app_name = pw.app_name.clone();
                }
                if !pw.window_title.is_empty() {
                    ui.window_title = pw.window_title.clone();
                }
                if pw.window_rect.is_some() {
                    ui.window_rect = pw.window_rect;
                }
                ui.name = localize_caption_button(cap_btn, lang).to_string();
                ui.control_type = "Button".to_string();
            }
        }
    }

    ui.app_name = localize_app_name(&ui.app_name, lang);
    ui
}

fn reset_hook_modifiers() {
    MOD_LCTRL.store(false, Ordering::Relaxed);
    MOD_RCTRL.store(false, Ordering::Relaxed);
    MOD_LALT.store(false, Ordering::Relaxed);
    MOD_RALT.store(false, Ordering::Relaxed);
    MOD_LSHIFT.store(false, Ordering::Relaxed);
    MOD_RSHIFT.store(false, Ordering::Relaxed);
    LAST_DEAD_KEY.store(0, Ordering::Relaxed);
}

fn reset_hook_gesture_state() {
    HOOK_TYPING_ACTIVE.store(false, Ordering::SeqCst);
    HOOK_LAST_KEY_MS.store(0, Ordering::Relaxed);
    HOOK_LBUTTON_DOWN.store(false, Ordering::SeqCst);
    HOOK_LAST_DRAG_HOVER_MS.store(0, Ordering::Relaxed);
}

pub struct RecorderSession {
    paused: Arc<AtomicBool>,
    hook_thread_id: Arc<AtomicU32>,
    hook_abort: Arc<AtomicBool>,
    capture_gate: Option<Arc<PreCommitCaptureGate>>,
    uia_gate: Option<Arc<PreCommitUiaGate>>,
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

        let _ = SESSION_EPOCH.get_or_init(Instant::now);
        HOOK_MY_PID.store(std::process::id(), Ordering::SeqCst);
        let paused = Arc::new(AtomicBool::new(false));
        HOOK_PAUSED.store(false, Ordering::SeqCst);
        HOOK_CAPTURE_SHORTCUTS.store(config.capture_shortcuts, Ordering::SeqCst);
        reset_hook_modifiers();
        reset_hook_gesture_state();

        let capture_gate = PreCommitCaptureGate::start();
        let gate_slot = GLOBAL_CAPTURE_GATE.get_or_init(|| Mutex::new(None));
        if let Ok(mut guard) = gate_slot.lock() {
            *guard = Some(Arc::clone(&capture_gate));
        }

        let uia_gate = PreCommitUiaGate::start();
        let uia_slot = GLOBAL_UIA_GATE.get_or_init(|| Mutex::new(None));
        if let Ok(mut guard) = uia_slot.lock() {
            *guard = Some(Arc::clone(&uia_gate));
        }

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
            .map_err(|e| {
                if let Ok(mut g) = gate_slot.lock() {
                    *g = None;
                }
                if let Ok(mut g) = uia_slot.lock() {
                    *g = None;
                }
                capture_gate.shutdown();
                uia_gate.shutdown();
                format!("Kon hook-thread niet starten: {e}")
            })?;

        // Wait until the hook thread has created its Win32 message queue & stored its TID (prevents stop() deadlock!)
        if ready_rx.recv_timeout(Duration::from_secs(3)).is_err() {
            hook_abort.store(true, Ordering::SeqCst);
            if let Ok(mut guard) = slot.lock() {
                *guard = None;
            }
            if let Ok(mut guard) = gate_slot.lock() {
                *guard = None;
            }
            if let Ok(mut guard) = uia_slot.lock() {
                *guard = None;
            }
            capture_gate.shutdown();
            uia_gate.shutdown();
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
                if let Ok(mut guard) = gate_slot.lock() {
                    *guard = None;
                }
                if let Ok(mut guard) = uia_slot.lock() {
                    *guard = None;
                }
                capture_gate.shutdown();
                uia_gate.shutdown();
                post_wm_quit_to_tid(hook_thread_id.load(Ordering::SeqCst));
                let _ = hook_join.join();
                return Err(format!("Kon capture-worker niet starten: {e}"));
            }
        };

        Ok(Self {
            paused,
            hook_thread_id,
            hook_abort,
            capture_gate: Some(capture_gate),
            uia_gate: Some(uia_gate),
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
            reset_hook_gesture_state();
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
        reset_hook_gesture_state();
        if let Some(slot) = GLOBAL_HOOK_TX.get() {
            if let Ok(mut guard) = slot.lock() {
                *guard = None;
            }
        }
        if let Some(gate_slot) = GLOBAL_CAPTURE_GATE.get() {
            if let Ok(mut guard) = gate_slot.lock() {
                *guard = None;
            }
        }
        if let Some(uia_slot) = GLOBAL_UIA_GATE.get() {
            if let Ok(mut guard) = uia_slot.lock() {
                *guard = None;
            }
        }
        if let Some(gate) = self.capture_gate.take() {
            gate.shutdown();
        }
        if let Some(ugate) = self.uia_gate.take() {
            ugate.shutdown();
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
    .map_err(|e| e.to_string())?;
    // Immediately write the tiny ~8KB JPEG sidebar thumbnail while `img` is already in RAM (~8ms on 4K!),
    // so Stop Recording & App Startup NEVER have to decode 4K PNGs to render thumbnails!
    let _ = crate::library::encode_and_cache_thumbnail_from_rgba(img, path, 320, 200, "", 82);
    Ok(())
}

struct LastClickState {
    step_id: String,
    x: i32,
    y: i32,
    time: Instant,
    right_click: bool,
    monitor: MonitorRect,
    ui_info: crate::model::UiElementInfo,
    fp: [u8; 64],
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
    cached_uia_value: Option<String>,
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
            cached_uia_value: None,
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
        self.cached_uia_value = None;
        self.latest_shot = None;
        self.shot_dirty = false;
        HOOK_TYPING_ACTIVE.store(false, Ordering::SeqCst);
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

fn is_explorer_app(app_name: &str) -> bool {
    matches!(
        app_name.trim().to_ascii_lowercase().as_str(),
        "windows verkenner"
            | "file explorer"
            | "explorer"
            | "datei-explorer"
            | "explorateur de fichiers"
            | "explorador de archivos"
    )
}

fn is_browser_app(app_name: &str) -> bool {
    matches!(
        app_name.trim().to_ascii_lowercase().as_str(),
        "microsoft edge" | "google chrome" | "brave browser" | "mozilla firefox" | "opera" | "vivaldi"
    )
}

/// Fast 8x8 luminance fingerprint (~0.01ms) for detecting unchanged screens on repeated taskbar taps.
fn frame_fingerprint(img: &image::RgbaImage) -> [u8; 64] {
    let mut fp = [0u8; 64];
    let w = img.width().max(1);
    let h = img.height().max(1);
    for gy in 0..8u32 {
        let py = ((gy * 2 + 1) * h / 16).min(h - 1);
        for gx in 0..8u32 {
            let px = ((gx * 2 + 1) * w / 16).min(w - 1);
            let p = img.get_pixel(px, py);
            fp[(gy * 8 + gx) as usize] =
                ((p[0] as u32 * 299 + p[1] as u32 * 587 + p[2] as u32 * 114) / 1000) as u8;
        }
    }
    fp
}

fn frames_nearly_identical(a: &[u8; 64], b: &[u8; 64]) -> bool {
    let mut diff_sum = 0u32;
    let mut max_diff = 0u32;
    for (&x, &y) in a.iter().zip(b.iter()) {
        let d = (x as i32 - y as i32).unsigned_abs();
        diff_sum += d;
        if d > max_diff {
            max_diff = d;
        }
    }
    diff_sum / 64 <= 3 && max_diff <= 14
}

/// When the user clicks & types in a browser's top address bar (top 14% of browser window),
/// normalize empty or verbose placeholder/accessibility labels ("Address and search bar",
/// "Search or enter web address", "Zoek of voer een webadres in", ...) into a crisp localized
/// `"Address bar"` / `"Adresbalk"`.
fn maybe_label_browser_address_bar(
    ui_info: &mut UiElementInfo,
    click_norm: Option<(f32, f32)>,
    lang: &str,
) {
    if !is_browser_app(&ui_info.app_name) {
        return;
    }
    let lower = ui_info.name.trim().to_ascii_lowercase();
    let is_verbose_addr_placeholder = lower.is_empty()
        || lower == "address and search bar"
        || lower == "adres- en zoekbalk"
        || lower.starts_with("search or enter web address")
        || lower.starts_with("zoek of voer een webadres")
        || lower.starts_with("search google or type a url")
        || lower.starts_with("zoek op google of typ een url")
        || lower.starts_with("search with google or enter address")
        || lower.starts_with("adresse oder suchbegriff")
        || lower.starts_with("rechercher sur le web ou saisir")
        || lower.starts_with("buscar o escribir dirección");
    if !is_verbose_addr_placeholder {
        return;
    }
    let pt_y = ui_info
        .element_rect
        .map(|r| r.y + r.h * 0.5)
        .or_else(|| click_norm.map(|(_, y)| y));
    let Some(py) = pt_y else { return };
    let (win_top, win_h) = ui_info
        .window_rect
        .map(|wr| (wr.y, wr.h.max(0.2)))
        .unwrap_or((0.0, 1.0));
    let rel_y = (py - win_top) / win_h;
    if (0.015..=0.14).contains(&rel_y) {
        let base = lang.to_ascii_lowercase();
        let base = base.split(['-', '_']).next().unwrap_or("en");
        ui_info.name = match base {
            "nl" => "Adresbalk".to_string(),
            "de" => "Adressleiste".to_string(),
            "fr" => "Barre d'adresse".to_string(),
            "es" => "Barra de direcciones".to_string(),
            _ => "Address bar".to_string(),
        };
    }
}

/// Pure, unit-testable decision for whether a typing burst should merge into the immediately
/// preceding click step (e.g. clicking Edge's address bar -> typing 'google' -> Enter!).
#[allow(clippy::too_many_arguments)]
fn can_merge_typing_into_click(
    lc_right_click: bool,
    lc_x: i32,
    lc_y: i32,
    lc_elapsed: Duration,
    lc_ui: &UiElementInfo,
    start_focus: Option<&(UiElementInfo, MonitorRect)>,
    cur_mon: Option<MonitorRect>,
) -> bool {
    if lc_right_click || lc_elapsed >= Duration::from_secs(12) {
        return false;
    }
    let same_monitor = cur_mon.map_or(true, |m| {
        lc_x >= m.left && lc_x < m.left + m.width && lc_y >= m.top && lc_y < m.top + m.height
    });
    if !same_monitor {
        return false;
    }
    let same_app = start_focus.map_or(true, |(sf, _)| {
        lc_ui.app_name.is_empty()
            || sf.app_name.is_empty()
            || lc_ui.app_name.eq_ignore_ascii_case(&sf.app_name)
    });
    if !same_app {
        return false;
    }
    let is_nav_control = matches!(
        lc_ui.control_type.as_str(),
        "Button"
            | "Hyperlink"
            | "MenuItem"
            | "TabItem"
            | "ListItem"
            | "TreeItem"
            | "CheckBox"
            | "RadioButton"
    );
    if !is_nav_control {
        return true;
    }
    // Even if a browser/app exposed an input wrapper as a Button/Tab/etc., merge if the click
    // physically landed right inside the focused input field's bounding box!
    start_focus.is_some_and(|(sf, sf_mon)| {
        sf.element_rect.is_some_and(|er| {
            let nx = (lc_x - sf_mon.left) as f32 / sf_mon.width.max(1) as f32;
            let ny = (lc_y - sf_mon.top) as f32 / sf_mon.height.max(1) as f32;
            nx >= er.x - 0.04
                && nx <= er.x + er.w + 0.04
                && ny >= er.y - 0.05
                && ny <= er.y + er.h + 0.05
        })
    })
}

fn is_non_draggable_source_name(name: &str) -> bool {
    matches!(
        name.trim().to_ascii_lowercase().as_str(),
        "items view"
            | "folder view"
            | "folderview"
            | "shell folder view"
            | "navigation pane"
            | "navigatiedeelvenster"
            | "program manager"
            | "desktop"
            | "bureaublad"
    )
}

fn is_generic_drop_container_name(name: &str) -> bool {
    is_non_draggable_source_name(name)
        || matches!(
            name.trim().to_ascii_lowercase().as_str(),
            "list" | "pane" | "document" | "window"
        )
}

/// Returns true if `name` ends with a regular non-container document/media extension
/// (never a valid drop target inside the same Explorer folder — unlike subfolders, `.zip`, or `.exe`).
fn is_regular_non_drop_target_file(name: &str) -> bool {
    let lower = name.trim().to_ascii_lowercase();
    let Some((_, ext)) = lower.rsplit_once('.') else {
        return false;
    };
    matches!(
        ext,
        "pdf"
            | "doc"
            | "docx"
            | "xls"
            | "xlsx"
            | "ppt"
            | "pptx"
            | "txt"
            | "md"
            | "csv"
            | "json"
            | "xml"
            | "yaml"
            | "yml"
            | "png"
            | "jpg"
            | "jpeg"
            | "gif"
            | "webp"
            | "svg"
            | "bmp"
            | "mp4"
            | "mov"
            | "avi"
            | "mkv"
            | "mp3"
            | "wav"
            | "flac"
            | "apk"
            | "msi"
            | "msix"
            | "iso"
            | "dmg"
            | "log"
            | "ini"
            | "cfg"
    )
}

#[derive(Debug, Clone, PartialEq)]
struct DragDecision {
    title: String,
    description: String,
    from_loc: String,
    to_loc: String,
    start_pos: Option<(f32, f32)>,
    end_pos: Option<(f32, f32)>,
    crop_mode: CropMode,
    same_window: bool,
}

/// Pure, strict, unit-testable Drag & Drop classifier & text/crop resolver.
/// Rejects marquee selections ("Items View"), window titlebar moves, border resizes,
/// non-Explorer text highlights, accidental jitter, and same-folder empty-space drops.
#[allow(clippy::too_many_arguments)]
fn evaluate_drag_drop(
    prev_right_click: bool,
    prev_x: i32,
    prev_y: i32,
    prev_mon: MonitorRect,
    prev_ui: &UiElementInfo,
    end_x: i32,
    end_y: i32,
    dst_mon: MonitorRect,
    target_ui: &UiElementInfo,
    dt: Duration,
    lang: &str,
) -> Option<DragDecision> {
    if prev_right_click {
        return None;
    }
    if dt < Duration::from_millis(115) || dt > Duration::from_secs(25) {
        return None;
    }
    let dx = (end_x - prev_x) as f64;
    let dy = (end_y - prev_y) as f64;
    let dist = (dx * dx + dy * dy).sqrt();
    let min_dist = (dst_mon.width.max(1) as f64 * 0.032).clamp(55.0, 88.0);
    if dist < min_dist {
        return None;
    }

    // 1. Reject non-draggable containers & window chrome as drag sources (fixes "Drag 'Items View'"!)
    if matches!(
        prev_ui.control_type.as_str(),
        "ScrollBar"
            | "Thumb"
            | "Slider"
            | "TitleBar"
            | "List"
            | "Pane"
            | "Window"
            | "ToolBar"
            | "MenuBar"
            | "StatusBar"
            | "Header"
            | "HeaderItem"
            | "Table"
            | "DataGrid"
            | "Tree"
    ) {
        return None;
    }
    if is_non_draggable_source_name(&prev_ui.name) {
        return None;
    }

    let prev_nx = ((prev_x - prev_mon.left) as f32 / prev_mon.width.max(1) as f32).clamp(0.0, 1.0);
    let prev_ny = ((prev_y - prev_mon.top) as f32 / prev_mon.height.max(1) as f32).clamp(0.0, 1.0);

    // 2. Reject window titlebar drags (moving a window) & window border resize drags
    if let Some(wr) = prev_ui.window_rect {
        let titlebar_band = (40.0 / prev_mon.height.max(1) as f32).clamp(0.025, 0.05);
        if prev_ui.control_type != "TabItem"
            && prev_ny >= wr.y
            && prev_ny <= wr.y + titlebar_band
            && prev_nx >= wr.x
            && prev_nx <= wr.x + wr.w
        {
            return None;
        }
        let edge_x = 10.0 / prev_mon.width.max(1) as f32;
        let edge_y = 10.0 / prev_mon.height.max(1) as f32;
        let near_border = (prev_nx - wr.x).abs() <= edge_x
            || (prev_nx - (wr.x + wr.w)).abs() <= edge_x
            || (prev_ny - (wr.y + wr.h)).abs() <= edge_y;
        if near_border && !matches!(prev_ui.control_type.as_str(), "ListItem" | "TreeItem" | "DataItem") {
            return None;
        }
    }

    let is_explorer_or_desktop = is_explorer_app(&prev_ui.app_name)
        || is_explorer_app(&target_ui.app_name)
        || target_ui.window_title.eq_ignore_ascii_case("Program Manager")
        || prev_ui.window_title.eq_ignore_ascii_case("Program Manager");

    // 3. Reject plain text selection drags inside Edit / Document / Text / Custom outside Explorer
    if !is_explorer_or_desktop
        && matches!(
            prev_ui.control_type.as_str(),
            "Edit" | "Document" | "Text" | "Custom" | ""
        )
        && prev_ui.window_title == target_ui.window_title
    {
        return None;
    }

    let item_name = crate::capture::uia::sanitize_uia_name(&prev_ui.name);
    let target_clean_name = crate::capture::uia::sanitize_uia_name(&target_ui.name);

    // 4. Reject unnamed source outside known draggable item types
    if item_name.is_empty()
        && !matches!(
            prev_ui.control_type.as_str(),
            "ListItem" | "DataItem" | "TreeItem" | "TabItem" | "Image"
        )
    {
        return None;
    }

    // 5. Reject dragging an item onto itself in the same window
    if !item_name.is_empty()
        && item_name.eq_ignore_ascii_case(&target_clean_name)
        && prev_ui.window_title == target_ui.window_title
    {
        return None;
    }

    let prev_app = localize_app_name(&prev_ui.app_name, lang);
    let target_app = localize_app_name(&target_ui.app_name, lang);
    let from_loc = clean_location_label(&prev_ui.window_title, &prev_app, lang);
    let dst_win_loc = clean_location_label(&target_ui.window_title, &target_app, lang);

    let target_is_generic = target_clean_name.is_empty()
        || is_generic_drop_container_name(&target_clean_name);

    // 6. Reject dropping onto empty space ("Items View") OR onto a regular non-folder document file
    //    inside the EXACT same folder window! (Dropping onto a subfolder, TreeItem, .zip, or .exe is valid!)
    let same_folder = !from_loc.is_empty() && from_loc.eq_ignore_ascii_case(&dst_win_loc);
    if is_explorer_or_desktop && same_folder {
        if target_is_generic {
            return None;
        }
        if matches!(target_ui.control_type.as_str(), "ListItem" | "DataItem")
            && is_regular_non_drop_target_file(&target_clean_name)
        {
            return None;
        }
    }

    // 7. Build clean destination label WITHOUT repeating `(Downloads)` when dragging inside the same window!
    let to_loc = if !target_is_generic
        && !target_clean_name.eq_ignore_ascii_case(&item_name)
        && matches!(
            target_ui.control_type.as_str(),
            "TreeItem" | "ListItem" | "DataItem" | "TabItem" | "Button" | "Group"
        ) {
        if !dst_win_loc.is_empty()
            && !dst_win_loc.eq_ignore_ascii_case(&target_clean_name)
            && !dst_win_loc.eq_ignore_ascii_case(&from_loc)
        {
            format!("{} ({})", target_clean_name, dst_win_loc)
        } else {
            target_clean_name
        }
    } else {
        dst_win_loc.clone()
    };

    let same_monitor = prev_mon.left == dst_mon.left && prev_mon.top == dst_mon.top;
    let tx = ((end_x - dst_mon.left) as f32 / dst_mon.width.max(1) as f32).clamp(0.0, 1.0);
    let ty = ((end_y - dst_mon.top) as f32 / dst_mon.height.max(1) as f32).clamp(0.0, 1.0);
    let (start_pos, end_pos) = if same_monitor {
        let sx = ((prev_x - dst_mon.left) as f32 / dst_mon.width.max(1) as f32).clamp(0.0, 1.0);
        let sy = ((prev_y - dst_mon.top) as f32 / dst_mon.height.max(1) as f32).clamp(0.0, 1.0);
        (Some((sx, sy)), Some((tx, ty)))
    } else {
        (Some((tx, ty)), None)
    };

    // 8. Frame tightly with ActiveWindow when dragging inside ONE window (e.g. Explorer list -> sidebar!),
    //    and FullScreen when dragging across two different windows or onto the Desktop!
    let same_window = same_monitor
        && !prev_ui.window_title.eq_ignore_ascii_case("Program Manager")
        && !target_ui.window_title.eq_ignore_ascii_case("Program Manager")
        && prev_ui.window_title == target_ui.window_title
        && prev_ui.window_rect.is_some_and(|wr| {
            let (Some((sx, sy)), Some((ex, ey))) = (start_pos, end_pos) else {
                return false;
            };
            sx >= wr.x
                && sx <= wr.x + wr.w
                && sy >= wr.y
                && sy <= wr.y + wr.h
                && ex >= wr.x
                && ex <= wr.x + wr.w
                && ey >= wr.y
                && ey <= wr.y + wr.h
        });
    let crop_mode = if same_window {
        CropMode::ActiveWindow
    } else {
        CropMode::FullScreen
    };

    let (title, description) =
        Step::build_drag_text_localized(lang, &item_name, &from_loc, &to_loc, &target_app);

    Some(DragDecision {
        title,
        description,
        from_loc,
        to_loc,
        start_pos,
        end_pos,
        crop_mode,
        same_window,
    })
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
    let mut last_drag_hover: Option<(i32, i32, Instant, MonitorRect, UiElementInfo)> = None;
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
                        allow_live_uia: bool,
                        uia: &UiaInspector,
                        event_tx: &mpsc::Sender<RecorderEvent>,
                        config: &RecorderConfig| {
        HOOK_TYPING_ACTIVE.store(false, Ordering::SeqCst);
        let start_focus = typing.focus.take();
        let pre_uia_value = typing.cached_uia_value.take();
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

        // CRITICAL: On KeyCommit (Enter/Tab) or MouseDown (`allow_live_uia == false`), NEVER inspect
        // live focus because Edge/Google may ALREADY have navigated to the next page (e.g. google.com's
        // 'Zoek' field)! Use strictly the pre-commit `start_focus` captured BEFORE Enter/Click!
        let resolve_focus_ui = |monitor: MonitorRect| -> UiElementInfo {
            let live_opt = if allow_live_uia && !is_paused_now {
                Some(uia.inspect_focused(monitor))
            } else {
                None
            };
            if let Some(ref live) = live_opt {
                if live.is_password {
                    let mut out = live.clone();
                    out.app_name = localize_app_name(&out.app_name, &config.language);
                    return out;
                }
            }
            if let Some((sf, sf_mon)) = &start_focus {
                let same_mon = sf_mon.left == monitor.left && sf_mon.top == monitor.top;
                if same_mon && sf.element_rect.is_some() {
                    let mut merged = sf.clone();
                    if let Some(ref live) = live_opt {
                        merged.is_password = merged.is_password || live.is_password;
                    }
                    merged.app_name = localize_app_name(&merged.app_name, &config.language);
                    return merged;
                }
            }
            if let Some(ref live) = live_opt {
                if live.element_rect.is_some() {
                    let mut out = live.clone();
                    out.app_name = localize_app_name(&out.app_name, &config.language);
                    return out;
                }
            }
            if let Some((sf, _)) = &start_focus {
                if !sf.name.is_empty() || !sf.app_name.is_empty() {
                    let mut merged = sf.clone();
                    if let Some(ref live) = live_opt {
                        if merged.window_rect.is_none() {
                            merged.window_rect = live.window_rect;
                        }
                        merged.is_password = merged.is_password || live.is_password;
                    }
                    merged.app_name = localize_app_name(&merged.app_name, &config.language);
                    return merged;
                }
            }
            let mut fallback = live_opt.unwrap_or_default();
            fallback.app_name = localize_app_name(&fallback.app_name, &config.language);
            fallback
        };

        // Prefer cached pre-commit UIA ValuePattern (captured while typing, BEFORE Enter!);
        // only read live UIA when still in the same field (`allow_live_uia == true`).
        let live_uia_value = if !is_pw && !is_paused_now {
            if allow_live_uia {
                uia.read_focused_value_if_safe().or(pre_uia_value)
            } else {
                pre_uia_value
            }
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
                ui_info.app_name = localize_app_name(&ui_info.app_name, &config.language);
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
                let click_pos = ui_info.element_rect.map(typing_focus_point);
                maybe_label_browser_address_bar(&mut ui_info, click_pos, &config.language);
                let (title, description) = Step::build_auto_text_localized(
                    &config.language,
                    StepKind::TypeText,
                    &ui_info,
                    stored.as_deref(),
                    mask,
                );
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

        // 2. Merge into the previous click step if it's on the SAME monitor & SAME app & input area!
        let cur_mon = cap_opt.as_ref().map(|c| c.monitor);
        let can_merge = last_click.as_ref().is_some_and(|lc| {
            can_merge_typing_into_click(
                lc.right_click,
                lc.x,
                lc.y,
                lc.time.elapsed(),
                &lc.ui_info,
                start_focus.as_ref(),
                cur_mon,
            )
        });

        if can_merge {
            if let Some(lc) = last_click.take() {
                let mut ui_info = lc.ui_info.clone();
                ui_info.app_name = localize_app_name(&ui_info.app_name, &config.language);
                let mut new_shot: Option<(String, u32, u32)> = None;
                let click_pos: Option<(f32, f32)>;

                if let Some(cap) = cap_opt {
                    let focused_ui = resolve_focus_ui(cap.monitor);
                    // Prefer a tight Edit/ComboBox rect from pre-commit focus over a missing or generic rect
                    if focused_ui.element_rect.is_some()
                        && (ui_info.element_rect.is_none()
                            || matches!(focused_ui.control_type.as_str(), "Edit" | "ComboBox"))
                    {
                        ui_info.element_rect = focused_ui.element_rect;
                    }
                    if !focused_ui.name.is_empty()
                        && (ui_info.name.is_empty()
                            || matches!(focused_ui.control_type.as_str(), "Edit" | "ComboBox"))
                    {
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
                    let lc_norm = (
                        ((lc.x - cap.monitor.left) as f32 / cap.monitor.width.max(1) as f32)
                            .clamp(0.0, 1.0),
                        ((lc.y - cap.monitor.top) as f32 / cap.monitor.height.max(1) as f32)
                            .clamp(0.0, 1.0),
                    );
                    click_pos = ui_info.element_rect.map(typing_focus_point).or(Some(lc_norm));
                    maybe_label_browser_address_bar(&mut ui_info, Some(lc_norm), &config.language);

                    let rel_path = format!("screenshots/step_{}_typed.png", &lc.step_id[..8]);
                    let full_path = config.project_dir.join(&rel_path);
                    if save_fast_png(&cap.image, &full_path).is_ok() {
                        new_shot = Some((rel_path, cap.image.width(), cap.image.height()));
                    }
                } else {
                    click_pos = ui_info.element_rect.map(typing_focus_point);
                    maybe_label_browser_address_bar(&mut ui_info, click_pos, &config.language);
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

        // 3. Otherwise capture a fresh typing step (e.g. Google auto-focused 'Zoek' field, or after Tab)
        if let Some(cap) = cap_opt {
            let mut ui_info = resolve_focus_ui(cap.monitor);
            ui_info.app_name = localize_app_name(&ui_info.app_name, &config.language);

            if ui_info.element_rect.is_none() {
                if let Some(ref lc) = last_click {
                    if lc.time.elapsed() < Duration::from_secs(20) {
                        ui_info.element_rect = synth_input_rect_around_click(lc.x, lc.y, cap.monitor);
                    }
                }
            }

            let click_pos = ui_info.element_rect.map(typing_focus_point);
            maybe_label_browser_address_bar(&mut ui_info, click_pos, &config.language);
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
        // Snappy 30ms tick ensures screenshots & UIA values are refreshed ~55ms AFTER keystrokes paint
        // and flushes idle typing bursts cleanly after 3.5s (with automatic same-field continuation merge).
        match raw_rx.recv_timeout(Duration::from_millis(30)) {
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
                last_drag_hover = None;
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
                    typing.cached_uia_value = None;
                    typing.last_typed = None;
                }
                if last_click.as_ref().is_some_and(|lc| lc.ui_info.is_password) {
                    typing.is_password = true;
                }
                // Inspect focused element on char #1, and retry ONCE on char #2 if focus hadn't settled yet
                // (e.g. clicking Microsoft Edge's address bar and immediately typing!)
                let need_focus_probe = typing.focus.is_none()
                    || (typing.buf.len() == 1
                        && typing
                            .focus
                            .as_ref()
                            .is_some_and(|(f, _)| f.element_rect.is_none() || f.name.is_empty()));
                if need_focus_probe {
                    let mut focused = uia.inspect_focused(mon);
                    focused.app_name = localize_app_name(&focused.app_name, &config.language);
                    if focused.is_password {
                        typing.is_password = true;
                    }
                    if typing.focus.is_none()
                        || focused.element_rect.is_some()
                        || !focused.name.is_empty()
                    {
                        typing.focus = Some((focused, mon));
                    }
                }
                if !typing.is_password {
                    typing.buf.push(ch);
                }
                let now = Instant::now();
                typing.first_key.get_or_insert(now);
                typing.last_key = Some(now);
                typing.shot_dirty = true;
                // Keep a fresh rolling pre-Enter screenshot every ~120ms during sustained typing
                let ready_after_first = typing
                    .first_key
                    .is_some_and(|t| t.elapsed() >= Duration::from_millis(65));
                let stale_shot = typing
                    .latest_shot
                    .as_ref()
                    .map_or(true, |(_, ts, _)| ts.elapsed() >= Duration::from_millis(120));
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
                if typing.has_pending()
                    || typing
                        .last_typed
                        .as_ref()
                        .is_some_and(|t| t.time.elapsed() < Duration::from_secs(10))
                {
                    typing.select_all_armed = true;
                    typing.last_key = Some(Instant::now());
                }
            }
            Ok(RawHookEvent::KeyCommit { pre_shot }) => {
                if typing.has_pending() {
                    // Use the EXACT pre-Enter screenshot frozen BEFORE Enter reached the target app!
                    // NEVER call `typing.capture_now()` or live `uia.inspect_focused()` after Enter!
                    if let Some(raw) =
                        pre_shot.and_then(|p| p.take_frame(Duration::from_millis(650)))
                    {
                        if let Ok(cap) = raw.into_captured_screen() {
                            let n = typing.buf.chars().count();
                            typing.latest_shot = Some((cap, Instant::now(), n));
                            typing.shot_dirty = false;
                        }
                    }
                    flush_typing(
                        &mut typing,
                        &mut last_click,
                        true,
                        false,
                        false, // NEVER read post-Enter UIA focus (prevents Google's 'Zoek' contaminating Edge's address bar!)
                        &uia,
                        &event_tx,
                        &config,
                    );
                }
                // Always clear stale last_click & continuation state on Enter/Tab
                last_click = None;
                last_drag_hover = None;
                typing.last_typed = None;
            }
            Ok(RawHookEvent::Shortcut {
                keys,
                pre_typing_shot,
            }) => {
                if foreground_window_pid() == my_pid {
                    continue;
                }
                if typing.has_pending() {
                    if let Some(raw) =
                        pre_typing_shot.and_then(|p| p.take_frame(Duration::from_millis(650)))
                    {
                        if let Ok(cap) = raw.into_captured_screen() {
                            let n = typing.buf.chars().count();
                            typing.latest_shot = Some((cap, Instant::now(), n));
                            typing.shot_dirty = false;
                        }
                    }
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
                    ui_info.app_name = localize_app_name(&ui_info.app_name, &config.language);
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
                            let is_explorer = is_explorer_app(&ui_info.app_name);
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
            Ok(RawHookEvent::DragHover { x, y, time }) => {
                if time.elapsed() > Duration::from_millis(220) {
                    continue;
                }
                if window_pid_at(x, y) == my_pid {
                    continue;
                }
                let Some(prev_ref) = last_click.as_ref() else {
                    continue;
                };
                if prev_ref.right_click {
                    continue;
                }
                let dx = (x - prev_ref.x) as f64;
                let dy = (y - prev_ref.y) as f64;
                if dx * dx + dy * dy < 52.0 * 52.0 {
                    continue;
                }
                let hover_mon = crate::capture::screen::get_monitor_rect_at(x, y);
                let mut hover_ui = uia.inspect_at(x, y, hover_mon);
                hover_ui.app_name = localize_app_name(&hover_ui.app_name, &config.language);
                last_drag_hover = Some((x, y, time, hover_mon, hover_ui));
            }
            Ok(RawHookEvent::MouseUp {
                x,
                y,
                time,
                pre_drop_shot,
                pre_drop_win,
                pre_drop_ui,
            }) => {
                let hover_snap = last_drag_hover.take();
                if window_pid_at(x, y) == my_pid {
                    continue;
                }
                let Some(prev_ref) = last_click.as_ref() else {
                    continue;
                };
                let dt = time.saturating_duration_since(prev_ref.time);
                let pre_drop_raw =
                    pre_drop_shot.and_then(|p| p.take_frame(Duration::from_millis(650)));
                let dst_mon = pre_drop_raw
                    .as_ref()
                    .map(|f| f.monitor)
                    .unwrap_or_else(|| crate::capture::screen::get_monitor_rect_at(x, y));

                // Fast pre-filter before calling UIA inspect_at on drop target
                let dx = (x - prev_ref.x) as f64;
                let dy = (y - prev_ref.y) as f64;
                let dist = (dx * dx + dy * dy).sqrt();
                let min_dist = (dst_mon.width.max(1) as f64 * 0.032).clamp(55.0, 88.0);
                if prev_ref.right_click
                    || dist < min_dist
                    || dt < Duration::from_millis(115)
                    || dt > Duration::from_secs(25)
                {
                    continue;
                }

                // Prefer the EXACT pre-drop UIA target captured BEFORE WM_LBUTTONUP delivered the drop,
                // refined with pre-drop DragHover if hover captured a more specific item within 32px!
                let fresh_hover = hover_snap.and_then(|(hx, hy, ht, _hmon, hui)| {
                    if time.saturating_duration_since(ht) <= Duration::from_millis(500)
                        && (x - hx).abs() <= 32
                        && (y - hy).abs() <= 32
                        && (!hui.name.is_empty()
                            || is_explorer_app(&hui.app_name)
                            || hui.window_title.eq_ignore_ascii_case("Program Manager"))
                    {
                        Some(hui)
                    } else {
                        None
                    }
                });
                let mut target_ui = if let Some(pui) = pre_drop_ui {
                    let pui_generic = pui.name.trim().is_empty()
                        || is_generic_drop_container_name(&pui.name);
                    if pui_generic {
                        if let Some(hui) = fresh_hover.filter(|h| {
                            !h.name.trim().is_empty() && !is_generic_drop_container_name(&h.name)
                        }) {
                            hui
                        } else {
                            pui
                        }
                    } else {
                        pui
                    }
                } else if let Some(hui) = fresh_hover {
                    hui
                } else {
                    resolve_click_target(
                        None,
                        pre_drop_win.as_ref(),
                        root_hwnd_at(x, y),
                        || uia.inspect_at(x, y, dst_mon),
                        &config.language,
                    )
                };
                target_ui.app_name = localize_app_name(&target_ui.app_name, &config.language);

                let Some(decision) = evaluate_drag_drop(
                    prev_ref.right_click,
                    prev_ref.x,
                    prev_ref.y,
                    prev_ref.monitor,
                    &prev_ref.ui_info,
                    x,
                    y,
                    dst_mon,
                    &target_ui,
                    dt,
                    &config.language,
                ) else {
                    continue;
                };

                let prev = last_click.take().unwrap();
                last_active_monitor = Some(dst_mon);

                // Prefer the EXACT pre-drop screenshot frozen BEFORE WM_LBUTTONUP delivered the drop
                // (so the dragged file is STILL at start_pos AND Explorer's drop target is highlighted!).
                // If pre_drop_shot timed out on a same-window drag, keep `prev`'s original pre-drop shot
                // so the dragged file NEVER disappears from the screenshot!
                let new_shot = if let Some(raw) = pre_drop_raw {
                    if let Ok(dst_cap) = raw.into_captured_screen() {
                        let rel_path = format!("screenshots/step_{}_drag.png", &prev.step_id[..8]);
                        let full_path = config.project_dir.join(&rel_path);
                        if save_fast_png(&dst_cap.image, &full_path).is_ok() {
                            Some((rel_path, dst_cap.image.width(), dst_cap.image.height()))
                        } else {
                            None
                        }
                    } else {
                        None
                    }
                } else if decision.same_window {
                    None
                } else if let Ok(dst_cap) = capture_monitor_at(x, y) {
                    let rel_path = format!("screenshots/step_{}_drag.png", &prev.step_id[..8]);
                    let full_path = config.project_dir.join(&rel_path);
                    if save_fast_png(&dst_cap.image, &full_path).is_ok() {
                        Some((rel_path, dst_cap.image.width(), dst_cap.image.height()))
                    } else {
                        None
                    }
                } else {
                    None
                };

                let _ = event_tx.send(RecorderEvent::UpgradeLastToDragDrop {
                    step_id: prev.step_id,
                    title: decision.title,
                    description: decision.description,
                    screenshot_file: new_shot.as_ref().map(|(p, _, _)| p.clone()),
                    image_width: new_shot.as_ref().map(|(_, w, _)| *w),
                    image_height: new_shot.as_ref().map(|(_, _, h)| *h),
                    click_pos: decision.start_pos,
                    drag_to_pos: decision.end_pos,
                    crop_mode: decision.crop_mode,
                    zoom_level: 1.0,
                });
            }
            Ok(RawHookEvent::MouseDown {
                x,
                y,
                right_click,
                time,
                pre_shot,
                pre_win,
                pre_ui,
            }) => {
                last_drag_hover = None;
                // Ignore clicks on Guideslide itself!
                if pre_win.as_ref().is_some_and(|pw| pw.pid == my_pid)
                    || (pre_win.is_none() && window_pid_at(x, y) == my_pid)
                {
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

                // Await the already-frozen pre-click frame (Stage 2 CPU readback finishes off the hook
                // thread so 4K captures NEVER time out and lose an open right-click context menu!)
                let pre_cap_opt = pre_shot
                    .and_then(|p| p.take_frame(Duration::from_millis(650)))
                    .and_then(|raw| raw.into_captured_screen().ok());

                // Flush any pending typed text BEFORE recording the new click — using the frozen
                // pre-click screenshot so fast typists clicking a submit button NEVER get an empty box!
                if typing.has_pending() {
                    if (typing.shot_dirty || typing.latest_shot.is_none())
                        && !HOOK_PAUSED.load(Ordering::SeqCst)
                    {
                        if let Some(ref pre_cap) = pre_cap_opt {
                            let n = typing.buf.chars().count();
                            typing.latest_shot = Some((
                                CapturedScreen {
                                    image: pre_cap.image.clone(),
                                    monitor: pre_cap.monitor,
                                },
                                Instant::now(),
                                n,
                            ));
                            typing.shot_dirty = false;
                        }
                    }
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

                // Use pre-click framebuffer (instant!) or fall back to live monitor capture
                let cap = match pre_cap_opt {
                    Some(c) => c,
                    None => match capture_monitor_at(x, y) {
                        Ok(c) => c,
                        Err(e) => {
                            let _ = event_tx.send(RecorderEvent::StatusMessage(format!(
                                "Screenshot fout: {e}"
                            )));
                            continue;
                        }
                    },
                };
                last_active_monitor = Some(cap.monitor);

                let nx = ((x - cap.monitor.left) as f32 / cap.monitor.width as f32).clamp(0.0, 1.0);
                let ny = ((y - cap.monitor.top) as f32 / cap.monitor.height as f32).clamp(0.0, 1.0);
                let fp = frame_fingerprint(&cap.image);

                // Suppress accidental duplicate Windows taskbar taps while an app is still launching!
                if !right_click && ny > 0.92 {
                    if let Some(ref prev) = last_click {
                        let dt = time.saturating_duration_since(prev.time);
                        if !prev.right_click
                            && dt < Duration::from_millis(1600)
                            && (x - prev.x).abs() <= 14
                            && (y - prev.y).abs() <= 14
                            && frames_nearly_identical(&prev.fp, &fp)
                        {
                            continue;
                        }
                    }
                }

                let mut ui_info = resolve_click_target(
                    pre_ui,
                    pre_win.as_ref(),
                    root_hwnd_at(x, y),
                    || uia.inspect_at(x, y, cap.monitor),
                    &config.language,
                );

                // Fast local Windows OCR fallback (~25ms) ONLY when UIA returned empty/Document/Pane,
                // NOT on titlebar caption buttons, NOT in Explorer, and STRICTLY clipped to `window_rect`!
                if ui_info.name.is_empty()
                    && !ui_info.is_password
                    && !is_explorer_app(&ui_info.app_name)
                    && pre_win.as_ref().is_none_or(|pw| pw.caption_button.is_none())
                {
                    if let Some((ocr_lbl, ocr_rect)) = crate::local_ocr::quick_ocr_label_at(
                        &cap.image,
                        nx,
                        ny,
                        ui_info.window_rect,
                    ) {
                        ui_info.name = ocr_lbl;
                        if ui_info.element_rect.is_none() {
                            ui_info.element_rect = ocr_rect;
                        }
                        if matches!(ui_info.control_type.as_str(), "Document" | "Pane" | "Window" | "") {
                            ui_info.control_type.clear();
                        }
                    }
                }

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
                    let in_explorer = is_explorer_app(&ui_info.app_name)
                        || last_click.as_ref().is_some_and(|lc| {
                            lc.time.elapsed() < Duration::from_secs(15)
                                && is_explorer_app(&lc.ui_info.app_name)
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
                    fp,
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
                        reset_hook_modifiers();
                        reset_hook_gesture_state();
                    }
                    if cur_elev != last_elevated_app {
                        last_elevated_app = cur_elev.clone();
                        let _ = event_tx.send(RecorderEvent::ElevatedWindowChanged(cur_elev));
                    }
                }
                // Wait >=55ms after the most recent keystroke before snapping & caching UIA value
                // so the target app has painted the characters AND we capture focus/value BEFORE Enter!
                if typing.shot_dirty
                    && typing.has_pending()
                    && typing
                        .last_key
                        .is_some_and(|t| t.elapsed() >= Duration::from_millis(55))
                {
                    typing.capture_now();
                    if !typing.is_password {
                        if let Some(uv) = uia.read_focused_value_if_safe() {
                            typing.cached_uia_value = Some(uv);
                        }
                        if typing
                            .focus
                            .as_ref()
                            .is_some_and(|(f, _)| f.element_rect.is_none() || f.name.is_empty())
                        {
                            let mon = foreground_monitor_rect();
                            let mut focused = uia.inspect_focused(mon);
                            focused.app_name =
                                localize_app_name(&focused.app_name, &config.language);
                            if focused.is_password {
                                typing.is_password = true;
                            }
                            if focused.element_rect.is_some() || !focused.name.is_empty() {
                                typing.focus = Some((focused, mon));
                            }
                        }
                    }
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
        CallNextHookEx, MSLLHOOKSTRUCT, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEMOVE, WM_RBUTTONDOWN,
    };

    if n_code >= 0 && !HOOK_PAUSED.load(Ordering::Relaxed) {
        let msg = w_param.0 as u32;
        if msg == WM_MOUSEMOVE {
            // Fast-path: 1 atomic load (~1ns) when mouse button is not held down!
            if HOOK_LBUTTON_DOWN.load(Ordering::Relaxed) {
                let info = &*(l_param.0 as *const MSLLHOOKSTRUCT);
                let x = info.pt.x;
                let y = info.pt.y;
                let dx = (x - HOOK_LBUTTON_X.load(Ordering::Relaxed)) as i64;
                let dy = (y - HOOK_LBUTTON_Y.load(Ordering::Relaxed)) as i64;
                if dx * dx + dy * dy >= 52 * 52 {
                    let now_ms = hook_now_ms();
                    let last_ms = HOOK_LAST_DRAG_HOVER_MS.load(Ordering::Relaxed);
                    if now_ms.saturating_sub(last_ms) >= 100 {
                        HOOK_LAST_DRAG_HOVER_MS.store(now_ms, Ordering::Relaxed);
                        send_hook_event(RawHookEvent::DragHover {
                            x,
                            y,
                            time: Instant::now(),
                        });
                    }
                }
            }
        } else if msg == WM_LBUTTONDOWN || msg == WM_RBUTTONDOWN {
            let info = &*(l_param.0 as *const MSLLHOOKSTRUCT);
            let x = info.pt.x;
            let y = info.pt.y;
            let my_pid = HOOK_MY_PID.load(Ordering::Relaxed);
            if my_pid == 0 || window_pid_at(x, y) != my_pid {
                let now_ms = hook_now_ms();
                if msg == WM_LBUTTONDOWN {
                    HOOK_LBUTTON_X.store(x, Ordering::Relaxed);
                    HOOK_LBUTTON_Y.store(y, Ordering::Relaxed);
                    HOOK_LBUTTON_MS.store(now_ms, Ordering::Relaxed);
                    HOOK_LBUTTON_DOWN.store(true, Ordering::SeqCst);
                } else {
                    HOOK_LBUTTON_DOWN.store(false, Ordering::SeqCst);
                }
                let was_typing = HOOK_TYPING_ACTIVE.swap(false, Ordering::SeqCst);
                let since_last_key = now_ms.saturating_sub(HOOK_LAST_KEY_MS.load(Ordering::Relaxed));
                let settle_ms = if was_typing && since_last_key < 25 {
                    (25 - since_last_key).min(20)
                } else {
                    0
                };
                // Stage 1: Freeze exact pre-click DWM framebuffer (DXGI ~1-4ms / reusable GDI CAPTUREBLT)
                // AND pre-click UIA/window identity IN PARALLEL BEFORE CallNextHookEx closes context menus!
                // Stage 2 (33MB 4K CPU readback) finishes completely off the hook thread into `PendingFrame`.
                let (pre_shot, pre_win, pre_ui) =
                    capture_pre_commit_parallel(x, y, settle_ms, Duration::from_millis(160));
                send_hook_event(RawHookEvent::MouseDown {
                    x,
                    y,
                    right_click: msg == WM_RBUTTONDOWN,
                    time: Instant::now(),
                    pre_shot,
                    pre_win,
                    pre_ui,
                });
            }
        } else if msg == WM_LBUTTONUP {
            let info = &*(l_param.0 as *const MSLLHOOKSTRUCT);
            let x = info.pt.x;
            let y = info.pt.y;
            let was_down = HOOK_LBUTTON_DOWN.swap(false, Ordering::SeqCst);
            let mut pre_drop_shot = None;
            let mut pre_drop_win = None;
            let mut pre_drop_ui = None;
            if was_down {
                let dx = (x - HOOK_LBUTTON_X.load(Ordering::Relaxed)) as i64;
                let dy = (y - HOOK_LBUTTON_Y.load(Ordering::Relaxed)) as i64;
                let dt_ms = hook_now_ms().saturating_sub(HOOK_LBUTTON_MS.load(Ordering::Relaxed));
                let my_pid = HOOK_MY_PID.load(Ordering::Relaxed);
                // ONLY trigger pre-drop capture on real drags (>=52px, >=115ms) — 0.00ms on normal clicks!
                if dx * dx + dy * dy >= 52 * 52
                    && (115..=25_000).contains(&dt_ms)
                    && (my_pid == 0 || window_pid_at(x, y) != my_pid)
                {
                    // Freeze framebuffer AND inspect drop target IN PARALLEL BEFORE WM_LBUTTONUP completes!
                    let (shot, win, ui) =
                        capture_pre_commit_parallel(x, y, 0, Duration::from_millis(160));
                    pre_drop_shot = shot;
                    pre_drop_win = win;
                    pre_drop_ui = ui;
                }
            }
            send_hook_event(RawHookEvent::MouseUp {
                x,
                y,
                time: Instant::now(),
                pre_drop_shot,
                pre_drop_win,
                pre_drop_ui,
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
            let fg_hwnd = GetForegroundWindow();
            let mut fg_pid = 0u32;
            let fg_tid = GetWindowThreadProcessId(fg_hwnd, Some(&mut fg_pid));
            let fg_hkl = GetKeyboardLayout(fg_tid);
            let is_own_window = fg_pid != 0 && fg_pid == HOOK_MY_PID.load(Ordering::Relaxed);

            if vk == VK_BACK.0 {
                LAST_DEAD_KEY.store(0, Ordering::Relaxed);
                if !is_own_window {
                    HOOK_LAST_KEY_MS.store(hook_now_ms(), Ordering::Relaxed);
                }
                if ctrl && !alt {
                    send_hook_event(RawHookEvent::KeyCtrlBackspace);
                } else {
                    send_hook_event(RawHookEvent::KeyBackspace);
                }
            } else if vk == VK_DELETE.0 && !ctrl && !alt {
                LAST_DEAD_KEY.store(0, Ordering::Relaxed);
                if !is_own_window {
                    HOOK_LAST_KEY_MS.store(hook_now_ms(), Ordering::Relaxed);
                }
                send_hook_event(RawHookEvent::KeyDelete);
            } else if ctrl && !alt && !shift && vk == 0x41 {
                // Ctrl+A: select-all inside active typing field (never splits typing into bogus Ctrl+A slide!)
                LAST_DEAD_KEY.store(0, Ordering::Relaxed);
                send_hook_event(RawHookEvent::KeySelectAll);
            } else if (vk == VK_RETURN.0 || vk == VK_TAB.0) && !ctrl && !alt {
                LAST_DEAD_KEY.store(0, Ordering::Relaxed);
                // CRITICAL: If user was typing, freeze the exact pre-Enter framebuffer BEFORE CallNextHookEx
                // delivers Enter to Microsoft Edge / Google! Guarantees 'google' / 'github' is 100% painted
                // inside the input box BEFORE navigation starts (~10-35ms total, 8x under 300ms hook limit!).
                let pre_shot = if !is_own_window && HOOK_TYPING_ACTIVE.swap(false, Ordering::SeqCst)
                {
                    let since_last = hook_now_ms().saturating_sub(HOOK_LAST_KEY_MS.load(Ordering::Relaxed));
                    let settle_ms = if since_last < 28 {
                        (28 - since_last).min(24)
                    } else {
                        0
                    };
                    capture_pre_commit(
                        GateTarget::Foreground,
                        settle_ms,
                        Duration::from_millis(160),
                    )
                } else {
                    None
                };
                send_hook_event(RawHookEvent::KeyCommit { pre_shot });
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
                            if !is_own_window {
                                HOOK_TYPING_ACTIVE.store(true, Ordering::Relaxed);
                                HOOK_LAST_KEY_MS.store(hook_now_ms(), Ordering::Relaxed);
                            }
                            send_hook_event(RawHookEvent::KeyChar(ch));
                            produced_char = true;
                        }
                    }
                }
                // Fall back to shortcut capture for non-character Ctrl+Alt combos (e.g. Ctrl+Alt+V Paste Special)
                if !produced_char && HOOK_CAPTURE_SHORTCUTS.load(Ordering::Relaxed) {
                    if let Some(key_name) = vk_to_shortcut_name(vk) {
                        let pre_typing_shot =
                            if !is_own_window && HOOK_TYPING_ACTIVE.swap(false, Ordering::SeqCst) {
                                capture_pre_commit(
                                    GateTarget::Foreground,
                                    0,
                                    Duration::from_millis(65),
                                )
                            } else {
                                None
                            };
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
                        send_hook_event(RawHookEvent::Shortcut {
                            keys: parts.join(" + "),
                            pre_typing_shot,
                        });
                    }
                }
            } else if (ctrl || alt) && !is_modifier_vk(vk) {
                LAST_DEAD_KEY.store(0, Ordering::Relaxed);
                if HOOK_CAPTURE_SHORTCUTS.load(Ordering::Relaxed) {
                    if let Some(key_name) = vk_to_shortcut_name(vk) {
                        let pre_typing_shot =
                            if !is_own_window && HOOK_TYPING_ACTIVE.swap(false, Ordering::SeqCst) {
                                capture_pre_commit(
                                    GateTarget::Foreground,
                                    0,
                                    Duration::from_millis(65),
                                )
                            } else {
                                None
                            };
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
                        send_hook_event(RawHookEvent::Shortcut {
                            keys: parts.join(" + "),
                            pre_typing_shot,
                        });
                    }
                }
            } else if vk >= VK_F1.0 && vk <= VK_F12.0 && HOOK_CAPTURE_SHORTCUTS.load(Ordering::Relaxed)
            {
                LAST_DEAD_KEY.store(0, Ordering::Relaxed);
                if let Some(name) = vk_to_shortcut_name(vk) {
                    let pre_typing_shot =
                        if !is_own_window && HOOK_TYPING_ACTIVE.swap(false, Ordering::SeqCst) {
                            capture_pre_commit(
                                GateTarget::Foreground,
                                0,
                                Duration::from_millis(65),
                            )
                        } else {
                            None
                        };
                    send_hook_event(RawHookEvent::Shortcut {
                        keys: name.to_string(),
                        pre_typing_shot,
                    });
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
                            if !is_own_window {
                                HOOK_TYPING_ACTIVE.store(true, Ordering::Relaxed);
                                HOOK_LAST_KEY_MS.store(hook_now_ms(), Ordering::Relaxed);
                            }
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
                            if !is_own_window {
                                HOOK_TYPING_ACTIVE.store(true, Ordering::Relaxed);
                                HOOK_LAST_KEY_MS.store(hook_now_ms(), Ordering::Relaxed);
                            }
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

#[derive(Debug, Clone, PartialEq, Eq)]
enum ClipboardContent {
    Files {
        item_label: String,
        is_folder: bool,
        parent_folder: String,
    },
    Text(String),
    None,
}

/// Pure, unit-testable `CF_HDROP` file/folder path summarizer.
/// Inspects real filesystem metadata (`Path::is_dir()`) on the first path when `total_count == 1`.
fn parse_hdrop_paths(first_path: &str, total_count: u32) -> ClipboardContent {
    use std::path::Path;
    if total_count == 0 || first_path.trim().is_empty() {
        return ClipboardContent::None;
    }
    let p = Path::new(first_path.trim());
    let first_name = p
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or(first_path.trim())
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
        .trim_end_matches(['\\', '/'])
        .to_string();
    let item_label = if total_count == 1 {
        crate::model::truncate_str(&first_name, 80)
    } else {
        crate::model::truncate_str(&format!("{total_count} items ({first_name}, …)"), 80)
    };
    ClipboardContent::Files {
        item_label,
        is_folder: is_folder && total_count == 1,
        parent_folder,
    }
}

/// Safely reads either copied files/folders (`CF_HDROP` via `DragQueryFileW`) OR plain UTF-16 text
/// (`CF_UNICODETEXT`) from the Windows clipboard, strictly respecting Windows password-manager
/// privacy markers (`ExcludeClipboardContentFromMonitorProcessing`, `CanIncludeInClipboardHistory`,
/// `Clipboard Viewer Ignore`).
#[cfg(windows)]
fn read_clipboard_content() -> ClipboardContent {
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
                                return parse_hdrop_paths(&first_str, count);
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

    fn mon_1080() -> MonitorRect {
        MonitorRect {
            left: 0,
            top: 0,
            width: 1920,
            height: 1080,
        }
    }

    fn mk_ui(
        name: &str,
        ctrl: &str,
        app: &str,
        win_title: &str,
        wr: Option<NormRect>,
    ) -> UiElementInfo {
        UiElementInfo {
            name: name.to_string(),
            control_type: ctrl.to_string(),
            app_name: app.to_string(),
            window_title: win_title.to_string(),
            is_password: false,
            element_rect: None,
            window_rect: wr,
        }
    }

    #[test]
    fn edge_address_bar_click_plus_google_merges_and_labels_address_bar() {
        let mon = mon_1080();
        let edge_wr = Some(NormRect::new(0.0, 0.0, 1.0, 0.96));
        let mut click_ui = mk_ui("", "Pane", "Microsoft Edge", "New Tab - Microsoft Edge", edge_wr);
        let mut focus_ui = mk_ui(
            "Address and search bar",
            "Edit",
            "Microsoft Edge",
            "New Tab - Microsoft Edge",
            edge_wr,
        );
        focus_ui.element_rect = Some(NormRect::new(0.14, 0.045, 0.60, 0.032));

        assert!(
            can_merge_typing_into_click(
                false,
                920,
                62,
                Duration::from_millis(650),
                &click_ui,
                Some(&(focus_ui.clone(), mon)),
                Some(mon),
            ),
            "Clicking Edge address bar + typing 'google' MUST merge into one TypeText step!"
        );

        maybe_label_browser_address_bar(&mut click_ui, Some((0.48, 0.058)), "en");
        assert_eq!(click_ui.name, "Address bar");

        let mut nl_ui = focus_ui.clone();
        maybe_label_browser_address_bar(&mut nl_ui, None, "nl");
        assert_eq!(nl_ui.name, "Adresbalk");

        let mut ocr_placeholder_ui = mk_ui(
            "Search or enter web address",
            "",
            "Microsoft Edge",
            "New Tab - Microsoft Edge",
            edge_wr,
        );
        maybe_label_browser_address_bar(&mut ocr_placeholder_ui, Some((0.40, 0.055)), "en");
        assert_eq!(
            ocr_placeholder_ui.name, "Address bar",
            "OCR placeholder text from empty Edge address bar must normalize to 'Address bar'"
        );

        // Non-address-bar search box in the middle of the page must NEVER be renamed to Address bar!
        let mut google_box = mk_ui("Zoek", "ComboBox", "Microsoft Edge", "Google - Microsoft Edge", edge_wr);
        google_box.element_rect = Some(NormRect::new(0.32, 0.44, 0.36, 0.05));
        maybe_label_browser_address_bar(&mut google_box, None, "en");
        assert_eq!(google_box.name, "Zoek");
    }

    #[test]
    fn typing_after_nav_hyperlink_does_not_merge_unless_inside_focused_input() {
        let mon = mon_1080();
        let edge_wr = Some(NormRect::new(0.0, 0.0, 1.0, 0.96));
        let link_ui = mk_ui("Sign in", "Hyperlink", "Microsoft Edge", "GitHub - Microsoft Edge", edge_wr);
        let mut focus_ui = mk_ui("Username", "Edit", "Microsoft Edge", "GitHub - Microsoft Edge", edge_wr);
        focus_ui.element_rect = Some(NormRect::new(0.38, 0.42, 0.24, 0.04));

        // Clicking a hyperlink at top-right (x=1750, y=50) does NOT merge with Username field at center
        assert!(!can_merge_typing_into_click(
            false,
            1750,
            50,
            Duration::from_millis(800),
            &link_ui,
            Some(&(focus_ui.clone(), mon)),
            Some(mon),
        ));

        // Clicking directly inside a wrapper reported as Button over the focused input DOES merge
        let btn_wrap = mk_ui("", "Button", "Microsoft Edge", "GitHub - Microsoft Edge", edge_wr);
        assert!(can_merge_typing_into_click(
            false,
            900,
            470,
            Duration::from_millis(400),
            &btn_wrap,
            Some(&(focus_ui.clone(), mon)),
            Some(mon),
        ));

        // Right-click or cross-app click NEVER merges
        assert!(!can_merge_typing_into_click(
            true,
            900,
            470,
            Duration::from_millis(300),
            &btn_wrap,
            Some(&(focus_ui.clone(), mon)),
            Some(mon),
        ));
        let other_app = mk_ui("Search", "Edit", "File Explorer", "Downloads", None);
        assert!(!can_merge_typing_into_click(
            false,
            900,
            470,
            Duration::from_millis(300),
            &other_app,
            Some(&(focus_ui, mon)),
            Some(mon),
        ));
    }

    #[test]
    fn drag_drop_explorer_file_to_pinned_sidebar_documents_is_clean_and_active_window() {
        let mon = mon_1080();
        let wr = Some(NormRect::new(0.10, 0.10, 0.72, 0.72));
        let src = mk_ui(
            "GuideSlide-Setup-0.7.1.exe",
            "ListItem",
            "File Explorer",
            "Downloads - File Explorer",
            wr,
        );
        let dst = mk_ui(
            "Documents (pinned)",
            "TreeItem",
            "File Explorer",
            "Downloads - File Explorer",
            wr,
        );
        let d = evaluate_drag_drop(
            false,
            920,
            420,
            mon,
            &src,
            310,
            350,
            mon,
            &dst,
            Duration::from_millis(900),
            "en",
        )
        .expect("Dragging file to sidebar Documents MUST be accepted");

        assert_eq!(d.from_loc, "Downloads");
        assert_eq!(d.to_loc, "Documents", "Must strip '(pinned)' AND never append '(Downloads)'!");
        assert_eq!(d.crop_mode, CropMode::ActiveWindow);
        assert!(d.same_window);
        assert_eq!(d.title, "Drag 'GuideSlide-Setup-0.7.1.exe' to 'Documents'");
        assert_eq!(
            d.description,
            "Drag 'GuideSlide-Setup-0.7.1.exe' from 'Downloads' to 'Documents' in File Explorer."
        );
        assert!(d.start_pos.is_some() && d.end_pos.is_some());
    }

    #[test]
    fn drag_drop_cross_window_folder_to_items_view_and_desktop_and_browser_upload() {
        let mon = mon_1080();
        let wr_left = Some(NormRect::new(0.02, 0.08, 0.46, 0.80));
        let wr_right = Some(NormRect::new(0.50, 0.08, 0.48, 0.80));

        // 1. Cross-window Explorer folder drag onto empty Items View in second window
        let src_folder = mk_ui("goy-android-2.8.0", "ListItem", "File Explorer", "Downloads - File Explorer", wr_left);
        let dst_empty = mk_ui("Items View", "List", "File Explorer", "Documents - File Explorer", wr_right);
        let d1 = evaluate_drag_drop(
            false, 400, 380, mon, &src_folder, 1300, 420, mon, &dst_empty, Duration::from_millis(750), "en",
        )
        .expect("Cross-window drag onto Items View must resolve target folder from window title");
        assert_eq!(d1.from_loc, "Downloads");
        assert_eq!(d1.to_loc, "Documents");
        assert_eq!(d1.crop_mode, CropMode::FullScreen);
        assert!(!d1.same_window);

        // 2. Drag Explorer folder onto Windows Desktop (Program Manager) in Dutch
        let dst_desktop = mk_ui("FolderView", "List", "Windows Verkenner", "Program Manager", None);
        let d2 = evaluate_drag_drop(
            false, 400, 380, mon, &src_folder, 1650, 620, mon, &dst_desktop, Duration::from_millis(820), "nl",
        )
        .expect("Drag onto Desktop must succeed");
        assert_eq!(d2.to_loc, "Bureaublad");
        assert_eq!(d2.crop_mode, CropMode::FullScreen);
        assert!(d2.description.contains("vanuit 'Downloads' naar 'Bureaublad'"));

        // 3. Drag file from ZIP archive into Projecten folder
        let src_zip = mk_ui("factuur.pdf", "ListItem", "Windows Verkenner", "archief.zip - Windows Verkenner", wr_left);
        let dst_proj = mk_ui("Items View", "List", "Windows Verkenner", "Projecten - Windows Verkenner", wr_right);
        let d3 = evaluate_drag_drop(
            false, 350, 320, mon, &src_zip, 1280, 410, mon, &dst_proj, Duration::from_millis(650), "nl",
        )
        .expect("Drag from ZIP to folder must succeed");
        assert_eq!(d3.from_loc, "archief.zip");
        assert_eq!(d3.to_loc, "Projecten");

        // 4. Drag file from Explorer into Microsoft Edge upload dropzone
        let dst_edge = mk_ui("Drop files here", "Group", "Microsoft Edge", "Upload - Microsoft Edge", wr_right);
        let d4 = evaluate_drag_drop(
            false, 350, 320, mon, &src_zip, 1380, 500, mon, &dst_edge, Duration::from_millis(1100), "en",
        )
        .expect("Drag from Explorer to Edge upload zone must succeed");
        assert_eq!(d4.from_loc, "archief.zip");
        assert_eq!(d4.to_loc, "Drop files here (Upload)");
        assert_eq!(d4.crop_mode, CropMode::FullScreen);

        // 5. Drag file onto a subfolder in the SAME Downloads window -> ACCEPTED + ActiveWindow!
        let dst_sub = mk_ui("Archive", "ListItem", "File Explorer", "Downloads - File Explorer", wr_left);
        let d5 = evaluate_drag_drop(
            false, 350, 320, mon, &src_folder, 350, 520, mon, &dst_sub, Duration::from_millis(600), "en",
        )
        .expect("Drag onto subfolder in same folder must succeed");
        assert_eq!(d5.to_loc, "Archive");
        assert_eq!(d5.crop_mode, CropMode::ActiveWindow);
        assert!(d5.same_window);

        // 6. Drag file onto a .zip archive in the SAME folder -> ACCEPTED!
        let dst_zip = mk_ui("bundle.zip", "ListItem", "File Explorer", "Downloads - File Explorer", wr_left);
        assert!(evaluate_drag_drop(
            false, 350, 320, mon, &src_folder, 350, 520, mon, &dst_zip, Duration::from_millis(600), "en",
        ).is_some());
    }

    #[test]
    fn drag_drop_strictly_rejects_all_11_false_positive_categories() {
        let mon = mon_1080();
        let wr = Some(NormRect::new(0.10, 0.10, 0.72, 0.72));
        let file = mk_ui("report.pdf", "ListItem", "File Explorer", "Downloads - File Explorer", wr);
        let docs = mk_ui("Documents", "TreeItem", "File Explorer", "Downloads - File Explorer", wr);

        // 1. Marquee selection starting on 'Items View' (exact STAP 11 bug!)
        let marquee_src = mk_ui("Items View", "List", "File Explorer", "Downloads - File Explorer", wr);
        assert!(evaluate_drag_drop(false, 800, 500, mon, &marquee_src, 600, 300, mon, &file, Duration::from_millis(500), "en").is_none());

        // 2. Dropping onto empty 'Items View' in the SAME folder
        assert!(evaluate_drag_drop(false, 800, 320, mon, &file, 800, 620, mon, &marquee_src, Duration::from_millis(500), "en").is_none());

        // 3. Dropping onto a regular non-folder document file (.apk / .pdf / .docx) in the SAME folder
        let other_pdf = mk_ui("invoice.pdf", "ListItem", "File Explorer", "Downloads - File Explorer", wr);
        assert!(evaluate_drag_drop(false, 800, 320, mon, &file, 800, 520, mon, &other_pdf, Duration::from_millis(500), "en").is_none());
        let other_apk = mk_ui("Goy-2.8.0.apk", "ListItem", "File Explorer", "Downloads - File Explorer", wr);
        assert!(evaluate_drag_drop(false, 800, 320, mon, &file, 800, 520, mon, &other_apk, Duration::from_millis(500), "en").is_none());

        // 4. Tiny accidental jitter (<55..88px)
        assert!(evaluate_drag_drop(false, 800, 320, mon, &file, 830, 330, mon, &docs, Duration::from_millis(500), "en").is_none());

        // 5. Too fast accidental flick (<115ms)
        assert!(evaluate_drag_drop(false, 800, 320, mon, &file, 300, 350, mon, &docs, Duration::from_millis(60), "en").is_none());

        // 6. Right-click drag
        assert!(evaluate_drag_drop(true, 800, 320, mon, &file, 300, 350, mon, &docs, Duration::from_millis(500), "en").is_none());

        // 7. Window titlebar drag (moving a window by top 30px!)
        let tb = mk_ui("Downloads", "Text", "File Explorer", "Downloads - File Explorer", wr);
        assert!(evaluate_drag_drop(false, 600, 120, mon, &tb, 950, 220, mon, &tb, Duration::from_millis(500), "en").is_none());

        // 8. Scrollbar thumb drag
        let thumb = mk_ui("Position", "Thumb", "Microsoft Edge", "GitHub - Microsoft Edge", wr);
        assert!(evaluate_drag_drop(false, 1550, 300, mon, &thumb, 1550, 700, mon, &thumb, Duration::from_millis(600), "en").is_none());

        // 9. Text highlight drag inside browser Document or Notepad Edit
        let edge_doc = mk_ui("GitHub", "Document", "Microsoft Edge", "GitHub - Microsoft Edge", wr);
        assert!(evaluate_drag_drop(false, 600, 400, mon, &edge_doc, 980, 400, mon, &edge_doc, Duration::from_millis(500), "en").is_none());
        let notepad_edit = mk_ui("Text Editor", "Edit", "Notepad", "notes.txt - Notepad", wr);
        assert!(evaluate_drag_drop(false, 400, 300, mon, &notepad_edit, 850, 300, mon, &notepad_edit, Duration::from_millis(500), "en").is_none());

        // 10. Dragging an item onto ITSELF in the same window
        assert!(evaluate_drag_drop(false, 800, 320, mon, &file, 940, 320, mon, &file, Duration::from_millis(500), "en").is_none());

        // 11. Stale abandoned drag (>25s)
        assert!(evaluate_drag_drop(false, 800, 320, mon, &file, 300, 350, mon, &docs, Duration::from_secs(30), "en").is_none());
    }

    #[test]
    fn drag_drop_cross_monitor_keeps_target_and_uses_fullscreen() {
        let mon1 = mon_1080();
        let mon2 = MonitorRect {
            left: 1920,
            top: 0,
            width: 1920,
            height: 1080,
        };
        let src = mk_ui("ArchiveFolder", "ListItem", "File Explorer", "Downloads - File Explorer", None);
        let dst = mk_ui("Items View", "List", "File Explorer", "Backups - File Explorer", None);
        let d = evaluate_drag_drop(
            false,
            600,
            400,
            mon1,
            &src,
            2400,
            540,
            mon2,
            &dst,
            Duration::from_millis(1200),
            "en",
        )
        .expect("Cross-monitor drag must succeed");
        assert_eq!(d.from_loc, "Downloads");
        assert_eq!(d.to_loc, "Backups");
        assert_eq!(d.crop_mode, CropMode::FullScreen);
        assert!(!d.same_window);
        assert!(d.start_pos.is_some());
        assert!(d.end_pos.is_none(), "Cross-monitor drag cannot draw single-monitor arrow across two monitors");
    }

    #[test]
    fn frame_fingerprint_distinguishes_identical_vs_changed_screens() {
        let img_a = image::RgbaImage::from_pixel(320, 180, image::Rgba([30, 40, 55, 255]));
        let mut img_b = img_a.clone();
        // Tiny 2-unit clock/cursor flicker -> still nearly identical
        img_b.put_pixel(10, 10, image::Rgba([32, 42, 57, 255]));
        assert!(frames_nearly_identical(&frame_fingerprint(&img_a), &frame_fingerprint(&img_b)));

        // Launching Edge paints a bright window across the screen -> NOT identical
        let mut img_c = img_a.clone();
        for y in 20..160 {
            for x in 40..280 {
                img_c.put_pixel(x, y, image::Rgba([240, 244, 250, 255]));
            }
        }
        assert!(!frames_nearly_identical(&frame_fingerprint(&img_a), &frame_fingerprint(&img_c)));
    }

    #[test]
    fn parse_hdrop_paths_detects_real_temp_folder_file_and_multi_selection() {
        let tmp = std::env::temp_dir().join(format!("guideslide-hdrop-test-{}", Uuid::new_v4()));
        let folder = tmp.join("Facturen2026");
        let file = folder.join("januari.pdf");
        fs::create_dir_all(&folder).unwrap();
        fs::write(&file, b"pdf-stub").unwrap();

        let dir_res = parse_hdrop_paths(&folder.to_string_lossy(), 1);
        assert!(matches!(
            dir_res,
            ClipboardContent::Files {
                ref item_label,
                is_folder: true,
                ..
            } if item_label == "Facturen2026"
        ));

        let file_res = parse_hdrop_paths(&file.to_string_lossy(), 1);
        assert_eq!(
            file_res,
            ClipboardContent::Files {
                item_label: "januari.pdf".to_string(),
                is_folder: false,
                parent_folder: "Facturen2026".to_string(),
            }
        );

        let multi_res = parse_hdrop_paths(&folder.to_string_lossy(), 4);
        assert!(matches!(
            multi_res,
            ClipboardContent::Files {
                ref item_label,
                is_folder: false,
                ..
            } if item_label.starts_with("4 items (Facturen2026")
        ));

        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn pre_commit_capture_gate_stress_50_frames_timeout_guard_and_seq_isolation() {
        use std::sync::atomic::AtomicUsize;

        // 1. Stress 50 consecutive 1080p BGRA frames (~415 MB total swizzled!) + verify BGRA->RGBA accuracy
        let counter = Arc::new(AtomicUsize::new(0));
        let c_worker = Arc::clone(&counter);
        let gate = PreCommitCaptureGate::start_with_fn(move |target| {
            let idx = c_worker.fetch_add(1, Ordering::SeqCst) as u8;
            // Simulate realistic ~4ms GDI BitBlt latency
            thread::sleep(Duration::from_millis(4));
            let (w, h) = match target {
                GateTarget::Foreground => (1920u32, 1080u32),
                GateTarget::Point(_, _) => (1280u32, 720u32),
            };
            let mut bgra = vec![0u8; (w * h * 4) as usize];
            // Encode deterministic BGRA pixel [B=10, G=idx, R=240, A=0] at pixel (0,0)
            bgra[0] = 10;
            bgra[1] = idx;
            bgra[2] = 240;
            bgra[3] = 0;
            Some(RawBgraFrame {
                bgra,
                width: w,
                height: h,
                monitor: MonitorRect {
                    left: 0,
                    top: 0,
                    width: w as i32,
                    height: h as i32,
                },
            })
        });

        let mut latencies_ms = Vec::with_capacity(50);
        for i in 0..50usize {
            let target = if i % 2 == 0 {
                GateTarget::Foreground
            } else {
                GateTarget::Point(400, 300)
            };
            let settle = if i % 10 == 0 { 12 } else { 0 };
            let t0 = Instant::now();
            let raw = gate
                .capture_blocking(target, settle, Duration::from_millis(75))
                .expect("Fast pre-commit capture must succeed within 75ms hook budget");
            latencies_ms.push(t0.elapsed().as_secs_f64() * 1000.0);
            let cap = raw.into_captured_screen().unwrap();
            let px = cap.image.get_pixel(0, 0);
            assert_eq!(px[0], 240, "BGRA->RGBA R channel mismatch at frame {i}");
            assert_eq!(px[1], i as u8, "Sequence/frame mismatch at frame {i} (stale frame leak!)");
            assert_eq!(px[2], 10, "BGRA->RGBA B channel mismatch at frame {i}");
            assert_eq!(px[3], 255, "BGRA->RGBA A channel must be opaque 255");
        }
        gate.shutdown();
        assert!(
            gate.capture_blocking(GateTarget::Foreground, 0, Duration::from_millis(40)).is_none(),
            "Post-shutdown capture must return None immediately"
        );
        let avg_ms = latencies_ms.iter().sum::<f64>() / latencies_ms.len() as f64;
        eprintln!("[PreCommitCaptureGate 50-frame 1080p stress] 50/50 OK, avg={avg_ms:.1}ms");

        // 2. Hard timeout & stale-response isolation test (proves Windows 300ms LowLevelHooksTimeout is NEVER breached!)
        let stall_count = Arc::new(AtomicUsize::new(0));
        let sc_worker = Arc::clone(&stall_count);
        let stall_gate = PreCommitCaptureGate::start_with_fn(move |_| {
            let n = sc_worker.fetch_add(1, Ordering::SeqCst);
            if n == 0 {
                // Simulate severe 160ms GDI stall on request #1
                thread::sleep(Duration::from_millis(160));
            }
            Some(RawBgraFrame {
                bgra: vec![n as u8; 16 * 16 * 4],
                width: 16,
                height: 16,
                monitor: MonitorRect {
                    left: 0,
                    top: 0,
                    width: 16,
                    height: 16,
                },
            })
        });
        let t_stall = Instant::now();
        let timed_out = stall_gate.capture_blocking(GateTarget::Foreground, 0, Duration::from_millis(45));
        let wait_ms = t_stall.elapsed().as_millis();
        assert!(timed_out.is_none(), "Stalled capture must time out cleanly");
        assert!(
            wait_ms < 110,
            "Hook wait {wait_ms}ms exceeded safe bound (must stay far below 300ms LowLevelHooksTimeout)!"
        );
        // Wait for stalled worker to finish, then confirm next capture returns frame #1 (NEVER stale frame #0!)
        thread::sleep(Duration::from_millis(140));
        let recovered = stall_gate
            .capture_blocking(GateTarget::Foreground, 0, Duration::from_millis(65))
            .expect("Gate must recover cleanly after a stalled request");
        assert_eq!(recovered.bgra[0], 1, "Must return fresh seq #2 frame (1), NEVER stale frame (0)!");
        stall_gate.shutdown();
    }

    #[cfg(windows)]
    #[test]
    fn pre_commit_capture_gate_live_gdi_when_desktop_unlocked() {
        let direct = crate::capture::screen::capture_foreground_raw_bgra();
        let gate = PreCommitCaptureGate::start();
        if direct.is_err() {
            // Locked desktop / non-interactive CI session: verify graceful non-panicking None & clean shutdown
            assert!(gate.capture_blocking(GateTarget::Foreground, 0, Duration::from_millis(65)).is_none());
            gate.shutdown();
            eprintln!("[Live GDI] Desktop is locked/headless ({:?}); graceful fallback verified.", direct.err());
            return;
        }
        let mut latencies_ms = Vec::with_capacity(20);
        let mut successes = 0usize;
        for i in 0..20 {
            let target = if i % 2 == 0 {
                GateTarget::Foreground
            } else {
                GateTarget::Point(100, 100)
            };
            let t0 = Instant::now();
            if let Some(raw) = gate.capture_blocking(target, 0, Duration::from_millis(120)) {
                latencies_ms.push(t0.elapsed().as_secs_f64() * 1000.0);
                let cap = raw.into_captured_screen().expect("BGRA -> RGBA conversion must succeed");
                assert!(cap.image.width() >= 320 && cap.image.height() >= 200);
                successes += 1;
            }
        }
        gate.shutdown();
        assert!(successes >= 18, "Expected >=18/20 live GDI captures, got {successes}/20");
        latencies_ms.sort_by(|a, b| a.total_cmp(b));
        let avg = latencies_ms.iter().sum::<f64>() / latencies_ms.len().max(1) as f64;
        eprintln!("[Live GDI 20x] {successes}/20 OK | avg={avg:.1}ms max={:.1}ms", latencies_ms[latencies_ms.len() - 1]);
        assert!(avg < 75.0, "Live GDI avg {avg:.1}ms too slow for hooks!");
    }

    #[test]
    fn drag_drop_1000_iteration_randomized_fuzz_stress_invariants() {
        let mut seed: u64 = 0x9E37_79B9_7F4A_7C15;
        let mut next_u32 = || -> u32 {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            (seed & 0xFFFF_FFFF) as u32
        };

        let ctrl_types = [
            "ListItem", "TreeItem", "DataItem", "List", "Pane", "Window", "ScrollBar", "Thumb",
            "TitleBar", "Edit", "Document", "Button", "Group", "TabItem", "",
        ];
        let src_names = [
            "GuideSlide-Setup-0.7.3.exe", "Projecten", "Items View", "FolderView", "Desktop",
            "factuur.pdf", "archief.zip", "Documents (pinned)", "Microsoft Edge pinned", "",
        ];
        let dst_names = [
            "Documents (pinned)", "Bureaublad (vastgemaakt)", "Items View", "Archive",
            "invoice.pdf", "Goy-2.8.0.apk", "bundle.zip", "Drop files here", "Projecten", "",
        ];
        let apps = ["File Explorer", "Windows Verkenner", "Microsoft Edge", "Notepad"];
        let wins = [
            "Downloads - File Explorer",
            "Documents - File Explorer",
            "Program Manager",
            "Upload - Microsoft Edge",
            "notes.txt - Notepad",
        ];
        let langs = ["en", "nl", "de", "fr", "es"];

        let mut accepted = 0usize;
        let mut rejected = 0usize;
        for _ in 0..1000 {
            let m1 = if next_u32() % 4 == 0 {
                MonitorRect { left: 1920, top: 0, width: 2560, height: 1440 }
            } else {
                mon_1080()
            };
            let m2 = if next_u32() % 5 == 0 {
                MonitorRect { left: 1920, top: 0, width: 2560, height: 1440 }
            } else {
                mon_1080()
            };
            let px = m1.left + (next_u32() as i32).rem_euclid(m1.width);
            let py = m1.top + (next_u32() as i32).rem_euclid(m1.height);
            let ex = m2.left + (next_u32() as i32).rem_euclid(m2.width);
            let ey = m2.top + (next_u32() as i32).rem_euclid(m2.height);
            let wr = Some(NormRect::new(0.08, 0.08, 0.80, 0.80));
            let src = mk_ui(
                src_names[next_u32() as usize % src_names.len()],
                ctrl_types[next_u32() as usize % ctrl_types.len()],
                apps[next_u32() as usize % apps.len()],
                wins[next_u32() as usize % wins.len()],
                wr,
            );
            let dst = mk_ui(
                dst_names[next_u32() as usize % dst_names.len()],
                ctrl_types[next_u32() as usize % ctrl_types.len()],
                apps[next_u32() as usize % apps.len()],
                wins[next_u32() as usize % wins.len()],
                wr,
            );
            let dt = Duration::from_millis((next_u32() % 30_000) as u64);
            let right_click = next_u32() % 8 == 0;
            let lang = langs[next_u32() as usize % langs.len()];

            if let Some(dec) = evaluate_drag_drop(right_click, px, py, m1, &src, ex, ey, m2, &dst, dt, lang) {
                accepted += 1;
                // Strict invariants on EVERY accepted drag!
                assert!(!right_click);
                assert!(!dec.title.contains("Items View"), "Leaked Items View in title: {}", dec.title);
                assert!(!dec.title.contains("(pinned)"), "Leaked (pinned) in title: {}", dec.title);
                assert!(!dec.description.contains("(pinned)"), "Leaked (pinned) in desc: {}", dec.description);
                assert!(!dec.description.contains("(vastgemaakt)"), "Leaked (vastgemaakt) in desc: {}", dec.description);
                assert!(!dec.to_loc.contains("(pinned)"), "Leaked (pinned) in to_loc: {}", dec.to_loc);
                if let Some((sx, sy)) = dec.start_pos {
                    assert!((0.0..=1.0).contains(&sx) && (0.0..=1.0).contains(&sy));
                }
                if let Some((tx, ty)) = dec.end_pos {
                    assert!((0.0..=1.0).contains(&tx) && (0.0..=1.0).contains(&ty));
                }
                if dec.same_window {
                    assert_eq!(dec.crop_mode, CropMode::ActiveWindow);
                } else {
                    assert_eq!(dec.crop_mode, CropMode::FullScreen);
                }
            } else {
                rejected += 1;
            }
        }
        eprintln!("[DragDrop 1000-iter fuzz] accepted={accepted}, rejected={rejected} — ALL invariants held!");
        assert!(accepted > 20 && rejected > 500, "Fuzz distribution unexpected: acc={accepted} rej={rejected}");
    }

    fn make_solid_bgra_frame(w: u32, h: u32, r: u8, g: u8, b: u8) -> RawBgraFrame {
        let mut bgra = vec![0u8; (w * h * 4) as usize];
        for px in bgra.chunks_exact_mut(4) {
            px[0] = b;
            px[1] = g;
            px[2] = r;
            px[3] = 255;
        }
        RawBgraFrame {
            bgra,
            width: w,
            height: h,
            monitor: MonitorRect {
                left: 0,
                top: 0,
                width: w as i32,
                height: h as i32,
            },
        }
    }

    #[test]
    fn capture_worker_e2e_pre_enter_screenshot_taskbar_dedupe_double_click_and_backspace() {
        // Drives the REAL `run_capture_worker` thread end-to-end with synthetic pre-commit BGRA frames
        // and verifies the exact saved PNG pixels on disk for EVERY step!
        let tmp = std::env::temp_dir().join(format!("guideslide-worker-e2e-{}", Uuid::new_v4()));
        fs::create_dir_all(tmp.join("screenshots")).unwrap();

        let (raw_tx, raw_rx) = mpsc::channel::<RawHookEvent>();
        let (evt_tx, evt_rx) = mpsc::channel::<RecorderEvent>();
        let cfg = RecorderConfig {
            project_dir: tmp.clone(),
            default_crop_mode: CropMode::SmartZoom,
            capture_shortcuts: true,
            capture_typing: true,
            language: "en".to_string(),
        };

        HOOK_PAUSED.store(false, Ordering::SeqCst);
        let worker = thread::spawn(move || run_capture_worker(raw_rx, evt_tx, cfg));

        let t0 = Instant::now();
        // 1. Taskbar tap #1 (y=1040 > 0.92*1080) with dark frame (R=20,G=30,B=40)
        raw_tx
            .send(RawHookEvent::MouseDown {
                x: 420,
                y: 1040,
                right_click: false,
                time: t0,
                pre_shot: Some(PendingFrame::ready(make_solid_bgra_frame(1920, 1080, 20, 30, 40))),
                pre_win: None,
                pre_ui: None,
            })
            .unwrap();
        // 2. Duplicate taskbar tap #2 900ms later on identical screen -> MUST be suppressed!
        raw_tx
            .send(RawHookEvent::MouseDown {
                x: 422,
                y: 1041,
                right_click: false,
                time: t0 + Duration::from_millis(900),
                pre_shot: Some(PendingFrame::ready(make_solid_bgra_frame(1920, 1080, 20, 30, 40))),
                pre_win: None,
                pre_ui: None,
            })
            .unwrap();
        // 3. Click Edge address bar (y=62) with New Tab frame (R=50,G=60,B=70)
        let t_addr = t0 + Duration::from_secs(2);
        raw_tx
            .send(RawHookEvent::MouseDown {
                x: 820,
                y: 62,
                right_click: false,
                time: t_addr,
                pre_shot: Some(PendingFrame::ready(make_solid_bgra_frame(1920, 1080, 50, 60, 70))),
                pre_win: None,
                pre_ui: None,
            })
            .unwrap();
        // 4. Type "googl" + typo "x" + Backspace + "e" + Enter with Pre-Enter frame (R=11,G=220,B=33)!
        for ch in ['g', 'o', 'o', 'g', 'l', 'x'] {
            raw_tx.send(RawHookEvent::KeyChar(ch)).unwrap();
        }
        raw_tx.send(RawHookEvent::KeyBackspace).unwrap();
        raw_tx.send(RawHookEvent::KeyChar('e')).unwrap();
        raw_tx
            .send(RawHookEvent::KeyCommit {
                pre_shot: Some(PendingFrame::ready(make_solid_bgra_frame(1920, 1080, 11, 220, 33))),
            })
            .unwrap();
        // 5. Auto-focused search box: type "github" + Enter with Pre-Enter frame (R=220,G=44,B=99)!
        for ch in ['g', 'i', 't', 'h', 'u', 'b'] {
            raw_tx.send(RawHookEvent::KeyChar(ch)).unwrap();
        }
        raw_tx
            .send(RawHookEvent::KeyCommit {
                pre_shot: Some(PendingFrame::ready(make_solid_bgra_frame(1920, 1080, 220, 44, 99))),
            })
            .unwrap();
        // 6. Double-click test (two clicks 180ms apart at (500, 400))
        let t_dbl = t_addr + Duration::from_secs(2);
        raw_tx
            .send(RawHookEvent::MouseDown {
                x: 500,
                y: 400,
                right_click: false,
                time: t_dbl,
                pre_shot: Some(PendingFrame::ready(make_solid_bgra_frame(1920, 1080, 80, 90, 100))),
                pre_win: None,
                pre_ui: None,
            })
            .unwrap();
        raw_tx
            .send(RawHookEvent::MouseDown {
                x: 503,
                y: 402,
                right_click: false,
                time: t_dbl + Duration::from_millis(180),
                pre_shot: Some(PendingFrame::ready(make_solid_bgra_frame(1920, 1080, 80, 90, 100))),
                pre_win: None,
                pre_ui: None,
            })
            .unwrap();
        // 7. Stop cleanly
        raw_tx.send(RawHookEvent::Stop).unwrap();
        worker.join().expect("Worker thread must shut down cleanly");

        let mut events = Vec::new();
        while let Ok(e) = evt_rx.try_recv() {
            events.push(e);
        }

        // Verify:
        // - Taskbar duplicate was suppressed (only 1 step for taskbar taps!)
        // - Edge address bar click + "google" upgraded or emitted with EXACT pre-Enter frame (R=11,G=220,B=33)!
        // - Standalone "github" emitted with EXACT pre-Enter frame (R=220,G=44,B=99)!
        // - Double-click upgraded cleanly!
        let mut saw_google_exact_frame = false;
        let mut saw_github_exact_frame = false;
        let mut saw_double_click = false;
        let mut taskbar_clicks = 0usize;

        for evt in &events {
            match evt {
                RecorderEvent::NewStep(s) => {
                    if s.click_pos.is_some_and(|(_, ny)| ny > 0.92) {
                        taskbar_clicks += 1;
                    }
                    if s.kind == StepKind::TypeText && s.typed_text.as_deref() == Some("google") {
                        let p = tmp.join(s.screenshot_file.as_ref().unwrap());
                        let img = image::open(&p).unwrap().to_rgba8();
                        let px = img.get_pixel(10, 10);
                        assert_eq!(px.0, [11, 220, 33, 255], "Google step MUST use exact pre-Enter frame!");
                        saw_google_exact_frame = true;
                    }
                    if s.kind == StepKind::TypeText && s.typed_text.as_deref() == Some("github") {
                        let p = tmp.join(s.screenshot_file.as_ref().unwrap());
                        let img = image::open(&p).unwrap().to_rgba8();
                        let px = img.get_pixel(10, 10);
                        assert_eq!(px.0, [220, 44, 99, 255], "GitHub step MUST use exact pre-Enter frame!");
                        saw_github_exact_frame = true;
                    }
                }
                RecorderEvent::UpgradeLastToTypedText {
                    typed_text,
                    screenshot_file,
                    ..
                } => {
                    if typed_text.as_deref() == Some("google") {
                        let p = tmp.join(screenshot_file.as_ref().unwrap());
                        let img = image::open(&p).unwrap().to_rgba8();
                        let px = img.get_pixel(10, 10);
                        assert_eq!(px.0, [11, 220, 33, 255], "Merged Google step MUST use exact pre-Enter frame!");
                        saw_google_exact_frame = true;
                    }
                }
                RecorderEvent::UpgradeLastToDoubleClick { .. } => {
                    saw_double_click = true;
                }
                _ => {}
            }
        }

        assert_eq!(taskbar_clicks, 1, "Duplicate taskbar click on identical frame MUST be suppressed!");
        assert!(saw_google_exact_frame, "Must capture 'google' (after typo+backspace) with exact pre-Enter frame!");
        assert!(saw_github_exact_frame, "Must capture 'github' with exact pre-Enter frame!");
        assert!(saw_double_click, "Rapid second click must upgrade to DoubleClick!");

        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn resolve_click_target_prevents_closing_explorer_from_bleeding_into_edge() {
        // Exact Slide 7 regression test:
        // User clicks red `×` Close button on File Explorer (HWND 0x1111). Explorer closes IMMEDIATELY
        // revealing Microsoft Edge (HWND 0x9999) underneath BEFORE post-click fallback runs!
        let exp_win = PreClickWindowSnap {
            root_hwnd: 0x1111,
            pid: 4200,
            app_name: "Windows Verkenner".to_string(),
            window_title: "Downloads - File Explorer".to_string(),
            window_rect: Some(NormRect::new(0.10, 0.25, 0.45, 0.55)),
            caption_button: Some("Close"),
        };

        // Case 1: UIA timed out (None) AND Explorer already closed (live HWND = 0x9999 = Edge)
        let mut live_called = false;
        let resolved_en = resolve_click_target(
            None,
            Some(&exp_win),
            0x9999,
            || {
                live_called = true;
                mk_ui("", "Document", "Microsoft Edge", "GitHub - Microsoft Edge", None)
            },
            "en",
        );
        assert!(!live_called, "Must NEVER inspect background Edge window after Explorer closed!");
        assert_eq!(resolved_en.app_name, "File Explorer");
        assert_eq!(resolved_en.name, "Close");
        assert_eq!(resolved_en.control_type, "Button");
        let (title, desc) = Step::build_auto_text_localized("en", StepKind::LeftClick, &resolved_en, None, false);
        assert_eq!(title, "Click 'Close'");
        assert_eq!(desc, "Click the 'Close' button in File Explorer.");

        // Case 2: Dutch localization for Close button
        let resolved_nl = resolve_click_target(None, Some(&exp_win), 0x9999, || UiElementInfo::default(), "nl");
        assert_eq!(resolved_nl.app_name, "Windows Verkenner");
        assert_eq!(resolved_nl.name, "Sluiten");

        // Case 3: Pre-click UIA captured a context-menu item BEFORE menu vanished
        let menu_ui = mk_ui("Extract All...", "MenuItem", "Windows Verkenner", "ContextMenu", None);
        let resolved_menu = resolve_click_target(
            Some(menu_ui),
            Some(&PreClickWindowSnap {
                root_hwnd: 0x2222,
                pid: 4200,
                app_name: "Windows Verkenner".to_string(),
                window_title: "Downloads".to_string(),
                window_rect: None,
                caption_button: None,
            }),
            0x9999,
            || mk_ui("WRONG", "Document", "Microsoft Edge", "GitHub", None),
            "en",
        );
        assert_eq!(resolved_menu.name, "Extract All...");
        assert_eq!(resolved_menu.app_name, "File Explorer");
        assert_eq!(resolved_menu.control_type, "MenuItem");
    }

    #[test]
    fn pre_commit_uia_gate_returns_win_snap_even_when_uia_stalls() {
        use std::sync::atomic::AtomicUsize;
        let calls = Arc::new(AtomicUsize::new(0));
        let c_ui = Arc::clone(&calls);

        let gate = PreCommitUiaGate::start_with_fns(
            |_x, _y| PreClickWindowSnap {
                root_hwnd: 0xABCD,
                pid: 1234,
                app_name: "Windows Verkenner".to_string(),
                window_title: "Downloads".to_string(),
                window_rect: Some(NormRect::new(0.1, 0.1, 0.6, 0.6)),
                caption_button: Some("Close"),
            },
            move |_x, _y| {
                let n = c_ui.fetch_add(1, Ordering::SeqCst);
                if n == 0 {
                    // Simulate slow legacy app hanging UIA for 150ms
                    thread::sleep(Duration::from_millis(150));
                }
                mk_ui("Close", "Button", "Windows Verkenner", "Downloads", None)
            },
        );

        let seq1 = gate.submit(700, 296).unwrap();
        let t0 = Instant::now();
        let (win1, ui1) = gate.wait_until(seq1, t0 + Duration::from_millis(55));
        let wait_ms = t0.elapsed().as_millis();
        assert!(wait_ms < 110, "UIA gate exceeded safe hook wait: {wait_ms}ms");
        assert!(ui1.is_none(), "Stalled UIA must time out cleanly");
        let w1 = win1.expect("0.1ms PreClickWindowSnap MUST STILL be returned when UIA times out!");
        assert_eq!(w1.caption_button, Some("Close"));
        assert_eq!(w1.root_hwnd, 0xABCD);

        // Wait for stalled worker to finish, then confirm seq2 returns BOTH win_snap & ui_info cleanly!
        thread::sleep(Duration::from_millis(130));
        let seq2 = gate.submit(700, 296).unwrap();
        let (win2, ui2) = gate.wait_until(seq2, Instant::now() + Duration::from_millis(65));
        assert!(win2.is_some());
        assert_eq!(ui2.expect("Seq2 UIA must succeed cleanly").name, "Close");
        gate.shutdown();
    }

    #[test]
    fn context_menu_click_preserves_pre_shot_menu_pixels_and_union_window_rect() {
        // Simulates clicking 'Undo Move' inside a Windows 11 File Explorer right-click menu
        // where pre_shot holds the captured context menu pixels (distinct magenta marker at click spot)
        // and the context menu HWND closes immediately upon click.
        let tmp = std::env::temp_dir().join(format!("gs_ctx_menu_test_{}", Uuid::new_v4()));
        fs::create_dir_all(tmp.join("screenshots")).unwrap();

        let mon = MonitorRect {
            left: 0,
            top: 0,
            width: 320,
            height: 200,
        };
        let mut bgra = vec![0u8; 320 * 200 * 4];
        // Draw dark background everywhere, and bright context-menu rectangle around (140..220, 60..140)
        for y in 60..140usize {
            for x in 140..220usize {
                let idx = (y * 320 + x) * 4;
                bgra[idx] = 240;     // B
                bgra[idx + 1] = 240; // G
                bgra[idx + 2] = 240; // R
                bgra[idx + 3] = 255; // A
            }
        }
        let pre_shot = RawBgraFrame {
            bgra,
            width: 320,
            height: 200,
            monitor: mon,
        };
        let union_rect = NormRect::new(0.25, 0.10, 0.65, 0.75);
        let pre_win = PreClickWindowSnap {
            root_hwnd: 0x7777,
            pid: 999_999,
            app_name: "Windows Verkenner".to_string(),
            window_title: "Guideslide-0.7.3".to_string(),
            window_rect: Some(union_rect),
            caption_button: None,
        };
        let pre_ui = mk_ui(
            "Undo Move",
            "MenuItem",
            "Windows Verkenner",
            "Guideslide-0.7.3",
            Some(union_rect),
        );

        let (raw_tx, raw_rx) = mpsc::channel();
        let (evt_tx, evt_rx) = mpsc::channel();
        let cfg = RecorderConfig {
            project_dir: tmp.clone(),
            default_crop_mode: CropMode::SmartZoom,
            capture_shortcuts: false,
            capture_typing: false,
            language: "en".to_string(),
        };
        let worker = thread::spawn(move || run_capture_worker(raw_rx, evt_tx, cfg));
        raw_tx
            .send(RawHookEvent::MouseDown {
                x: 180,
                y: 100,
                right_click: false,
                time: Instant::now(),
                pre_shot: Some(PendingFrame::ready(pre_shot)),
                pre_win: Some(pre_win),
                pre_ui: Some(pre_ui),
            })
            .unwrap();
        raw_tx.send(RawHookEvent::Stop).unwrap();
        worker.join().unwrap();

        let mut steps = Vec::new();
        while let Ok(ev) = evt_rx.try_recv() {
            if let RecorderEvent::NewStep(s) = ev {
                steps.push(s);
            }
        }
        assert_eq!(steps.len(), 1);
        let s = &steps[0];
        assert_eq!(s.title, "Click 'Undo Move'");
        assert_eq!(s.description, "Click the 'Undo Move' menu item in File Explorer.");
        assert_eq!(s.ui_info.app_name, "File Explorer");
        assert_eq!(s.ui_info.window_title, "Guideslide-0.7.3");
        assert_eq!(s.ui_info.window_rect, Some(union_rect));

        // Verify the saved PNG contains the actual context menu pixels at the click spot (180, 100)
        // AND the pre-generated JPEG sidebar thumbnail was cached cleanly on disk!
        let shot_path = tmp.join(s.screenshot_file.as_ref().unwrap());
        let saved = image::open(&shot_path).unwrap().to_rgba8();
        let px = saved.get_pixel(180, 100);
        assert!(
            px[0] >= 230 && px[1] >= 230 && px[2] >= 230,
            "Saved screenshot must preserve the context menu pixels at click point, got {px:?}"
        );
        let thumb_bytes = crate::library::read_cached_thumbnail_jpg(&shot_path, "")
            .expect("save_fast_png must immediately populate .thumbs JPEG cache");
        assert!(thumb_bytes.starts_with(&[0xFF, 0xD8]));
        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn two_stage_freeze_unblocks_hook_fast_and_preserves_right_click_menu_across_slow_4k_readback() {
        // Simulates clicking 'Extract All...' on a 4K monitor where Stage 1 GPU CopyResource freezes
        // the open right-click menu in 3ms, unblocks CallNextHookEx immediately, and Stage 2 CPU readback
        // takes 120ms in the background — proving the hook NEVER stalls AND the worker STILL gets
        // the exact pre-click right-click menu frame (NEVER the post-click Extract dialog)!
        let gate = PreCommitCaptureGate::start_two_stage(
            |_target, on_frozen| {
                // Stage 1 (~3ms): GPU CopyResource freezes open context menu
                thread::sleep(Duration::from_millis(3));
                on_frozen();
                // Stage 2 (~120ms): heavy 4K CPU Map/copy runs completely off the hook thread
                thread::sleep(Duration::from_millis(120));
                Some(make_solid_bgra_frame(64, 64, 245, 240, 235))
            },
            false,
        );

        let t0 = Instant::now();
        let pending = gate
            .capture_freeze(GateTarget::Point(500, 500), 0, Duration::from_millis(160))
            .expect("PendingFrame handle returned");
        let hook_ms = t0.elapsed().as_millis();
        assert!(
            hook_ms < 55,
            "Stage 1 freeze must unblock hook fast (not wait 120ms for Stage 2 CPU readback!), took {hook_ms}ms"
        );

        // Worker awaits Stage 2 off-hook and STILL receives the exact frozen pre-click menu pixels!
        let raw = pending
            .take_frame(Duration::from_millis(500))
            .expect("Worker must receive the completed pre-click menu frame");
        let cap = raw.into_captured_screen().unwrap();
        let px = cap.image.get_pixel(10, 10);
        assert_eq!([px[0], px[1], px[2]], [245, 240, 235]);
        gate.shutdown();
    }
}
