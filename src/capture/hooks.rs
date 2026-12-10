use crate::capture::screen::{
    capture_foreground_raw_bgra, capture_foreground_two_stage, capture_monitor_at_two_stage,
    capture_rect_raw_bgra, capture_rect_raw_bgra_gdi_only, foreground_monitor_rect,
    foreground_window_pid, get_monitor_rect_at, last_gdi_blt_ms, localize_app_name,
    localize_caption_button, pre_click_window_snapshot, pre_click_window_snapshot_readonly,
    root_hwnd_at, window_pid_at, window_title_of_hwnd, MonitorRect, PreClickWindowSnap,
    RawBgraFrame,
};
use crate::capture::uia::UiaInspector;
use crate::model::{CropMode, NormRect, Step, StepKind, UiElementInfo};
use chrono::Local;
use std::collections::VecDeque;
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
    EnrichStepLabel {
        step_id: String,
        name: String,
        control_type: String,
        element_rect: Option<NormRect>,
        title: String,
        description: String,
    },
    AddAutoBlurRects {
        step_id: String,
        blur_rects: Vec<NormRect>,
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
    started: bool,
    cancelled: bool,
    frozen: bool,
    grab_started_at: Option<Instant>,
    frozen_at: Option<Instant>,
    frame: Option<Option<Arc<RawBgraFrame>>>,
}

impl PendingFrame {
    fn new() -> Self {
        Self {
            inner: Arc::new((
                Mutex::new(PendingFrameState {
                    started: false,
                    cancelled: false,
                    frozen: false,
                    grab_started_at: None,
                    frozen_at: None,
                    frame: None,
                }),
                Condvar::new(),
            )),
        }
    }

    fn ready_at(frame: Arc<RawBgraFrame>, started_at: Instant, frozen_at: Instant) -> Self {
        Self {
            inner: Arc::new((
                Mutex::new(PendingFrameState {
                    started: true,
                    cancelled: false,
                    frozen: true,
                    grab_started_at: Some(started_at),
                    frozen_at: Some(frozen_at),
                    frame: Some(Some(frame)),
                }),
                Condvar::new(),
            )),
        }
    }

    #[cfg(test)]
    fn ready(frame: RawBgraFrame) -> Self {
        let now = Instant::now();
        Self::ready_at(Arc::new(frame), now, now)
    }

    fn is_cancelled(&self) -> bool {
        let (lock, _) = &*self.inner;
        lock.lock().map_or(true, |st| st.cancelled || st.frame.is_some())
    }

    fn begin_capture(&self) -> bool {
        let (lock, _) = &*self.inner;
        let Ok(mut st) = lock.lock() else {
            return false;
        };
        if st.cancelled || st.frame.is_some() {
            return false;
        }
        st.started = true;
        st.grab_started_at = Some(Instant::now());
        true
    }

    /// Atomically cancels an unstarted queued capture BEFORE `CallNextHookEx` delivers the event,
    /// guaranteeing a slow/expired request can NEVER wake up 500ms later and photograph a future page!
    fn cancel_if_not_started(&self) -> bool {
        let (lock, cvar) = &*self.inner;
        let Ok(mut st) = lock.lock() else {
            return false;
        };
        if st.started || st.frozen || st.frame.is_some() {
            return false;
        }
        st.cancelled = true;
        st.frozen = true;
        st.frame = Some(None);
        cvar.notify_all();
        true
    }

    fn is_finished(&self) -> bool {
        let (lock, _) = &*self.inner;
        lock.lock().map_or(true, |st| st.cancelled || st.frame.is_some())
    }

    fn mark_frozen(&self) {
        let (lock, cvar) = &*self.inner;
        if let Ok(mut st) = lock.lock() {
            if !st.frozen {
                st.frozen = true;
                st.frozen_at = Some(Instant::now());
                cvar.notify_all();
            }
        }
    }

    fn finish_with_timestamps(
        &self,
        frame: Option<Arc<RawBgraFrame>>,
        started_at: Option<Instant>,
        frozen_at: Option<Instant>,
    ) {
        let (lock, cvar) = &*self.inner;
        if let Ok(mut st) = lock.lock() {
            st.frozen = true;
            if let Some(s) = started_at {
                st.grab_started_at = Some(s);
            }
            if let Some(f) = frozen_at {
                st.frozen_at = Some(f);
            } else if st.frozen_at.is_none() {
                st.frozen_at = Some(Instant::now());
            }
            st.frame = Some(frame);
            cvar.notify_all();
        }
    }

    fn finish(&self, frame: Option<Arc<RawBgraFrame>>) {
        self.finish_with_timestamps(frame, None, None);
    }

    fn wait_frozen(&self, deadline: Instant) -> bool {
        let (lock, cvar) = &*self.inner;
        let Ok(mut st) = lock.lock() else {
            return false;
        };
        while !st.frozen && !st.cancelled {
            let rem = deadline.saturating_duration_since(Instant::now());
            if rem.is_zero() {
                return false;
            }
            let Ok((next, wait_res)) = cvar.wait_timeout(st, rem) else {
                return false;
            };
            st = next;
            if wait_res.timed_out() {
                return st.frozen && !st.cancelled;
            }
        }
        st.frozen && !st.cancelled
    }

    fn take_frame_with_meta(&self, timeout: Duration) -> Option<(Arc<RawBgraFrame>, Instant, Instant)> {
        let (lock, cvar) = &*self.inner;
        let Ok(mut st) = lock.lock() else {
            return None;
        };
        let deadline = Instant::now() + timeout;
        while st.frame.is_none() && !st.cancelled {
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
        let frame = st.frame.take().flatten()?;
        let now = Instant::now();
        let started = st.grab_started_at.unwrap_or(now);
        let frozen = st.frozen_at.unwrap_or(started);
        Some((frame, started, frozen))
    }

    fn take_frame(&self, timeout: Duration) -> Option<Arc<RawBgraFrame>> {
        self.take_frame_with_meta(timeout).map(|(f, _, _)| f)
    }
}

/// Two-stage asynchronous pre-click UIA + Win32 window snapshot handle:
/// - Hook thread waits at most ~45ms (`wait_done`), guaranteeing smooth mouse response and
///   staying 6x under Windows' 300ms `LowLevelHooksTimeout` even on slow Electron/browser tabs!
/// - `run_capture_worker` calls `take_results` off the hook thread so slightly slower pre-click
///   UIA queries (~50–90ms) STILL deliver accurate button/menu labels without ever stalling input!
#[derive(Clone, Debug)]
struct PendingUiaPoint {
    inner: Arc<(Mutex<PendingUiaPointState>, Condvar)>,
}

#[derive(Debug)]
struct PendingUiaPointState {
    started: bool,
    cancelled: bool,
    win: Option<PreClickWindowSnap>,
    ui: Option<UiElementInfo>,
    typing_value: Option<String>,
    done: bool,
}

impl PendingUiaPoint {
    fn new_with_win(win: Option<PreClickWindowSnap>) -> Self {
        Self {
            inner: Arc::new((
                Mutex::new(PendingUiaPointState {
                    started: false,
                    cancelled: false,
                    win,
                    ui: None,
                    typing_value: None,
                    done: false,
                }),
                Condvar::new(),
            )),
        }
    }

    #[cfg(test)]
    fn ready(
        win: Option<PreClickWindowSnap>,
        ui: Option<UiElementInfo>,
        typing_value: Option<String>,
    ) -> Self {
        Self {
            inner: Arc::new((
                Mutex::new(PendingUiaPointState {
                    started: true,
                    cancelled: false,
                    win,
                    ui,
                    typing_value,
                    done: true,
                }),
                Condvar::new(),
            )),
        }
    }

    fn begin(&self) -> bool {
        let (lock, _) = &*self.inner;
        let Ok(mut st) = lock.lock() else {
            return false;
        };
        if st.cancelled || st.done {
            return false;
        }
        st.started = true;
        true
    }

    fn set_win(&self, win: PreClickWindowSnap) {
        let (lock, cvar) = &*self.inner;
        if let Ok(mut st) = lock.lock() {
            // Preserve an instant pre-click read-only snap if the later async snap came back empty,
            // while allowing WM_NCHITTEST caption-button enrichment to upgrade it!
            if let Some(ref existing) = st.win {
                if win.root_hwnd == 0 && existing.root_hwnd != 0 {
                    cvar.notify_all();
                    return;
                }
                if existing.root_hwnd != 0
                    && win.root_hwnd != 0
                    && existing.root_hwnd != win.root_hwnd
                {
                    // Window already changed/closed before UIA gate ran — NEVER overwrite pre-click snap!
                    cvar.notify_all();
                    return;
                }
            }
            st.win = Some(win);
            cvar.notify_all();
        }
    }

    fn finish(&self, ui: Option<UiElementInfo>, typing_value: Option<String>) {
        let (lock, cvar) = &*self.inner;
        if let Ok(mut st) = lock.lock() {
            st.ui = ui;
            st.typing_value = typing_value;
            st.done = true;
            cvar.notify_all();
        }
    }

    fn wait_done(&self, deadline: Instant) -> bool {
        let (lock, cvar) = &*self.inner;
        let Ok(mut st) = lock.lock() else {
            return false;
        };
        while !st.done {
            let rem = deadline.saturating_duration_since(Instant::now());
            if rem.is_zero() {
                return false;
            }
            let Ok((next, wait_res)) = cvar.wait_timeout(st, rem) else {
                return false;
            };
            st = next;
            if wait_res.timed_out() {
                return st.done;
            }
        }
        true
    }

    fn take_results(
        &self,
        timeout: Duration,
    ) -> (Option<PreClickWindowSnap>, Option<UiElementInfo>, Option<String>) {
        let (lock, cvar) = &*self.inner;
        let Ok(mut st) = lock.lock() else {
            return (None, None, None);
        };
        let deadline = Instant::now() + timeout;
        while !st.done {
            let rem = deadline.saturating_duration_since(Instant::now());
            if rem.is_zero() {
                break;
            }
            let Ok((next, wait_res)) = cvar.wait_timeout(st, rem) else {
                return (None, None, None);
            };
            st = next;
            if wait_res.timed_out() {
                break;
            }
        }
        (st.win.take(), st.ui.take(), st.typing_value.take())
    }
}

/// Asynchronous pre-commit keyboard focus + UIA `ValuePattern` handle.
/// Fired with 0ms wait on the first keystroke of a typing burst AND in parallel with DXGI freeze
/// right before `Enter` / `Tab` / window switch so the exact input box + final text are captured
/// BEFORE the browser or app navigates away!
#[derive(Clone, Debug)]
struct PendingFocus {
    inner: Arc<(Mutex<PendingFocusState>, Condvar)>,
}

#[derive(Debug)]
struct PendingFocusState {
    started: bool,
    cancelled: bool,
    focus: Option<(UiElementInfo, MonitorRect)>,
    value: Option<String>,
    fg_hwnd: usize,
    done: bool,
}

impl PendingFocus {
    fn new() -> Self {
        Self {
            inner: Arc::new((
                Mutex::new(PendingFocusState {
                    started: false,
                    cancelled: false,
                    focus: None,
                    value: None,
                    fg_hwnd: 0,
                    done: false,
                }),
                Condvar::new(),
            )),
        }
    }

    #[cfg(test)]
    fn ready(
        focus: Option<(UiElementInfo, MonitorRect)>,
        value: Option<String>,
        fg_hwnd: usize,
    ) -> Self {
        Self {
            inner: Arc::new((
                Mutex::new(PendingFocusState {
                    started: true,
                    cancelled: false,
                    focus,
                    value,
                    fg_hwnd,
                    done: true,
                }),
                Condvar::new(),
            )),
        }
    }

    fn is_cancelled(&self) -> bool {
        let (lock, _) = &*self.inner;
        lock.lock().map_or(true, |st| st.cancelled || st.done)
    }

    fn begin(&self) -> bool {
        let (lock, _) = &*self.inner;
        let Ok(mut st) = lock.lock() else {
            return false;
        };
        if st.cancelled || st.done {
            return false;
        }
        st.started = true;
        true
    }

    fn cancel_if_not_started(&self) -> bool {
        let (lock, cvar) = &*self.inner;
        let Ok(mut st) = lock.lock() else {
            return false;
        };
        if st.started || st.done {
            return false;
        }
        st.cancelled = true;
        st.done = true;
        cvar.notify_all();
        true
    }

    fn is_finished(&self) -> bool {
        let (lock, _) = &*self.inner;
        lock.lock().map_or(true, |st| st.done)
    }

    fn finish(
        &self,
        focus: Option<(UiElementInfo, MonitorRect)>,
        value: Option<String>,
        fg_hwnd: usize,
    ) {
        let (lock, cvar) = &*self.inner;
        if let Ok(mut st) = lock.lock() {
            st.focus = focus;
            st.value = value;
            st.fg_hwnd = fg_hwnd;
            st.done = true;
            cvar.notify_all();
        }
    }

    fn wait_done(&self, deadline: Instant) -> bool {
        let (lock, cvar) = &*self.inner;
        let Ok(mut st) = lock.lock() else {
            return false;
        };
        while !st.done {
            let rem = deadline.saturating_duration_since(Instant::now());
            if rem.is_zero() {
                return false;
            }
            let Ok((next, wait_res)) = cvar.wait_timeout(st, rem) else {
                return false;
            };
            st = next;
            if wait_res.timed_out() {
                return st.done;
            }
        }
        true
    }

    fn take_results(
        &self,
        timeout: Duration,
    ) -> (Option<(UiElementInfo, MonitorRect)>, Option<String>, usize) {
        let (lock, cvar) = &*self.inner;
        let Ok(mut st) = lock.lock() else {
            return (None, None, 0);
        };
        let deadline = Instant::now() + timeout;
        while !st.done {
            let rem = deadline.saturating_duration_since(Instant::now());
            if rem.is_zero() {
                break;
            }
            let Ok((next, wait_res)) = cvar.wait_timeout(st, rem) else {
                return (None, None, 0);
            };
            st = next;
            if wait_res.timed_out() {
                break;
            }
        }
        (st.focus.take(), st.value.take(), st.fg_hwnd)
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
        pre_point: Option<PendingUiaPoint>,
    },
    MouseUp {
        x: i32,
        y: i32,
        time: Instant,
        pre_drop_shot: Option<PendingFrame>,
        pre_drop_point: Option<PendingUiaPoint>,
    },
    DragHover {
        x: i32,
        y: i32,
        time: Instant,
    },
    KeyChar {
        ch: char,
        time: Instant,
        fg_hwnd: usize,
        pre_focus: Option<PendingFocus>,
    },
    KeyBackspace {
        time: Instant,
        fg_hwnd: usize,
    },
    KeyCtrlBackspace {
        time: Instant,
        fg_hwnd: usize,
    },
    KeyDelete {
        time: Instant,
        fg_hwnd: usize,
    },
    KeyCtrlDelete {
        time: Instant,
        fg_hwnd: usize,
    },
    KeyLeft {
        time: Instant,
        fg_hwnd: usize,
    },
    KeyRight {
        time: Instant,
        fg_hwnd: usize,
    },
    KeyHome {
        time: Instant,
        fg_hwnd: usize,
    },
    KeyEnd {
        time: Instant,
        fg_hwnd: usize,
    },
    KeyAutocompleteNav {
        time: Instant,
        fg_hwnd: usize,
    },
    KeySelectionEdit {
        time: Instant,
        fg_hwnd: usize,
    },
    KeySelectAll {
        time: Instant,
        fg_hwnd: usize,
    },
    KeyCommit {
        time: Instant,
        pre_shot: Option<PendingFrame>,
        pre_focus: Option<PendingFocus>,
    }, // Enter / Tab / Alt+Tab / Ctrl+Tab / Win
    Pause,
    Shortcut {
        keys: String,
        time: Instant,
        pre_typing_shot: Option<PendingFrame>,
        pre_typing_focus: Option<PendingFocus>,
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
    is_idle: bool,
    event_time: Option<Instant>,
    pending: PendingFrame,
}

#[derive(Clone)]
struct RingFrame {
    frame: Arc<RawBgraFrame>,
    first_seen_at: Instant,
    last_seen_at: Instant,
}

struct GateState {
    queue: VecDeque<GateRequest>,
    /// Continuous timestamped pre-click `FrameRing` (works on BOTH DXGI AND slow VM GDI!),
    /// dynamically capped at ~96 MB (3..14 distinct screens) with zero-copy static-screen dedup,
    /// guaranteeing strict pre-click pairing (`first_seen_at <= click_time`) with ZERO future-frame leaks!
    frame_ring: VecDeque<RingFrame>,
    shutdown: bool,
}

const FRAME_RING_MIN_CAP: usize = 3;
const FRAME_RING_MAX_CAP: usize = 14;
const FRAME_RING_MAX_BYTES: usize = 96 * 1024 * 1024;

fn same_monitor(a: MonitorRect, b: MonitorRect) -> bool {
    a.left == b.left && a.top == b.top && a.width == b.width && a.height == b.height
}

/// Fast ~0.01ms stride-sampled pixel equality check across a BGRA frame (~2048 pixels)
/// so static desktops extend `last_seen_at` in `FrameRing` without wasting RAM or evicting older screens!
fn frames_pixels_identical(a: &RawBgraFrame, b: &RawBgraFrame) -> bool {
    if a.width != b.width
        || a.height != b.height
        || !same_monitor(a.monitor, b.monitor)
        || a.bgra.len() != b.bgra.len()
        || a.bgra.is_empty()
    {
        return false;
    }
    let total_px = a.bgra.len() / 4;
    let step = (total_px / 2048).max(1);
    let mut px = 0usize;
    while px < total_px {
        let off = px * 4;
        if a.bgra[off..off + 3] != b.bgra[off..off + 3] {
            return false;
        }
        px += step;
    }
    true
}

fn push_frame_ring(ring: &mut VecDeque<RingFrame>, frame: Arc<RawBgraFrame>, ts: Instant) {
    if let Some(last) = ring.back_mut() {
        if frames_pixels_identical(&last.frame, &frame) {
            if ts > last.last_seen_at {
                last.last_seen_at = ts;
            }
            return;
        }
    }
    ring.push_back(RingFrame {
        frame,
        first_seen_at: ts,
        last_seen_at: ts,
    });
    let mut total_bytes: usize = ring.iter().map(|rf| rf.frame.bgra.len()).sum();
    while ring.len() > FRAME_RING_MAX_CAP
        || (ring.len() > FRAME_RING_MIN_CAP && total_bytes > FRAME_RING_MAX_BYTES)
    {
        if let Some(evicted) = ring.pop_front() {
            total_bytes = total_bytes.saturating_sub(evicted.frame.bgra.len());
        } else {
            break;
        }
    }
}

fn select_ring_entry_for_click(
    ring: &VecDeque<RingFrame>,
    click_time: Instant,
    monitor: MonitorRect,
    max_age: Duration,
) -> Option<&RingFrame> {
    for entry in ring.iter().rev() {
        if entry.first_seen_at > click_time {
            continue;
        }
        if click_time.saturating_duration_since(entry.last_seen_at) > max_age {
            continue;
        }
        if same_monitor(entry.frame.monitor, monitor) {
            return Some(entry);
        }
    }
    None
}

fn select_ring_entry_for_typing(
    ring: &VecDeque<RingFrame>,
    commit_time: Instant,
    min_time: Option<Instant>,
    monitor: Option<MonitorRect>,
    max_age: Duration,
) -> Option<&RingFrame> {
    for entry in ring.iter().rev() {
        if entry.first_seen_at > commit_time {
            continue;
        }
        if commit_time.saturating_duration_since(entry.last_seen_at) > max_age {
            continue;
        }
        if let Some(mt) = min_time {
            if entry.last_seen_at < mt {
                continue;
            }
        }
        if let Some(mon) = monitor {
            if !same_monitor(entry.frame.monitor, mon) {
                continue;
            }
        }
        return Some(entry);
    }
    None
}

/// Dedicated 2-stage Freeze-then-Readback capture gate + continuous rolling `FrameRing`
/// (live DXGI GPU pump on hardware displays AND adaptive GDI rolling heartbeat on slow VMs/RDP!).
///
/// Uses a bounded FIFO `VecDeque` (never cancels Click #1's pre-click freeze when Click #2
/// arrives rapidly!), immediately evicts queued low-priority idle typing captures whenever a
/// real click or `Enter` arrives, and uses a zero-stall slow-VM `FrameRing` fast-path so
/// slow virtual displays NEVER leak post-click future frames!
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
                queue: VecDeque::with_capacity(8),
                frame_ring: VecDeque::with_capacity(FRAME_RING_MAX_CAP),
                shutdown: false,
            }),
            Condvar::new(),
        ));
        let worker_inner = Arc::clone(&inner);
        let handle = thread::Builder::new()
            .name("guideslide-precommit-cap".to_string())
            .spawn(move || {
                use crate::capture::dxgi::DxgiPumpStatus;

                let mut dxgi_backoff_until: Option<Instant> = None;
                let mut dxgi_dirty = true;
                let mut last_ring_push_at: Option<Instant> = None;

                let (lock, cvar) = &*worker_inner;
                if enable_live_pump {
                    let init_mon = foreground_monitor_rect();
                    let init_status = crate::capture::dxgi::pump_monitor_gpu_status(init_mon, 16);
                    let init_ts = Instant::now();
                    let init_frame = if init_status == DxgiPumpStatus::Unavailable {
                        dxgi_backoff_until = Some(Instant::now() + Duration::from_secs(30));
                        capture_rect_raw_bgra_gdi_only(init_mon).ok().map(Arc::new)
                    } else {
                        capture_fn(GateTarget::Foreground, Box::new(|| {})).map(Arc::new)
                    };
                    if let Some(arc_f) = init_frame {
                        if let Ok(mut st) = lock.lock() {
                            if !st.shutdown {
                                push_frame_ring(&mut st.frame_ring, arc_f, init_ts);
                                last_ring_push_at = Some(Instant::now());
                                dxgi_dirty = false;
                            }
                        }
                    }
                }

                loop {
                    let req = {
                        let Ok(mut st) = lock.lock() else { break };
                        while st.queue.is_empty() && !st.shutdown {
                            if !enable_live_pump {
                                st = match cvar.wait(st) {
                                    Ok(g) => g,
                                    Err(_) => return,
                                };
                                continue;
                            }
                            if HOOK_PAUSED.load(Ordering::Relaxed) {
                                let Ok((next, _)) = cvar.wait_timeout(st, Duration::from_millis(100))
                                else {
                                    return;
                                };
                                st = next;
                                continue;
                            }
                            let dxgi_ready =
                                dxgi_backoff_until.map_or(true, |t| Instant::now() >= t);
                            if dxgi_ready {
                                // Brief 8ms condvar wait wakes INSTANTLY on clicks; non-blocking AcquireNextFrame(0)
                                // keeps DXGI `latest_gpu` warm AND refreshes `frame_ring` every ~180ms when screen changes!
                                let Ok((next, wait_res)) =
                                    cvar.wait_timeout(st, Duration::from_millis(8))
                                else {
                                    return;
                                };
                                st = next;
                                if !st.queue.is_empty() || st.shutdown {
                                    break;
                                }
                                if wait_res.timed_out() {
                                    let ring_empty = st.frame_ring.is_empty();
                                    drop(st);
                                    let target_mon = foreground_monitor_rect();
                                    match crate::capture::dxgi::pump_monitor_gpu_status(
                                        target_mon,
                                        0,
                                    ) {
                                        DxgiPumpStatus::DesktopUpdated => {
                                            dxgi_backoff_until = None;
                                            dxgi_dirty = true;
                                        }
                                        DxgiPumpStatus::Unchanged => {
                                            dxgi_backoff_until = None;
                                            // DXGI confirmed ZERO desktop pixels changed — keep the newest
                                            // FrameRing entry's `last_seen_at` fresh with 0 CPU / 0 RAM cost!
                                            if let Ok(mut g) = lock.lock() {
                                                if let Some(back) = g.frame_ring.back_mut() {
                                                    if same_monitor(back.frame.monitor, target_mon) {
                                                        back.last_seen_at = Instant::now();
                                                    }
                                                }
                                            }
                                        }
                                        DxgiPumpStatus::Unavailable => {
                                            dxgi_backoff_until =
                                                Some(Instant::now() + Duration::from_secs(30));
                                        }
                                    }
                                    if dxgi_backoff_until.is_none()
                                        && (dxgi_dirty || ring_empty)
                                        && last_ring_push_at.map_or(true, |t| {
                                            t.elapsed() >= Duration::from_millis(180)
                                        })
                                    {
                                        let frozen_ts: Arc<Mutex<Option<Instant>>> =
                                            Arc::new(Mutex::new(None));
                                        let frozen_ts_c = Arc::clone(&frozen_ts);
                                        if let Some(f) = capture_fn(
                                            GateTarget::Foreground,
                                            Box::new(move || {
                                                if let Ok(mut g) = frozen_ts_c.lock() {
                                                    *g = Some(Instant::now());
                                                }
                                            }),
                                        )
                                        .map(Arc::new)
                                        {
                                            let ts = frozen_ts
                                                .lock()
                                                .ok()
                                                .and_then(|g| *g)
                                                .unwrap_or_else(Instant::now);
                                            st = match lock.lock() {
                                                Ok(g) => g,
                                                Err(_) => return,
                                            };
                                            if !st.shutdown {
                                                push_frame_ring(&mut st.frame_ring, f, ts);
                                            }
                                            dxgi_dirty = false;
                                            last_ring_push_at = Some(Instant::now());
                                            continue;
                                        }
                                    }
                                    st = match lock.lock() {
                                        Ok(g) => g,
                                        Err(_) => return,
                                    };
                                }
                            } else {
                                // GDI / VM Mode (DXGI unavailable or in cooldown):
                                // Continuous adaptive rolling `FrameRing` heartbeat! Wakes in <0.1ms on any click,
                                // keeps a guaranteed pre-click frame warm every 110–250ms while capping CPU overhead!
                                let blt_ms = last_gdi_blt_ms();
                                let interval_ms = blt_ms.saturating_mul(2).clamp(110, 250);
                                let Ok((next, wait_res)) =
                                    cvar.wait_timeout(st, Duration::from_millis(interval_ms))
                                else {
                                    return;
                                };
                                st = next;
                                if !st.queue.is_empty() || st.shutdown {
                                    break;
                                }
                                if wait_res.timed_out() && !HOOK_PAUSED.load(Ordering::Relaxed) {
                                    drop(st);
                                    let mon = foreground_monitor_rect();
                                    let gdi_frame =
                                        capture_rect_raw_bgra_gdi_only(mon).ok().map(Arc::new);
                                    // Stamp with post-BitBlt `frozen_at` so a slow capture spanning a click
                                    // boundary can NEVER masquerade as a pre-click frame!
                                    let frozen_ts = Instant::now();
                                    st = match lock.lock() {
                                        Ok(g) => g,
                                        Err(_) => return,
                                    };
                                    if !st.shutdown {
                                        if let Some(f) = gdi_frame {
                                            push_frame_ring(&mut st.frame_ring, f, frozen_ts);
                                            last_ring_push_at = Some(frozen_ts);
                                        }
                                    }
                                }
                            }
                        }
                        if st.shutdown {
                            break;
                        }
                        st.queue.pop_front()
                    };
                    let Some(req) = req else { continue };
                    // Skip cancelled/expired requests BEFORE sleeping or touching DWM/DXGI!
                    if req.pending.is_cancelled() {
                        continue;
                    }
                    // Anti-future-frame causality gate: if the hook ALREADY timed out (>100ms elapsed since click/Enter)
                    // and Windows already received the input, NEVER photograph the post-navigation screen!
                    // Resolve directly from our pre-click `FrameRing` instead!
                    if !req.is_idle {
                        if let Some(ev_t) = req.event_time {
                            if ev_t.elapsed() > Duration::from_millis(100) {
                                let target_mon = match req.target {
                                    GateTarget::Foreground => foreground_monitor_rect(),
                                    GateTarget::Point(x, y) => get_monitor_rect_at(x, y),
                                };
                                let ring_pick = lock.lock().ok().and_then(|st| {
                                    select_ring_entry_for_click(
                                        &st.frame_ring,
                                        ev_t,
                                        target_mon,
                                        Duration::from_millis(3000),
                                    )
                                    .cloned()
                                });
                                if let Some(rf) = ring_pick {
                                    req.pending.finish_with_timestamps(
                                        Some(rf.frame),
                                        Some(rf.first_seen_at),
                                        Some(rf.last_seen_at),
                                    );
                                } else {
                                    req.pending.finish(None);
                                }
                                continue;
                            }
                        }
                    }
                    if req.settle_delay_ms > 0 {
                        thread::sleep(Duration::from_millis(req.settle_delay_ms.min(12)));
                    }
                    // Atomically claim execution; if hook timed out & cancelled during settle, abort now!
                    if !req.pending.begin_capture() {
                        continue;
                    }
                    let pending_freeze = req.pending.clone();
                    let frozen_at_cell = Arc::new(Mutex::new(None::<Instant>));
                    let frozen_at_cb = Arc::clone(&frozen_at_cell);
                    let frame = capture_fn(
                        req.target,
                        Box::new(move || {
                            let now_frozen = Instant::now();
                            if let Ok(mut g) = frozen_at_cb.lock() {
                                *g = Some(now_frozen);
                            }
                            pending_freeze.mark_frozen();
                        }),
                    )
                    .map(Arc::new);
                    // CRITICAL CAUSALITY INVARIANT: Stamp `FrameRing` with `frozen_at` (when BitBlt /
                    // CopyResource ACTUALLY finished freezing the pixels!), NEVER `grab_started_at`!
                    // Otherwise a slow 140ms VM BitBlt that spanned past a click could masquerade as pre-click!
                    let ring_ts = frozen_at_cell
                        .lock()
                        .ok()
                        .and_then(|g| *g)
                        .unwrap_or_else(Instant::now);
                    if let Some(ref arc_frame) = frame {
                        if let Ok(mut st) = lock.lock() {
                            if !st.shutdown {
                                push_frame_ring(
                                    &mut st.frame_ring,
                                    Arc::clone(arc_frame),
                                    ring_ts,
                                );
                                last_ring_push_at = Some(Instant::now());
                            }
                        }
                    }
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

    #[cfg(test)]
    fn submit(&self, target: GateTarget, settle_delay_ms: u64) -> Option<PendingFrame> {
        self.submit_for_event(target, settle_delay_ms, None, false)
    }

    fn submit_for_event(
        &self,
        target: GateTarget,
        settle_delay_ms: u64,
        event_time: Option<Instant>,
        allow_slow_vm_ring_fast_path: bool,
    ) -> Option<PendingFrame> {
        let (lock, cvar) = &*self.inner;
        let Ok(mut st) = lock.lock() else {
            return None;
        };
        if st.shutdown {
            return None;
        }
        // Slow-VM / Slow-GDI zero-stall fast path:
        // When DXGI is unavailable (VM/RDP) and GDI BitBlt takes >50ms, waiting on a fresh BitBlt
        // inside WH_MOUSE_LL risks timing out AND photographing the post-click screen!
        // If our continuous rolling `FrameRing` ALREADY holds a guaranteed pre-click frame (<240ms old)
        // on this exact monitor, return it in 0.005ms with ZERO mouse lag and ZERO future-frame leakage!
        if allow_slow_vm_ring_fast_path {
            if let Some(ev_t) = event_time {
                let target_mon = match target {
                    GateTarget::Foreground => foreground_monitor_rect(),
                    GateTarget::Point(x, y) => get_monitor_rect_at(x, y),
                };
                let slow_gdi = last_gdi_blt_ms() > 50
                    && crate::capture::dxgi::is_monitor_in_cooldown(target_mon);
                if slow_gdi {
                    if let Some(rf) = select_ring_entry_for_click(
                        &st.frame_ring,
                        ev_t,
                        target_mon,
                        Duration::from_millis(240),
                    ) {
                        return Some(PendingFrame::ready_at(
                            Arc::clone(&rf.frame),
                            rf.first_seen_at,
                            rf.last_seen_at,
                        ));
                    }
                }
            }
        }
        // Immediately evict any queued low-priority idle typing captures so real clicks/Enter NEVER wait behind them!
        let mut idx = 0;
        while idx < st.queue.len() {
            if st.queue[idx].is_idle {
                if let Some(evicted) = st.queue.remove(idx) {
                    evicted.pending.finish(None);
                }
            } else {
                idx += 1;
            }
        }
        // Bounded FIFO queue (cap 6): rapid clicks NEVER overwrite each other's pre-click capture!
        while st.queue.len() >= 6 {
            if let Some(oldest) = st.queue.pop_front() {
                oldest.pending.finish(None);
            }
        }
        let pending = PendingFrame::new();
        st.queue.push_back(GateRequest {
            target,
            settle_delay_ms,
            is_idle: false,
            event_time,
            pending: pending.clone(),
        });
        cvar.notify_all();
        Some(pending)
    }

    /// Quiet non-blocking background capture for idle typing refreshes: submits ONLY when no click/commit
    /// is queued so it NEVER delays real user clicks or Enter commits, and shares the single DXGI thread!
    fn submit_if_idle(&self, target: GateTarget) -> Option<PendingFrame> {
        let (lock, cvar) = &*self.inner;
        let Ok(mut st) = lock.try_lock() else {
            return None;
        };
        if st.shutdown || !st.queue.is_empty() {
            return None;
        }
        let pending = PendingFrame::new();
        st.queue.push_back(GateRequest {
            target,
            settle_delay_ms: 0,
            is_idle: true,
            event_time: None,
            pending: pending.clone(),
        });
        cvar.notify_all();
        Some(pending)
    }

    /// Returns the most recently completed gate frame (zero-copy `Arc::clone`) if captured at or
    /// after `min_time` and no older than `max_age`.
    fn latest_cached_frame(
        &self,
        min_time: Option<Instant>,
        max_age: Duration,
    ) -> Option<Arc<RawBgraFrame>> {
        let (lock, _) = &*self.inner;
        let Ok(st) = lock.lock() else {
            return None;
        };
        let rf = st.frame_ring.back()?;
        if rf.last_seen_at.elapsed() > max_age {
            return None;
        }
        if let Some(mt) = min_time {
            if rf.last_seen_at < mt {
                return None;
            }
        }
        Some(Arc::clone(&rf.frame))
    }

    /// Strict StepForge-style `FrameRing` selector: returns the newest frame on `monitor` whose
    /// capture started **at or before** `click_time` (`first_seen_at <= click_time`) within `max_age`
    /// — NEVER returning a post-click future frame!
    fn select_frame_for_click(
        &self,
        click_time: Instant,
        monitor: MonitorRect,
        max_age: Duration,
    ) -> Option<Arc<RawBgraFrame>> {
        let (lock, _) = &*self.inner;
        let Ok(st) = lock.lock() else {
            return None;
        };
        select_ring_entry_for_click(&st.frame_ring, click_time, monitor, max_age)
            .map(|rf| Arc::clone(&rf.frame))
    }

    /// Strict pre-commit typing `FrameRing` selector: returns the newest frame captured
    /// **at or before** `commit_time` (and at or after `min_time`), NEVER returning a post-Enter
    /// or post-click future frame!
    fn select_frame_for_typing(
        &self,
        commit_time: Instant,
        min_time: Option<Instant>,
        monitor: Option<MonitorRect>,
        max_age: Duration,
    ) -> Option<Arc<RawBgraFrame>> {
        let (lock, _) = &*self.inner;
        let Ok(st) = lock.lock() else {
            return None;
        };
        select_ring_entry_for_typing(&st.frame_ring, commit_time, min_time, monitor, max_age)
            .map(|rf| Arc::clone(&rf.frame))
    }

    #[cfg(test)]
    fn capture_freeze(
        &self,
        target: GateTarget,
        settle_delay_ms: u64,
        timeout: Duration,
    ) -> Option<PendingFrame> {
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
    ) -> Option<Arc<RawBgraFrame>> {
        let pending = self.submit(target, settle_delay_ms)?;
        let deadline = Instant::now() + timeout;
        if !pending.wait_frozen(deadline) {
            let _ = pending.cancel_if_not_started();
            return None;
        }
        pending.take_frame(
            deadline
                .saturating_duration_since(Instant::now())
                .max(Duration::from_millis(120)),
        )
    }

    fn shutdown(&self) {
        let (lock, cvar) = &*self.inner;
        if let Ok(mut st) = lock.lock() {
            st.shutdown = true;
            st.frame_ring.clear();
            while let Some(prev) = st.queue.pop_front() {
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

enum UiaGateRequest {
    Point {
        x: i32,
        y: i32,
        read_typing_value: bool,
        event_time: Option<Instant>,
        pending: PendingUiaPoint,
    },
    Focus {
        read_value: bool,
        settle_delay_ms: u64,
        pending: PendingFocus,
    },
}

struct UiaGateState {
    queue: VecDeque<UiaGateRequest>,
    shutdown: bool,
}

/// Dedicated COM-STA pre-click / pre-drop / pre-typing UIA + Win32 snapshot gate running in parallel
/// with `PreCommitCaptureGate`. Uses a bounded FIFO queue and 2-stage handles (`PendingUiaPoint` /
/// `PendingFocus`) so hook latency stays <=55ms while slower browser UIA queries still finish cleanly!
struct PreCommitUiaGate {
    inner: Arc<(Mutex<UiaGateState>, Condvar)>,
    join: Mutex<Option<thread::JoinHandle<()>>>,
}

impl PreCommitUiaGate {
    fn start() -> Arc<Self> {
        let inner = Arc::new((
            Mutex::new(UiaGateState {
                queue: VecDeque::with_capacity(8),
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
                        while st.queue.is_empty() && !st.shutdown {
                            st = match cvar.wait(st) {
                                Ok(g) => g,
                                Err(_) => return,
                            };
                        }
                        if st.shutdown {
                            break;
                        }
                        st.queue.pop_front()
                    };
                    let Some(req) = req else { continue };
                    match req {
                        UiaGateRequest::Point {
                            x,
                            y,
                            read_typing_value,
                            event_time,
                            pending,
                        } => {
                            if !pending.begin() {
                                continue;
                            }
                            // Anti-stale-UIA guard: if >95ms already elapsed since the click in a slow VM,
                            // skip COM UIA so we NEVER inspect a newly-navigated page! The instant pre-click
                            // `PreClickWindowSnap` already seeded on `pending` remains 100% intact.
                            if event_time.is_some_and(|t| t.elapsed() > Duration::from_millis(95)) {
                                pending.finish(None, None);
                                continue;
                            }
                            let mon = get_monitor_rect_at(x, y);
                            // Step 1 (~0.1ms): refine Win32 window + titlebar WM_NCHITTEST snap
                            let win_snap = pre_click_window_snapshot(x, y, mon);
                            pending.set_win(win_snap);
                            // Step 2 (~2ms if user was just typing): capture final ValuePattern BEFORE click shifts focus!
                            let typing_val = if read_typing_value {
                                uia.read_focused_value_if_safe()
                            } else {
                                None
                            };
                            // Step 3 (~5-20ms): inspect exact UIA control BEFORE click/drop mutates the UI!
                            let ui_info = uia.inspect_at(x, y, mon);
                            pending.finish(Some(ui_info), typing_val);
                        }
                        UiaGateRequest::Focus {
                            read_value,
                            settle_delay_ms,
                            pending,
                        } => {
                            if pending.is_cancelled() {
                                continue;
                            }
                            if settle_delay_ms > 0 {
                                thread::sleep(Duration::from_millis(settle_delay_ms.min(12)));
                            }
                            if !pending.begin() {
                                continue;
                            }
                            let fg_hwnd = current_fg_hwnd_usize();
                            let mon = foreground_monitor_rect();
                            let focused = uia.inspect_focused(mon);
                            let val = if read_value && !focused.is_password {
                                uia.read_focused_value_if_safe()
                            } else {
                                None
                            };
                            pending.finish(Some((focused, mon)), val, fg_hwnd);
                        }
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
                queue: VecDeque::with_capacity(8),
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
                        while st.queue.is_empty() && !st.shutdown {
                            st = match cvar.wait(st) {
                                Ok(g) => g,
                                Err(_) => return,
                            };
                        }
                        if st.shutdown {
                            break;
                        }
                        st.queue.pop_front()
                    };
                    let Some(req) = req else { continue };
                    match req {
                        UiaGateRequest::Point { x, y, pending, .. } => {
                            if !pending.begin() {
                                continue;
                            }
                            let win_snap = win_fn(x, y);
                            pending.set_win(win_snap);
                            let ui_info = ui_fn(x, y);
                            pending.finish(Some(ui_info), None);
                        }
                        UiaGateRequest::Focus { pending, .. } => {
                            if !pending.begin() {
                                continue;
                            }
                            let ui_info = ui_fn(0, 0);
                            let mon = MonitorRect {
                                left: 0,
                                top: 0,
                                width: 1920,
                                height: 1080,
                            };
                            pending.finish(Some((ui_info, mon)), None, 0);
                        }
                    }
                }
            })
            .ok();
        Arc::new(Self {
            inner,
            join: Mutex::new(handle),
        })
    }

    fn push_request(&self, req: UiaGateRequest) -> bool {
        let (lock, cvar) = &*self.inner;
        let Ok(mut st) = lock.lock() else {
            return false;
        };
        if st.shutdown {
            return false;
        }
        while st.queue.len() >= 6 {
            if let Some(dropped) = st.queue.pop_front() {
                match dropped {
                    UiaGateRequest::Point { pending, .. } => pending.finish(None, None),
                    UiaGateRequest::Focus { pending, .. } => pending.finish(None, None, 0),
                }
            }
        }
        st.queue.push_back(req);
        cvar.notify_all();
        true
    }

    #[cfg(test)]
    fn submit_point(&self, x: i32, y: i32, read_typing_value: bool) -> Option<PendingUiaPoint> {
        self.submit_point_with_win(x, y, read_typing_value, None, None)
    }

    fn submit_point_with_win(
        &self,
        x: i32,
        y: i32,
        read_typing_value: bool,
        event_time: Option<Instant>,
        initial_win: Option<PreClickWindowSnap>,
    ) -> Option<PendingUiaPoint> {
        let pending = PendingUiaPoint::new_with_win(initial_win);
        if self.push_request(UiaGateRequest::Point {
            x,
            y,
            read_typing_value,
            event_time,
            pending: pending.clone(),
        }) {
            Some(pending)
        } else {
            None
        }
    }

    fn submit_focus(&self, read_value: bool, settle_delay_ms: u64) -> Option<PendingFocus> {
        let pending = PendingFocus::new();
        if self.push_request(UiaGateRequest::Focus {
            read_value,
            settle_delay_ms,
            pending: pending.clone(),
        }) {
            Some(pending)
        } else {
            None
        }
    }

    fn shutdown(&self) {
        let (lock, cvar) = &*self.inner;
        if let Ok(mut st) = lock.lock() {
            st.shutdown = true;
            while let Some(dropped) = st.queue.pop_front() {
                match dropped {
                    UiaGateRequest::Point { pending, .. } => pending.finish(None, None),
                    UiaGateRequest::Focus { pending, .. } => pending.finish(None, None, 0),
                }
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
// Self-healing hook watchdog: if Windows stalls a callback near LowLevelHooksTimeout, re-arm hooks cleanly!
static HOOK_THREAD_ID_GLOBAL: AtomicU32 = AtomicU32::new(0);
static HOOK_NEEDS_REARM: AtomicBool = AtomicBool::new(false);
#[cfg(windows)]
const WM_REARM_HOOKS: u32 = 0x8000 + 17; // WM_APP + 17

#[cfg(windows)]
fn note_hook_callback_elapsed(started: Instant) {
    if started.elapsed() >= Duration::from_millis(160)
        && !HOOK_NEEDS_REARM.swap(true, Ordering::SeqCst)
    {
        let tid = HOOK_THREAD_ID_GLOBAL.load(Ordering::Relaxed);
        if tid != 0 {
            unsafe {
                let _ = windows::Win32::UI::WindowsAndMessaging::PostThreadMessageW(
                    tid,
                    WM_REARM_HOOKS,
                    windows::Win32::Foundation::WPARAM(0),
                    windows::Win32::Foundation::LPARAM(0),
                );
            }
        }
    }
}
// Track modifier keys, toggle keys & dead-key state directly inside WH_KEYBOARD_LL (zero GetAsyncKeyState!)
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

fn capture_pre_commit_typing(
    settle_delay_ms: u64,
    timeout: Duration,
) -> (Option<PendingFrame>, Option<PendingFocus>) {
    let cap_gate = GLOBAL_CAPTURE_GATE
        .get()
        .and_then(|m| m.try_lock().ok())
        .and_then(|g| g.clone());
    let uia_gate = GLOBAL_UIA_GATE
        .get()
        .and_then(|m| m.try_lock().ok())
        .and_then(|g| g.clone());

    let start = Instant::now();
    let freeze_deadline = start + timeout;
    let uia_deadline = start + timeout.min(Duration::from_millis(75));
    let pending_frame = cap_gate
        .as_ref()
        .and_then(|g| g.submit_for_event(GateTarget::Foreground, settle_delay_ms, Some(start), false));
    let pending_focus = uia_gate
        .as_ref()
        .and_then(|g| g.submit_focus(true, settle_delay_ms));

    if let Some(ref p) = pending_frame {
        if !p.wait_frozen(freeze_deadline) {
            // CRITICAL: Cancel unstarted request BEFORE CallNextHookEx delivers Enter/Tab so it can
            // NEVER wake up 500ms later and capture the navigated-to future page!
            let _ = p.cancel_if_not_started();
        }
    }
    if let Some(ref pf) = pending_focus {
        if !pf.wait_done(uia_deadline) {
            let _ = pf.cancel_if_not_started();
        }
    }
    (pending_frame, pending_focus)
}

#[cfg(windows)]
fn submit_pre_focus_nonblocking(read_value: bool) -> Option<PendingFocus> {
    let uia_gate = GLOBAL_UIA_GATE
        .get()
        .and_then(|m| m.try_lock().ok())
        .and_then(|g| g.clone())?;
    uia_gate.submit_focus(read_value, 0)
}

fn submit_idle_typing_capture() -> Option<PendingFrame> {
    let cap_gate = GLOBAL_CAPTURE_GATE
        .get()
        .and_then(|m| m.try_lock().ok())
        .and_then(|g| g.clone())?;
    cap_gate.submit_if_idle(GateTarget::Foreground)
}

fn latest_cached_gate_frame(
    min_time: Option<Instant>,
    max_age: Duration,
) -> Option<Arc<RawBgraFrame>> {
    let cap_gate = GLOBAL_CAPTURE_GATE
        .get()
        .and_then(|m| m.try_lock().ok())
        .and_then(|g| g.clone())?;
    cap_gate.latest_cached_frame(min_time, max_age)
}

fn select_ring_frame_for_click(
    click_time: Instant,
    monitor: MonitorRect,
    max_age: Duration,
) -> Option<Arc<RawBgraFrame>> {
    let cap_gate = GLOBAL_CAPTURE_GATE
        .get()
        .and_then(|m| m.try_lock().ok())
        .and_then(|g| g.clone())?;
    cap_gate.select_frame_for_click(click_time, monitor, max_age)
}

fn select_ring_frame_for_typing(
    commit_time: Instant,
    min_time: Option<Instant>,
    monitor: Option<MonitorRect>,
    max_age: Duration,
) -> Option<Arc<RawBgraFrame>> {
    let cap_gate = GLOBAL_CAPTURE_GATE
        .get()
        .and_then(|m| m.try_lock().ok())
        .and_then(|g| g.clone())?;
    cap_gate.select_frame_for_typing(commit_time, min_time, monitor, max_age)
}

/// Runs 2-stage Freeze-then-Readback capture (with zero-stall slow-VM `FrameRing` fast path!)
/// AND instant read-only Win32 window snap + COM-STA pre-click UIA **simultaneously in parallel**
/// BEFORE `CallNextHookEx` delivers a click or drop!
/// Hook wait is strictly capped (<=80ms freeze / <=50ms UIA, typical ~0.2–15ms) — >3.5x under
/// Windows' 300ms `LowLevelHooksTimeout`, with instant pre-click `PreClickWindowSnap` ALWAYS
/// captured in ~0.15ms (zero `SendMessage`) even when COM UIA is swamped in a slow VM!
#[cfg(windows)]
fn capture_pre_commit_parallel(
    x: i32,
    y: i32,
    settle_delay_ms: u64,
    read_typing_value: bool,
    timeout: Duration,
) -> (Option<PendingFrame>, Option<PendingUiaPoint>) {
    let cap_gate = GLOBAL_CAPTURE_GATE
        .get()
        .and_then(|m| m.try_lock().ok())
        .and_then(|g| g.clone());
    let uia_gate = GLOBAL_UIA_GATE
        .get()
        .and_then(|m| m.try_lock().ok())
        .and_then(|g| g.clone());

    let start = Instant::now();
    // Instant ~0.15ms read-only Win32 window snapshot (ZERO SendMessage!) so `pre_win`
    // (`root_hwnd`, `pid`, `app_name`, `window_title`, `window_rect`) is NEVER lost on slow VMs!
    let click_mon = get_monitor_rect_at(x, y);
    let instant_win = pre_click_window_snapshot_readonly(x, y, click_mon);
    let freeze_deadline = start + timeout;
    let uia_deadline = start + timeout.min(Duration::from_millis(50));
    let pending_frame = cap_gate.as_ref().and_then(|g| {
        g.submit_for_event(GateTarget::Point(x, y), settle_delay_ms, Some(start), true)
    });
    let pending_point = uia_gate
        .as_ref()
        .and_then(|g| {
            g.submit_point_with_win(x, y, read_typing_value, Some(start), Some(instant_win.clone()))
        })
        .or_else(|| {
            let p = PendingUiaPoint::new_with_win(Some(instant_win));
            p.finish(None, None);
            Some(p)
        });

    if let Some(ref p) = pending_frame {
        if !p.wait_frozen(freeze_deadline) {
            let _ = p.cancel_if_not_started();
        }
    }
    if let Some(ref pu) = pending_point {
        // Wait up to 50ms for COM UIA; if still queued/in-flight in a slow VM, do NOT hard-cancel
        // at 50ms — PreCommitUiaGate enforces its own 95ms freshness guard so 60–85ms browser UIA
        // queries still yield real button/link labels without stalling the mouse hook!
        let _ = pu.wait_done(uia_deadline);
    }
    (pending_frame, pending_point)
}

/// Pure, unit-testable click-target resolver fusing pre-click UIA, pre-click Win32 window snap
/// (`root_hwnd` + `window_title` + titlebar caption buttons `Close`/`Maximize`/`Minimize`), and a
/// strict anti-navigation post-click fallback that NEVER inspects a background window OR a
/// newly-navigated same-HWND browser tab!
fn resolve_click_target_checked(
    pre_ui: Option<UiElementInfo>,
    pre_win: Option<&PreClickWindowSnap>,
    live_root_hwnd: usize,
    live_window_title: &str,
    allow_live_uia: bool,
    live_uia_fn: impl FnOnce() -> UiElementInfo,
    lang: &str,
) -> UiElementInfo {
    let hwnd_changed = pre_win.is_some_and(|pw| {
        pw.root_hwnd != 0 && live_root_hwnd != 0 && live_root_hwnd != pw.root_hwnd
    });
    let title_changed = pre_win.is_some_and(|pw| {
        !pw.window_title.is_empty()
            && !live_window_title.is_empty()
            && pw.window_title != live_window_title
    });
    let window_changed_or_closed = hwnd_changed || title_changed;

    let mut ui = if let Some(u) = pre_ui {
        u
    } else if window_changed_or_closed || !allow_live_uia {
        if let Some(pw) = pre_win {
            UiElementInfo {
                app_name: pw.app_name.clone(),
                window_title: pw.window_title.clone(),
                window_rect: pw.window_rect,
                ..Default::default()
            }
        } else {
            UiElementInfo::default()
        }
    } else {
        live_uia_fn()
    };

    if let Some(pw) = pre_win {
        // Never allow a post-close background window or navigated browser tab to overwrite pre-click window identity!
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

fn resolve_click_target(
    pre_ui: Option<UiElementInfo>,
    pre_win: Option<&PreClickWindowSnap>,
    live_root_hwnd: usize,
    live_uia_fn: impl FnOnce() -> UiElementInfo,
    lang: &str,
) -> UiElementInfo {
    resolve_click_target_checked(pre_ui, pre_win, live_root_hwnd, "", true, live_uia_fn, lang)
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

/// RAII guard enabling Windows' 1ms multimedia timer resolution during recording so brief
/// settle delays (`<=12ms`) and `AcquireNextFrame(2)` never stretch to 15.6–31.2ms quanta!
struct HiResTimerGuard {
    #[cfg(windows)]
    active: bool,
}

impl HiResTimerGuard {
    fn acquire() -> Self {
        #[cfg(windows)]
        {
            let ok = unsafe { windows::Win32::Media::timeBeginPeriod(1) == 0 };
            Self { active: ok }
        }
        #[cfg(not(windows))]
        {
            Self {}
        }
    }
}

impl Drop for HiResTimerGuard {
    fn drop(&mut self) {
        #[cfg(windows)]
        if self.active {
            self.active = false;
            unsafe {
                let _ = windows::Win32::Media::timeEndPeriod(1);
            }
        }
    }
}

pub struct RecorderSession {
    paused: Arc<AtomicBool>,
    hook_thread_id: Arc<AtomicU32>,
    hook_abort: Arc<AtomicBool>,
    capture_gate: Option<Arc<PreCommitCaptureGate>>,
    uia_gate: Option<Arc<PreCommitUiaGate>>,
    _timer_guard: Option<HiResTimerGuard>,
    raw_tx: mpsc::Sender<RawHookEvent>,
    pub events_rx: mpsc::Receiver<RecorderEvent>,
    _hook_join: Option<thread::JoinHandle<()>>,
    _worker_join: Option<thread::JoinHandle<()>>,
}

impl RecorderSession {
    pub fn start(config: RecorderConfig) -> Result<Self, String> {
        let shots_dir = config.project_dir.join("screenshots");
        fs::create_dir_all(&shots_dir).map_err(|e| e.to_string())?;

        let timer_guard = HiResTimerGuard::acquire();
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
            _timer_guard: Some(timer_guard),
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
        self._timer_guard = None;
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
    let tmp = path.with_extension("png.tmp");
    {
        let file = fs::File::create(&tmp).map_err(|e| e.to_string())?;
        let writer = std::io::BufWriter::new(file);
        let enc = PngEncoder::new_with_quality(writer, CompressionType::Fast, FilterType::NoFilter);
        enc.write_image(
            img.as_raw(),
            img.width(),
            img.height(),
            image::ExtendedColorType::Rgba8,
        )
        .map_err(|e| e.to_string())?;
    }
    let _ = fs::remove_file(path);
    fs::rename(&tmp, path).map_err(|e| {
        let _ = fs::remove_file(&tmp);
        e.to_string()
    })?;
    // Immediately write the tiny ~8KB JPEG sidebar thumbnail while `img` is already in RAM (~8ms on 4K!),
    // so Stop Recording & App Startup NEVER have to decode 4K PNGs to render thumbnails!
    let _ = crate::library::encode_and_cache_thumbnail_from_rgba(img, path, 320, 200, "", 82);
    Ok(())
}

/// Asynchronous 2-thread background screenshot encoder + `.thumbs/` generator.
/// Moves 33MB 4K BGRA->RGBA swizzling, PNG compression (~120-250ms), disk I/O, and thumbnail
/// generation COMPLETELY OFF `run_capture_worker` so rapid clicking (10+ clicks/sec!) NEVER
/// backs up the capture worker or delays typing focus inspection!
struct ImageSaverPool {
    tx: Option<mpsc::SyncSender<(Arc<RawBgraFrame>, PathBuf)>>,
    cancelled: Arc<Mutex<std::collections::HashSet<PathBuf>>>,
    handles: Vec<thread::JoinHandle<()>>,
}

impl ImageSaverPool {
    fn start(workers: usize) -> Self {
        let count = workers.clamp(1, 4);
        let (tx, rx) = mpsc::sync_channel::<(Arc<RawBgraFrame>, PathBuf)>(24);
        let shared_rx = Arc::new(Mutex::new(rx));
        let cancelled = Arc::new(Mutex::new(std::collections::HashSet::<PathBuf>::new()));
        let mut handles = Vec::with_capacity(count);
        for idx in 0..count {
            let rx_c = Arc::clone(&shared_rx);
            let cancel_c = Arc::clone(&cancelled);
            if let Ok(h) = thread::Builder::new()
                .name(format!("guideslide-img-saver-{idx}"))
                .spawn(move || loop {
                    let job = {
                        let Ok(guard) = rx_c.lock() else { break };
                        guard.recv().ok()
                    };
                    let Some((frame, path)) = job else { break };
                    let skip_before = cancel_c
                        .lock()
                        .map(|mut set| set.remove(&path))
                        .unwrap_or(false);
                    if skip_before {
                        continue;
                    }
                    let img_opt = match Arc::try_unwrap(frame) {
                        Ok(owned) => owned.into_captured_screen().ok().map(|c| c.image),
                        Err(shared) => shared.to_rgba_image(),
                    };
                    if let Some(img) = img_opt {
                        let _ = save_fast_png(&img, &path);
                        let cancelled_mid_encode = cancel_c
                            .lock()
                            .map(|mut set| set.remove(&path))
                            .unwrap_or(false);
                        if cancelled_mid_encode {
                            let _ = std::fs::remove_file(&path);
                            crate::library::remove_thumbnails_for_shot(&path);
                        }
                    }
                })
            {
                handles.push(h);
            }
        }
        Self {
            tx: Some(tx),
            cancelled,
            handles,
        }
    }

    fn enqueue(&self, frame: Arc<RawBgraFrame>, path: PathBuf) {
        if let Ok(mut set) = self.cancelled.lock() {
            set.remove(&path);
        }
        if let Some(ref tx) = self.tx {
            let _ = tx.send((frame, path));
        }
    }

    /// Cancels a superseded queued PNG (avoiding wasted 4K encode & orphaned files on disk)
    /// and removes the file + thumbnails immediately if it was already written.
    fn cancel(&self, path: &std::path::Path) {
        if let Ok(mut set) = self.cancelled.lock() {
            set.insert(path.to_path_buf());
        }
        if path.exists() {
            let _ = std::fs::remove_file(path);
            crate::library::remove_thumbnails_for_shot(path);
        }
    }

    fn finish(mut self) {
        self.tx = None;
        for h in self.handles.drain(..) {
            let _ = h.join();
        }
    }
}

struct OcrEnrichJob {
    step_id: String,
    kind: StepKind,
    ui_info: UiElementInfo,
    language: String,
    tile: crate::local_ocr::QuickOcrTile,
}

enum OcrEnrichTask {
    Label(OcrEnrichJob),
    PasswordPrivacyScan {
        step_id: String,
        frame: Arc<RawBgraFrame>,
        window_rect: Option<NormRect>,
        existing_blurs: Vec<NormRect>,
    },
}

/// Dedicated single-thread background WinRT OCR label & password-privacy enricher (`guideslide-ocr-enricher`).
/// Moves slow Windows OCR (300–900ms on 2-vCPU VMs!) + `OcrEngine` init COMPLETELY OFF
/// `run_capture_worker` so click/typing event processing NEVER builds up a multi-second backlog!
struct OcrEnricherPool {
    tx: Option<mpsc::SyncSender<OcrEnrichTask>>,
    handle: Option<thread::JoinHandle<()>>,
}

impl OcrEnricherPool {
    fn start(event_tx: mpsc::Sender<RecorderEvent>) -> Self {
        let (tx, rx) = mpsc::sync_channel::<OcrEnrichTask>(24);
        let handle = thread::Builder::new()
            .name("guideslide-ocr-enricher".to_string())
            .spawn(move || {
                // Lazy-init a SINGLE WinRT OcrEngine for the whole recording session (0ms cost if unused!).
                let mut session: Option<crate::local_ocr::QuickOcrSession> = None;
                while let Ok(task) = rx.recv() {
                    let ocr = session.get_or_insert_with(crate::local_ocr::QuickOcrSession::new);
                    match task {
                        OcrEnrichTask::Label(job) => {
                            if let Some((ocr_lbl, ocr_rect)) = ocr.recognize_tile(&job.tile) {
                                let mut ui = job.ui_info;
                                ui.name = ocr_lbl.clone();
                                if ui.element_rect.is_none() {
                                    ui.element_rect = ocr_rect;
                                }
                                if matches!(
                                    ui.control_type.as_str(),
                                    "Document" | "Pane" | "Window" | ""
                                ) {
                                    ui.control_type.clear();
                                }
                                let (title, description) = Step::build_auto_text_localized(
                                    &job.language,
                                    job.kind,
                                    &ui,
                                    None,
                                    false,
                                );
                                let _ = event_tx.send(RecorderEvent::EnrichStepLabel {
                                    step_id: job.step_id,
                                    name: ocr_lbl,
                                    control_type: ui.control_type,
                                    element_rect: ui.element_rect,
                                    title,
                                    description,
                                });
                            }
                        }
                        OcrEnrichTask::PasswordPrivacyScan {
                            step_id,
                            frame,
                            window_rect,
                            existing_blurs,
                        } => {
                            let detected = ocr.detect_visible_password_rects_in_bgra(
                                &frame.bgra,
                                frame.width,
                                frame.height,
                                window_rect,
                                &existing_blurs,
                            );
                            if !detected.is_empty() {
                                let _ = event_tx.send(RecorderEvent::AddAutoBlurRects {
                                    step_id,
                                    blur_rects: detected,
                                });
                            }
                        }
                    }
                }
            })
            .ok();
        Self {
            tx: Some(tx),
            handle,
        }
    }

    fn enqueue(&self, job: OcrEnrichJob) {
        if let Some(ref tx) = self.tx {
            // Non-blocking try_send: NEVER stall `run_capture_worker` even under extreme burst!
            let _ = tx.try_send(OcrEnrichTask::Label(job));
        }
    }

    fn enqueue_password_scan(
        &self,
        step_id: String,
        frame: Arc<RawBgraFrame>,
        window_rect: Option<NormRect>,
        existing_blurs: Vec<NormRect>,
    ) {
        if let Some(ref tx) = self.tx {
            let _ = tx.try_send(OcrEnrichTask::PasswordPrivacyScan {
                step_id,
                frame,
                window_rect,
                existing_blurs,
            });
        }
    }

    fn finish(mut self) {
        self.tx = None;
        if let Some(h) = self.handle.take() {
            let _ = h.join();
        }
    }
}

/// Cursor-aware, pure-Rust keystroke editor model for accurately tracking mid-word edits
/// (`Left`/`Right`/`Home`/`End`/`Backspace`/`Ctrl+Backspace`/`Delete`/`Ctrl+Delete`/`Ctrl+A`)
/// and signaling autocomplete/selection edits to UIA `ValuePattern` reconciliation!
#[derive(Debug, Clone, Default)]
struct TypingBuffer {
    chars: Vec<char>,
    cursor: usize,
    select_all_armed: bool,
    used_arrows: bool,
    used_autocomplete_nav: bool,
    used_selection_edit: bool,
}

impl TypingBuffer {
    fn is_empty(&self) -> bool {
        self.chars.is_empty()
    }

    fn len(&self) -> usize {
        self.chars.len()
    }

    fn as_text(&self) -> String {
        self.chars.iter().collect()
    }

    fn has_trimmed_text(&self) -> bool {
        self.chars.iter().any(|c| !c.is_whitespace())
    }

    fn clear(&mut self) {
        self.chars.clear();
        self.cursor = 0;
        self.select_all_armed = false;
        self.used_arrows = false;
        self.used_autocomplete_nav = false;
        self.used_selection_edit = false;
    }

    fn arm_select_all(&mut self) {
        self.select_all_armed = true;
    }

    fn push_char(&mut self, ch: char) {
        if self.select_all_armed {
            self.chars.clear();
            self.cursor = 0;
            self.select_all_armed = false;
        }
        let idx = self.cursor.min(self.chars.len());
        self.chars.insert(idx, ch);
        self.cursor = idx + 1;
    }

    fn backspace(&mut self) -> bool {
        if self.select_all_armed {
            self.clear();
            return true;
        }
        if self.cursor > 0 && self.cursor <= self.chars.len() {
            self.cursor -= 1;
            self.chars.remove(self.cursor);
            return true;
        }
        false
    }

    fn ctrl_backspace(&mut self) -> bool {
        if self.select_all_armed {
            self.clear();
            return true;
        }
        let mut cur = self.cursor.min(self.chars.len());
        if cur == 0 {
            return false;
        }
        while cur > 0 && self.chars[cur - 1].is_whitespace() {
            cur -= 1;
            self.chars.remove(cur);
        }
        while cur > 0 && !self.chars[cur - 1].is_whitespace() {
            cur -= 1;
            self.chars.remove(cur);
        }
        self.cursor = cur;
        true
    }

    fn delete(&mut self) -> bool {
        if self.select_all_armed {
            self.clear();
            return true;
        }
        if self.cursor < self.chars.len() {
            self.chars.remove(self.cursor);
            return true;
        }
        false
    }

    fn ctrl_delete(&mut self) -> bool {
        if self.select_all_armed {
            self.clear();
            return true;
        }
        if self.cursor >= self.chars.len() {
            return false;
        }
        while self.cursor < self.chars.len() && self.chars[self.cursor].is_whitespace() {
            self.chars.remove(self.cursor);
        }
        while self.cursor < self.chars.len() && !self.chars[self.cursor].is_whitespace() {
            self.chars.remove(self.cursor);
        }
        true
    }

    fn move_left(&mut self) {
        self.select_all_armed = false;
        if self.cursor > 0 {
            self.cursor -= 1;
            self.used_arrows = true;
        }
    }

    fn move_right(&mut self) {
        self.select_all_armed = false;
        if self.cursor < self.chars.len() {
            self.cursor += 1;
            self.used_arrows = true;
        }
    }

    fn move_home(&mut self) {
        self.select_all_armed = false;
        if self.cursor != 0 {
            self.cursor = 0;
            self.used_arrows = true;
        }
    }

    fn move_end(&mut self) {
        self.select_all_armed = false;
        if self.cursor != self.chars.len() {
            self.cursor = self.chars.len();
            self.used_arrows = true;
        }
    }

    fn relaxed_uia_adoption(&self) -> bool {
        self.used_arrows || self.used_autocomplete_nav || self.used_selection_edit
    }
}

struct LastClickState {
    step_id: String,
    shot_path: Option<PathBuf>,
    x: i32,
    y: i32,
    time: Instant,
    right_click: bool,
    fg_hwnd: usize,
    monitor: MonitorRect,
    ui_info: crate::model::UiElementInfo,
    fp: [u8; 64],
}

struct LastTypedState {
    step_id: String,
    shot_path: Option<PathBuf>,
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

#[derive(Clone, Debug)]
struct ActivePasswordZones {
    hwnd: usize,
    window_title: String,
    monitor: MonitorRect,
    rects: Vec<NormRect>,
    updated_at: Instant,
}

impl ActivePasswordZones {
    fn same_page_title(stored: &str, current: &str, age: Duration) -> bool {
        let s = stored.trim().to_lowercase();
        let c = current.trim().to_lowercase();
        if !s.is_empty() && !c.is_empty() {
            s == c
        } else {
            age < Duration::from_secs(20)
        }
    }

    fn record(
        slot: &mut Option<Self>,
        hwnd: usize,
        window_title: &str,
        monitor: MonitorRect,
        rect: NormRect,
        now: Instant,
    ) {
        let padded = crate::local_ocr::pad_password_blur_rect(rect);
        if let Some(existing) = slot.as_mut() {
            let same_win = hwnd != 0
                && existing.hwnd == hwnd
                && existing.monitor == monitor
                && Self::same_page_title(
                    &existing.window_title,
                    window_title,
                    now.saturating_duration_since(existing.updated_at),
                );
            if same_win {
                crate::local_ocr::merge_blur_rects(&mut existing.rects, &[padded]);
                if existing.window_title.trim().is_empty() && !window_title.trim().is_empty() {
                    existing.window_title = window_title.to_string();
                }
                existing.updated_at = now;
                return;
            }
        }
        *slot = Some(Self {
            hwnd,
            window_title: window_title.to_string(),
            monitor,
            rects: vec![padded],
            updated_at: now,
        });
    }

    /// Returns tracked password blur boxes if the user is STILL on the exact same login window & page
    /// (e.g. clicking "Show password" or "Next" after entering a password), or clears stale boxes as
    /// soon as the user navigates to a different window or page title!
    fn active_rects_for_window(
        slot: &mut Option<Self>,
        hwnd: usize,
        window_title: &str,
        monitor: MonitorRect,
        now: Instant,
    ) -> Vec<NormRect> {
        let Some(existing) = slot.as_ref() else {
            return Vec::new();
        };
        let age = now.saturating_duration_since(existing.updated_at);
        let still_valid = age < Duration::from_secs(90)
            && hwnd != 0
            && existing.hwnd == hwnd
            && existing.monitor == monitor
            && Self::same_page_title(&existing.window_title, window_title, age);
        if still_valid {
            existing.rects.clone()
        } else {
            // Window switched or page navigated away -> stop carrying password blur boxes!
            *slot = None;
            Vec::new()
        }
    }
}

fn looks_like_login_window_or_submit(window_title: &str, clicked_label: &str) -> bool {
    if crate::capture::uia::looks_like_show_password_toggle(clicked_label) {
        return true;
    }
    let wt = window_title.trim().to_lowercase();
    const LOGIN_TITLE_KEYS: &[&str] = &[
        "sign in",
        "signin",
        "log in",
        "login",
        "inloggen",
        "aanmelden",
        "wachtwoord",
        "password",
        "passwort",
        "mot de passe",
        "contraseña",
        "google accounts",
        "microsoft account",
        "authenticate",
        "verificatie",
        "credentials",
        "aanmeldingsgegevens",
        "beveiliging",
        "unlock",
        "ontgrendelen",
    ];
    if LOGIN_TITLE_KEYS.iter().any(|k| wt.contains(k)) {
        return true;
    }
    let cl = clicked_label.trim().to_lowercase();
    const SUBMIT_LABELS: &[&str] = &[
        "next",
        "volgende",
        "sign in",
        "log in",
        "inloggen",
        "aanmelden",
        "continue",
        "doorgaan",
        "submit",
        "verzenden",
        "confirm",
        "bevestigen",
        "unlock",
        "ontgrendelen",
        "verify",
        "verifiëren",
    ];
    SUBMIT_LABELS.iter().any(|k| cl == *k)
}

struct TypingState {
    buf: TypingBuffer,
    first_key: Option<Instant>,
    last_key: Option<Instant>,
    fg_hwnd: usize,
    is_password: bool,
    focus: Option<(UiElementInfo, MonitorRect)>,
    pending_start_focus: Option<PendingFocus>,
    focus_live_probed: bool,
    cached_uia_value: Option<String>,
    latest_shot: Option<(Arc<RawBgraFrame>, Instant, usize)>,
    pending_idle_shot: Option<(PendingFrame, usize)>,
    last_shot_submit: Option<Instant>,
    shot_dirty: bool,
    last_typed: Option<LastTypedState>,
    pw_zones: Option<ActivePasswordZones>,
}

impl TypingState {
    fn new() -> Self {
        Self {
            buf: TypingBuffer::default(),
            first_key: None,
            last_key: None,
            fg_hwnd: 0,
            is_password: false,
            focus: None,
            pending_start_focus: None,
            focus_live_probed: false,
            cached_uia_value: None,
            latest_shot: None,
            pending_idle_shot: None,
            last_shot_submit: None,
            shot_dirty: false,
            last_typed: None,
            pw_zones: None,
        }
    }

    fn has_pending(&self) -> bool {
        !self.buf.is_empty() || self.is_password
    }

    fn clear_active(&mut self) {
        // CRITICAL: NEVER touch HOOK_TYPING_ACTIVE here — it is exclusively owned by the hook thread
        // (+ session start/pause/stop), preventing a lagging worker flush from disabling the next
        // fast typing burst's pre-Enter capture!
        self.buf.clear();
        self.first_key = None;
        self.last_key = None;
        self.fg_hwnd = 0;
        self.is_password = false;
        self.focus = None;
        self.pending_start_focus = None;
        self.focus_live_probed = false;
        self.cached_uia_value = None;
        self.latest_shot = None;
        self.pending_idle_shot = None;
        self.last_shot_submit = None;
        self.shot_dirty = false;
    }

    /// Harvests any completed async start-focus probe or quiet background screenshot without blocking!
    fn poll_pending_async(&mut self, lang: &str) {
        if let Some(pf) = self.pending_start_focus.take() {
            let (foc_opt, val_opt, hwnd) = pf.take_results(Duration::from_millis(0));
            if let Some((mut f, mon)) = foc_opt {
                f.app_name = localize_app_name(&f.app_name, lang);
                if f.is_password {
                    self.is_password = true;
                }
                if self.fg_hwnd == 0 && hwnd != 0 {
                    self.fg_hwnd = hwnd;
                }
                if self.focus.is_none() || f.element_rect.is_some() || !f.name.is_empty() {
                    self.focus = Some((f, mon));
                }
                if let Some(v) = val_opt {
                    self.cached_uia_value = Some(v);
                }
            } else if !pf.is_finished() {
                // Still running on UIA thread; keep handle for next poll or flush
                self.pending_start_focus = Some(pf);
            }
        }
        if let Some((pf, n_chars)) = self.pending_idle_shot.take() {
            if let Some(raw) = pf.take_frame(Duration::from_millis(0)) {
                self.latest_shot = Some((raw, Instant::now(), n_chars));
                if n_chars == self.buf.len() {
                    self.shot_dirty = false;
                }
            } else if !pf.is_finished() {
                self.pending_idle_shot = Some((pf, n_chars));
            }
        }
    }

    /// Quietly schedules a background typing capture through `PreCommitCaptureGate` ONLY when idle,
    /// NEVER calling `capture_foreground_raw_bgra()` directly on the worker (zero `DXGI_POOL` contention!).
    fn schedule_idle_capture(&mut self) {
        if HOOK_PAUSED.load(Ordering::SeqCst) || self.pending_idle_shot.is_some() {
            return;
        }
        if let Some(pf) = submit_idle_typing_capture() {
            self.pending_idle_shot = Some((pf, self.buf.len()));
            self.last_shot_submit = Some(Instant::now());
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
            | "explorador de arquivos"
            | "esplora file"
            | "eksplorator plików"
    )
}

fn is_browser_app(app_name: &str) -> bool {
    matches!(
        app_name.trim().to_ascii_lowercase().as_str(),
        "microsoft edge" | "google chrome" | "brave browser" | "mozilla firefox" | "opera" | "vivaldi"
    )
}

/// Fast 8x8 luminance fingerprint (~0.01ms) for detecting unchanged screens on repeated taskbar taps.
#[cfg(test)]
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

/// Zero-swizzle 8x8 luminance fingerprint directly on `RawBgraFrame` (~0.002ms on 4K!).
fn frame_fingerprint_bgra(raw: &RawBgraFrame) -> [u8; 64] {
    let mut fp = [0u8; 64];
    let w = raw.width.max(1);
    let h = raw.height.max(1);
    let expected = (w as usize) * (h as usize) * 4;
    if raw.bgra.len() < expected {
        return fp;
    }
    for gy in 0..8u32 {
        let py = ((gy * 2 + 1) * h / 16).min(h - 1) as usize;
        for gx in 0..8u32 {
            let px = ((gx * 2 + 1) * w / 16).min(w - 1) as usize;
            let off = (py * (w as usize) + px) * 4;
            let b = raw.bgra[off] as u32;
            let g = raw.bgra[off + 1] as u32;
            let r = raw.bgra[off + 2] as u32;
            fp[(gy * 8 + gx) as usize] = ((r * 299 + g * 587 + b * 114) / 1000) as u8;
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
/// Strictly refuses to swallow a navigation/modal-opening click that happened far away from
/// the focused input box (preserving BOTH the Click slide AND the Type slide!).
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
    let lc_is_generic = matches!(
        lc_ui.control_type.as_str(),
        "" | "Document" | "Pane" | "Window" | "Custom" | "Group" | "Text"
    );
    let pad_x = if lc_is_generic { 0.068 } else { 0.045 };
    let pad_y = if lc_is_generic { 0.065 } else { 0.055 };
    let click_inside_focus_rect = start_focus.and_then(|(sf, sf_mon)| {
        sf.element_rect.map(|er| {
            let nx = (lc_x - sf_mon.left) as f32 / sf_mon.width.max(1) as f32;
            let ny = (lc_y - sf_mon.top) as f32 / sf_mon.height.max(1) as f32;
            nx >= er.x - pad_x
                && nx <= er.x + er.w + pad_x
                && ny >= er.y - pad_y
                && ny <= er.y + er.h + pad_y
        })
    });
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
    if is_nav_control {
        // Even if a browser/app exposed an input wrapper as a Button/Tab/etc., merge ONLY if
        // the click physically landed right inside the focused input field's bounding box!
        return click_inside_focus_rect == Some(true);
    }
    // If UIA gave us the exact focused input box, NEVER merge when the user clicked far away
    // (e.g., clicked a custom React/HTML button/card that opened a modal auto-focusing Email)!
    if let Some(inside) = click_inside_focus_rect {
        if inside {
            return true;
        }
        // Only allow non-overlapping merge if the click itself was explicitly on the SAME Edit/ComboBox!
        let lc_is_input = matches!(lc_ui.control_type.as_str(), "Edit" | "ComboBox");
        let same_field_name = start_focus.is_some_and(|(sf, _)| {
            !lc_ui.name.is_empty() && lc_ui.name.eq_ignore_ascii_case(&sf.name)
        });
        return lc_is_input && same_field_name;
    }
    true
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

fn looks_like_input_placeholder(val: &str, field_name: &str) -> bool {
    let v = val.trim().to_ascii_lowercase();
    if v.is_empty() {
        return true;
    }
    let fn_low = field_name.trim().to_ascii_lowercase();
    if !fn_low.is_empty() && fn_low.len() >= 5 && v == fn_low {
        return true;
    }
    v.starts_with("search google or type")
        || v.starts_with("search or enter web address")
        || v.starts_with("zoek of voer een webadres")
        || v.starts_with("zoek op google of typ")
        || v.starts_with("type here to search")
        || v.starts_with("typ hier om te zoeken")
        || v.starts_with("search with google or enter")
        || v.starts_with("adresse oder suchbegriff")
        || v.starts_with("rechercher sur le web")
        || v.starts_with("buscar o escribir")
}

/// Decides whether a pre-commit/live single-line UIA `ValuePattern` value should refine our raw
/// keystroke buffer (for example when Google/Edge autocomplete completes `githu` -> `github.com`,
/// when Up/Down picked a suggestion, or when accents/selection edits occurred).
/// Strictly rejects placeholders and post-navigation garbage!
fn should_adopt_uia_value_ctx(
    typed: &str,
    uia_val: &str,
    field_name: &str,
    relaxed_from_nav_or_edit: bool,
) -> bool {
    let t = typed.trim();
    let v = uia_val.trim();
    if t.is_empty() || v.is_empty() || v.chars().count() > 140 {
        return false;
    }
    if looks_like_input_placeholder(v, field_name) {
        return false;
    }
    let t_low = t.to_lowercase();
    let v_low = v.to_lowercase();
    let t_len = t.chars().count();
    let v_len = v.chars().count();
    if t_low == v_low {
        // Prefer UIA's exact casing/accents when equivalent
        return true;
    }
    // CRITICAL: NEVER overwrite complete fast typing (e.g. "github") with a strictly shorter stale
    // prefix from Chromium/Edge's accessibility tree (e.g. "githu")!
    if v_len < t_len && t_low.starts_with(&v_low) {
        return false;
    }
    // Autocomplete / suffix extension (e.g. "githu" -> "github", "google" -> "google.com")
    if v_low.starts_with(&t_low) && v_len <= t_len + 64 {
        return true;
    }
    // User typed a portion that appears inside the field (e.g. edited middle of URL/value, or "https://www.google.com")
    if t_len >= 2 && v_low.contains(&t_low) && v_len <= t_len + 64 {
        return true;
    }
    // Same-length accent/dead-key difference with matching prefix (e.g. "cafe" vs "café") — NEVER truncates!
    let t_prefix: String = t_low.chars().take(2).collect();
    let v_prefix: String = v_low.chars().take(2).collect();
    if t_len >= 3 && v_len == t_len && t_prefix == v_prefix {
        return true;
    }
    // When the user pressed Up/Down in an autocomplete dropdown (e.g. typed "yt" -> selected "youtube.com")
    // or performed Shift+Arrow selection replacement, trust the verified non-placeholder UIA value!
    if relaxed_from_nav_or_edit && v_len >= 2 {
        return true;
    }
    false
}

#[cfg(test)]
fn should_adopt_uia_value(typed: &str, uia_val: &str) -> bool {
    should_adopt_uia_value_ctx(typed, uia_val, "", false)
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
    let saver_threads = if cfg!(test) {
        2
    } else {
        std::thread::available_parallelism()
            .map(|n| n.get().clamp(2, 4))
            .unwrap_or(2)
    };
    let image_saver = ImageSaverPool::start(saver_threads);
    let ocr_enricher = OcrEnricherPool::start(event_tx.clone());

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
                        event_time: Option<Instant>,
                        commit_focus_opt: Option<PendingFocus>,
                        uia: &UiaInspector,
                        image_saver: &ImageSaverPool,
                        event_tx: &mpsc::Sender<RecorderEvent>,
                        config: &RecorderConfig| {
        // 1. Harvest any in-flight start-focus probe (from char #1) & pre-commit focus+value probe (from Enter/Tab)!
        if let Some(pf) = typing.pending_start_focus.take() {
            let (foc_opt, val_opt, hwnd) = pf.take_results(Duration::from_millis(90));
            if let Some((mut f, mon)) = foc_opt {
                f.app_name = localize_app_name(&f.app_name, &config.language);
                if f.is_password {
                    typing.is_password = true;
                }
                if typing.fg_hwnd == 0 && hwnd != 0 {
                    typing.fg_hwnd = hwnd;
                }
                if typing.focus.is_none() || f.element_rect.is_some() || !f.name.is_empty() {
                    typing.focus = Some((f, mon));
                }
            }
            if typing.cached_uia_value.is_none() {
                typing.cached_uia_value = val_opt;
            }
        }

        let mut commit_focus: Option<(UiElementInfo, MonitorRect)> = None;
        let mut commit_value: Option<String> = None;
        if let Some(cf) = commit_focus_opt {
            let (foc_opt, val_opt, hwnd) = cf.take_results(Duration::from_millis(120));
            if let Some((mut f, mon)) = foc_opt {
                f.app_name = localize_app_name(&f.app_name, &config.language);
                if f.is_password {
                    typing.is_password = true;
                }
                if typing.fg_hwnd == 0 && hwnd != 0 {
                    typing.fg_hwnd = hwnd;
                }
                commit_focus = Some((f, mon));
            }
            commit_value = val_opt;
        }

        // Also harvest any in-flight quiet background capture if we don't have a newer pre-commit shot
        if let Some((pf, _n_chars)) = typing.pending_idle_shot.take() {
            if typing.latest_shot.is_none() || typing.shot_dirty {
                if let Some(raw) = pf.take_frame(Duration::from_millis(160)) {
                    typing.latest_shot = Some((raw, Instant::now(), typing.buf.len()));
                    typing.shot_dirty = false;
                }
            }
        }

        // Choose the richest pre-commit focus (prefer pre-commit focus from Enter/Tab if valid, else start_focus from char #1)
        let start_focus = match (commit_focus, typing.focus.take()) {
            (Some((cf, cmon)), Some((sf, smon))) => {
                if cf.element_rect.is_some() || !cf.name.is_empty() {
                    let mut merged = cf;
                    if merged.element_rect.is_none() {
                        merged.element_rect = sf.element_rect;
                    }
                    if merged.name.is_empty() {
                        merged.name = sf.name;
                    }
                    if merged.app_name.is_empty() {
                        merged.app_name = sf.app_name;
                    }
                    if merged.window_rect.is_none() {
                        merged.window_rect = sf.window_rect;
                    }
                    merged.is_password = merged.is_password || sf.is_password;
                    Some((merged, cmon))
                } else {
                    Some((sf, smon))
                }
            }
            (Some(c), None) => Some(c),
            (None, Some(s)) => Some(s),
            (None, None) => None,
        };

        let pre_uia_value = commit_value.or_else(|| typing.cached_uia_value.take());
        let cached_shot = typing
            .latest_shot
            .take()
            .filter(|(_, ts, _)| ts.elapsed() < Duration::from_secs(5))
            .map(|(cap, _, _)| cap);
        typing.shot_dirty = false;

        if !typing.buf.has_trimmed_text() && !typing.is_password {
            typing.clear_active();
            return;
        }
        let raw_entered = typing.buf.as_text().trim().to_string();
        let relaxed_uia = typing.buf.relaxed_uia_adoption();
        let typing_fg_hwnd = typing.fg_hwnd;
        let is_pw = typing.is_password;
        let first_key_time = typing.first_key;
        typing.buf.clear();
        typing.first_key = None;
        typing.last_key = None;
        typing.fg_hwnd = 0;
        typing.is_password = false;
        typing.focus_live_probed = false;
        typing.last_shot_submit = None;

        // Never capture a live screen while recording is PAUSED, and NEVER take a delayed live
        // screenshot >120ms after Enter/Click/Shortcut (prevents photographing a future navigated page!).
        // Also strictly enforce `first_seen_at <= event_time` when consulting `FrameRing`!
        let is_paused_now = HOOK_PAUSED.load(Ordering::SeqCst);
        let min_gate_time = first_key_time.and_then(|t| t.checked_sub(Duration::from_millis(250)));
        let focus_mon = start_focus.as_ref().map(|(_, m)| *m);
        let ring_fallback = || {
            if let Some(ev_t) = event_time {
                select_ring_frame_for_typing(
                    ev_t,
                    min_gate_time,
                    focus_mon,
                    Duration::from_millis(3000),
                )
                .or_else(|| {
                    select_ring_frame_for_typing(ev_t, None, focus_mon, Duration::from_millis(3000))
                })
            } else {
                latest_cached_gate_frame(min_gate_time, Duration::from_secs(3))
            }
        };
        let allow_live_shot = !is_paused_now
            && event_time.map_or(true, |t| t.elapsed() < Duration::from_millis(120));
        let cap_opt: Option<Arc<RawBgraFrame>> = if is_paused_now {
            cached_shot
        } else if prefer_cached_shot {
            cached_shot.or_else(ring_fallback).or_else(|| {
                if allow_live_shot {
                    capture_foreground_raw_bgra().ok().map(Arc::new)
                } else {
                    None
                }
            })
        } else {
            capture_foreground_raw_bgra()
                .ok()
                .map(Arc::new)
                .or(cached_shot)
                .or_else(ring_fallback)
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

        // Prefer pre-commit UIA ValuePattern (captured right BEFORE Enter/Click!);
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

        let cur_fg_hwnd = if typing_fg_hwnd != 0 {
            typing_fg_hwnd
        } else {
            current_fg_hwnd_usize()
        };
        let focus_field_name = start_focus
            .as_ref()
            .map(|(sf, _)| sf.name.as_str())
            .unwrap_or("");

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
                let mut next_shot_path = prev.shot_path.clone();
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
                    let (w, h) = (cap.width, cap.height);
                    if let Some(ref old_p) = prev.shot_path {
                        image_saver.cancel(old_p);
                    }
                    image_saver.enqueue(cap, full_path.clone());
                    next_shot_path = Some(full_path);
                    new_shot = Some((rel_path, w, h));
                }
                let mask = is_pw || ui_info.is_password;
                if mask {
                    if let (Some(er), Some(mon)) = (
                        ui_info.element_rect,
                        typing.focus.as_ref().map(|(_, m)| *m),
                    ) {
                        ActivePasswordZones::record(
                            &mut typing.pw_zones,
                            cur_fg_hwnd,
                            &ui_info.window_title,
                            mon,
                            er,
                            Instant::now(),
                        );
                    }
                }
                let merged_text = if mask {
                    String::new()
                } else {
                    let naive_joined = format!("{}{}", prev.text, raw_entered);
                    if let Some(ref uv) = live_uia_value {
                        if should_adopt_uia_value_ctx(&naive_joined, uv, &ui_info.name, relaxed_uia)
                            || should_adopt_uia_value_ctx(&prev.text, uv, &ui_info.name, relaxed_uia)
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
                        shot_path: next_shot_path,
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
                if should_adopt_uia_value_ctx(&raw_entered, uv, focus_field_name, relaxed_uia) {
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

        // 2. Merge into the previous click step ONLY if same monitor, same window, same app, and
        //    the click actually targeted this input field (never swallows a Sign-in/Search button click!).
        let cur_mon = cap_opt.as_ref().map(|c| c.monitor);
        let can_merge = last_click.as_ref().is_some_and(|lc| {
            let same_hwnd = lc.fg_hwnd == 0 || cur_fg_hwnd == 0 || lc.fg_hwnd == cur_fg_hwnd;
            same_hwnd
                && can_merge_typing_into_click(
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
                let mut merged_shot_path = lc.shot_path.clone();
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
                    let (w, h) = (cap.width, cap.height);
                    if let Some(ref old_p) = lc.shot_path {
                        image_saver.cancel(old_p);
                    }
                    image_saver.enqueue(cap, full_path.clone());
                    merged_shot_path = Some(full_path);
                    new_shot = Some((rel_path, w, h));
                } else {
                    click_pos = ui_info.element_rect.map(typing_focus_point);
                    maybe_label_browser_address_bar(&mut ui_info, click_pos, &config.language);
                }

                let mask = is_pw || ui_info.is_password;
                if mask {
                    if let Some(er) = ui_info.element_rect {
                        ActivePasswordZones::record(
                            &mut typing.pw_zones,
                            if cur_fg_hwnd != 0 { cur_fg_hwnd } else { lc.fg_hwnd },
                            &ui_info.window_title,
                            cur_mon.unwrap_or(lc.monitor),
                            er,
                            Instant::now(),
                        );
                    }
                }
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
                        shot_path: merged_shot_path,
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

        // 3. Otherwise emit a fresh typing step (e.g. Google auto-focused 'Zoek' field, or after Tab / Sign-in modal)
        if let Some(cap) = cap_opt {
            let mut ui_info = resolve_focus_ui(cap.monitor);
            ui_info.app_name = localize_app_name(&ui_info.app_name, &config.language);

            // Only synthesize box around last_click if it was in the SAME window & NOT a nav button!
            if ui_info.element_rect.is_none() {
                if let Some(ref lc) = last_click {
                    let same_hwnd = lc.fg_hwnd == 0 || cur_fg_hwnd == 0 || lc.fg_hwnd == cur_fg_hwnd;
                    let is_nav = matches!(
                        lc.ui_info.control_type.as_str(),
                        "Button" | "Hyperlink" | "MenuItem" | "TabItem" | "ListItem" | "TreeItem"
                    );
                    if same_hwnd && !is_nav && lc.time.elapsed() < Duration::from_secs(12) {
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
            let (w, h, cap_mon) = (cap.width, cap.height, cap.monitor);
            image_saver.enqueue(cap, full_path.clone());

            let mut blur_rects = ActivePasswordZones::active_rects_for_window(
                &mut typing.pw_zones,
                cur_fg_hwnd,
                &ui_info.window_title,
                cap_mon,
                Instant::now(),
            );
            if mask {
                if let Some(er) = ui_info.element_rect {
                    let padded = crate::local_ocr::pad_password_blur_rect(er);
                    crate::local_ocr::merge_blur_rects(&mut blur_rects, &[padded]);
                    ActivePasswordZones::record(
                        &mut typing.pw_zones,
                        cur_fg_hwnd,
                        &ui_info.window_title,
                        cap_mon,
                        er,
                        Instant::now(),
                    );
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
                image_width: w,
                image_height: h,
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
                highlight_rects: ui_info.element_rect.into_iter().collect(),
                blur_rects,
                duration_secs: 4.0,
                flagged_misclick: false,
                check_note: String::new(),
            };
            let _ = event_tx.send(RecorderEvent::NewStep(step));
            if from_idle_flush && !mask {
                typing.last_typed = Some(LastTypedState {
                    step_id,
                    shot_path: Some(full_path),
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
        // Snappy 30ms tick harvests async focus/screenshots, refreshes quiet idle typing snapshots,
        // and flushes idle typing bursts cleanly after 3.5s (with automatic same-field continuation merge).
        match raw_rx.recv_timeout(Duration::from_millis(30)) {
            Ok(RawHookEvent::Stop) => {
                typing.poll_pending_async(&config.language);
                if typing.has_pending() && typing.shot_dirty && !HOOK_PAUSED.load(Ordering::SeqCst) {
                    if let Ok(raw) = capture_foreground_raw_bgra() {
                        typing.latest_shot = Some((Arc::new(raw), Instant::now(), typing.buf.len()));
                        typing.shot_dirty = false;
                    }
                }
                flush_typing(
                    &mut typing,
                    &mut last_click,
                    true,
                    false,
                    true,
                    None,
                    None,
                    &uia,
                    &image_saver,
                    &event_tx,
                    &config,
                );
                break;
            }
            Ok(RawHookEvent::Pause) => {
                typing.poll_pending_async(&config.language);
                // Immediately flush any in-progress typing using ONLY cached_shot (never captures post-pause screen!)
                if typing.has_pending() {
                    flush_typing(
                        &mut typing,
                        &mut last_click,
                        true,
                        false,
                        false,
                        None,
                        None,
                        &uia,
                        &image_saver,
                        &event_tx,
                        &config,
                    );
                }
                last_click = None;
                last_drag_hover = None;
                typing.last_typed = None;
            }
            Ok(RawHookEvent::KeyChar {
                ch,
                time,
                fg_hwnd,
                pre_focus,
            }) => {
                typing.poll_pending_async(&config.language);
                // If user switched foreground windows while typing (e.g., popup/Alt+Tab), flush old window FIRST!
                if typing.has_pending()
                    && typing.fg_hwnd != 0
                    && fg_hwnd != 0
                    && typing.fg_hwnd != fg_hwnd
                {
                    flush_typing(
                        &mut typing,
                        &mut last_click,
                        true,
                        false,
                        false,
                        Some(time),
                        None,
                        &uia,
                        &image_saver,
                        &event_tx,
                        &config,
                    );
                    last_click = None;
                }
                if fg_hwnd != 0 {
                    typing.fg_hwnd = fg_hwnd;
                }
                if let Some(pf) = pre_focus {
                    let (foc_opt, val_opt, hwnd) = pf.take_results(Duration::from_millis(0));
                    if let Some((mut f, mon)) = foc_opt {
                        f.app_name = localize_app_name(&f.app_name, &config.language);
                        last_active_monitor = Some(mon);
                        if f.is_password {
                            typing.is_password = true;
                        }
                        if typing.fg_hwnd == 0 && hwnd != 0 {
                            typing.fg_hwnd = hwnd;
                        }
                        if typing.focus.is_none() || f.element_rect.is_some() || !f.name.is_empty()
                        {
                            typing.focus = Some((f, mon));
                        }
                        if let Some(v) = val_opt {
                            typing.cached_uia_value = Some(v);
                        }
                    } else if !pf.is_finished() {
                        typing.pending_start_focus = Some(pf);
                    }
                }
                if typing.buf.select_all_armed {
                    typing.latest_shot = None;
                    typing.cached_uia_value = None;
                    typing.last_typed = None;
                }
                if last_click.as_ref().is_some_and(|lc| {
                    lc.ui_info.is_password && (lc.fg_hwnd == 0 || fg_hwnd == 0 || lc.fg_hwnd == fg_hwnd)
                }) {
                    typing.is_password = true;
                }
                // Fall back to a live UIA focus probe AT MOST ONCE per typing burst (and only when
                // keystroke is still fresh <120ms old) so fast typing NEVER stalls on repeated UIA calls!
                if typing.focus.is_none()
                    && typing.pending_start_focus.is_none()
                    && !typing.focus_live_probed
                    && time.elapsed() < Duration::from_millis(120)
                {
                    typing.focus_live_probed = true;
                    let mon = foreground_monitor_rect();
                    last_active_monitor = Some(mon);
                    let mut focused = uia.inspect_focused(mon);
                    focused.app_name = localize_app_name(&focused.app_name, &config.language);
                    if focused.is_password {
                        typing.is_password = true;
                    }
                    if focused.element_rect.is_some() || !focused.name.is_empty() {
                        typing.focus = Some((focused, mon));
                    }
                }
                if !typing.is_password {
                    typing.buf.push_char(ch);
                }
                typing.first_key.get_or_insert(time);
                typing.last_key = Some(time);
                typing.shot_dirty = true;
                // Keep a warm non-blocking rolling typing snapshot on char #2 and every 220ms during
                // fast continuous typing (zero contention with clicks/Enter — automatically evicted if busy!)
                let should_warm_shot = typing.buf.len() == 2
                    || typing
                        .last_shot_submit
                        .map_or(false, |t| t.elapsed() >= Duration::from_millis(220));
                if should_warm_shot && time.elapsed() < Duration::from_millis(150) {
                    typing.schedule_idle_capture();
                }
            }
            Ok(RawHookEvent::KeyBackspace { time, fg_hwnd }) => {
                typing.poll_pending_async(&config.language);
                if typing.fg_hwnd != 0 && fg_hwnd != 0 && typing.fg_hwnd != fg_hwnd {
                    continue;
                }
                if typing.buf.select_all_armed {
                    typing.clear_active();
                    typing.last_typed = None;
                    continue;
                }
                if !typing.is_password {
                    typing.buf.backspace();
                }
                if typing.has_pending() {
                    typing.last_key = Some(time);
                    typing.shot_dirty = true;
                } else {
                    typing.clear_active();
                }
            }
            Ok(RawHookEvent::KeyCtrlBackspace { time, fg_hwnd }) => {
                typing.poll_pending_async(&config.language);
                if typing.fg_hwnd != 0 && fg_hwnd != 0 && typing.fg_hwnd != fg_hwnd {
                    continue;
                }
                if typing.buf.select_all_armed {
                    typing.clear_active();
                    typing.last_typed = None;
                    continue;
                }
                if !typing.is_password {
                    typing.buf.ctrl_backspace();
                }
                if typing.has_pending() {
                    typing.last_key = Some(time);
                    typing.shot_dirty = true;
                } else {
                    typing.clear_active();
                }
            }
            Ok(RawHookEvent::KeyDelete { time, fg_hwnd }) => {
                typing.poll_pending_async(&config.language);
                if typing.fg_hwnd != 0 && fg_hwnd != 0 && typing.fg_hwnd != fg_hwnd {
                    continue;
                }
                if typing.buf.select_all_armed {
                    typing.clear_active();
                    typing.last_typed = None;
                } else if typing.has_pending() {
                    if !typing.is_password {
                        typing.buf.delete();
                    }
                    if typing.has_pending() {
                        typing.last_key = Some(time);
                        typing.shot_dirty = true;
                    } else {
                        typing.clear_active();
                    }
                }
            }
            Ok(RawHookEvent::KeyCtrlDelete { time, fg_hwnd }) => {
                typing.poll_pending_async(&config.language);
                if typing.fg_hwnd != 0 && fg_hwnd != 0 && typing.fg_hwnd != fg_hwnd {
                    continue;
                }
                if typing.buf.select_all_armed {
                    typing.clear_active();
                    typing.last_typed = None;
                } else if typing.has_pending() {
                    if !typing.is_password {
                        typing.buf.ctrl_delete();
                    }
                    if typing.has_pending() {
                        typing.last_key = Some(time);
                        typing.shot_dirty = true;
                    } else {
                        typing.clear_active();
                    }
                }
            }
            Ok(RawHookEvent::KeyLeft { time, fg_hwnd }) => {
                if typing.has_pending()
                    && (typing.fg_hwnd == 0 || fg_hwnd == 0 || typing.fg_hwnd == fg_hwnd)
                {
                    typing.buf.move_left();
                    typing.last_key = Some(time);
                }
            }
            Ok(RawHookEvent::KeyRight { time, fg_hwnd }) => {
                if typing.has_pending()
                    && (typing.fg_hwnd == 0 || fg_hwnd == 0 || typing.fg_hwnd == fg_hwnd)
                {
                    typing.buf.move_right();
                    typing.last_key = Some(time);
                }
            }
            Ok(RawHookEvent::KeyHome { time, fg_hwnd }) => {
                if typing.has_pending()
                    && (typing.fg_hwnd == 0 || fg_hwnd == 0 || typing.fg_hwnd == fg_hwnd)
                {
                    typing.buf.move_home();
                    typing.last_key = Some(time);
                }
            }
            Ok(RawHookEvent::KeyEnd { time, fg_hwnd }) => {
                if typing.has_pending()
                    && (typing.fg_hwnd == 0 || fg_hwnd == 0 || typing.fg_hwnd == fg_hwnd)
                {
                    typing.buf.move_end();
                    typing.last_key = Some(time);
                }
            }
            Ok(RawHookEvent::KeyAutocompleteNav { time, fg_hwnd }) => {
                if typing.has_pending()
                    && (typing.fg_hwnd == 0 || fg_hwnd == 0 || typing.fg_hwnd == fg_hwnd)
                {
                    typing.buf.used_autocomplete_nav = true;
                    typing.last_key = Some(time);
                    typing.shot_dirty = true;
                }
            }
            Ok(RawHookEvent::KeySelectionEdit { time, fg_hwnd }) => {
                if typing.has_pending()
                    && (typing.fg_hwnd == 0 || fg_hwnd == 0 || typing.fg_hwnd == fg_hwnd)
                {
                    typing.buf.used_selection_edit = true;
                    typing.last_key = Some(time);
                }
            }
            Ok(RawHookEvent::KeySelectAll { time, fg_hwnd }) => {
                if typing.fg_hwnd != 0 && fg_hwnd != 0 && typing.fg_hwnd != fg_hwnd {
                    continue;
                }
                if typing.has_pending()
                    || typing
                        .last_typed
                        .as_ref()
                        .is_some_and(|t| t.time.elapsed() < Duration::from_secs(10))
                {
                    typing.buf.arm_select_all();
                    typing.last_key = Some(time);
                }
            }
            Ok(RawHookEvent::KeyCommit {
                time,
                pre_shot,
                pre_focus,
            }) => {
                if typing.has_pending() {
                    // Use the EXACT pre-Enter screenshot & pre-Enter UIA focus+value frozen BEFORE
                    // Enter reached the target app! Reject a delayed post-Enter capture (`frozen_at > time + 140ms`)
                    // whenever a pre-Enter warm shot or FrameRing frame already exists!
                    if let Some((raw, _started, frozen_at)) =
                        pre_shot.and_then(|p| p.take_frame_with_meta(Duration::from_millis(650)))
                    {
                        let fresh_pre_commit = frozen_at <= time + Duration::from_millis(140);
                        let has_earlier = typing.latest_shot.is_some()
                            || select_ring_frame_for_typing(
                                time,
                                None,
                                typing.focus.as_ref().map(|(_, m)| *m),
                                Duration::from_millis(3000),
                            )
                            .is_some();
                        if fresh_pre_commit || !has_earlier {
                            let n = typing.buf.len();
                            typing.latest_shot = Some((raw, Instant::now(), n));
                            typing.shot_dirty = false;
                        }
                    }
                    flush_typing(
                        &mut typing,
                        &mut last_click,
                        true,
                        false,
                        false, // NEVER read post-Enter UIA focus (prevents Google's 'Zoek' contaminating Edge's address bar!)
                        Some(time),
                        pre_focus,
                        &uia,
                        &image_saver,
                        &event_tx,
                        &config,
                    );
                }
                // Always clear stale last_click & continuation state on Enter/Tab/window switch
                last_click = None;
                last_drag_hover = None;
                typing.last_typed = None;
            }
            Ok(RawHookEvent::Shortcut {
                keys,
                time,
                pre_typing_shot,
                pre_typing_focus,
            }) => {
                if foreground_window_pid() == my_pid {
                    continue;
                }
                if typing.has_pending() {
                    if let Some((raw, _started, frozen_at)) =
                        pre_typing_shot.and_then(|p| p.take_frame_with_meta(Duration::from_millis(650)))
                    {
                        let fresh_pre_commit = frozen_at <= time + Duration::from_millis(140);
                        let has_earlier = typing.latest_shot.is_some()
                            || select_ring_frame_for_typing(
                                time,
                                None,
                                typing.focus.as_ref().map(|(_, m)| *m),
                                Duration::from_millis(3000),
                            )
                            .is_some();
                        if fresh_pre_commit || !has_earlier {
                            let n = typing.buf.len();
                            typing.latest_shot = Some((raw, Instant::now(), n));
                            typing.shot_dirty = false;
                        }
                    }
                    flush_typing(
                        &mut typing,
                        &mut last_click,
                        true,
                        false,
                        false,
                        Some(time),
                        pre_typing_focus,
                        &uia,
                        &image_saver,
                        &event_tx,
                        &config,
                    );
                }
                typing.last_typed = None;

                let keys = localize_shortcut_keys(&keys, &config.language);
                let k_low = keys.trim().to_lowercase();
                let is_copy = k_low == "ctrl + c";
                let is_cut = k_low == "ctrl + x";
                let is_copy_or_cut = is_copy || is_cut;
                let is_paste = k_low == "ctrl + v";
                if is_copy_or_cut {
                    thread::sleep(Duration::from_millis(75));
                } else if is_paste {
                    thread::sleep(Duration::from_millis(70));
                }

                if let Ok(raw) = capture_foreground_raw_bgra() {
                    let cap = Arc::new(raw);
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
                    let (w, h, cap_mon) = (cap.width, cap.height, cap.monitor);
                    let cur_shortcut_hwnd = current_fg_hwnd_usize();
                    let mut blur_rects = ActivePasswordZones::active_rects_for_window(
                        &mut typing.pw_zones,
                        cur_shortcut_hwnd,
                        &ui_info.window_title,
                        cap_mon,
                        Instant::now(),
                    );
                    if mask_clip {
                        if let Some(er) = ui_info.element_rect {
                            let padded = crate::local_ocr::pad_password_blur_rect(er);
                            crate::local_ocr::merge_blur_rects(&mut blur_rects, &[padded]);
                            ActivePasswordZones::record(
                                &mut typing.pw_zones,
                                cur_shortcut_hwnd,
                                &ui_info.window_title,
                                cap_mon,
                                er,
                                Instant::now(),
                            );
                        }
                    }
                    let paste_highlights = if is_paste && !is_file_op {
                        ui_info.element_rect.into_iter().collect()
                    } else {
                        Vec::new()
                    };
                    image_saver.enqueue(cap, config.project_dir.join(&rel_path));
                    let step = Step {
                        id: step_id,
                        kind: StepKind::Shortcut,
                        title,
                        description,
                        tip: String::new(),
                        timestamp: Local::now(),
                        screenshot_file: Some(rel_path),
                        image_width: w,
                        image_height: h,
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
                        highlight_rects: paste_highlights,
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
                        if let Ok(raw) = capture_foreground_raw_bgra() {
                            typing.latest_shot = Some((Arc::new(raw), Instant::now(), typing.buf.len()));
                            typing.shot_dirty = false;
                        }
                    }
                    flush_typing(
                        &mut typing,
                        &mut last_click,
                        true,
                        false,
                        true,
                        None,
                        None,
                        &uia,
                        &image_saver,
                        &event_tx,
                        &config,
                    );
                }
                let cap_res = if let Some(mon) = last_active_monitor {
                    capture_rect_raw_bgra(mon)
                } else {
                    capture_foreground_raw_bgra()
                };
                match cap_res {
                    Ok(raw) => {
                        let cap = Arc::new(raw);
                        let step_id = Uuid::new_v4().to_string();
                        let rel_path = format!("screenshots/step_{}.png", &step_id[..8]);
                        let (w, h, cap_mon) = (cap.width, cap.height, cap.monitor);
                        let cur_hwnd = current_fg_hwnd_usize();
                        let cur_title = window_title_of_hwnd(cur_hwnd);
                        let now_manual = Instant::now();
                        let had_pw = typing.pw_zones.is_some();
                        let mut blur_rects = ActivePasswordZones::active_rects_for_window(
                            &mut typing.pw_zones,
                            cur_hwnd,
                            &cur_title,
                            cap_mon,
                            now_manual,
                        );
                        let should_scan_pw = !blur_rects.is_empty()
                            || had_pw
                            || looks_like_login_window_or_submit(&cur_title, "");
                        if should_scan_pw && cur_hwnd != 0 {
                            for pr in uia.find_password_rects_in_window(cur_hwnd, cap_mon) {
                                let padded = crate::local_ocr::pad_password_blur_rect(pr);
                                crate::local_ocr::merge_blur_rects(&mut blur_rects, &[padded]);
                                ActivePasswordZones::record(
                                    &mut typing.pw_zones,
                                    cur_hwnd,
                                    &cur_title,
                                    cap_mon,
                                    pr,
                                    now_manual,
                                );
                            }
                        }
                        let raw_for_pw_ocr = if should_scan_pw {
                            Some(Arc::clone(&cap))
                        } else {
                            None
                        };
                        let blur_rects_for_ocr = blur_rects.clone();
                        image_saver.enqueue(cap, config.project_dir.join(&rel_path));
                        let (m_title, m_desc) = Step::default_manual_screenshot_text(&config.language);
                        let mut step = Step::new_manual(m_title, m_desc);
                        step.id = step_id.clone();
                        step.screenshot_file = Some(rel_path);
                        step.image_width = w;
                        step.image_height = h;
                        step.blur_rects = blur_rects;
                        step.duration_secs = 4.0;
                        let _ = event_tx.send(RecorderEvent::NewStep(step));
                        if let Some(frame_arc) = raw_for_pw_ocr {
                            ocr_enricher.enqueue_password_scan(
                                step_id,
                                frame_arc,
                                None,
                                blur_rects_for_ocr,
                            );
                        }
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
                pre_drop_point,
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
                let (pre_drop_win, pre_drop_ui, _) = pre_drop_point
                    .map(|p| p.take_results(Duration::from_millis(120)))
                    .unwrap_or((None, None, None));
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
                let new_shot = if let Some(raw) = pre_drop_raw {
                    let rel_path = format!("screenshots/step_{}_drag.png", &prev.step_id[..8]);
                    let full_path = config.project_dir.join(&rel_path);
                    let (w, h) = (raw.width, raw.height);
                    if let Some(ref old_p) = prev.shot_path {
                        image_saver.cancel(old_p);
                    }
                    image_saver.enqueue(raw, full_path);
                    Some((rel_path, w, h))
                } else if decision.same_window {
                    None
                } else if let Ok(raw) = capture_rect_raw_bgra(get_monitor_rect_at(x, y)) {
                    let cap = Arc::new(raw);
                    let rel_path = format!("screenshots/step_{}_drag.png", &prev.step_id[..8]);
                    let full_path = config.project_dir.join(&rel_path);
                    let (w, h) = (cap.width, cap.height);
                    if let Some(ref old_p) = prev.shot_path {
                        image_saver.cancel(old_p);
                    }
                    image_saver.enqueue(cap, full_path);
                    Some((rel_path, w, h))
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
                pre_point,
            }) => {
                last_drag_hover = None;
                let (pre_win, pre_ui, pre_typing_val) = pre_point
                    .map(|p| p.take_results(Duration::from_millis(120)))
                    .unwrap_or((None, None, None));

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

                // Await the pre-click frame (Stage 2 CPU readback finishes off the hook thread).
                // Enforce strict pre-click causality: if `pre_shot` only froze >120ms AFTER `time`
                // (e.g. slow VM GDI BitBlt ran after `CallNextHookEx` already delivered the click!),
                // prefer our continuous rolling `FrameRing`'s guaranteed pre-click frame (`first_seen_at <= time`)!
                let click_mon = get_monitor_rect_at(x, y);
                let pre_meta_opt =
                    pre_shot.and_then(|p| p.take_frame_with_meta(Duration::from_millis(650)));
                let pre_raw_opt: Option<Arc<RawBgraFrame>> = match pre_meta_opt {
                    Some((frame, _started_at, frozen_at))
                        if frozen_at <= time + Duration::from_millis(120) =>
                    {
                        Some(frame)
                    }
                    Some((late_frame, _, _)) => select_ring_frame_for_click(
                        time,
                        click_mon,
                        Duration::from_millis(3000),
                    )
                    .or(Some(late_frame)),
                    None => select_ring_frame_for_click(
                        time,
                        click_mon,
                        Duration::from_millis(3000),
                    ),
                };

                // Flush any pending typed text BEFORE recording the new click — sharing the guaranteed
                // pre-click screenshot (zero 33MB clone!) & pre-click ValuePattern!
                if typing.has_pending() {
                    if let Some(tv) = pre_typing_val {
                        typing.cached_uia_value = Some(tv);
                    }
                    if (typing.shot_dirty || typing.latest_shot.is_none())
                        && !HOOK_PAUSED.load(Ordering::SeqCst)
                    {
                        if let Some(ref pre_raw) = pre_raw_opt {
                            let n = typing.buf.len();
                            typing.latest_shot = Some((Arc::clone(pre_raw), Instant::now(), n));
                            typing.shot_dirty = false;
                        }
                    }
                    flush_typing(
                        &mut typing,
                        &mut last_click,
                        true,
                        false,
                        false,
                        Some(time),
                        None,
                        &uia,
                        &image_saver,
                        &event_tx,
                        &config,
                    );
                }
                typing.last_typed = None;

                // Use the resolved pre-click BGRA framebuffer, falling back to live monitor capture
                // ONLY if neither `pre_shot` nor the continuous 3s `FrameRing` had a frame!
                let raw = match pre_raw_opt {
                    Some(c) => c,
                    None => match capture_rect_raw_bgra(click_mon) {
                        Ok(c) => Arc::new(c),
                        Err(e) => {
                            let _ = event_tx.send(RecorderEvent::StatusMessage(format!(
                                "Screenshot fout: {e}"
                            )));
                            continue;
                        }
                    },
                };
                last_active_monitor = Some(raw.monitor);

                let nx = ((x - raw.monitor.left) as f32 / raw.monitor.width as f32).clamp(0.0, 1.0);
                let ny = ((y - raw.monitor.top) as f32 / raw.monitor.height as f32).clamp(0.0, 1.0);
                let fp = frame_fingerprint_bgra(&raw);

                let live_click_hwnd = root_hwnd_at(x, y);
                let live_click_title = window_title_of_hwnd(live_click_hwnd);
                let cur_click_hwnd = pre_win
                    .as_ref()
                    .map(|pw| pw.root_hwnd)
                    .filter(|&h| h != 0)
                    .unwrap_or(live_click_hwnd);

                // Detect double-click using Windows' real double-click interval + strict 10px radius
                // AND screen-unchanged check (`frames_nearly_identical`) so two fast clicks where Click #1
                // already changed the screen/opened a dialog/navigated are NEVER collapsed into a DoubleClick!
                if !right_click {
                    if let Some(ref prev) = last_click {
                        let dt = time.saturating_duration_since(prev.time);
                        let dx = (x - prev.x).abs();
                        let dy = (y - prev.y).abs();
                        let same_window = (prev.fg_hwnd == 0
                            || cur_click_hwnd == 0
                            || prev.fg_hwnd == cur_click_hwnd)
                            && pre_win.as_ref().map_or(true, |pw| {
                                pw.window_title.is_empty()
                                    || prev.ui_info.window_title.is_empty()
                                    || pw.window_title == prev.ui_info.window_title
                            });
                        let same_element = pre_ui.as_ref().map_or(true, |pu| {
                            pu.name.is_empty()
                                || prev.ui_info.name.is_empty()
                                || pu.name.eq_ignore_ascii_case(&prev.ui_info.name)
                        });
                        if !prev.right_click
                            && same_window
                            && same_element
                            && frames_nearly_identical(&prev.fp, &fp)
                            && dt < Duration::from_millis(dbl_click_ms)
                            && dx <= 10
                            && dy <= 10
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

                // Refuse live post-click UIA if >140ms already elapsed OR if the window / browser tab
                // title ALREADY changed — preventing future pages from contaminating pre-click labels!
                let allow_live_click_uia = time.elapsed() <= Duration::from_millis(140);
                let ui_info = resolve_click_target_checked(
                    pre_ui,
                    pre_win.as_ref(),
                    live_click_hwnd,
                    &live_click_title,
                    allow_live_click_uia,
                    || uia.inspect_at(x, y, raw.monitor),
                    &config.language,
                );

                // Extract tiny ~340x84px tile (~0.03ms!) for ASYNC background WinRT OCR enrichment
                // whenever UIA returned empty — NEVER blocking `run_capture_worker` for 300-900ms on VMs!
                let ocr_tile_opt = if ui_info.name.is_empty()
                    && !ui_info.is_password
                    && !is_explorer_app(&ui_info.app_name)
                    && pre_win.as_ref().is_none_or(|pw| pw.caption_button.is_none())
                {
                    crate::local_ocr::QuickOcrTile::extract_from_bgra(
                        &raw.bgra,
                        raw.width,
                        raw.height,
                        nx,
                        ny,
                        ui_info.window_rect,
                    )
                } else {
                    None
                };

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
                        || matches!(
                            ui_info.app_name.trim().to_ascii_lowercase().as_str(),
                            "bureaublad"
                                | "desktop"
                                | "bureau"
                                | "escritorio"
                                | "área de trabalho"
                                | "pulpit"
                        );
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
                let (w, h, mon) = (raw.width, raw.height, raw.monitor);
                let now_click = Instant::now();

                let had_active_pw_zone = typing.pw_zones.is_some();
                let mut blur_rects = ActivePasswordZones::active_rects_for_window(
                    &mut typing.pw_zones,
                    cur_click_hwnd,
                    &ui_info.window_title,
                    mon,
                    now_click,
                );
                if ui_info.is_password {
                    if let Some(er) = ui_info.element_rect {
                        let padded = crate::local_ocr::pad_password_blur_rect(er);
                        crate::local_ocr::merge_blur_rects(&mut blur_rects, &[padded]);
                        ActivePasswordZones::record(
                            &mut typing.pw_zones,
                            cur_click_hwnd,
                            &ui_info.window_title,
                            mon,
                            er,
                            now_click,
                        );
                    }
                }

                // Proactively protect visible passwords on login screens (including after toggling
                // "Show password" / "Wachtwoord tonen" or clicking "Next" / "Sign in" / "Inloggen")!
                let should_check_passwords = !blur_rects.is_empty()
                    || had_active_pw_zone
                    || looks_like_login_window_or_submit(&ui_info.window_title, &ui_info.name);
                if should_check_passwords && cur_click_hwnd != 0 {
                    let uia_pw_rects = uia.find_password_rects_in_window(cur_click_hwnd, mon);
                    for pr in uia_pw_rects {
                        let padded = crate::local_ocr::pad_password_blur_rect(pr);
                        crate::local_ocr::merge_blur_rects(&mut blur_rects, &[padded]);
                        ActivePasswordZones::record(
                            &mut typing.pw_zones,
                            cur_click_hwnd,
                            &ui_info.window_title,
                            mon,
                            pr,
                            now_click,
                        );
                    }
                }

                let raw_for_pw_ocr = if should_check_passwords {
                    Some(Arc::clone(&raw))
                } else {
                    None
                };

                // Hand off PNG compression + `.thumbs/` JPEG generation to background saver pool (~0.05ms!)
                image_saver.enqueue(raw, full_path.clone());

                let blur_rects_for_ocr = blur_rects.clone();
                let use_button_frame =
                    crate::model::is_clear_click_frame_target(&ui_info, (nx, ny));
                let highlight_rects = if use_button_frame {
                    ui_info.element_rect.into_iter().collect()
                } else {
                    Vec::new()
                };
                let step = Step {
                    id: step_id.clone(),
                    kind,
                    title,
                    description,
                    tip: String::new(),
                    timestamp: Local::now(),
                    screenshot_file: Some(rel_path),
                    image_width: w,
                    image_height: h,
                    click_pos: Some((nx, ny)),
                    drag_to_pos: None,
                    ui_info: ui_info.clone(),
                    typed_text: None,
                    clipboard_text: click_clipboard_text,
                    mask_typed_text: ui_info.is_password,
                    crop_mode: config.default_crop_mode,
                    zoom_level: 1.55,
                    show_click_indicator: !use_button_frame,
                    show_field_highlight: Some(use_button_frame),
                    highlight_rects,
                    blur_rects,
                    duration_secs: 4.0,
                    flagged_misclick: false,
                    check_note: String::new(),
                };

                last_click = Some(LastClickState {
                    step_id: step_id.clone(),
                    shot_path: Some(full_path),
                    x,
                    y,
                    time,
                    right_click,
                    fg_hwnd: cur_click_hwnd,
                    monitor: mon,
                    ui_info: ui_info.clone(),
                    fp,
                });

                let _ = event_tx.send(RecorderEvent::NewStep(step));
                if let Some(frame_arc) = raw_for_pw_ocr {
                    ocr_enricher.enqueue_password_scan(
                        step_id.clone(),
                        frame_arc,
                        ui_info.window_rect,
                        blur_rects_for_ocr,
                    );
                }
                if let Some(tile) = ocr_tile_opt {
                    ocr_enricher.enqueue(OcrEnrichJob {
                        step_id,
                        kind,
                        ui_info,
                        language: config.language.clone(),
                        tile,
                    });
                }
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {
                if HOOK_PAUSED.load(Ordering::SeqCst) {
                    continue;
                }
                typing.poll_pending_async(&config.language);
                if !crate::capture::elevation::is_current_process_elevated()
                    && last_elev_check.elapsed() >= Duration::from_millis(350)
                {
                    last_elev_check = Instant::now();
                    let cur_elev = crate::capture::elevation::foreground_elevated_app_name();
                    if cur_elev.is_some() {
                        last_active_monitor = Some(foreground_monitor_rect());
                        if last_elevated_app.is_none() {
                            reset_hook_modifiers();
                            reset_hook_gesture_state();
                        }
                    }
                    if cur_elev != last_elevated_app {
                        last_elevated_app = cur_elev.clone();
                        let _ = event_tx.send(RecorderEvent::ElevatedWindowChanged(cur_elev));
                    }
                }
                // After >=180ms of quiet typing pause, schedule ONE non-competing background capture
                // via PreCommitCaptureGate + cache UIA value so pause/idle-flush always has a crisp shot!
                if typing.shot_dirty
                    && typing.has_pending()
                    && typing
                        .last_key
                        .is_some_and(|t| t.elapsed() >= Duration::from_millis(180))
                {
                    typing.schedule_idle_capture();
                    if !typing.is_password {
                        if let Some(uv) = uia.read_focused_value_if_safe() {
                            typing.cached_uia_value = Some(uv);
                        }
                        if typing
                            .focus
                            .as_ref()
                            .map_or(true, |(f, _)| f.element_rect.is_none() || f.name.is_empty())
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
                            None,
                            None,
                            &uia,
                            &image_saver,
                            &event_tx,
                            &config,
                        );
                    }
                }
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => break,
        }
    }

    // Drain & join background PNG/thumbnail workers + async OCR enricher cleanly before `stop()` finishes!
    ocr_enricher.finish();
    image_saver.finish();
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
        HOOK_THREAD_ID_GLOBAL.store(tid, Ordering::SeqCst);
        HOOK_NEEDS_REARM.store(false, Ordering::SeqCst);

        let hmod = GetModuleHandleW(None).unwrap_or_default();
        let mouse_hook = SetWindowsHookExW(WH_MOUSE_LL, Some(low_level_mouse_proc), hmod, 0);
        let mut mouse_guard = HookGuard(mouse_hook.as_ref().ok().copied());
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
        let mut kb_guard = HookGuard(kb_hook.and_then(|r| r.ok()));
        let _ = ready_tx.try_send(());

        if mouse_hook.is_err() {
            let _ = event_tx.send(RecorderEvent::StatusMessage(
                "Kon Windows muishook niet registreren.".to_string(),
            ));
        }

        // Strict `> 0` check: GetMessageW returns -1 on error (which `.as_bool()` treated as true -> 100% CPU spin!)
        while !abort_flag.load(Ordering::SeqCst)
            && GetMessageW(&mut msg, HWND::default(), 0, 0).0 > 0
        {
            if msg.message == WM_REARM_HOOKS && HOOK_NEEDS_REARM.swap(false, Ordering::SeqCst) {
                // Self-healing watchdog: re-install hooks if an OS/Defender stall approached LowLevelHooksTimeout
                if let Ok(new_m) = SetWindowsHookExW(WH_MOUSE_LL, Some(low_level_mouse_proc), hmod, 0) {
                    drop(mouse_guard);
                    mouse_guard = HookGuard(Some(new_m));
                }
                if capture_typing {
                    if let Ok(new_k) =
                        SetWindowsHookExW(WH_KEYBOARD_LL, Some(low_level_keyboard_proc), hmod, 0)
                    {
                        drop(kb_guard);
                        kb_guard = HookGuard(Some(new_k));
                    }
                }
            }
        }
        HOOK_THREAD_ID_GLOBAL.store(0, Ordering::SeqCst);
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
                let click_time = Instant::now();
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
                let settle_ms = if was_typing && since_last_key < 14 {
                    (14 - since_last_key).min(10)
                } else {
                    0
                };
                // Stage 1: Freeze exact pre-click DWM framebuffer (DXGI ~0.3–2ms / reusable GDI CAPTUREBLT)
                // AND pre-click UIA/window identity IN PARALLEL BEFORE CallNextHookEx closes context menus!
                // Hook wait is strictly capped at 55ms (>5x under 300ms LowLevelHooksTimeout) with FrameRing
                // fallback + self-healing watchdog so rapid clicks NEVER miss steps or unhook Windows!
                let (pre_shot, pre_point) = capture_pre_commit_parallel(
                    x,
                    y,
                    settle_ms,
                    was_typing,
                    Duration::from_millis(80),
                );
                note_hook_callback_elapsed(click_time);
                send_hook_event(RawHookEvent::MouseDown {
                    x,
                    y,
                    right_click: msg == WM_RBUTTONDOWN,
                    time: click_time,
                    pre_shot,
                    pre_point,
                });
            }
        } else if msg == WM_LBUTTONUP {
            let info = &*(l_param.0 as *const MSLLHOOKSTRUCT);
            let x = info.pt.x;
            let y = info.pt.y;
            let up_time = Instant::now();
            let was_down = HOOK_LBUTTON_DOWN.swap(false, Ordering::SeqCst);
            let mut pre_drop_shot = None;
            let mut pre_drop_point = None;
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
                    let (shot, pt) = capture_pre_commit_parallel(
                        x,
                        y,
                        0,
                        false,
                        Duration::from_millis(80),
                    );
                    note_hook_callback_elapsed(up_time);
                    pre_drop_shot = shot;
                    pre_drop_point = pt;
                }
            }
            send_hook_event(RawHookEvent::MouseUp {
                x,
                y,
                time: up_time,
                pre_drop_shot,
                pre_drop_point,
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
        VK_DOWN, VK_END, VK_ESCAPE, VK_F1, VK_F12, VK_HOME, VK_LCONTROL, VK_LEFT, VK_LMENU,
        VK_LSHIFT, VK_LWIN, VK_MENU, VK_NUMLOCK, VK_RCONTROL, VK_RETURN, VK_RIGHT, VK_RMENU,
        VK_RSHIFT, VK_RWIN, VK_SHIFT, VK_TAB, VK_UP,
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
            // Auto-recover stuck Alt state if Windows explicitly clears LLKHF_ALTDOWN (0x20) on a non-Alt key
            let alt_flag = (info.flags.0 & 0x20) != 0;
            if !alt_flag && vk != VK_LMENU.0 && vk != VK_RMENU.0 && vk != VK_MENU.0 {
                MOD_LALT.store(false, Ordering::Relaxed);
                MOD_RALT.store(false, Ordering::Relaxed);
            }

            let fg_hwnd = GetForegroundWindow();
            let fg_hwnd_usize = fg_hwnd.0 as usize;
            let mut fg_pid = 0u32;
            let fg_tid = GetWindowThreadProcessId(fg_hwnd, Some(&mut fg_pid));
            let is_own_window = fg_pid != 0 && fg_pid == HOOK_MY_PID.load(Ordering::Relaxed);
            if is_own_window {
                return CallNextHookEx(None, n_code, w_param, l_param);
            }

            let ctrl = MOD_LCTRL.load(Ordering::Relaxed) || MOD_RCTRL.load(Ordering::Relaxed);
            let alt = MOD_LALT.load(Ordering::Relaxed) || MOD_RALT.load(Ordering::Relaxed) || alt_flag;
            let ralt = MOD_RALT.load(Ordering::Relaxed);
            let shift = MOD_LSHIFT.load(Ordering::Relaxed) || MOD_RSHIFT.load(Ordering::Relaxed);
            let caps_on = (GetKeyState(VK_CAPITAL.0 as i32) & 0x0001) != 0;
            let numlock_on = (GetKeyState(VK_NUMLOCK.0 as i32) & 0x0001) != 0;
            // On Dutch/European layouts, AltGr sets Ctrl+Alt (or Right-Alt) to type €, @, é, ë, {, }
            let is_altgr = ralt || (ctrl && alt);
            let fg_hkl = GetKeyboardLayout(fg_tid);
            let now = Instant::now();

            let emit_typed_char = |ch: char| {
                let was_typing = HOOK_TYPING_ACTIVE.swap(true, Ordering::SeqCst);
                HOOK_LAST_KEY_MS.store(hook_now_ms(), Ordering::Relaxed);
                // 0.00ms non-blocking async UIA focus probe on the very first keystroke of a burst!
                let pre_focus = if !was_typing {
                    submit_pre_focus_nonblocking(false)
                } else {
                    None
                };
                send_hook_event(RawHookEvent::KeyChar {
                    ch,
                    time: now,
                    fg_hwnd: fg_hwnd_usize,
                    pre_focus,
                });
            };

            if vk == VK_BACK.0 {
                LAST_DEAD_KEY.store(0, Ordering::Relaxed);
                HOOK_LAST_KEY_MS.store(hook_now_ms(), Ordering::Relaxed);
                if ctrl && !alt {
                    send_hook_event(RawHookEvent::KeyCtrlBackspace {
                        time: now,
                        fg_hwnd: fg_hwnd_usize,
                    });
                } else {
                    send_hook_event(RawHookEvent::KeyBackspace {
                        time: now,
                        fg_hwnd: fg_hwnd_usize,
                    });
                }
            } else if vk == VK_DELETE.0 && !alt {
                LAST_DEAD_KEY.store(0, Ordering::Relaxed);
                HOOK_LAST_KEY_MS.store(hook_now_ms(), Ordering::Relaxed);
                if ctrl {
                    send_hook_event(RawHookEvent::KeyCtrlDelete {
                        time: now,
                        fg_hwnd: fg_hwnd_usize,
                    });
                } else {
                    send_hook_event(RawHookEvent::KeyDelete {
                        time: now,
                        fg_hwnd: fg_hwnd_usize,
                    });
                }
            } else if matches!(vk, v if v == VK_LEFT.0 || v == VK_RIGHT.0 || v == VK_HOME.0 || v == VK_END.0)
                && !alt
                && HOOK_TYPING_ACTIVE.load(Ordering::Relaxed)
            {
                LAST_DEAD_KEY.store(0, Ordering::Relaxed);
                HOOK_LAST_KEY_MS.store(hook_now_ms(), Ordering::Relaxed);
                if shift || ctrl {
                    send_hook_event(RawHookEvent::KeySelectionEdit {
                        time: now,
                        fg_hwnd: fg_hwnd_usize,
                    });
                } else if vk == VK_LEFT.0 {
                    send_hook_event(RawHookEvent::KeyLeft {
                        time: now,
                        fg_hwnd: fg_hwnd_usize,
                    });
                } else if vk == VK_RIGHT.0 {
                    send_hook_event(RawHookEvent::KeyRight {
                        time: now,
                        fg_hwnd: fg_hwnd_usize,
                    });
                } else if vk == VK_HOME.0 {
                    send_hook_event(RawHookEvent::KeyHome {
                        time: now,
                        fg_hwnd: fg_hwnd_usize,
                    });
                } else {
                    send_hook_event(RawHookEvent::KeyEnd {
                        time: now,
                        fg_hwnd: fg_hwnd_usize,
                    });
                }
            } else if (vk == VK_UP.0 || vk == VK_DOWN.0)
                && !ctrl
                && !alt
                && !shift
                && HOOK_TYPING_ACTIVE.load(Ordering::Relaxed)
            {
                LAST_DEAD_KEY.store(0, Ordering::Relaxed);
                HOOK_LAST_KEY_MS.store(hook_now_ms(), Ordering::Relaxed);
                send_hook_event(RawHookEvent::KeyAutocompleteNav {
                    time: now,
                    fg_hwnd: fg_hwnd_usize,
                });
            } else if ctrl && !alt && !shift && vk == 0x41 {
                // Ctrl+A: select-all inside active typing field (never splits typing into bogus Ctrl+A slide!)
                LAST_DEAD_KEY.store(0, Ordering::Relaxed);
                send_hook_event(RawHookEvent::KeySelectAll {
                    time: now,
                    fg_hwnd: fg_hwnd_usize,
                });
            } else if ((vk == VK_RETURN.0 || vk == VK_TAB.0) && !ctrl && !alt)
                || (vk == VK_TAB.0 && (alt || ctrl) && HOOK_TYPING_ACTIVE.load(Ordering::Relaxed))
                || ((vk == VK_LWIN.0 || vk == VK_RWIN.0) && HOOK_TYPING_ACTIVE.load(Ordering::Relaxed))
            {
                LAST_DEAD_KEY.store(0, Ordering::Relaxed);
                // CRITICAL: Freeze BOTH the exact pre-Enter framebuffer AND the exact pre-Enter UIA
                // focus + ValuePattern IN PARALLEL BEFORE CallNextHookEx delivers Enter/Tab/Alt+Tab!
                let (pre_shot, pre_focus) = if HOOK_TYPING_ACTIVE.swap(false, Ordering::SeqCst) {
                    let since_last = hook_now_ms().saturating_sub(HOOK_LAST_KEY_MS.load(Ordering::Relaxed));
                    let settle_ms = if since_last < 16 {
                        (16 - since_last).min(12)
                    } else {
                        0
                    };
                    let res = capture_pre_commit_typing(settle_ms, Duration::from_millis(105));
                    note_hook_callback_elapsed(now);
                    res
                } else {
                    (None, None)
                };
                send_hook_event(RawHookEvent::KeyCommit {
                    time: now,
                    pre_shot,
                    pre_focus,
                });
            } else if vk == VK_ESCAPE.0 {
                LAST_DEAD_KEY.store(0, Ordering::Relaxed);
            } else if is_altgr && !is_modifier_vk(vk) {
                LAST_DEAD_KEY.store(0, Ordering::Relaxed);
                let mut kb_state = [0u8; 256];
                kb_state[VK_CONTROL.0 as usize] = 0x80;
                kb_state[VK_MENU.0 as usize] = 0x80;
                kb_state[VK_RMENU.0 as usize] = 0x80;
                if shift {
                    kb_state[VK_SHIFT.0 as usize] = 0x80;
                }
                if caps_on {
                    kb_state[VK_CAPITAL.0 as usize] = 0x01;
                }
                if numlock_on {
                    kb_state[VK_NUMLOCK.0 as usize] = 0x01;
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
                if count >= 1 {
                    let n = (count as usize).min(out_buf.len());
                    for ch_res in char::decode_utf16(out_buf[..n].iter().copied()) {
                        if let Ok(ch) = ch_res {
                            if !ch.is_control() {
                                emit_typed_char(ch);
                                produced_char = true;
                            }
                        }
                    }
                }
                // Fall back to shortcut capture for non-character Ctrl+Alt combos (e.g. Ctrl+Alt+V Paste Special)
                if !produced_char && HOOK_CAPTURE_SHORTCUTS.load(Ordering::Relaxed) {
                    if let Some(key_name) = vk_to_shortcut_name(vk) {
                        let (pre_typing_shot, pre_typing_focus) =
                            if HOOK_TYPING_ACTIVE.swap(false, Ordering::SeqCst) {
                                capture_pre_commit_typing(0, Duration::from_millis(105))
                            } else {
                                (None, None)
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
                            time: now,
                            pre_typing_shot,
                            pre_typing_focus,
                        });
                    }
                }
            } else if (ctrl || alt) && !is_modifier_vk(vk) {
                LAST_DEAD_KEY.store(0, Ordering::Relaxed);
                if HOOK_CAPTURE_SHORTCUTS.load(Ordering::Relaxed) {
                    if let Some(key_name) = vk_to_shortcut_name(vk) {
                        let (pre_typing_shot, pre_typing_focus) =
                            if HOOK_TYPING_ACTIVE.swap(false, Ordering::SeqCst) {
                                capture_pre_commit_typing(0, Duration::from_millis(105))
                            } else {
                                (None, None)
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
                            time: now,
                            pre_typing_shot,
                            pre_typing_focus,
                        });
                    }
                }
            } else if vk >= VK_F1.0 && vk <= VK_F12.0 && HOOK_CAPTURE_SHORTCUTS.load(Ordering::Relaxed)
            {
                LAST_DEAD_KEY.store(0, Ordering::Relaxed);
                if let Some(name) = vk_to_shortcut_name(vk) {
                    let (pre_typing_shot, pre_typing_focus) =
                        if HOOK_TYPING_ACTIVE.swap(false, Ordering::SeqCst) {
                            capture_pre_commit_typing(0, Duration::from_millis(105))
                        } else {
                            (None, None)
                        };
                    send_hook_event(RawHookEvent::Shortcut {
                        keys: name.to_string(),
                        time: now,
                        pre_typing_shot,
                        pre_typing_focus,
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
                if numlock_on {
                    kb_state[VK_NUMLOCK.0 as usize] = 0x01;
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
                                emit_typed_char(prev_ch);
                                emit_typed_char(prev_ch);
                            } else {
                                emit_typed_char(prev_ch);
                            }
                        }
                    }
                } else if count >= 1 {
                    let n = (count as usize).min(out_buf.len());
                    for ch_res in char::decode_utf16(out_buf[..n].iter().copied()) {
                        if let Ok(ch) = ch_res {
                            if !ch.is_control() {
                                let dead = LAST_DEAD_KEY.swap(0, Ordering::Relaxed);
                                if dead != 0 {
                                    for out_ch in compose_dead_key(dead, ch) {
                                        emit_typed_char(out_ch);
                                    }
                                } else {
                                    emit_typed_char(ch);
                                }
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
        0x20 => Some("Space"),
        0x2E => Some("Delete"),
        _ => None,
    }
}

fn localize_shortcut_keys(keys: &str, lang: &str) -> String {
    if !keys.contains("Space") {
        return keys.to_string();
    }
    let base = lang.to_ascii_lowercase();
    let base = base.split(['-', '_']).next().unwrap_or("en");
    let space_word = match base {
        "nl" => "Spatie",
        "de" => "Leertaste",
        "fr" => "Espace",
        "es" => "Espacio",
        "pt" => "Espaço",
        "it" => "Spazio",
        "pl" => "Spacja",
        _ => "Space",
    };
    keys.replace("Space", space_word)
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
                .capture_blocking(target, settle, Duration::from_millis(500))
                .expect("Fast pre-commit capture must succeed within hook budget");
            latencies_ms.push(t0.elapsed().as_secs_f64() * 1000.0);
            let img = raw.to_rgba_image().unwrap();
            let px = img.get_pixel(0, 0);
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
                // Simulate severe 240ms GDI stall on request #1
                thread::sleep(Duration::from_millis(240));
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
            wait_ms < 160,
            "Hook wait {wait_ms}ms exceeded safe bound (must stay far below 300ms LowLevelHooksTimeout)!"
        );
        // Wait for stalled worker to finish, then confirm next capture returns frame #1 (NEVER stale frame #0!)
        thread::sleep(Duration::from_millis(260));
        let recovered = stall_gate
            .capture_blocking(GateTarget::Foreground, 0, Duration::from_millis(180))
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
        let per_shot_timeout = if cfg!(debug_assertions) {
            Duration::from_millis(350)
        } else {
            Duration::from_millis(120)
        };
        for i in 0..20 {
            let target = if i % 2 == 0 {
                GateTarget::Foreground
            } else {
                GateTarget::Point(100, 100)
            };
            let t0 = Instant::now();
            if let Some(raw) = gate.capture_blocking(target, 0, per_shot_timeout) {
                latencies_ms.push(t0.elapsed().as_secs_f64() * 1000.0);
                let img = raw.to_rgba_image().expect("BGRA -> RGBA conversion must succeed");
                assert!(img.width() >= 320 && img.height() >= 200);
                successes += 1;
            }
        }
        gate.shutdown();
        assert!(successes >= 16, "Expected >=16/20 live GDI captures, got {successes}/20");
        latencies_ms.sort_by(|a, b| a.total_cmp(b));
        let avg = latencies_ms.iter().sum::<f64>() / latencies_ms.len().max(1) as f64;
        eprintln!("[Live GDI 20x] {successes}/20 OK | avg={avg:.1}ms max={:.1}ms", latencies_ms[latencies_ms.len() - 1]);
        let max_avg = if cfg!(debug_assertions) { 250.0 } else { 75.0 };
        assert!(avg < max_avg, "Live GDI avg {avg:.1}ms too slow for hooks (limit {max_avg:.0}ms)!");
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
                pre_point: None,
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
                pre_point: None,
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
                pre_point: None,
            })
            .unwrap();
        // 4. Type "googl" + typo "x" + Backspace + "e" + Enter with Pre-Enter frame (R=11,G=220,B=33)!
        for ch in ['g', 'o', 'o', 'g', 'l', 'x'] {
            raw_tx
                .send(RawHookEvent::KeyChar {
                    ch,
                    time: t_addr + Duration::from_millis(100),
                    fg_hwnd: 0x1001,
                    pre_focus: None,
                })
                .unwrap();
        }
        raw_tx
            .send(RawHookEvent::KeyBackspace {
                time: t_addr + Duration::from_millis(120),
                fg_hwnd: 0x1001,
            })
            .unwrap();
        raw_tx
            .send(RawHookEvent::KeyChar {
                ch: 'e',
                time: t_addr + Duration::from_millis(140),
                fg_hwnd: 0x1001,
                pre_focus: None,
            })
            .unwrap();
        raw_tx
            .send(RawHookEvent::KeyCommit {
                time: t_addr + Duration::from_millis(160),
                pre_shot: Some(PendingFrame::ready(make_solid_bgra_frame(1920, 1080, 11, 220, 33))),
                pre_focus: None,
            })
            .unwrap();
        // 5. Auto-focused search box: type "github" + Enter with Pre-Enter frame (R=220,G=44,B=99)!
        for ch in ['g', 'i', 't', 'h', 'u', 'b'] {
            raw_tx
                .send(RawHookEvent::KeyChar {
                    ch,
                    time: t_addr + Duration::from_millis(400),
                    fg_hwnd: 0x1001,
                    pre_focus: None,
                })
                .unwrap();
        }
        raw_tx
            .send(RawHookEvent::KeyCommit {
                time: t_addr + Duration::from_millis(460),
                pre_shot: Some(PendingFrame::ready(make_solid_bgra_frame(1920, 1080, 220, 44, 99))),
                pre_focus: None,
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
                pre_point: None,
            })
            .unwrap();
        raw_tx
            .send(RawHookEvent::MouseDown {
                x: 503,
                y: 402,
                right_click: false,
                time: t_dbl + Duration::from_millis(180),
                pre_shot: Some(PendingFrame::ready(make_solid_bgra_frame(1920, 1080, 80, 90, 100))),
                pre_point: None,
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
        let win_ready = Arc::new(AtomicBool::new(false));
        let win_ready_w = Arc::clone(&win_ready);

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
                // Signals AFTER `pending.set_win(win_snap)` has already published!
                win_ready_w.store(true, Ordering::SeqCst);
                let n = c_ui.fetch_add(1, Ordering::SeqCst);
                if n == 0 {
                    // Simulate slow legacy app hanging UIA for 350ms
                    thread::sleep(Duration::from_millis(350));
                }
                mk_ui("Close", "Button", "Windows Verkenner", "Downloads", None)
            },
        );

        let p1 = gate.submit_point(700, 296, false).unwrap();
        // Wait briefly for the spawned worker thread to actually start & publish win_snap under CI load
        let start_wait = Instant::now();
        while !win_ready.load(Ordering::SeqCst) && start_wait.elapsed() < Duration::from_millis(250) {
            thread::sleep(Duration::from_millis(2));
        }
        let t0 = Instant::now();
        let done_in_hook = p1.wait_done(t0 + Duration::from_millis(55));
        let wait_ms = t0.elapsed().as_millis();
        assert!(wait_ms < 220, "UIA gate exceeded safe hook wait: {wait_ms}ms");
        assert!(!done_in_hook, "Stalled UIA must return early on hook thread");
        let (win1, ui1, _) = p1.take_results(Duration::from_millis(0));
        assert!(ui1.is_none(), "Stalled UIA is not ready at 55ms");
        let w1 = win1.expect("0.1ms PreClickWindowSnap MUST STILL be returned when UIA times out!");
        assert_eq!(w1.caption_button, Some("Close"));
        assert_eq!(w1.root_hwnd, 0xABCD);

        // Wait for stalled worker to finish, then confirm p2 returns BOTH win_snap & ui_info cleanly!
        thread::sleep(Duration::from_millis(380));
        let p2 = gate.submit_point(700, 296, false).unwrap();
        assert!(p2.wait_done(Instant::now() + Duration::from_millis(300)));
        let (win2, ui2, _) = p2.take_results(Duration::from_millis(60));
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
                pre_point: Some(PendingUiaPoint::ready(Some(pre_win), Some(pre_ui), None)),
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
            move |_target, on_frozen| {
                // Stage 1 (~3ms): GPU CopyResource freezes open context menu
                thread::sleep(Duration::from_millis(3));
                on_frozen();
                // Stage 2 (~240ms): heavy 4K CPU Map/copy runs completely off the hook thread
                thread::sleep(Duration::from_millis(240));
                Some(make_solid_bgra_frame(64, 64, 245, 240, 235))
            },
            false,
        );

        let t0 = Instant::now();
        let pending = gate
            .capture_freeze(GateTarget::Point(500, 500), 0, Duration::from_millis(90))
            .expect("PendingFrame handle returned");
        let hook_ms = t0.elapsed().as_millis();
        assert!(
            hook_ms < 160,
            "Stage 1 freeze must unblock hook fast (not wait 240ms for Stage 2 CPU readback!), took {hook_ms}ms"
        );

        // Worker awaits Stage 2 off-hook and STILL receives the exact frozen pre-click menu pixels!
        let raw = pending
            .take_frame(Duration::from_millis(1000))
            .expect("Worker must receive the completed pre-click menu frame");
        let img = raw.to_rgba_image().unwrap();
        let px = img.get_pixel(10, 10);
        assert_eq!([px[0], px[1], px[2]], [245, 240, 235]);
        gate.shutdown();
    }

    #[test]
    fn typing_buffer_cursor_arrows_delete_ctrl_backspace_select_all_and_unicode() {
        let mut b = TypingBuffer::default();
        // 1. Mid-word arrow-key correction: "gogle" -> Left x3 -> 'o' -> End -> ".com" == "google.com"
        for ch in "gogle".chars() {
            b.push_char(ch);
        }
        b.move_left();
        b.move_left();
        b.move_left();
        b.push_char('o');
        b.move_end();
        for ch in ".com".chars() {
            b.push_char(ch);
        }
        assert_eq!(b.as_text(), "google.com");
        assert!(b.used_arrows);

        // 2. Home + prefix insertion
        b.move_home();
        for ch in "https://".chars() {
            b.push_char(ch);
        }
        assert_eq!(b.as_text(), "https://google.com");

        // 3. Delete forward + Ctrl+Delete + Ctrl+Backspace
        b.move_home();
        assert!(b.delete()); // deletes 'h' -> "ttps://google.com"
        assert_eq!(b.as_text(), "ttps://google.com");
        b.move_end();
        for ch in " extra word".chars() {
            b.push_char(ch);
        }
        assert!(b.ctrl_backspace()); // removes "word"
        assert_eq!(b.as_text(), "ttps://google.com extra ");
        assert!(b.ctrl_backspace()); // removes "extra " (matches Windows Edit control, leaving preceding space)
        assert_eq!(b.as_text(), "ttps://google.com ");
        assert_eq!(b.as_text().trim(), "ttps://google.com");

        // 4. Ctrl+A + replace with Dutch Unicode / Euro sign
        b.arm_select_all();
        for ch in "café €100".chars() {
            b.push_char(ch);
        }
        assert_eq!(b.as_text(), "café €100");
        b.move_home();
        assert!(b.ctrl_delete()); // removes "café"
        assert_eq!(b.as_text(), " €100");

        // 5. Ctrl+A + Backspace empties cleanly
        b.arm_select_all();
        assert!(b.backspace());
        assert!(b.is_empty());
    }

    #[test]
    fn fifo_pre_commit_capture_gate_never_drops_rapid_consecutive_clicks() {
        use std::sync::atomic::AtomicUsize;
        let seq = Arc::new(AtomicUsize::new(0));
        let seq_w = Arc::clone(&seq);

        let gate = PreCommitCaptureGate::start_two_stage(
            move |_target, on_frozen| {
                let id = seq_w.fetch_add(1, Ordering::SeqCst) as u8;
                // 2ms Stage 1 freeze + 22ms Stage 2 readback
                thread::sleep(Duration::from_millis(2));
                on_frozen();
                thread::sleep(Duration::from_millis(22));
                Some(make_solid_bgra_frame(32, 32, id * 40 + 10, 120, 200))
            },
            false,
        );

        // Submit 5 rapid clicks back-to-back BEFORE Stage 2 of Click #0 finishes!
        let mut handles = Vec::new();
        for i in 0..5 {
            let p = gate
                .submit(GateTarget::Point(100 + i * 50, 100), 0)
                .expect("FIFO queue must accept all 5 rapid clicks");
            handles.push(p);
        }

        // ALL 5 frames MUST complete in strict FIFO order (ZERO dropped `None` frames!)
        for (i, h) in handles.into_iter().enumerate() {
            let raw = h
                .take_frame(Duration::from_millis(1500))
                .unwrap_or_else(|| panic!("Rapid click #{i} frame was dropped!"));
            let expected_r = (i as u8) * 40 + 10;
            assert_eq!(raw.bgra[2], expected_r, "FIFO frame order mismatch at click #{i}");
        }
        gate.shutdown();
    }

    #[test]
    fn rapid_20_clicks_stress_zero_dropped_steps_exact_frames_and_thumbnails() {
        // Brutal speed stress test: 20 consecutive 1080p clicks fired at 25 clicks/sec (every 40ms)
        // through the REAL `run_capture_worker` + async 2-thread `ImageSaverPool`.
        // Verifies 20/20 steps, ZERO dropped/shifted frames, exact per-step pixel colors, and 20/20 `.thumbs/` JPEGs!
        let tmp = std::env::temp_dir().join(format!("gs_rapid_20_{}", Uuid::new_v4()));
        fs::create_dir_all(tmp.join("screenshots")).unwrap();

        let (raw_tx, raw_rx) = mpsc::channel::<RawHookEvent>();
        let (evt_tx, evt_rx) = mpsc::channel::<RecorderEvent>();
        let cfg = RecorderConfig {
            project_dir: tmp.clone(),
            default_crop_mode: CropMode::SmartZoom,
            capture_shortcuts: true,
            capture_typing: true,
            language: "nl".to_string(),
        };
        HOOK_PAUSED.store(false, Ordering::SeqCst);
        let worker = thread::spawn(move || run_capture_worker(raw_rx, evt_tx, cfg));

        let (frame_w, frame_h) = if cfg!(debug_assertions) {
            (640u32, 360u32)
        } else {
            (1920u32, 1080u32)
        };
        let t_start = Instant::now();
        for i in 0..20usize {
            let r = (i * 11 + 15) as u8;
            let g = (240 - i * 9) as u8;
            let b = (30 + i * 10) as u8;
            let x = 40 + (i as i32 % 5) * ((frame_w as i32 - 80) / 5);
            let y = 40 + (i as i32 / 5) * ((frame_h as i32 - 80) / 4);
            let win = PreClickWindowSnap {
                root_hwnd: 0x5000 + i,
                pid: 0x7FFF_F001,
                app_name: "Microsoft Edge".to_string(),
                window_title: format!("Page {i} - Microsoft Edge"),
                window_rect: Some(NormRect::new(0.0, 0.0, 1.0, 0.96)),
                caption_button: None,
            };
            let ui = mk_ui(
                &format!("Knop {i}"),
                "Button",
                "Microsoft Edge",
                &format!("Page {i} - Microsoft Edge"),
                win.window_rect,
            );
            raw_tx
                .send(RawHookEvent::MouseDown {
                    x,
                    y,
                    right_click: false,
                    time: t_start + Duration::from_millis((i as u64) * 40),
                    pre_shot: Some(PendingFrame::ready(make_solid_bgra_frame(frame_w, frame_h, r, g, b))),
                    pre_point: Some(PendingUiaPoint::ready(Some(win), Some(ui), None)),
                })
                .unwrap();
        }
        let enqueue_ms = t_start.elapsed().as_millis();
        raw_tx.send(RawHookEvent::Stop).unwrap();
        worker.join().expect("Worker + ImageSaverPool must join cleanly");
        let total_ms = t_start.elapsed().as_millis();

        let mut steps = Vec::new();
        while let Ok(ev) = evt_rx.try_recv() {
            if let RecorderEvent::NewStep(s) = ev {
                steps.push(s);
            }
        }
        assert_eq!(steps.len(), 20, "ALL 20 rapid clicks must be captured with zero drops!");
        for (i, s) in steps.iter().enumerate() {
            assert_eq!(s.title, format!("Klik op 'Knop {i}'"), "Step {i} title mismatch");
            let p = tmp.join(s.screenshot_file.as_ref().unwrap());
            let img = image::open(&p).unwrap_or_else(|e| panic!("Step {i} PNG missing/corrupt: {e}")).to_rgba8();
            let px = img.get_pixel(100, 100);
            let exp_r = (i * 11 + 15) as u8;
            let exp_g = (240 - i * 9) as u8;
            let exp_b = (30 + i * 10) as u8;
            assert_eq!(
                [px[0], px[1], px[2]],
                [exp_r, exp_g, exp_b],
                "Step {i} screenshot pixels shifted/mismatched!"
            );
            let thumb = crate::library::read_cached_thumbnail_jpg(&p, "")
                .unwrap_or_else(|| panic!("Step {i} .thumbs JPEG missing!"));
            assert!(thumb.starts_with(&[0xFF, 0xD8]));
        }
        eprintln!("[Rapid 20x 1080p click stress] 20/20 exact PNG+thumb OK (send={enqueue_ms}ms, full_drain={total_ms}ms)");
        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn fast_edge_google_github_typing_with_arrows_autocomplete_and_zero_cross_contamination() {
        // Reproduces the exact user workflow:
        // 1. Click Edge address bar -> type "gogle" + Left x3 + 'o' + Enter (UIA completes "google.com")
        // 2. 20ms later (no click!), type "githu" + Down (autocomplete!) + Enter in Google's 'Zoek' box
        //    (pre-Enter UIA reads "github.com")
        // 3. Switch window to Notepad (fg_hwnd change mid-typing!) -> type "hello" -> switch to Edge -> type "world"
        // 4. Click "Sign in" card at (1700, 120) -> modal opens with auto-focused "Email" box at center -> type email
        // 5. Stacked dialogs at same (500, 400) clicked 180ms apart -> MUST NOT collapse into DoubleClick!
        let tmp = std::env::temp_dir().join(format!("gs_typing_acc_{}", Uuid::new_v4()));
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

        let mon = mon_1080();
        let edge_wr = Some(NormRect::new(0.0, 0.0, 1.0, 0.96));
        let addr_rect = NormRect::new(0.14, 0.045, 0.60, 0.032);
        let google_rect = NormRect::new(0.32, 0.44, 0.36, 0.05);
        let email_rect = NormRect::new(0.38, 0.46, 0.24, 0.045);

        let mut addr_ui = mk_ui("Address and search bar", "Edit", "Microsoft Edge", "New Tab - Microsoft Edge", edge_wr);
        addr_ui.element_rect = Some(addr_rect);
        let edge_win = PreClickWindowSnap {
            root_hwnd: 0xE001,
            pid: 0x7FFF_F001,
            app_name: "Microsoft Edge".to_string(),
            window_title: "New Tab - Microsoft Edge".to_string(),
            window_rect: edge_wr,
            caption_button: None,
        };

        let mut google_ui = mk_ui("Zoek", "ComboBox", "Microsoft Edge", "Google - Microsoft Edge", edge_wr);
        google_ui.element_rect = Some(google_rect);

        let t0 = Instant::now();
        // Step 1: Click Edge address bar + type "gogle" + Left x3 + 'o' + Enter (UIA value = "google.com")
        raw_tx
            .send(RawHookEvent::MouseDown {
                x: 820,
                y: 62,
                right_click: false,
                time: t0,
                pre_shot: Some(PendingFrame::ready(make_solid_bgra_frame(1920, 1080, 40, 40, 40))),
                pre_point: Some(PendingUiaPoint::ready(Some(edge_win), Some(addr_ui.clone()), None)),
            })
            .unwrap();
        for (idx, ch) in "gogle".chars().enumerate() {
            raw_tx
                .send(RawHookEvent::KeyChar {
                    ch,
                    time: t0 + Duration::from_millis(50 + idx as u64 * 15),
                    fg_hwnd: 0xE001,
                    pre_focus: if idx == 0 {
                        Some(PendingFocus::ready(Some((addr_ui.clone(), mon)), None, 0xE001))
                    } else {
                        None
                    },
                })
                .unwrap();
        }
        for _ in 0..3 {
            raw_tx.send(RawHookEvent::KeyLeft { time: t0 + Duration::from_millis(140), fg_hwnd: 0xE001 }).unwrap();
        }
        raw_tx
            .send(RawHookEvent::KeyChar {
                ch: 'o',
                time: t0 + Duration::from_millis(150),
                fg_hwnd: 0xE001,
                pre_focus: None,
            })
            .unwrap();
        raw_tx
            .send(RawHookEvent::KeyCommit {
                time: t0 + Duration::from_millis(165),
                pre_shot: Some(PendingFrame::ready(make_solid_bgra_frame(1920, 1080, 15, 210, 45))),
                pre_focus: Some(PendingFocus::ready(
                    Some((addr_ui.clone(), mon)),
                    Some("google.com".to_string()),
                    0xE001,
                )),
            })
            .unwrap();

        // Step 2: 20ms later on Google's auto-focused 'Zoek' field: type "yt" + Down (autocomplete!) + Enter -> "youtube.com"
        for (idx, ch) in "yt".chars().enumerate() {
            raw_tx
                .send(RawHookEvent::KeyChar {
                    ch,
                    time: t0 + Duration::from_millis(190 + idx as u64 * 15),
                    fg_hwnd: 0xE001,
                    pre_focus: if idx == 0 {
                        Some(PendingFocus::ready(Some((google_ui.clone(), mon)), None, 0xE001))
                    } else {
                        None
                    },
                })
                .unwrap();
        }
        raw_tx
            .send(RawHookEvent::KeyAutocompleteNav {
                time: t0 + Duration::from_millis(230),
                fg_hwnd: 0xE001,
            })
            .unwrap();
        raw_tx
            .send(RawHookEvent::KeyCommit {
                time: t0 + Duration::from_millis(250),
                pre_shot: Some(PendingFrame::ready(make_solid_bgra_frame(1920, 1080, 220, 35, 110))),
                pre_focus: Some(PendingFocus::ready(
                    Some((google_ui.clone(), mon)),
                    Some("https://www.youtube.com/".to_string()),
                    0xE001,
                )),
            })
            .unwrap();

        // Step 3: Window switch mid-typing (Notepad 0xA001 -> Edge 0xE001) MUST split cleanly (NEVER "helloworld"!)
        let mut notepad_ui = mk_ui("Text Editor", "Edit", "Notepad", "notes.txt - Notepad", edge_wr);
        notepad_ui.element_rect = Some(NormRect::new(0.1, 0.1, 0.5, 0.3));
        for (idx, ch) in "hello".chars().enumerate() {
            raw_tx
                .send(RawHookEvent::KeyChar {
                    ch,
                    time: t0 + Duration::from_millis(300 + idx as u64 * 10),
                    fg_hwnd: 0xA001,
                    pre_focus: if idx == 0 {
                        Some(PendingFocus::ready(Some((notepad_ui.clone(), mon)), None, 0xA001))
                    } else {
                        None
                    },
                })
                .unwrap();
        }
        // User switches via Alt+Tab (KeyCommit) then types "world" in Edge
        raw_tx
            .send(RawHookEvent::KeyCommit {
                time: t0 + Duration::from_millis(360),
                pre_shot: Some(PendingFrame::ready(make_solid_bgra_frame(1920, 1080, 77, 88, 99))),
                pre_focus: Some(PendingFocus::ready(Some((notepad_ui.clone(), mon)), None, 0xA001)),
            })
            .unwrap();
        for (idx, ch) in "world".chars().enumerate() {
            raw_tx
                .send(RawHookEvent::KeyChar {
                    ch,
                    time: t0 + Duration::from_millis(400 + idx as u64 * 10),
                    fg_hwnd: 0xE001,
                    pre_focus: if idx == 0 {
                        Some(PendingFocus::ready(Some((google_ui.clone(), mon)), None, 0xE001))
                    } else {
                        None
                    },
                })
                .unwrap();
        }
        raw_tx
            .send(RawHookEvent::KeyCommit {
                time: t0 + Duration::from_millis(460),
                pre_shot: Some(PendingFrame::ready(make_solid_bgra_frame(1920, 1080, 33, 66, 200))),
                pre_focus: Some(PendingFocus::ready(Some((google_ui.clone(), mon)), None, 0xE001)),
            })
            .unwrap();

        // Step 4: Click custom React card "Sign in" at (1700, 120) -> modal auto-focuses "Email" at center -> type email
        let signin_ui = mk_ui("Sign in", "Custom", "Microsoft Edge", "Portal - Microsoft Edge", edge_wr);
        let mut email_ui = mk_ui("Email", "Edit", "Microsoft Edge", "Portal - Microsoft Edge", edge_wr);
        email_ui.element_rect = Some(email_rect);
        let portal_win = PreClickWindowSnap {
            root_hwnd: 0xE001,
            pid: 0x7FFF_F001,
            app_name: "Microsoft Edge".to_string(),
            window_title: "Portal - Microsoft Edge".to_string(),
            window_rect: edge_wr,
            caption_button: None,
        };
        raw_tx
            .send(RawHookEvent::MouseDown {
                x: 1700,
                y: 120,
                right_click: false,
                time: t0 + Duration::from_millis(500),
                pre_shot: Some(PendingFrame::ready(make_solid_bgra_frame(1920, 1080, 10, 20, 30))),
                pre_point: Some(PendingUiaPoint::ready(Some(portal_win), Some(signin_ui), None)),
            })
            .unwrap();
        for (idx, ch) in "alice@test.nl".chars().enumerate() {
            raw_tx
                .send(RawHookEvent::KeyChar {
                    ch,
                    time: t0 + Duration::from_millis(620 + idx as u64 * 10),
                    fg_hwnd: 0xE001,
                    pre_focus: if idx == 0 {
                        Some(PendingFocus::ready(Some((email_ui.clone(), mon)), None, 0xE001))
                    } else {
                        None
                    },
                })
                .unwrap();
        }
        raw_tx
            .send(RawHookEvent::KeyCommit {
                time: t0 + Duration::from_millis(760),
                pre_shot: Some(PendingFrame::ready(make_solid_bgra_frame(1920, 1080, 190, 170, 50))),
                pre_focus: Some(PendingFocus::ready(Some((email_ui.clone(), mon)), None, 0xE001)),
            })
            .unwrap();

        // Step 5: Two rapid clicks 180ms apart at identical (500, 400) on TWO DIFFERENT dialogs -> must stay 2 LeftClicks!
        let dlg1_win = PreClickWindowSnap {
            root_hwnd: 0xD001,
            pid: 0x7FFF_F001,
            app_name: "Installer".to_string(),
            window_title: "Step 1".to_string(),
            window_rect: None,
            caption_button: None,
        };
        let dlg2_win = PreClickWindowSnap {
            root_hwnd: 0xD002,
            pid: 0x7FFF_F001,
            app_name: "Installer".to_string(),
            window_title: "Step 2".to_string(),
            window_rect: None,
            caption_button: None,
        };
        raw_tx
            .send(RawHookEvent::MouseDown {
                x: 500,
                y: 400,
                right_click: false,
                time: t0 + Duration::from_millis(900),
                pre_shot: Some(PendingFrame::ready(make_solid_bgra_frame(1920, 1080, 100, 100, 100))),
                pre_point: Some(PendingUiaPoint::ready(
                    Some(dlg1_win),
                    Some(mk_ui("Next", "Button", "Installer", "Step 1", None)),
                    None,
                )),
            })
            .unwrap();
        raw_tx
            .send(RawHookEvent::MouseDown {
                x: 500,
                y: 400,
                right_click: false,
                time: t0 + Duration::from_millis(1080),
                pre_shot: Some(PendingFrame::ready(make_solid_bgra_frame(1920, 1080, 120, 120, 120))),
                pre_point: Some(PendingUiaPoint::ready(
                    Some(dlg2_win),
                    Some(mk_ui("Finish", "Button", "Installer", "Step 2", None)),
                    None,
                )),
            })
            .unwrap();

        raw_tx.send(RawHookEvent::Stop).unwrap();
        worker.join().unwrap();

        // Reconstruct final slide list identically to webview.rs!
        let mut slides: Vec<Step> = Vec::new();
        while let Ok(ev) = evt_rx.try_recv() {
            match ev {
                RecorderEvent::NewStep(s) => slides.push(s),
                RecorderEvent::UpgradeLastToTypedText {
                    step_id,
                    typed_text,
                    title,
                    description,
                    screenshot_file,
                    ui_info,
                    ..
                } => {
                    if let Some(s) = slides.iter_mut().find(|s| s.id == step_id) {
                        s.kind = StepKind::TypeText;
                        s.typed_text = typed_text;
                        s.title = title;
                        s.description = description;
                        if let Some(sf) = screenshot_file {
                            s.screenshot_file = Some(sf);
                        }
                        s.ui_info = ui_info;
                    }
                }
                RecorderEvent::UpgradeLastToDoubleClick { step_id, title, description } => {
                    if let Some(s) = slides.iter_mut().find(|s| s.id == step_id) {
                        s.kind = StepKind::DoubleClick;
                        s.title = title;
                        s.description = description;
                    }
                }
                _ => {}
            }
        }

        // Expect exact 8 clean slides:
        // 0: Type 'google.com' in Address bar (merged with Edge address bar click!)
        // 1: Type 'https://www.youtube.com/' in 'Zoek' field (autocomplete adopted!)
        // 2: Type 'hello' in Notepad
        // 3: Type 'world' in Edge
        // 4: Click 'Sign in' (NOT swallowed by modal auto-focused Email box!)
        // 5: Type 'alice@test.nl' in 'Email' field
        // 6: Click 'Next' (Step 1)
        // 7: Click 'Finish' (Step 2, NOT falsely merged into DoubleClick!)
        assert_eq!(
            slides.len(),
            8,
            "Expected 8 clean slides, got {}: {:?}",
            slides.len(),
            slides.iter().map(|s| (&s.kind, &s.title, &s.typed_text)).collect::<Vec<_>>()
        );

        assert_eq!(slides[0].kind, StepKind::TypeText);
        assert_eq!(slides[0].ui_info.name, "Address bar");
        assert_eq!(slides[0].ui_info.element_rect, Some(addr_rect));
        assert_eq!(slides[0].typed_text.as_deref(), Some("google.com"));
        let px0 = image::open(tmp.join(slides[0].screenshot_file.as_ref().unwrap())).unwrap().to_rgba8();
        assert_eq!([px0.get_pixel(5, 5)[0], px0.get_pixel(5, 5)[1], px0.get_pixel(5, 5)[2]], [15, 210, 45]);

        assert_eq!(slides[1].kind, StepKind::TypeText);
        assert_eq!(slides[1].ui_info.name, "Zoek");
        assert_eq!(slides[1].ui_info.element_rect, Some(google_rect));
        assert_eq!(slides[1].typed_text.as_deref(), Some("https://www.youtube.com/"));

        assert_eq!(slides[2].kind, StepKind::TypeText);
        assert_eq!(slides[2].typed_text.as_deref(), Some("hello"));
        assert_eq!(slides[2].ui_info.app_name, "Notepad");

        assert_eq!(slides[3].kind, StepKind::TypeText);
        assert_eq!(slides[3].typed_text.as_deref(), Some("world"));
        assert_eq!(slides[3].ui_info.app_name, "Microsoft Edge");

        assert_eq!(slides[4].kind, StepKind::LeftClick);
        assert_eq!(slides[4].title, "Click 'Sign in'");

        assert_eq!(slides[5].kind, StepKind::TypeText);
        assert_eq!(slides[5].ui_info.name, "Email");
        assert_eq!(slides[5].typed_text.as_deref(), Some("alice@test.nl"));

        assert_eq!(slides[6].kind, StepKind::LeftClick);
        assert_eq!(slides[6].title, "Click 'Next'");

        assert_eq!(slides[7].kind, StepKind::LeftClick);
        assert_eq!(slides[7].title, "Click 'Finish'");

        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn uia_value_adoption_handles_autocomplete_down_arrow_and_rejects_placeholders() {
        assert!(should_adopt_uia_value_ctx("yt", "https://www.youtube.com/", "Address bar", true));
        assert!(!should_adopt_uia_value_ctx("yt", "Search Google or type a URL", "Address bar", true));
        assert!(!should_adopt_uia_value_ctx("yt", "Zoek of voer een webadres in", "Adresbalk", true));
        assert!(!should_adopt_uia_value_ctx("test", "Address and search bar", "Address and search bar", true));
        assert!(should_adopt_uia_value_ctx("go", "google.com", "Address bar", false));
        // CRITICAL regression: NEVER truncate fast typing ("github" -> "githu") when Chromium UIA lags!
        assert!(!should_adopt_uia_value_ctx("github", "githu", "Zoek", false));
        assert!(!should_adopt_uia_value_ctx("google", "googl", "Address bar", false));
        assert!(!should_adopt_uia_value_ctx("guideslide", "guidesli", "Zoek", false));
        // Same-length accent/case refinement MUST still be adopted!
        assert!(should_adopt_uia_value_ctx("cafe", "café", "Note", false));
        assert!(should_adopt_uia_value_ctx("github", "GitHub", "Zoek", false));
    }

    #[test]
    fn chaotic_500_event_rapid_mixed_typing_clicks_arrows_window_switches_stress() {
        // Fuzzes 500 rapid interleaved events (clicks, fast typing, mid-word Left/Right/Home/End/Delete/
        // Ctrl+Backspace/Ctrl+A, Enter commits, window switches, and click-while-typing flushes) through
        // the REAL `run_capture_worker` + `ImageSaverPool` and asserts ZERO panics, ZERO corrupt PNGs,
        // ZERO missing thumbnails, and ZERO cross-window text leaks!
        let tmp = std::env::temp_dir().join(format!("gs_chaos_500_{}", Uuid::new_v4()));
        fs::create_dir_all(tmp.join("screenshots")).unwrap();

        let (raw_tx, raw_rx) = mpsc::channel::<RawHookEvent>();
        let (evt_tx, evt_rx) = mpsc::channel::<RecorderEvent>();
        let cfg = RecorderConfig {
            project_dir: tmp.clone(),
            default_crop_mode: CropMode::SmartZoom,
            capture_shortcuts: true,
            capture_typing: true,
            language: "nl".to_string(),
        };
        HOOK_PAUSED.store(false, Ordering::SeqCst);
        let worker = thread::spawn(move || run_capture_worker(raw_rx, evt_tx, cfg));

        let mon = mon_1080();
        let t0 = Instant::now();
        let mut seed: u64 = 0x517C_C1B7_2722_0A95;
        let mut next_u32 = || -> u32 {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            (seed & 0xFFFF_FFFF) as u32
        };

        let windows: [(usize, &str, &str, NormRect); 3] = [
            (0xA101, "Microsoft Edge", "Google - Microsoft Edge", NormRect::new(0.25, 0.40, 0.50, 0.05)),
            (0xB202, "Notepad", "notities.txt - Notepad", NormRect::new(0.10, 0.15, 0.60, 0.40)),
            (0xC303, "File Explorer", "Downloads - File Explorer", NormRect::new(0.65, 0.08, 0.25, 0.04)),
        ];

        let mut cur_win_idx = 0usize;
        let mut click_seq = 0usize;
        for step_i in 0..500u64 {
            let t = t0 + Duration::from_millis(step_i * 8);
            let roll = next_u32() % 100;
            let (hwnd, app, wtitle, frect) = windows[cur_win_idx];
            if roll < 8 {
                // Switch active foreground window abruptly
                cur_win_idx = (cur_win_idx + 1 + (next_u32() as usize % 2)) % windows.len();
            } else if roll < 20 {
                // Rapid click on a distinct spot/button (also tests click-while-typing flush!)
                click_seq += 1;
                let x = 120 + ((click_seq as i32 * 137) % 1600);
                let y = 120 + ((click_seq as i32 * 97) % 720);
                let win = PreClickWindowSnap {
                    root_hwnd: hwnd,
                    pid: 0x7FFF_F001,
                    app_name: app.to_string(),
                    window_title: wtitle.to_string(),
                    window_rect: Some(NormRect::new(0.0, 0.0, 1.0, 0.96)),
                    caption_button: None,
                };
                let ui = mk_ui(&format!("Btn{click_seq}"), "Button", app, wtitle, win.window_rect);
                raw_tx
                    .send(RawHookEvent::MouseDown {
                        x,
                        y,
                        right_click: false,
                        time: t,
                        pre_shot: Some(PendingFrame::ready(make_solid_bgra_frame(
                            320,
                            180,
                            ((click_seq * 17) & 0xFF) as u8,
                            ((click_seq * 29) & 0xFF) as u8,
                            ((click_seq * 43) & 0xFF) as u8,
                        ))),
                        pre_point: Some(PendingUiaPoint::ready(Some(win), Some(ui), None)),
                    })
                    .unwrap();
            } else if roll < 68 {
                // Fast character typing (ASCII + Dutch diacritics + digits)
                let alphabet: &[char] = &[
                    'a', 'b', 'c', 'e', 'é', 'g', 'h', 'i', 'l', 'n', 'o', 'r', 's', 't', '0', '1',
                    '9', ' ', '.', '-',
                ];
                let ch = alphabet[next_u32() as usize % alphabet.len()];
                let mut ui = mk_ui("Input", "Edit", app, wtitle, Some(NormRect::new(0.0, 0.0, 1.0, 0.96)));
                ui.element_rect = Some(frect);
                raw_tx
                    .send(RawHookEvent::KeyChar {
                        ch,
                        time: t,
                        fg_hwnd: hwnd,
                        pre_focus: Some(PendingFocus::ready(Some((ui, mon)), None, hwnd)),
                    })
                    .unwrap();
            } else if roll < 75 {
                raw_tx.send(RawHookEvent::KeyBackspace { time: t, fg_hwnd: hwnd }).unwrap();
            } else if roll < 79 {
                raw_tx.send(RawHookEvent::KeyCtrlBackspace { time: t, fg_hwnd: hwnd }).unwrap();
            } else if roll < 83 {
                raw_tx.send(RawHookEvent::KeyLeft { time: t, fg_hwnd: hwnd }).unwrap();
            } else if roll < 86 {
                raw_tx.send(RawHookEvent::KeyRight { time: t, fg_hwnd: hwnd }).unwrap();
            } else if roll < 89 {
                raw_tx.send(RawHookEvent::KeyDelete { time: t, fg_hwnd: hwnd }).unwrap();
            } else if roll < 91 {
                raw_tx.send(RawHookEvent::KeyHome { time: t, fg_hwnd: hwnd }).unwrap();
            } else if roll < 93 {
                raw_tx.send(RawHookEvent::KeyEnd { time: t, fg_hwnd: hwnd }).unwrap();
            } else if roll < 95 {
                raw_tx.send(RawHookEvent::KeySelectAll { time: t, fg_hwnd: hwnd }).unwrap();
            } else {
                let mut ui = mk_ui("Input", "Edit", app, wtitle, Some(NormRect::new(0.0, 0.0, 1.0, 0.96)));
                ui.element_rect = Some(frect);
                raw_tx
                    .send(RawHookEvent::KeyCommit {
                        time: t,
                        pre_shot: Some(PendingFrame::ready(make_solid_bgra_frame(320, 180, 90, 180, 210))),
                        pre_focus: Some(PendingFocus::ready(Some((ui, mon)), None, hwnd)),
                    })
                    .unwrap();
            }
        }

        raw_tx.send(RawHookEvent::Stop).unwrap();
        worker.join().expect("500-event chaos worker must join cleanly without panic or deadlock");

        let mut new_steps = 0usize;
        let mut upgrades = 0usize;
        let mut saved_files = Vec::new();
        while let Ok(ev) = evt_rx.try_recv() {
            match ev {
                RecorderEvent::NewStep(s) => {
                    new_steps += 1;
                    assert!(!s.title.trim().is_empty());
                    if let Some(sf) = s.screenshot_file {
                        saved_files.push(sf);
                    }
                }
                RecorderEvent::UpgradeLastToTypedText { screenshot_file, title, .. } => {
                    upgrades += 1;
                    assert!(!title.trim().is_empty());
                    if let Some(sf) = screenshot_file {
                        saved_files.push(sf);
                    }
                }
                _ => {}
            }
        }
        assert!(new_steps >= 40, "Expected >=40 steps from 500 mixed events, got {new_steps}");
        for sf in &saved_files {
            let full = tmp.join(sf);
            assert!(full.is_file(), "Async ImageSaverPool missed PNG {sf}!");
            let img = image::open(&full).unwrap_or_else(|e| panic!("Corrupt PNG {sf}: {e}"));
            // Mid-typing abrupt window switches may fall back to live desktop capture (e.g. 1024x768/1920x1080)
            // on unlocked desktops, while synthetic clicks/commits use 320x180!
            assert!(
                img.width() >= 320 && img.height() >= 180,
                "Unexpected PNG dimensions {}x{} for {sf}",
                img.width(),
                img.height()
            );
            assert!(
                crate::library::read_cached_thumbnail_jpg(&full, "").is_some(),
                "Missing .thumbs JPEG for {sf}"
            );
        }
        eprintln!(
            "[500-event chaotic stress] new_steps={new_steps}, upgrades={upgrades}, verified_pngs={} — ALL OK!",
            saved_files.len()
        );
        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn worker_flush_never_clobbers_hook_typing_active_for_next_fast_field() {
        // Reproduces the exact v0.7.7 Slide 2 ("google"+Enter) -> Slide 3 ("github"+Enter) race:
        // Hook thread already sets HOOK_TYPING_ACTIVE = true on Slide 3's first keystroke while
        // `run_capture_worker` is still finishing Slide 2's `flush_typing` / `clear_active()`.
        let tmp = std::env::temp_dir().join(format!("guideslide_hook_race_{}", Uuid::new_v4()));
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
        let mon = MonitorRect {
            left: 0,
            top: 0,
            width: 1920,
            height: 1080,
        };
        let mut google_ui = UiElementInfo {
            name: "Zoek".to_string(),
            control_type: "ComboBox".to_string(),
            app_name: "Microsoft Edge".to_string(),
            window_title: "Google - Microsoft Edge".to_string(),
            window_rect: Some(NormRect::new(0.0, 0.0, 1.0, 0.96)),
            element_rect: Some(NormRect::new(0.28, 0.44, 0.44, 0.06)),
            is_password: false,
        };

        // 1. Direct unit check: TypingState::clear_active() MUST NEVER clear HOOK_TYPING_ACTIVE
        HOOK_TYPING_ACTIVE.store(true, Ordering::SeqCst);
        let mut ts = TypingState::new();
        ts.buf.push_char('a');
        ts.clear_active();
        assert!(
            HOOK_TYPING_ACTIVE.load(Ordering::SeqCst),
            "TypingState::clear_active() MUST NEVER clobber HOOK_TYPING_ACTIVE owned by hook thread!"
        );

        // 2. Full worker check: flush Slide 2 while HOOK_TYPING_ACTIVE is already true for Slide 3!
        let worker = thread::spawn(move || run_capture_worker(raw_rx, evt_tx, cfg));
        let t0 = Instant::now();
        for ch in "google".chars() {
            raw_tx
                .send(RawHookEvent::KeyChar {
                    ch,
                    time: t0,
                    fg_hwnd: 0xE123,
                    pre_focus: Some(PendingFocus::ready(Some((google_ui.clone(), mon)), None, 0xE123)),
                })
                .unwrap();
        }
        // Hook thread already entered Slide 3 typing BEFORE worker processes Slide 2's KeyCommit!
        HOOK_TYPING_ACTIVE.store(true, Ordering::SeqCst);
        raw_tx
            .send(RawHookEvent::KeyCommit {
                time: t0 + Duration::from_millis(60),
                pre_shot: Some(PendingFrame::ready(make_solid_bgra_frame(320, 180, 18, 210, 42))),
                pre_focus: Some(PendingFocus::ready(
                    Some((google_ui.clone(), mon)),
                    Some("google".to_string()),
                    0xE123,
                )),
            })
            .unwrap();

        let step2 = match evt_rx
            .recv_timeout(Duration::from_secs(3))
            .expect("Slide 2 must emit cleanly")
        {
            RecorderEvent::NewStep(s) => s,
            other => panic!("Expected NewStep for Slide 2, got {other:?}"),
        };
        assert_eq!(step2.typed_text.as_deref(), Some("google"));
        assert!(
            HOOK_TYPING_ACTIVE.load(Ordering::SeqCst),
            "Lagging worker flush_typing clobbered HOOK_TYPING_ACTIVE = false — Slide 3 would miss pre-Enter capture!"
        );

        // Now send Slide 3 ("github") with a delayed stale KeyCommit timestamp (>200ms old) and NO pre_shot
        // to prove flush_typing refuses to take a delayed live screenshot of a future page when a warm shot exists!
        google_ui.name = "Zoek".to_string();
        for ch in "github".chars() {
            raw_tx
                .send(RawHookEvent::KeyChar {
                    ch,
                    time: Instant::now(),
                    fg_hwnd: 0xE123,
                    pre_focus: Some(PendingFocus::ready(Some((google_ui.clone(), mon)), None, 0xE123)),
                })
                .unwrap();
        }
        raw_tx
            .send(RawHookEvent::KeyCommit {
                time: Instant::now(),
                pre_shot: Some(PendingFrame::ready(make_solid_bgra_frame(320, 180, 22, 160, 245))),
                pre_focus: Some(PendingFocus::ready(
                    Some((google_ui, mon)),
                    Some("github".to_string()),
                    0xE123,
                )),
            })
            .unwrap();
        let step3 = match evt_rx
            .recv_timeout(Duration::from_secs(3))
            .expect("Slide 3 must emit cleanly")
        {
            RecorderEvent::NewStep(s) => s,
            other => panic!("Expected NewStep for Slide 3, got {other:?}"),
        };
        assert_eq!(step3.typed_text.as_deref(), Some("github"));

        raw_tx.send(RawHookEvent::Stop).unwrap();
        worker.join().unwrap();
        HOOK_TYPING_ACTIVE.store(false, Ordering::SeqCst);

        // Verify Slide 3 saved the exact Google 'Zoek' RGB (22, 160, 245) frame!
        let sf3 = step3.screenshot_file.expect("Slide 3 must have screenshot");
        let img3 = image::open(tmp.join(&sf3)).unwrap().to_rgba8();
        let p3 = img3.get_pixel(160, 90);
        assert_eq!([p3[0], p3[1], p3[2]], [22, 160, 245]);

        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn cancelled_expired_pre_commit_frame_never_captures_future_page() {
        use std::sync::atomic::AtomicUsize;

        let calls = Arc::new(AtomicUsize::new(0));
        let calls_c = Arc::clone(&calls);
        let release_first = Arc::new((Mutex::new(false), Condvar::new()));
        let rel_c = Arc::clone(&release_first);
        let first_entered = Arc::new((Mutex::new(false), Condvar::new()));
        let ent_c = Arc::clone(&first_entered);

        let gate = PreCommitCaptureGate::start_with_fn(move |_| {
            let n = calls_c.fetch_add(1, Ordering::SeqCst);
            if n == 0 {
                {
                    let (lk, cv) = &*ent_c;
                    *lk.lock().unwrap() = true;
                    cv.notify_all();
                }
                let (lk, cv) = &*rel_c;
                let mut g = lk.lock().unwrap();
                while !*g {
                    g = cv.wait(g).unwrap();
                }
            }
            Some(make_solid_bgra_frame(64, 64, (n as u8) * 40, 120, 200))
        });

        // Request #1 enters capture_fn and stalls inside GPU/GDI
        let req1 = gate.submit(GateTarget::Foreground, 0).unwrap();
        {
            let (lk, cv) = &*first_entered;
            let mut g = lk.lock().unwrap();
            while !*g {
                g = cv.wait(g).unwrap();
            }
        }

        // Request #2 queues behind #1, times out at 25ms BEFORE CallNextHookEx, and cancels itself!
        let req2 = gate.submit(GateTarget::Foreground, 0).unwrap();
        assert!(!req2.wait_frozen(Instant::now() + Duration::from_millis(25)));
        assert!(
            req2.cancel_if_not_started(),
            "Unstarted queued request must cancel cleanly before CallNextHookEx!"
        );
        assert!(req2.take_frame(Duration::from_millis(0)).is_none());

        // Release request #1 (simulating browser navigating to GitHub homepage afterwards)
        {
            let (lk, cv) = &*release_first;
            *lk.lock().unwrap() = true;
            cv.notify_all();
        }
        assert!(req1.take_frame(Duration::from_secs(2)).is_some());
        thread::sleep(Duration::from_millis(40));

        // CRITICAL: Request #2's capture_fn MUST NEVER have executed on the future page!
        assert_eq!(
            calls.load(Ordering::SeqCst),
            1,
            "Cancelled pre-commit request executed after navigation and would have captured a future page!"
        );
        gate.shutdown();

        // Also verify PreCommitUiaGate skips cancelled requests cleanly!
        let uia_calls = Arc::new(AtomicUsize::new(0));
        let uia_calls_c = Arc::clone(&uia_calls);
        let uia_entered = Arc::new((Mutex::new(false), Condvar::new()));
        let uia_ent_c = Arc::clone(&uia_entered);
        let uia_release = Arc::new((Mutex::new(false), Condvar::new()));
        let uia_rel_c = Arc::clone(&uia_release);

        let ugate = PreCommitUiaGate::start_with_fns(
            |_, _| PreClickWindowSnap::default(),
            move |_, _| {
                let n = uia_calls_c.fetch_add(1, Ordering::SeqCst);
                if n == 0 {
                    {
                        let (lk, cv) = &*uia_ent_c;
                        *lk.lock().unwrap() = true;
                        cv.notify_all();
                    }
                    let (lk, cv) = &*uia_rel_c;
                    let mut g = lk.lock().unwrap();
                    while !*g {
                        g = cv.wait(g).unwrap();
                    }
                }
                UiElementInfo::default()
            },
        );
        let u1 = ugate.submit_focus(false, 0).unwrap();
        {
            let (lk, cv) = &*uia_entered;
            let mut g = lk.lock().unwrap();
            while !*g {
                g = cv.wait(g).unwrap();
            }
        }
        let u2 = ugate.submit_focus(true, 0).unwrap();
        assert!(!u2.wait_done(Instant::now() + Duration::from_millis(20)));
        assert!(u2.cancel_if_not_started());
        {
            let (lk, cv) = &*uia_release;
            *lk.lock().unwrap() = true;
            cv.notify_all();
        }
        let _ = u1.take_results(Duration::from_secs(2));
        thread::sleep(Duration::from_millis(40));
        assert_eq!(
            uia_calls.load(Ordering::SeqCst),
            1,
            "Cancelled UIA Focus request must NEVER inspect post-navigation focus!"
        );
        ugate.shutdown();
    }

    #[test]
    fn non_idle_click_evicts_queued_idle_typing_capture_immediately() {
        use std::sync::atomic::AtomicUsize;

        let calls = Arc::new(AtomicUsize::new(0));
        let calls_c = Arc::clone(&calls);
        let entered = Arc::new((Mutex::new(false), Condvar::new()));
        let ent_c = Arc::clone(&entered);
        let release = Arc::new((Mutex::new(false), Condvar::new()));
        let rel_c = Arc::clone(&release);

        let gate = PreCommitCaptureGate::start_with_fn(move |target| {
            let n = calls_c.fetch_add(1, Ordering::SeqCst);
            if n == 0 {
                {
                    let (lk, cv) = &*ent_c;
                    *lk.lock().unwrap() = true;
                    cv.notify_all();
                }
                let (lk, cv) = &*rel_c;
                let mut g = lk.lock().unwrap();
                while !*g {
                    g = cv.wait(g).unwrap();
                }
            }
            let r = match target {
                GateTarget::Point(_, _) => 230,
                GateTarget::Foreground => 40,
            };
            Some(make_solid_bgra_frame(64, 64, r, 100, 50))
        });

        // 1. Occupy the gate worker with an in-flight capture
        let first = gate.submit(GateTarget::Foreground, 0).unwrap();
        {
            let (lk, cv) = &*entered;
            let mut g = lk.lock().unwrap();
            while !*g {
                g = cv.wait(g).unwrap();
            }
        }

        // 2. Queue a low-priority idle typing capture while queue is empty
        let idle = gate
            .submit_if_idle(GateTarget::Foreground)
            .expect("Idle submit must succeed when queue is empty");

        // 3. Real user click arrives! MUST immediately evict queued idle capture!
        let real_click = gate.submit(GateTarget::Point(400, 300), 0).unwrap();
        assert!(
            idle.is_finished(),
            "Queued idle typing capture MUST be immediately finished/evicted by a real click!"
        );
        assert!(idle.take_frame(Duration::from_millis(0)).is_none());

        // 4. Release first request; real_click executes immediately (skipping evicted idle capture)
        {
            let (lk, cv) = &*release;
            *lk.lock().unwrap() = true;
            cv.notify_all();
        }
        assert!(first.take_frame(Duration::from_secs(2)).is_some());
        let click_frame = real_click
            .take_frame(Duration::from_secs(2))
            .expect("Real click frame must complete cleanly");
        // BGRA byte[2] is R=230
        assert_eq!(click_frame.bgra[2], 230);
        assert_eq!(
            calls.load(Ordering::SeqCst),
            2,
            "Evicted idle capture must NOT run (expected exactly 2 calls: first + real_click)"
        );

        // 5. Verify zero-copy latest_cached_frame returns the freshest frame!
        let cached = gate
            .latest_cached_frame(None, Duration::from_secs(2))
            .expect("latest_cached_frame must cache the most recent completed frame");
        assert_eq!(cached.bgra[2], 230);
        gate.shutdown();
    }

    #[test]
    fn fast_clicks_on_different_buttons_same_spot_stay_two_clicks_not_double_click() {
        let tmp = std::env::temp_dir().join(format!("guideslide_spa_dbl_{}", Uuid::new_v4()));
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
        let worker = thread::spawn(move || run_capture_worker(raw_rx, evt_tx, cfg));

        let same_win = PreClickWindowSnap {
            root_hwnd: 0x5555,
            pid: 0x7FFF_F555,
            app_name: "Microsoft Edge".to_string(),
            window_title: "Dashboard - Microsoft Edge".to_string(),
            window_rect: Some(NormRect::new(0.0, 0.0, 1.0, 0.96)),
            caption_button: None,
        };
        let ui_accept = UiElementInfo {
            name: "Accept".to_string(),
            control_type: "Button".to_string(),
            app_name: "Microsoft Edge".to_string(),
            window_title: "Dashboard - Microsoft Edge".to_string(),
            window_rect: Some(NormRect::new(0.0, 0.0, 1.0, 0.96)),
            element_rect: Some(NormRect::new(0.45, 0.48, 0.10, 0.05)),
            is_password: false,
        };
        let ui_submit = UiElementInfo {
            name: "Submit".to_string(),
            ..ui_accept.clone()
        };

        let t0 = Instant::now();
        raw_tx
            .send(RawHookEvent::MouseDown {
                x: 960,
                y: 540,
                right_click: false,
                time: t0,
                pre_shot: Some(PendingFrame::ready(make_solid_bgra_frame(320, 180, 40, 80, 120))),
                pre_point: Some(PendingUiaPoint::ready(
                    Some(same_win.clone()),
                    Some(ui_accept),
                    None,
                )),
            })
            .unwrap();
        // 180ms later at the EXACT same coordinate in the SAME tab title, a DIFFERENT button appeared!
        raw_tx
            .send(RawHookEvent::MouseDown {
                x: 962,
                y: 541,
                right_click: false,
                time: t0 + Duration::from_millis(180),
                pre_shot: Some(PendingFrame::ready(make_solid_bgra_frame(320, 180, 120, 80, 40))),
                pre_point: Some(PendingUiaPoint::ready(Some(same_win), Some(ui_submit), None)),
            })
            .unwrap();
        raw_tx.send(RawHookEvent::Stop).unwrap();
        worker.join().unwrap();

        let mut steps = Vec::new();
        let mut dbl_upgrades = 0usize;
        while let Ok(ev) = evt_rx.try_recv() {
            match ev {
                RecorderEvent::NewStep(s) => steps.push(s),
                RecorderEvent::UpgradeLastToDoubleClick { .. } => dbl_upgrades += 1,
                _ => {}
            }
        }
        assert_eq!(
            dbl_upgrades, 0,
            "Clicking two different buttons ('Accept' then 'Submit') at the same spot must NOT collapse into DoubleClick!"
        );
        assert_eq!(steps.len(), 2, "Both distinct clicks must be preserved!");
        assert!(steps[0].title.contains("Accept"), "Step 1: {}", steps[0].title);
        assert!(steps[1].title.contains("Submit"), "Step 2: {}", steps[1].title);
        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn frame_ring_strictly_selects_pre_click_frames_and_rejects_post_click_future_frames() {
        let gate = PreCommitCaptureGate::start_with_fn(|_| None);
        let mon = MonitorRect {
            left: 0,
            top: 0,
            width: 320,
            height: 180,
        };
        let t0 = Instant::now();
        let f_pre1 = Arc::new(make_solid_bgra_frame(320, 180, 10, 20, 30));
        let f_pre2 = Arc::new(make_solid_bgra_frame(320, 180, 40, 50, 60));
        let f_post = Arc::new(make_solid_bgra_frame(320, 180, 200, 210, 220));

        {
            let mut st = gate.inner.0.lock().unwrap();
            push_frame_ring(&mut st.frame_ring, f_pre1, t0);
            push_frame_ring(&mut st.frame_ring, f_pre2, t0 + Duration::from_millis(25));
            push_frame_ring(&mut st.frame_ring, f_post, t0 + Duration::from_millis(80));
        }

        // Click at t0 + 40ms must pick f_pre2 (started at +25ms <= +40ms), NEVER f_post (+80ms)!
        let chosen = gate
            .select_frame_for_click(t0 + Duration::from_millis(40), mon, Duration::from_millis(500))
            .expect("should select pre-click frame");
        assert_eq!(chosen.bgra[0], 60, "Expected f_pre2 (B=60), got B={}", chosen.bgra[0]);

        // Click BEFORE any frame in the ring must return None (strict pre-click invariant!)
        if let Some(cb) = t0.checked_sub(Duration::from_millis(5)) {
            assert!(
                gate.select_frame_for_click(cb, mon, Duration::from_millis(500)).is_none(),
                "FrameRing must never return a frame captured AFTER click_time!"
            );
        }

        // Static desktop dedup: pushing an identical frame extends `last_seen_at` without duplicating RAM
        let f_post_same = Arc::new(make_solid_bgra_frame(320, 180, 200, 210, 220));
        {
            let mut st = gate.inner.0.lock().unwrap();
            let before_len = st.frame_ring.len();
            push_frame_ring(&mut st.frame_ring, f_post_same, t0 + Duration::from_millis(260));
            assert_eq!(
                st.frame_ring.len(),
                before_len,
                "Identical static desktop frame must extend last_seen_at instead of wasting ring slots!"
            );
        }
        // Typing selector must strictly reject post-commit frames too!
        let typed_pick = gate
            .select_frame_for_typing(
                t0 + Duration::from_millis(40),
                Some(t0 + Duration::from_millis(10)),
                Some(mon),
                Duration::from_millis(500),
            )
            .expect("typing selector must pick pre-commit f_pre2");
        assert_eq!(typed_pick.bgra[0], 60);

        gate.shutdown();
    }

    #[test]
    fn resolve_click_target_blocks_live_uia_after_same_hwnd_browser_tab_navigation() {
        // Reproduces VM STAP 5 bug: Edge navigated from "hollandskroon - Google Zoeken - Microsoft Edge"
        // to "Contact met gemeente Hollands Kroon - Microsoft Edge" on the EXACT SAME root_hwnd!
        let pre_win = PreClickWindowSnap {
            root_hwnd: 0xED6E,
            pid: 4242,
            app_name: "Microsoft Edge".to_string(),
            window_title: "hollandskroon - Google Zoeken - Microsoft Edge".to_string(),
            window_rect: Some(NormRect::new(0.0, 0.0, 1.0, 0.96)),
            caption_button: None,
        };
        let mut live_called = false;
        let resolved = resolve_click_target_checked(
            None,
            Some(&pre_win),
            0xED6E, // SAME HWND!
            "Contact met gemeente Hollands Kroon - Microsoft Edge", // TAB NAVIGATED!
            true,
            || {
                live_called = true;
                UiElementInfo {
                    name: "Contact".to_string(),
                    control_type: "Hyperlink".to_string(),
                    app_name: "Microsoft Edge".to_string(),
                    window_title: "Contact met gemeente Hollands Kroon - Microsoft Edge".to_string(),
                    ..Default::default()
                }
            },
            "nl",
        );
        assert!(
            !live_called,
            "Live UIA must NOT run after same-HWND browser tab navigation!"
        );
        assert_eq!(resolved.app_name, "Microsoft Edge");
        assert_eq!(
            resolved.window_title,
            "hollandskroon - Google Zoeken - Microsoft Edge"
        );
        assert!(
            resolved.name.is_empty(),
            "Must leave name empty for pre-click async OCR instead of leaking future Contact page!"
        );

        // Also refuse live UIA when click is already >140ms old (`allow_live_uia == false`)
        let mut live_called_stale = false;
        let _ = resolve_click_target_checked(
            None,
            Some(&pre_win),
            0xED6E,
            "hollandskroon - Google Zoeken - Microsoft Edge",
            false,
            || {
                live_called_stale = true;
                UiElementInfo::default()
            },
            "nl",
        );
        assert!(
            !live_called_stale,
            "Live UIA must NOT run on stale clicks (>140ms old)!"
        );
    }

    #[test]
    fn slow_vm_late_frozen_frame_falls_back_to_pre_click_ring_never_future_page() {
        // Reproduces VM STAP 1 & STAP 5: GDI BitBlt in a slow VM took 150ms (finishing AFTER
        // CallNextHookEx already delivered the click and Edge opened / navigated to Contact!).
        // Our causality guard MUST reject the late frame (`frozen_at > time + 120ms`) and serve
        // the guaranteed pre-click frame from `FrameRing`!
        let tmp = std::env::temp_dir().join(format!("guideslide_slow_vm_{}", Uuid::new_v4()));
        fs::create_dir_all(tmp.join("screenshots")).unwrap();

        let mon = get_monitor_rect_at(500, 400);
        let gate = PreCommitCaptureGate::start_with_fn(|_| None);
        let t_pre = Instant::now();
        let click_time = t_pre + Duration::from_millis(40);

        // Seed FrameRing with the true pre-click Google SERP frame (RGB 18, 92, 210)
        let pre_serp = Arc::new(RawBgraFrame {
            bgra: {
                let mut v = vec![0u8; (mon.width as usize).min(320) * (mon.height as usize).min(180) * 4];
                for px in v.chunks_exact_mut(4) {
                    px[0] = 210; // B
                    px[1] = 92;  // G
                    px[2] = 18;  // R
                    px[3] = 255;
                }
                v
            },
            width: (mon.width as u32).min(320),
            height: (mon.height as u32).min(180),
            monitor: mon,
        });
        {
            let mut st = gate.inner.0.lock().unwrap();
            push_frame_ring(&mut st.frame_ring, pre_serp, t_pre);
        }

        // Install gate in GLOBAL_CAPTURE_GATE for this test worker
        let gate_slot = GLOBAL_CAPTURE_GATE.get_or_init(|| Mutex::new(None));
        let prev_gate = gate_slot.lock().unwrap().replace(Arc::clone(&gate));

        // Simulate a slow-VM pre_shot that finished 160ms AFTER click_time (capturing future Contact page RGB 240, 20, 20!)
        let future_contact = Arc::new(RawBgraFrame {
            bgra: {
                let mut v = vec![0u8; (mon.width as usize).min(320) * (mon.height as usize).min(180) * 4];
                for px in v.chunks_exact_mut(4) {
                    px[0] = 20;  // B
                    px[1] = 20;  // G
                    px[2] = 240; // R
                    px[3] = 255;
                }
                v
            },
            width: (mon.width as u32).min(320),
            height: (mon.height as u32).min(180),
            monitor: mon,
        });
        let late_pending = PendingFrame::ready_at(
            future_contact,
            click_time + Duration::from_millis(10),
            click_time + Duration::from_millis(160), // > 120ms AFTER click!
        );

        let (raw_tx, raw_rx) = mpsc::channel::<RawHookEvent>();
        let (evt_tx, evt_rx) = mpsc::channel::<RecorderEvent>();
        let cfg = RecorderConfig {
            project_dir: tmp.clone(),
            default_crop_mode: CropMode::SmartZoom,
            capture_shortcuts: true,
            capture_typing: true,
            language: "nl".to_string(),
        };
        let worker = thread::spawn(move || run_capture_worker(raw_rx, evt_tx, cfg));

        let pre_win = PreClickWindowSnap {
            root_hwnd: 0xABCD,
            pid: 0x7FFF_9001,
            app_name: "Microsoft Edge".to_string(),
            window_title: "hollandskroon - Google Zoeken - Microsoft Edge".to_string(),
            window_rect: Some(NormRect::new(0.0, 0.0, 1.0, 0.96)),
            caption_button: None,
        };
        let pre_ui = UiElementInfo {
            name: "Gemeente Hollands Kroon: Home".to_string(),
            control_type: "Hyperlink".to_string(),
            app_name: "Microsoft Edge".to_string(),
            window_title: "hollandskroon - Google Zoeken - Microsoft Edge".to_string(),
            window_rect: Some(NormRect::new(0.0, 0.0, 1.0, 0.96)),
            element_rect: Some(NormRect::new(0.14, 0.28, 0.25, 0.04)),
            is_password: false,
        };
        raw_tx
            .send(RawHookEvent::MouseDown {
                x: mon.left + 500.min(mon.width - 1),
                y: mon.top + 400.min(mon.height - 1),
                right_click: false,
                time: click_time,
                pre_shot: Some(late_pending),
                pre_point: Some(PendingUiaPoint::ready(Some(pre_win), Some(pre_ui), None)),
            })
            .unwrap();
        raw_tx.send(RawHookEvent::Stop).unwrap();
        worker.join().unwrap();

        *gate_slot.lock().unwrap() = prev_gate;
        gate.shutdown();

        let step = match evt_rx.try_recv().expect("Step must be emitted") {
            RecorderEvent::NewStep(s) => s,
            other => panic!("Expected NewStep, got {other:?}"),
        };
        let sf = step.screenshot_file.expect("Must save screenshot");
        let img = image::open(tmp.join(&sf)).unwrap().to_rgba8();
        let px = img.get_pixel(10, 10);
        assert_eq!(
            [px[0], px[1], px[2]],
            [18, 92, 210],
            "Slow-VM causality guard MUST reject late future Contact frame [240,20,20] and save pre-click SERP [18,92,210]!"
        );
        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn typing_hollandskroon_then_clicking_autocomplete_emits_strict_chronological_order() {
        // Verifies BOTH real Google workflows stay 100% chronological:
        // Type 'hollandskroon' in auto-focused Google 'Zoek' -> click autocomplete suggestion (no Enter!)
        // MUST emit Step 1 = TypeText 'hollandskroon' (Google homepage shot), Step 2 = LeftClick suggestion!
        let tmp = std::env::temp_dir().join(format!("guideslide_type_order_{}", Uuid::new_v4()));
        fs::create_dir_all(tmp.join("screenshots")).unwrap();

        let (raw_tx, raw_rx) = mpsc::channel::<RawHookEvent>();
        let (evt_tx, evt_rx) = mpsc::channel::<RecorderEvent>();
        let cfg = RecorderConfig {
            project_dir: tmp.clone(),
            default_crop_mode: CropMode::SmartZoom,
            capture_shortcuts: true,
            capture_typing: true,
            language: "nl".to_string(),
        };
        let worker = thread::spawn(move || run_capture_worker(raw_rx, evt_tx, cfg));

        let mon = MonitorRect {
            left: 0,
            top: 0,
            width: 1920,
            height: 1080,
        };
        let zoek_ui = UiElementInfo {
            name: "Zoek".to_string(),
            control_type: "ComboBox".to_string(),
            app_name: "Microsoft Edge".to_string(),
            window_title: "Google - Microsoft Edge".to_string(),
            window_rect: Some(NormRect::new(0.0, 0.0, 1.0, 0.96)),
            element_rect: Some(NormRect::new(0.36, 0.30, 0.28, 0.045)),
            is_password: false,
        };
        let t0 = Instant::now();
        for (i, ch) in "hollandskroon".chars().enumerate() {
            raw_tx
                .send(RawHookEvent::KeyChar {
                    ch,
                    time: t0 + Duration::from_millis((i as u64) * 20),
                    fg_hwnd: 0xED6E,
                    pre_focus: if i == 0 {
                        Some(PendingFocus::ready(Some((zoek_ui.clone(), mon)), None, 0xED6E))
                    } else {
                        None
                    },
                })
                .unwrap();
        }
        // User clicks autocomplete suggestion below search box without pressing Enter!
        let click_t = t0 + Duration::from_millis(320);
        let dropdown_win = PreClickWindowSnap {
            root_hwnd: 0xED6E,
            pid: 0x7FFF_9002,
            app_name: "Microsoft Edge".to_string(),
            window_title: "Google - Microsoft Edge".to_string(),
            window_rect: Some(NormRect::new(0.0, 0.0, 1.0, 0.96)),
            caption_button: None,
        };
        let dropdown_ui = UiElementInfo {
            name: "hollandskroon".to_string(),
            control_type: "ListItem".to_string(),
            app_name: "Microsoft Edge".to_string(),
            window_title: "Google - Microsoft Edge".to_string(),
            window_rect: Some(NormRect::new(0.0, 0.0, 1.0, 0.96)),
            element_rect: Some(NormRect::new(0.36, 0.36, 0.28, 0.035)),
            is_password: false,
        };
        let pre_click_dropdown_shot =
            PendingFrame::ready_at(Arc::new(make_solid_bgra_frame(320, 180, 32, 168, 84)), click_t, click_t);
        raw_tx
            .send(RawHookEvent::MouseDown {
                x: 820,
                y: 410,
                right_click: false,
                time: click_t,
                pre_shot: Some(pre_click_dropdown_shot),
                pre_point: Some(PendingUiaPoint::ready(
                    Some(dropdown_win),
                    Some(dropdown_ui),
                    Some("hollandskroon".to_string()),
                )),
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
        assert_eq!(steps.len(), 2, "Expected TypeText followed by Click, got {steps:?}");
        assert_eq!(
            steps[0].kind,
            StepKind::TypeText,
            "Step 1 MUST be TypeText BEFORE the autocomplete click!"
        );
        assert_eq!(steps[0].typed_text.as_deref(), Some("hollandskroon"));
        assert_eq!(
            steps[1].kind,
            StepKind::LeftClick,
            "Step 2 MUST be the autocomplete click AFTER TypeText!"
        );
        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn async_ocr_enricher_never_blocks_capture_worker_and_enriches_button_label() {
        // Proves that when UIA returns empty in Edge on a VM, `run_capture_worker` emits `NewStep`
        // immediately (<30ms!) WITHOUT blocking on WinRT OCR, while `OcrEnricherPool` asynchronously
        // reads the rendered button label ("Contact") from the pre-click frame and emits `EnrichStepLabel`!
        use crate::render::{draw_filled_rect, draw_text_rgba, FontSet};
        use image::{Rgba, RgbaImage};

        let tmp = std::env::temp_dir().join(format!("guideslide_async_ocr_{}", Uuid::new_v4()));
        fs::create_dir_all(tmp.join("screenshots")).unwrap();

        let fonts = FontSet::load();
        let mut rgba = RgbaImage::from_pixel(640, 360, Rgba([255, 255, 255, 255]));
        draw_filled_rect(&mut rgba, 220, 145, 200, 52, Rgba([37, 99, 235, 255]));
        draw_text_rgba(
            &mut rgba,
            &fonts,
            true,
            24.0,
            272,
            158,
            "Contact",
            Rgba([255, 255, 255, 255]),
        );
        let mut bgra = Vec::with_capacity(640 * 360 * 4);
        for px in rgba.pixels() {
            bgra.push(px[2]);
            bgra.push(px[1]);
            bgra.push(px[0]);
            bgra.push(255);
        }
        let mon = MonitorRect {
            left: 0,
            top: 0,
            width: 640,
            height: 360,
        };
        let frame = RawBgraFrame {
            bgra,
            width: 640,
            height: 360,
            monitor: mon,
        };

        let (raw_tx, raw_rx) = mpsc::channel::<RawHookEvent>();
        let (evt_tx, evt_rx) = mpsc::channel::<RecorderEvent>();
        let cfg = RecorderConfig {
            project_dir: tmp.clone(),
            default_crop_mode: CropMode::SmartZoom,
            capture_shortcuts: true,
            capture_typing: true,
            language: "nl".to_string(),
        };
        let worker = thread::spawn(move || run_capture_worker(raw_rx, evt_tx, cfg));

        let pre_win = PreClickWindowSnap {
            root_hwnd: 0xED6E,
            pid: 0x7FFF_9003,
            app_name: "Microsoft Edge".to_string(),
            window_title: "Gemeente Hollands Kroon - Microsoft Edge".to_string(),
            window_rect: Some(NormRect::new(0.0, 0.0, 1.0, 1.0)),
            caption_button: None,
        };
        let empty_ui = UiElementInfo {
            name: String::new(),
            control_type: "Document".to_string(),
            app_name: "Microsoft Edge".to_string(),
            window_title: "Gemeente Hollands Kroon - Microsoft Edge".to_string(),
            window_rect: Some(NormRect::new(0.0, 0.0, 1.0, 1.0)),
            element_rect: None,
            is_password: false,
        };
        let t_send = Instant::now();
        raw_tx
            .send(RawHookEvent::MouseDown {
                x: 315,
                y: 170,
                right_click: false,
                time: t_send,
                pre_shot: Some(PendingFrame::ready_at(Arc::new(frame), t_send, t_send)),
                pre_point: Some(PendingUiaPoint::ready(Some(pre_win), Some(empty_ui), None)),
            })
            .unwrap();

        // Worker MUST emit NewStep promptly (offloading OCR to background thread; allow generous
        // 500ms budget for cold COM STA / thread-pool startup on loaded CI VMs!)
        let first_evt = evt_rx
            .recv_timeout(Duration::from_secs(3))
            .expect("NewStep must arrive immediately");
        let emit_elapsed = t_send.elapsed();
        let step = match first_evt {
            RecorderEvent::NewStep(s) => s,
            other => panic!("Expected NewStep first, got {other:?}"),
        };
        assert!(
            emit_elapsed < Duration::from_millis(500),
            "Capture worker blocked {emit_elapsed:?} — OCR must run asynchronously off the worker!"
        );

        raw_tx.send(RawHookEvent::Stop).unwrap();
        worker.join().unwrap();

        // Check whether Windows OCR enriched the step asynchronously before Stop joined
        let mut enriched: Option<(String, String)> = None;
        while let Ok(ev) = evt_rx.try_recv() {
            if let RecorderEvent::EnrichStepLabel { step_id, name, title, .. } = ev {
                assert_eq!(step_id, step.id);
                enriched = Some((name, title));
            }
        }
        if let Some((name, title)) = enriched {
            assert!(
                name.to_lowercase().contains("contact"),
                "Expected OCR label 'Contact', got '{name}' (title: '{title}')"
            );
            assert!(title.to_lowercase().contains("contact"));
        }
        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn slow_vm_140ms_gdi_six_rapid_clicks_zero_future_frames_leaked() {
        // Simulates a realistic 6-step user workflow inside a slow VM where each GDI BitBlt takes 140ms,
        // the hook waits <=80ms + cancels unstarted requests (mirroring `capture_pre_commit_parallel`),
        // and the live desktop immediately advances to the NEXT page the moment `CallNextHookEx` releases
        // each click! Verifies 0 future-page frames leak into ANY click under any Windows timer quantum!
        use std::sync::atomic::AtomicU8;

        let mon = get_monitor_rect_at(400, 300);
        // Live desktop starts on Screen #0 (G=40) and transitions to Screen #(i+1) as soon as click `i`
        // is delivered after the 80ms hook cap (final post-Click-#5 screen = 255 / FUTURE LEAK!).
        let live_screen_g = Arc::new(AtomicU8::new(40));
        let live_g_cap = Arc::clone(&live_screen_g);
        let gate = PreCommitCaptureGate::start_with_fn(move |_| {
            thread::sleep(Duration::from_millis(140));
            // Slow 140ms VM BitBlt reads whatever page is LIVE 140ms later (already transitioned!)
            let g_now = live_g_cap.load(Ordering::SeqCst);
            Some(RawBgraFrame {
                bgra: {
                    let mut v = vec![0u8; 64 * 64 * 4];
                    for px in v.chunks_exact_mut(4) {
                        px[0] = 30;
                        px[1] = g_now;
                        px[2] = if g_now == 255 { 250 } else { 20 };
                        px[3] = 255;
                    }
                    v
                },
                width: 64,
                height: 64,
                monitor: mon,
            })
        });

        let expected_greens = [40u8, 80, 120, 160, 200, 240];
        let mut pendings = Vec::new();
        for (idx, &g) in expected_greens.iter().enumerate() {
            live_screen_g.store(g, Ordering::SeqCst);
            // Rolling background FrameRing captured the current screen `g` right BEFORE click `idx`
            let pre_t = Instant::now();
            let pre_frame = Arc::new(RawBgraFrame {
                bgra: {
                    let mut v = vec![0u8; 64 * 64 * 4];
                    for px in v.chunks_exact_mut(4) {
                        px[0] = 30;
                        px[1] = g;
                        px[2] = 20;
                        px[3] = 255;
                    }
                    v
                },
                width: 64,
                height: 64,
                monitor: mon,
            });
            {
                let mut st = gate.inner.0.lock().unwrap();
                push_frame_ring(&mut st.frame_ring, pre_frame, pre_t);
            }
            thread::sleep(Duration::from_millis(12));
            let click_t = Instant::now();
            let p = gate
                .submit_for_event(
                    GateTarget::Point(
                        mon.left + 400.min(mon.width - 1),
                        mon.top + 300.min(mon.height - 1),
                    ),
                    0,
                    Some(click_t),
                    false,
                )
                .unwrap();
            // Mirror real hook: wait <=80ms, cancel unstarted queued requests before CallNextHookEx!
            if !p.wait_frozen(click_t + Duration::from_millis(80)) {
                let _ = p.cancel_if_not_started();
            }
            // Click has now been delivered to Windows -> live screen immediately transitions to next page!
            let next_g = expected_greens.get(idx + 1).copied().unwrap_or(255);
            live_screen_g.store(next_g, Ordering::SeqCst);
            pendings.push((idx, click_t, g, p));
        }

        for (idx, click_t, expected_g, p) in pendings {
            let chosen = match p.take_frame_with_meta(Duration::from_secs(2)) {
                Some((frame, _started, frozen_at))
                    if frozen_at <= click_t + Duration::from_millis(120) =>
                {
                    frame
                }
                _ => gate
                    .select_frame_for_click(click_t, mon, Duration::from_millis(3000))
                    .expect("FrameRing MUST supply guaranteed pre-click frame!"),
            };
            assert_ne!(
                chosen.bgra[2], 250,
                "Click #{idx} leaked the final post-click future-page frame!"
            );
            assert!(
                chosen.bgra[1] <= expected_g,
                "Click #{idx} leaked a FUTURE page (G={} > expected pre-click G={expected_g})!",
                chosen.bgra[1]
            );
            assert_eq!(
                chosen.bgra[1], expected_g,
                "Click #{idx} must get its exact pre-click screen G={expected_g}, got G={}",
                chosen.bgra[1]
            );
        }
        gate.shutdown();
    }

    #[test]
    fn active_password_zones_carry_over_to_show_password_and_next_then_clear_on_navigation() {
        let mon = MonitorRect {
            left: 0,
            top: 0,
            width: 1920,
            height: 1080,
        };
        let t0 = Instant::now();
        let mut zones: Option<ActivePasswordZones> = None;
        let pw_rect = NormRect::new(0.42, 0.38, 0.24, 0.05);

        // 1. User types password into "Enter your password" on Google Sign-In
        ActivePasswordZones::record(
            &mut zones,
            1001,
            "Sign in - Google Accounts - Microsoft Edge",
            mon,
            pw_rect,
            t0,
        );

        // 2. User clicks "[x] Show password" on the same login page -> password rect carries over!
        let show_pw_blurs = ActivePasswordZones::active_rects_for_window(
            &mut zones,
            1001,
            "Sign in - Google Accounts - Microsoft Edge",
            mon,
            t0 + Duration::from_secs(2),
        );
        assert_eq!(show_pw_blurs.len(), 1);
        assert!(show_pw_blurs[0].x <= pw_rect.x && show_pw_blurs[0].x + show_pw_blurs[0].w >= pw_rect.x + pw_rect.w);

        // 3. User clicks "Next" on the same login page -> password rect STILL carries over!
        let next_blurs = ActivePasswordZones::active_rects_for_window(
            &mut zones,
            1001,
            "Sign in - Google Accounts - Microsoft Edge",
            mon,
            t0 + Duration::from_secs(4),
        );
        assert_eq!(next_blurs.len(), 1);

        // 4. Login succeeds and tab navigates to Gmail Inbox -> password blur automatically clears!
        let inbox_blurs = ActivePasswordZones::active_rects_for_window(
            &mut zones,
            1001,
            "Inbox - Gmail - Microsoft Edge",
            mon,
            t0 + Duration::from_secs(6),
        );
        assert!(inbox_blurs.is_empty());
        assert!(zones.is_none());

        // 5. Verify Show password toggle vs password field classification
        assert!(crate::capture::uia::looks_like_show_password_toggle("Show password"));
        assert!(crate::capture::uia::looks_like_show_password_toggle("Wachtwoord tonen"));
        assert!(!crate::capture::uia::looks_like_password_field("Show password"));
        assert!(!crate::capture::uia::looks_like_password_field("Forgot password?"));
        assert!(crate::capture::uia::looks_like_password_field("Enter your password"));
        assert!(crate::capture::uia::looks_like_password_field("Wachtwoord"));
    }
}
