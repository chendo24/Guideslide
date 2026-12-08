use image::RgbaImage;
use std::mem::size_of;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MonitorRect {
    pub left: i32,
    pub top: i32,
    pub width: i32,
    pub height: i32,
}

#[derive(Debug)]
#[allow(dead_code)]
pub struct CapturedScreen {
    pub image: RgbaImage,
    pub monitor: MonitorRect,
}

/// Raw top-down BGRA framebuffer straight out of Win32 `BitBlt` + `GetDIBits` (~6-15ms),
/// allowing low-level hooks to freeze the exact pre-Enter / pre-Click / pre-Drop frame
/// BEFORE the target application mutates the screen, while deferring BGRA->RGBA swizzle to the worker!
#[derive(Debug)]
pub struct RawBgraFrame {
    pub bgra: Vec<u8>,
    pub width: u32,
    pub height: u32,
    pub monitor: MonitorRect,
}

impl RawBgraFrame {
    pub fn into_captured_screen(mut self) -> Result<CapturedScreen, String> {
        for px in self.bgra.chunks_exact_mut(4) {
            px.swap(0, 2);
            px[3] = 255;
        }
        let image = RgbaImage::from_raw(self.width, self.height, self.bgra)
            .ok_or_else(|| "Kon RgbaImage niet opbouwen.".to_string())?;
        Ok(CapturedScreen {
            image,
            monitor: self.monitor,
        })
    }

    /// Converts ONLY a tiny cropped pixel sub-region `(x0, y0, cw, ch)` from BGRA to RGBA
    /// (~0.05ms vs ~25ms for a full 4K frame!), used by rare live OCR fallbacks off the saver pool.
    pub fn crop_rgba(&self, x0: u32, y0: u32, cw: u32, ch: u32) -> Option<RgbaImage> {
        if cw == 0 || ch == 0 || x0 + cw > self.width || y0 + ch > self.height {
            return None;
        }
        let expected = (self.width as usize)
            .checked_mul(self.height as usize)?
            .checked_mul(4)?;
        if self.bgra.len() < expected {
            return None;
        }
        let mut out = vec![0u8; (cw as usize) * (ch as usize) * 4];
        let stride = (self.width as usize) * 4;
        for row in 0..ch as usize {
            let src_off = (y0 as usize + row) * stride + (x0 as usize) * 4;
            let dst_off = row * (cw as usize) * 4;
            let src_row = &self.bgra[src_off..src_off + (cw as usize) * 4];
            let dst_row = &mut out[dst_off..dst_off + (cw as usize) * 4];
            for (s, d) in src_row.chunks_exact(4).zip(dst_row.chunks_exact_mut(4)) {
                d[0] = s[2];
                d[1] = s[1];
                d[2] = s[0];
                d[3] = 255;
            }
        }
        RgbaImage::from_raw(cw, ch, out)
    }

    /// Clones into a freshly swizzled `RgbaImage` without consuming `self`.
    pub fn to_rgba_image(&self) -> Option<RgbaImage> {
        self.crop_rgba(0, 0, self.width, self.height)
    }
}

#[cfg(windows)]
pub fn enable_per_monitor_dpi_awareness() {
    use windows::Win32::UI::HiDpi::{
        SetProcessDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
    };
    unsafe {
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
    }
}

#[cfg(not(windows))]
pub fn enable_per_monitor_dpi_awareness() {}

#[cfg(windows)]
pub fn get_monitor_rect_at(x: i32, y: i32) -> MonitorRect {
    use windows::Win32::Foundation::POINT;
    use windows::Win32::Graphics::Gdi::{
        GetMonitorInfoW, MonitorFromPoint, MONITORINFO, MONITOR_DEFAULTTONEAREST,
    };
    use windows::Win32::UI::WindowsAndMessaging::{GetSystemMetrics, SM_CXSCREEN, SM_CYSCREEN};

    unsafe {
        let hmon = MonitorFromPoint(POINT { x, y }, MONITOR_DEFAULTTONEAREST);
        let mut info = MONITORINFO {
            cbSize: size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        if GetMonitorInfoW(hmon, &mut info).as_bool() {
            let r = info.rcMonitor;
            return MonitorRect {
                left: r.left,
                top: r.top,
                width: (r.right - r.left).max(1),
                height: (r.bottom - r.top).max(1),
            };
        }
        MonitorRect {
            left: 0,
            top: 0,
            width: GetSystemMetrics(SM_CXSCREEN).max(1),
            height: GetSystemMetrics(SM_CYSCREEN).max(1),
        }
    }
}

#[cfg(windows)]
pub fn capture_monitor_at(x: i32, y: i32) -> Result<CapturedScreen, String> {
    let monitor = get_monitor_rect_at(x, y);
    capture_rect(monitor)
}

#[allow(dead_code)]
#[cfg(windows)]
pub fn capture_primary_monitor() -> Result<CapturedScreen, String> {
    capture_monitor_at(0, 0)
}

/// Returns the MonitorRect that contains the currently focused foreground window.
#[cfg(windows)]
pub fn foreground_monitor_rect() -> MonitorRect {
    use windows::Win32::Graphics::Gdi::{
        GetMonitorInfoW, MonitorFromWindow, MONITORINFO, MONITOR_DEFAULTTONEAREST,
    };
    use windows::Win32::UI::WindowsAndMessaging::GetForegroundWindow;

    unsafe {
        let hwnd = GetForegroundWindow();
        if !hwnd.0.is_null() {
            let hmon = MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST);
            let mut info = MONITORINFO {
                cbSize: size_of::<MONITORINFO>() as u32,
                ..Default::default()
            };
            if GetMonitorInfoW(hmon, &mut info).as_bool() {
                let r = info.rcMonitor;
                return MonitorRect {
                    left: r.left,
                    top: r.top,
                    width: (r.right - r.left).max(1),
                    height: (r.bottom - r.top).max(1),
                };
            }
        }
    }
    get_monitor_rect_at(0, 0)
}

/// Captures the monitor that currently contains the active foreground window.
#[cfg(windows)]
#[allow(dead_code)]
pub fn capture_foreground_monitor() -> Result<CapturedScreen, String> {
    capture_rect(foreground_monitor_rect())
}

/// Ultra-fast raw BGRA capture of the foreground monitor (defers RGBA swizzle to worker thread).
#[cfg(windows)]
#[allow(dead_code)]
pub fn capture_foreground_raw_bgra() -> Result<RawBgraFrame, String> {
    capture_rect_raw_bgra(foreground_monitor_rect())
}

/// 2-stage pre-commit capture of the foreground monitor:
/// invokes `on_frozen()` IMMEDIATELY after GPU/DWM pixels are frozen (BEFORE `CallNextHookEx`),
/// then completes the 33MB 4K CPU readback completely off the hook thread!
#[cfg(windows)]
pub fn capture_foreground_two_stage<F>(on_frozen: F) -> Result<RawBgraFrame, String>
where
    F: FnOnce(),
{
    capture_rect_two_stage(foreground_monitor_rect(), on_frozen)
}

/// 2-stage pre-commit capture of the monitor at `(x, y)`.
#[cfg(windows)]
pub fn capture_monitor_at_two_stage<F>(x: i32, y: i32, on_frozen: F) -> Result<RawBgraFrame, String>
where
    F: FnOnce(),
{
    capture_rect_two_stage(get_monitor_rect_at(x, y), on_frozen)
}

/// Fast Win32 window snapshot captured BEFORE `CallNextHookEx` delivers a click/drop (~0.1ms).
/// Prevents closing windows (e.g. clicking Explorer's `×` Close button), dialogs, or popup menus
/// from ever being misattributed to whichever background window sits underneath!
#[derive(Debug, Clone, Default)]
pub struct PreClickWindowSnap {
    pub root_hwnd: usize,
    pub pid: u32,
    pub app_name: String,
    pub window_title: String,
    pub window_rect: Option<crate::model::NormRect>,
    /// `"Close"`, `"Maximize"`, or `"Minimize"` when the click landed on a titlebar caption button.
    pub caption_button: Option<&'static str>,
}

/// Returns the crisp visible window bounding rect via `DwmGetWindowAttribute(DWMWA_EXTENDED_FRAME_BOUNDS)`
/// (strips Windows 10/11's invisible 7px resize shadow so ActiveWindow crops have zero background slivers!),
/// falling back to `GetWindowRect` if DWM is unavailable.
#[cfg(windows)]
fn visible_window_rect(
    hwnd: windows::Win32::Foundation::HWND,
) -> Option<windows::Win32::Foundation::RECT> {
    use windows::Win32::Foundation::RECT;
    use windows::Win32::Graphics::Dwm::{DwmGetWindowAttribute, DWMWA_EXTENDED_FRAME_BOUNDS};
    use windows::Win32::UI::WindowsAndMessaging::GetWindowRect;

    unsafe {
        let mut rect = RECT::default();
        if DwmGetWindowAttribute(
            hwnd,
            DWMWA_EXTENDED_FRAME_BOUNDS,
            &mut rect as *mut RECT as *mut _,
            size_of::<RECT>() as u32,
        )
        .is_ok()
            && rect.right > rect.left
            && rect.bottom > rect.top
        {
            return Some(rect);
        }
        if GetWindowRect(hwnd, &mut rect).is_ok()
            && rect.right > rect.left
            && rect.bottom > rect.top
        {
            return Some(rect);
        }
        None
    }
}

/// Returns the root top-level HWND under screen point `(x, y)` (0 if none).
#[cfg(windows)]
pub fn root_hwnd_at(x: i32, y: i32) -> usize {
    use windows::Win32::Foundation::POINT;
    use windows::Win32::UI::WindowsAndMessaging::{GetAncestor, WindowFromPoint, GA_ROOT};
    unsafe {
        let hwnd = WindowFromPoint(POINT { x, y });
        if hwnd.0.is_null() {
            return 0;
        }
        let root = GetAncestor(hwnd, GA_ROOT);
        let target = if !root.0.is_null() { root } else { hwnd };
        target.0 as usize
    }
}

#[cfg(not(windows))]
pub fn root_hwnd_at(_x: i32, _y: i32) -> usize {
    0
}

/// Pure, unit-testable classifier identifying Windows context menus, flyouts, tooltips,
/// and WinUI 3 / XAML popup islands (`PopupHost`, `Xaml_WindowedPopupClass`, `#32768`, etc.).
pub fn is_popup_class_or_style(class_name: &str, style: u32) -> bool {
    const WS_POPUP_BITS: u32 = 0x8000_0000;
    const WS_CAPTION_BITS: u32 = 0x00C0_0000;
    const WS_THICKFRAME_BITS: u32 = 0x0004_0000;

    let cls = class_name.trim().to_ascii_lowercase();
    if cls == "#32768"
        || cls.contains("popup")
        || cls.contains("menu")
        || cls.contains("dropdown")
        || cls.contains("tooltip")
        || cls.contains("flyout")
        || cls == "net ui hwnd"
    {
        return true;
    }
    (style & WS_POPUP_BITS) != 0
        && (style & WS_CAPTION_BITS) == 0
        && (style & WS_THICKFRAME_BITS) == 0
}

/// Pure, unit-testable bounding union of two screen-space pixel rects `(left, top, right, bottom)`
/// clamped to `monitor` and normalized into a `NormRect`.
/// Ensures `ActiveWindow` crops frame BOTH the parent app window AND any overhanging right-click menu!
pub fn union_pixel_rects(
    a: (i32, i32, i32, i32),
    b: (i32, i32, i32, i32),
    monitor: MonitorRect,
) -> Option<crate::model::NormRect> {
    let mon_r = monitor.left + monitor.width;
    let mon_b = monitor.top + monitor.height;
    let left = a.0.min(b.0).clamp(monitor.left, mon_r);
    let top = a.1.min(b.1).clamp(monitor.top, mon_b);
    let right = a.2.max(b.2).clamp(left, mon_r);
    let bottom = a.3.max(b.3).clamp(top, mon_b);
    let w = right - left;
    let h = bottom - top;
    if w <= 0 || h <= 0 {
        return None;
    }
    crate::model::NormRect::from_pixels(
        left - monitor.left,
        top - monitor.top,
        w,
        h,
        monitor.width as u32,
        monitor.height as u32,
    )
}

#[cfg(windows)]
fn hwnd_class_name(hwnd: windows::Win32::Foundation::HWND) -> String {
    use windows::Win32::UI::WindowsAndMessaging::GetClassNameW;
    unsafe {
        let mut buf = [0u16; 128];
        let len = GetClassNameW(hwnd, &mut buf);
        if len > 0 {
            String::from_utf16_lossy(&buf[..len as usize])
        } else {
            String::new()
        }
    }
}

#[cfg(windows)]
fn is_desktop_shell_window(hwnd: windows::Win32::Foundation::HWND) -> bool {
    let cls = hwnd_class_name(hwnd);
    cls.eq_ignore_ascii_case("Progman")
        || cls.eq_ignore_ascii_case("WorkerW")
        || cls.eq_ignore_ascii_case("Shell_TrayWnd")
        || cls.eq_ignore_ascii_case("Shell_SecondaryTrayWnd")
}

/// When `target` is a popup / Windows 11 right-click context menu, resolves its visible owner
/// application window (so `window_rect` unions app + menu and empty popup titles inherit the app title).
#[cfg(windows)]
fn resolve_popup_owner_window(
    target: windows::Win32::Foundation::HWND,
    target_pid: u32,
) -> Option<windows::Win32::Foundation::HWND> {
    use windows::Win32::UI::WindowsAndMessaging::{
        GetAncestor, GetForegroundWindow, GetWindow, GetWindowThreadProcessId, IsWindowVisible,
        GA_ROOT, GA_ROOTOWNER, GW_OWNER,
    };

    unsafe {
        let check_candidate = |cand: windows::Win32::Foundation::HWND| -> Option<windows::Win32::Foundation::HWND> {
            if cand.0.is_null() || cand == target || !IsWindowVisible(cand).as_bool() {
                return None;
            }
            let root = GetAncestor(cand, GA_ROOT);
            let resolved = if !root.0.is_null() { root } else { cand };
            if resolved == target
                || !IsWindowVisible(resolved).as_bool()
                || is_desktop_shell_window(resolved)
            {
                return None;
            }
            Some(resolved)
        };

        if let Ok(owner) = GetWindow(target, GW_OWNER) {
            if let Some(res) = check_candidate(owner) {
                return Some(res);
            }
        }
        let root_owner = GetAncestor(target, GA_ROOTOWNER);
        if let Some(res) = check_candidate(root_owner) {
            return Some(res);
        }
        // Windows 11 XAML/WinUI 3 right-click menus (`PopupHost` / `Xaml_WindowedPopupClass`)
        // frequently have a null GW_OWNER while sharing the exact same PID as the foreground Explorer/app window!
        let fg = GetForegroundWindow();
        if let Some(res) = check_candidate(fg) {
            let mut fg_pid = 0u32;
            GetWindowThreadProcessId(res, Some(&mut fg_pid));
            if fg_pid != 0 && fg_pid == target_pid {
                return Some(res);
            }
        }
        None
    }
}

/// Returns the current title text of a top-level HWND via read-only kernel atom lookup
/// (zero cross-process `WM_GETTEXT` message send; safe even if the window is busy).
#[cfg(windows)]
pub fn window_title_of_hwnd(hwnd_usize: usize) -> String {
    use windows::Win32::Foundation::HWND;
    use windows::Win32::UI::WindowsAndMessaging::GetWindowTextW;
    if hwnd_usize == 0 {
        return String::new();
    }
    unsafe {
        let hwnd = HWND(hwnd_usize as *mut core::ffi::c_void);
        let mut buf = [0u16; 512];
        let len = GetWindowTextW(hwnd, &mut buf);
        if len > 0 {
            String::from_utf16_lossy(&buf[..len as usize])
                .trim()
                .to_string()
        } else {
            String::new()
        }
    }
}

#[cfg(not(windows))]
pub fn window_title_of_hwnd(_hwnd_usize: usize) -> String {
    String::new()
}

/// Captures exact root window metadata AND titlebar caption button hit-testing (`Close`, `Maximize`,
/// `Minimize`) at `(x, y)` BEFORE `CallNextHookEx` delivers the click to Windows!
///
/// When `allow_nchittest` is `false`, performs ONLY read-only kernel/DWM queries (~0.15ms, ZERO
/// `SendMessage` calls!) so it is 100% deadlock-free even directly inside `WH_MOUSE_LL`!
#[cfg(windows)]
fn pre_click_window_snapshot_inner(
    x: i32,
    y: i32,
    monitor: MonitorRect,
    allow_nchittest: bool,
) -> PreClickWindowSnap {
    use windows::Win32::Foundation::{LPARAM, POINT, WPARAM};
    use windows::Win32::UI::WindowsAndMessaging::{
        GetAncestor, GetWindowLongW, GetWindowTextW, GetWindowThreadProcessId, SendMessageTimeoutW,
        WindowFromPoint, GA_ROOT, GWL_STYLE, HTCLOSE, HTMAXBUTTON, HTMINBUTTON, SMTO_ABORTIFHUNG,
        SMTO_BLOCK, WM_NCHITTEST, WS_CAPTION, WS_SYSMENU,
    };

    unsafe {
        let hwnd = WindowFromPoint(POINT { x, y });
        if hwnd.0.is_null() {
            return PreClickWindowSnap::default();
        }
        let root = GetAncestor(hwnd, GA_ROOT);
        let target = if !root.0.is_null() { root } else { hwnd };

        let mut title_buf = [0u16; 512];
        let len = GetWindowTextW(target, &mut title_buf);
        let mut window_title = String::from_utf16_lossy(&title_buf[..len as usize])
            .trim()
            .to_string();

        let mut pid = 0u32;
        GetWindowThreadProcessId(target, Some(&mut pid));
        let style = GetWindowLongW(target, GWL_STYLE) as u32;
        let cls = hwnd_class_name(target);
        let app_name = resolve_shell_app_name(&friendly_process_name(pid), &cls, &window_title);
        let is_popup = is_popup_class_or_style(&cls, style);

        let vis_rect = visible_window_rect(target);
        let mut window_rect = vis_rect.and_then(|rect| {
            crate::model::NormRect::from_pixels(
                rect.left - monitor.left,
                rect.top - monitor.top,
                rect.right - rect.left,
                rect.bottom - rect.top,
                monitor.width as u32,
                monitor.height as u32,
            )
        });

        // For context menus / XAML popups: union the popup rect with its owner app window so
        // Window crop mode shows BOTH the app and the full right-click menu, and inherit owner title!
        if is_popup {
            if let Some(owner) = resolve_popup_owner_window(target, pid) {
                if window_title.is_empty() {
                    let mut obuf = [0u16; 512];
                    let olen = GetWindowTextW(owner, &mut obuf);
                    let otitle = String::from_utf16_lossy(&obuf[..olen as usize])
                        .trim()
                        .to_string();
                    if !otitle.is_empty() {
                        window_title = otitle;
                    }
                }
                if let (Some(pr), Some(or)) = (vis_rect, visible_window_rect(owner)) {
                    if let Some(u) = union_pixel_rects(
                        (pr.left, pr.top, pr.right, pr.bottom),
                        (or.left, or.top, or.right, or.bottom),
                        monitor,
                    ) {
                        window_rect = Some(u);
                    }
                }
            }
        }

        // 1) Fast bounded WM_NCHITTEST (6ms timeout, ONLY when pointer is in top 64px titlebar strip!)
        //    Never send WM_NCHITTEST on normal client-area clicks or from inside WH_MOUSE_LL!
        let near_titlebar = vis_rect.is_some_and(|r| {
            let dpi_scale = (monitor.width as f32 / 1920.0).clamp(1.0, 2.5);
            let strip = (64.0 * dpi_scale).round() as i32;
            y >= r.top && y <= r.top + strip
        });
        let mut caption_button = if is_popup || !allow_nchittest || !near_titlebar {
            None
        } else {
            let lparam = LPARAM(
                ((((y as i16 as u16) as usize) << 16) | ((x as i16 as u16) as usize)) as isize,
            );
            let mut hit_res: usize = 0;
            if SendMessageTimeoutW(
                target,
                WM_NCHITTEST,
                WPARAM(0),
                lparam,
                SMTO_ABORTIFHUNG | SMTO_BLOCK,
                6,
                Some(&mut hit_res),
            )
            .0 != 0
            {
                match hit_res as u32 {
                    HTCLOSE => Some("Close"),
                    HTMAXBUTTON => Some("Maximize"),
                    HTMINBUTTON => Some("Minimize"),
                    _ => None,
                }
            } else {
                None
            }
        };

        // 2) Windows 11 custom titlebar fallback (WinUI3 File Explorer, Edge, Chrome draw caption buttons
        //    in client area so WM_NCHITTEST can return HTCLIENT): detect standard top-right 3x46px caption strip!
        if !is_popup && caption_button.is_none() {
            if let Some(rect) = vis_rect {
                let has_sysmenu = (style & WS_SYSMENU.0) != 0 || (style & WS_CAPTION.0) != 0;
                let win_w = rect.right - rect.left;
                let win_h = rect.bottom - rect.top;
                if has_sysmenu && win_w >= 260 && win_h >= 120 {
                    let dpi_scale = (monitor.width as f32 / 1920.0).clamp(1.0, 2.5);
                    let cap_h = (36.0 * dpi_scale).round() as i32;
                    let btn_w = (46.0 * dpi_scale).round() as i32;
                    let dy = y - rect.top;
                    let from_right = rect.right - x;
                    if (0..=cap_h).contains(&dy) && (0..=btn_w * 3).contains(&from_right) {
                        caption_button = if from_right <= btn_w {
                            Some("Close")
                        } else if from_right <= btn_w * 2 {
                            Some("Maximize")
                        } else {
                            Some("Minimize")
                        };
                    }
                }
            }
        }

        PreClickWindowSnap {
            root_hwnd: target.0 as usize,
            pid,
            app_name,
            window_title,
            window_rect,
            caption_button,
        }
    }
}

#[cfg(windows)]
pub fn pre_click_window_snapshot(x: i32, y: i32, monitor: MonitorRect) -> PreClickWindowSnap {
    pre_click_window_snapshot_inner(x, y, monitor, true)
}

#[cfg(windows)]
pub fn pre_click_window_snapshot_readonly(x: i32, y: i32, monitor: MonitorRect) -> PreClickWindowSnap {
    pre_click_window_snapshot_inner(x, y, monitor, false)
}

#[cfg(not(windows))]
pub fn pre_click_window_snapshot(_x: i32, _y: i32, _monitor: MonitorRect) -> PreClickWindowSnap {
    PreClickWindowSnap::default()
}

#[cfg(not(windows))]
pub fn pre_click_window_snapshot_readonly(
    _x: i32,
    _y: i32,
    _monitor: MonitorRect,
) -> PreClickWindowSnap {
    PreClickWindowSnap::default()
}

/// Localizes Windows titlebar caption button names (`Close`, `Maximize`, `Minimize`).
pub fn localize_caption_button(btn: &str, lang: &str) -> &'static str {
    let base = lang.to_ascii_lowercase();
    let base = base.split(['-', '_']).next().unwrap_or("en");
    match btn {
        "Close" => match base {
            "nl" => "Sluiten",
            "de" => "Schließen",
            "fr" => "Fermer",
            "es" => "Cerrar",
            _ => "Close",
        },
        "Maximize" => match base {
            "nl" => "Maximaliseren",
            "de" => "Maximieren",
            "fr" => "Agrandir",
            "es" => "Maximizar",
            _ => "Maximize",
        },
        "Minimize" => match base {
            "nl" => "Minimaliseren",
            "de" => "Minimieren",
            "fr" => "Réduire",
            "es" => "Minimizar",
            _ => "Minimize",
        },
        _ => "Close",
    }
}

/// Returns `(app_name, window_title, window_rect)` for the active foreground window.
#[cfg(windows)]
pub fn foreground_window_info(
    monitor: MonitorRect,
) -> (String, String, Option<crate::model::NormRect>) {
    use windows::Win32::UI::WindowsAndMessaging::{
        GetAncestor, GetForegroundWindow, GetWindowTextW, GetWindowThreadProcessId, GA_ROOT,
    };

    unsafe {
        let hwnd = GetForegroundWindow();
        if hwnd.0.is_null() {
            return (String::new(), String::new(), None);
        }
        let root = GetAncestor(hwnd, GA_ROOT);
        let target = if !root.0.is_null() { root } else { hwnd };

        let mut title_buf = [0u16; 512];
        let len = GetWindowTextW(target, &mut title_buf);
        let title = String::from_utf16_lossy(&title_buf[..len as usize])
            .trim()
            .to_string();

        let mut pid = 0u32;
        GetWindowThreadProcessId(target, Some(&mut pid));
        let app_name = friendly_process_name(pid);

        let norm_rect = visible_window_rect(target).and_then(|rect| {
            crate::model::NormRect::from_pixels(
                rect.left - monitor.left,
                rect.top - monitor.top,
                rect.right - rect.left,
                rect.bottom - rect.top,
                monitor.width as u32,
                monitor.height as u32,
            )
        });

        (app_name, title, norm_rect)
    }
}

/// Queries Win32 `GetGUIThreadInfo` for the blinking text caret (`rcCaret`) in the foreground thread
/// and returns a tight normalized input-field rectangle around it when available.
#[cfg(windows)]
pub fn focused_caret_rect(monitor: MonitorRect) -> Option<crate::model::NormRect> {
    use windows::Win32::Foundation::POINT;
    use windows::Win32::Graphics::Gdi::ClientToScreen;
    use windows::Win32::UI::WindowsAndMessaging::{
        GetForegroundWindow, GetGUIThreadInfo, GetWindowThreadProcessId, GUITHREADINFO,
    };

    unsafe {
        let fg = GetForegroundWindow();
        if fg.0.is_null() {
            return None;
        }
        let tid = GetWindowThreadProcessId(fg, None);
        if tid == 0 {
            return None;
        }
        let mut gti = GUITHREADINFO {
            cbSize: size_of::<GUITHREADINFO>() as u32,
            ..Default::default()
        };
        if GetGUIThreadInfo(tid, &mut gti).is_err() {
            return None;
        }
        let target = if !gti.hwndCaret.0.is_null() {
            gti.hwndCaret
        } else {
            return None;
        };
        let rc = gti.rcCaret;
        let ch = rc.bottom - rc.top;
        if ch <= 0 || ch > 220 {
            return None;
        }
        let mut tl = POINT {
            x: rc.left,
            y: rc.top,
        };
        let mut br = POINT {
            x: rc.right,
            y: rc.bottom,
        };
        if !ClientToScreen(target, &mut tl).as_bool() || !ClientToScreen(target, &mut br).as_bool() {
            return None;
        }

        // Build a clean input-field highlight around the caret position (guard small monitors against min > max panic)
        let box_h = (ch + 16).clamp(1, monitor.height.max(1)).clamp(32.min(monitor.height.max(1)), 84.min(monitor.height.max(1)));
        let box_w = ((monitor.width as f32 * 0.22).round() as i32)
            .clamp(1, monitor.width.max(1))
            .clamp(220.min(monitor.width.max(1)), 420.min(monitor.width.max(1)));
        let max_x = (monitor.left + monitor.width - box_w).max(monitor.left);
        let max_y = (monitor.top + monitor.height - box_h).max(monitor.top);
        let box_x = (tl.x - box_w / 3).clamp(monitor.left, max_x);
        let box_y = (tl.y - (box_h - ch) / 2).clamp(monitor.top, max_y);

        crate::model::NormRect::from_pixels(
            box_x - monitor.left,
            box_y - monitor.top,
            box_w,
            box_h,
            monitor.width as u32,
            monitor.height as u32,
        )
    }
}

/// Persistent reusable GDI `CreateDIBSection` surface so 4K fallback captures NEVER allocate/free
/// a 33MB DIB on every click — and can unblock the hook right after `BitBlt(SRCCOPY | CAPTUREBLT)`!
#[cfg(windows)]
struct CachedGdiDib {
    hdc_mem: windows::Win32::Graphics::Gdi::HDC,
    hdib: windows::Win32::Graphics::Gdi::HBITMAP,
    old_obj: windows::Win32::Graphics::Gdi::HGDIOBJ,
    bits_ptr: *mut u8,
    width: i32,
    height: i32,
}

#[cfg(windows)]
unsafe impl Send for CachedGdiDib {}

#[cfg(windows)]
impl Drop for CachedGdiDib {
    fn drop(&mut self) {
        use windows::Win32::Graphics::Gdi::{DeleteDC, DeleteObject, SelectObject};
        unsafe {
            if !self.hdc_mem.is_invalid() {
                if !self.old_obj.is_invalid() {
                    SelectObject(self.hdc_mem, self.old_obj);
                }
                let _ = DeleteDC(self.hdc_mem);
            }
            if !self.hdib.is_invalid() {
                let _ = DeleteObject(self.hdib);
            }
        }
    }
}

#[cfg(windows)]
static GDI_DIB_CACHE: std::sync::OnceLock<std::sync::Mutex<Option<CachedGdiDib>>> =
    std::sync::OnceLock::new();

static LAST_GDI_BLT_MS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// Returns the most recent GDI `BitBlt(CAPTUREBLT)` freeze duration in milliseconds (0 if unused).
/// Used by `PreCommitCaptureGate` to adaptively detect slow VM virtual display drivers (`>50ms`).
pub fn last_gdi_blt_ms() -> u64 {
    LAST_GDI_BLT_MS.load(std::sync::atomic::Ordering::Relaxed)
}

#[cfg(windows)]
pub fn shutdown_gdi_cache() {
    LAST_GDI_BLT_MS.store(0, std::sync::atomic::Ordering::Relaxed);
    if let Some(m) = GDI_DIB_CACHE.get() {
        if let Ok(mut g) = m.lock() {
            *g = None;
        }
    }
}

#[cfg(not(windows))]
pub fn shutdown_gdi_cache() {
    LAST_GDI_BLT_MS.store(0, std::sync::atomic::Ordering::Relaxed);
}

/// Captures `monitor` directly via the cached reusable GDI `CreateDIBSection` (skipping DXGI),
/// used by `PreCommitCaptureGate`'s continuous background rolling `FrameRing` on VMs/RDP where DXGI is unavailable!
#[cfg(windows)]
pub fn capture_rect_raw_bgra_gdi_only(monitor: MonitorRect) -> Result<RawBgraFrame, String> {
    let mut noop = || {};
    capture_rect_raw_bgra_gdi_two_stage(monitor, &mut noop)
}

#[cfg(not(windows))]
pub fn capture_rect_raw_bgra_gdi_only(_monitor: MonitorRect) -> Result<RawBgraFrame, String> {
    Err("Alleen beschikbaar op Windows.".to_string())
}

/// 2-stage DWM-composited desktop capture for `monitor`:
/// 1. Primary: Live **DXGI Desktop Duplication** (`CopyResource` GPU freeze in ~1-4ms -> `on_frozen()`,
///    then off-hook CPU readback supporting SDR / 10-bit ACM / HDR!).
/// 2. Fallback: Persistent reusable GDI **`CreateDIBSection` + `BitBlt(SRCCOPY | CAPTUREBLT)` + `GdiFlush()`**
///    (calls `on_frozen()` right after `BitBlt` so `CallNextHookEx` doesn't wait for the 33MB `to_vec()`!).
#[cfg(windows)]
pub fn capture_rect_two_stage<F>(monitor: MonitorRect, on_frozen: F) -> Result<RawBgraFrame, String>
where
    F: FnOnce(),
{
    if monitor.width <= 0 || monitor.height <= 0 {
        return Err("Ongeldige schermresolutie.".to_string());
    }
    let mut on_frozen = Some(on_frozen);
    let mut notify_once = || {
        if let Some(cb) = on_frozen.take() {
            cb();
        }
    };
    if let Ok(frame) = crate::capture::dxgi::capture_monitor_two_stage(monitor, &mut notify_once) {
        return Ok(frame);
    }
    let res = capture_rect_raw_bgra_gdi_two_stage(monitor, &mut notify_once);
    notify_once();
    res
}

/// Captures the full DWM-composited desktop for `monitor` synchronously.
#[cfg(windows)]
pub fn capture_rect_raw_bgra(monitor: MonitorRect) -> Result<RawBgraFrame, String> {
    capture_rect_two_stage(monitor, || {})
}

#[cfg(windows)]
fn capture_rect_raw_bgra_gdi_two_stage<F>(
    monitor: MonitorRect,
    on_frozen: &mut F,
) -> Result<RawBgraFrame, String>
where
    F: FnMut(),
{
    use windows::Win32::Foundation::HWND;
    use windows::Win32::Graphics::Gdi::{
        BitBlt, CreateCompatibleBitmap, CreateCompatibleDC, CreateDIBSection, DeleteDC,
        DeleteObject, GdiFlush, GetDC, GetDIBits, ReleaseDC, SelectObject, BITMAPINFO,
        BITMAPINFOHEADER, BI_RGB, CAPTUREBLT, DIB_RGB_COLORS, ROP_CODE, SRCCOPY,
    };

    let w = monitor.width;
    let h = monitor.height;
    if w <= 0 || h <= 0 {
        return Err("Ongeldige schermresolutie.".to_string());
    }
    // CRITICAL: `SRCCOPY | CAPTUREBLT` is MANDATORY on Windows 10/11 so `WS_EX_LAYERED`
    // right-click context menus, popups, tooltips, and dropdowns are NEVER stripped out!
    let rop = ROP_CODE(SRCCOPY.0 | CAPTUREBLT.0);

    unsafe {
        let hdc_screen = GetDC(HWND::default());
        if hdc_screen.is_invalid() {
            return Err("GetDC mislukt.".to_string());
        }

        let mut bmi = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: w,
                biHeight: -h, // top-down 32-bit BGRA DIB
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };

        // Fast reusable single-copy path via cached CreateDIBSection (zero 33MB alloc/free per click!)
        let cache_mutex = GDI_DIB_CACHE.get_or_init(|| std::sync::Mutex::new(None));
        if let Ok(mut guard) = cache_mutex.lock() {
            let needs_init = guard.as_ref().map_or(true, |c| c.width != w || c.height != h);
            if needs_init {
                *guard = None;
                let hdc_mem = CreateCompatibleDC(hdc_screen);
                if !hdc_mem.is_invalid() {
                    let mut bits_ptr: *mut std::ffi::c_void = std::ptr::null_mut();
                    if let Ok(hdib) =
                        CreateDIBSection(hdc_mem, &bmi, DIB_RGB_COLORS, &mut bits_ptr, None, 0)
                    {
                        if !hdib.is_invalid() && !bits_ptr.is_null() {
                            let old_obj = SelectObject(hdc_mem, hdib);
                            *guard = Some(CachedGdiDib {
                                hdc_mem,
                                hdib,
                                old_obj,
                                bits_ptr: bits_ptr as *mut u8,
                                width: w,
                                height: h,
                            });
                        } else {
                            if !hdib.is_invalid() {
                                let _ = DeleteObject(hdib);
                            }
                            let _ = DeleteDC(hdc_mem);
                        }
                    } else {
                        let _ = DeleteDC(hdc_mem);
                    }
                }
            }
            if let Some(ref dib) = *guard {
                let blt_t0 = std::time::Instant::now();
                let blt_ok = BitBlt(
                    dib.hdc_mem,
                    0,
                    0,
                    w,
                    h,
                    hdc_screen,
                    monitor.left,
                    monitor.top,
                    rop,
                );
                let _ = GdiFlush();
                let blt_ms = blt_t0.elapsed().as_millis() as u64;
                LAST_GDI_BLT_MS.store(blt_ms, std::sync::atomic::Ordering::Relaxed);
                ReleaseDC(HWND::default(), hdc_screen);
                if blt_ok.is_ok() {
                    // Pixels are NOW frozen in our private DIB memory! Unblock hook BEFORE 33MB memcpy!
                    on_frozen();
                    let byte_len = (w as usize) * (h as usize) * 4;
                    let bgra = std::slice::from_raw_parts(dib.bits_ptr as *const u8, byte_len).to_vec();
                    return Ok(RawBgraFrame {
                        bgra,
                        width: w as u32,
                        height: h as u32,
                        monitor,
                    });
                }
                return Err("BitBlt (CAPTUREBLT) mislukt.".to_string());
            }
        }

        let hdc_mem = CreateCompatibleDC(hdc_screen);
        if hdc_mem.is_invalid() {
            ReleaseDC(HWND::default(), hdc_screen);
            return Err("CreateCompatibleDC mislukt.".to_string());
        }

        // Classic GDI fallback (also with `SRCCOPY | CAPTUREBLT`)
        let hbm = CreateCompatibleBitmap(hdc_screen, w, h);
        if hbm.is_invalid() {
            let _ = DeleteDC(hdc_mem);
            ReleaseDC(HWND::default(), hdc_screen);
            return Err("CreateCompatibleBitmap mislukt.".to_string());
        }

        let old_obj = SelectObject(hdc_mem, hbm);
        let blt_ok = BitBlt(
            hdc_mem,
            0,
            0,
            w,
            h,
            hdc_screen,
            monitor.left,
            monitor.top,
            rop,
        );
        let _ = GdiFlush();

        // Win32 GetDIBits contract: hbm MUST NOT be selected into any DC during GetDIBits!
        SelectObject(hdc_mem, old_obj);
        if blt_ok.is_ok() {
            on_frozen();
        }

        let mut buf = vec![0u8; (w as usize) * (h as usize) * 4];
        let lines = if blt_ok.is_ok() {
            GetDIBits(
                hdc_mem,
                hbm,
                0,
                h as u32,
                Some(buf.as_mut_ptr() as *mut _),
                &mut bmi,
                DIB_RGB_COLORS,
            )
        } else {
            0
        };

        let _ = DeleteObject(hbm);
        let _ = DeleteDC(hdc_mem);
        ReleaseDC(HWND::default(), hdc_screen);

        if lines == 0 {
            return Err("Schermopname (GetDIBits) mislukt.".to_string());
        }

        Ok(RawBgraFrame {
            bgra: buf,
            width: w as u32,
            height: h as u32,
            monitor,
        })
    }
}

#[cfg(windows)]
pub fn capture_rect(monitor: MonitorRect) -> Result<CapturedScreen, String> {
    capture_rect_raw_bgra(monitor)?.into_captured_screen()
}

/// Returns process ID of the TOP-LEVEL root window under screen point (x, y).
/// Using GA_ROOT is critical for WebView2 apps because WebView2 child HWNDs run in
/// msedgewebview2.exe while the top-level window belongs to our own Guideslide PID!
#[cfg(windows)]
pub fn window_pid_at(x: i32, y: i32) -> u32 {
    use windows::Win32::Foundation::POINT;
    use windows::Win32::UI::WindowsAndMessaging::{
        GetAncestor, GetWindowThreadProcessId, WindowFromPoint, GA_ROOT, GA_ROOTOWNER,
    };
    unsafe {
        let hwnd = WindowFromPoint(POINT { x, y });
        if hwnd.0.is_null() {
            return 0;
        }
        let root = GetAncestor(hwnd, GA_ROOT);
        let target = if !root.0.is_null() {
            root
        } else {
            let owner = GetAncestor(hwnd, GA_ROOTOWNER);
            if !owner.0.is_null() { owner } else { hwnd }
        };
        let mut pid = 0u32;
        GetWindowThreadProcessId(target, Some(&mut pid));
        pid
    }
}

/// Returns process ID of the currently focused foreground window
#[cfg(windows)]
pub fn foreground_window_pid() -> u32 {
    use windows::Win32::UI::WindowsAndMessaging::{
        GetForegroundWindow, GetWindowThreadProcessId,
    };
    unsafe {
        let hwnd = GetForegroundWindow();
        if hwnd.0.is_null() {
            return 0;
        }
        let mut pid = 0u32;
        GetWindowThreadProcessId(hwnd, Some(&mut pid));
        pid
    }
}

/// Returns root window title, process name, and bounding rect on the given monitor
#[cfg(windows)]
pub fn window_info_at(
    x: i32,
    y: i32,
    monitor: MonitorRect,
) -> (String, String, Option<crate::model::NormRect>) {
    use windows::Win32::Foundation::POINT;
    use windows::Win32::UI::WindowsAndMessaging::{
        GetAncestor, GetWindowLongW, GetWindowTextW, GetWindowThreadProcessId, WindowFromPoint,
        GA_ROOT, GWL_STYLE,
    };

    unsafe {
        let hwnd = WindowFromPoint(POINT { x, y });
        if hwnd.0.is_null() {
            return (String::new(), String::new(), None);
        }
        let root = GetAncestor(hwnd, GA_ROOT);
        let target = if !root.0.is_null() { root } else { hwnd };

        let mut title_buf = [0u16; 512];
        let len = GetWindowTextW(target, &mut title_buf);
        let mut title = String::from_utf16_lossy(&title_buf[..len as usize])
            .trim()
            .to_string();

        let mut pid = 0u32;
        GetWindowThreadProcessId(target, Some(&mut pid));
        let style = GetWindowLongW(target, GWL_STYLE) as u32;
        let cls = hwnd_class_name(target);
        let app_name = resolve_shell_app_name(&friendly_process_name(pid), &cls, &title);

        let vis_rect = visible_window_rect(target);
        let mut norm_rect = vis_rect.and_then(|rect| {
            crate::model::NormRect::from_pixels(
                rect.left - monitor.left,
                rect.top - monitor.top,
                rect.right - rect.left,
                rect.bottom - rect.top,
                monitor.width as u32,
                monitor.height as u32,
            )
        });

        if is_popup_class_or_style(&cls, style) {
            if let Some(owner) = resolve_popup_owner_window(target, pid) {
                if title.is_empty() {
                    let mut obuf = [0u16; 512];
                    let olen = GetWindowTextW(owner, &mut obuf);
                    let otitle = String::from_utf16_lossy(&obuf[..olen as usize])
                        .trim()
                        .to_string();
                    if !otitle.is_empty() {
                        title = otitle;
                    }
                }
                if let (Some(pr), Some(or)) = (vis_rect, visible_window_rect(owner)) {
                    if let Some(u) = union_pixel_rects(
                        (pr.left, pr.top, pr.right, pr.bottom),
                        (or.left, or.top, or.right, or.bottom),
                        monitor,
                    ) {
                        norm_rect = Some(u);
                    }
                }
            }
        }

        (app_name, title, norm_rect)
    }
}

#[cfg(windows)]
pub fn friendly_process_name(pid: u32) -> String {
    use windows::core::PWSTR;
    use windows::Win32::Foundation::CloseHandle;
    use windows::Win32::System::Threading::{
        OpenProcess, QueryFullProcessImageNameW, PROCESS_NAME_WIN32,
        PROCESS_QUERY_LIMITED_INFORMATION,
    };

    if pid == 0 {
        return String::new();
    }

    unsafe {
        let Ok(handle) = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) else {
            return String::new();
        };
        let mut buf = [0u16; 512];
        let mut size = buf.len() as u32;
        let ok = QueryFullProcessImageNameW(
            handle,
            PROCESS_NAME_WIN32,
            PWSTR(buf.as_mut_ptr()),
            &mut size,
        )
        .is_ok();
        let _ = CloseHandle(handle);

        if !ok || size == 0 {
            return String::new();
        }
        let full = String::from_utf16_lossy(&buf[..size as usize]);
        let stem = std::path::Path::new(&full)
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("")
            .to_lowercase();

        match stem.as_str() {
            "msedge" => "Microsoft Edge".to_string(),
            "chrome" => "Google Chrome".to_string(),
            "firefox" => "Mozilla Firefox".to_string(),
            "brave" => "Brave Browser".to_string(),
            "excel" => "Microsoft Excel".to_string(),
            "winword" => "Microsoft Word".to_string(),
            "powerpnt" => "Microsoft PowerPoint".to_string(),
            "outlook" | "olk" => "Microsoft Outlook".to_string(),
            "ms-teams" | "teams" => "Microsoft Teams".to_string(),
            "explorer" => "Windows Verkenner".to_string(),
            "notepad" => "Kladblok".to_string(),
            "code" => "Visual Studio Code".to_string(),
            "saplogon" => "SAP".to_string(),
            "" => String::new(),
            other => {
                let mut chars = other.chars();
                match chars.next() {
                    Some(c) => c.to_uppercase().collect::<String>() + chars.as_str(),
                    None => String::new(),
                }
            }
        }
    }
}

/// Distinguishes the Windows Taskbar (`Shell_TrayWnd`, `Shell_SecondaryTrayWnd`, etc.) and
/// Desktop (`Progman`, `WorkerW`) from regular File Explorer windows (all share `explorer.exe`).
pub fn resolve_shell_app_name(base_app: &str, class_name: &str, window_title: &str) -> String {
    let cls = class_name.trim();
    if cls.eq_ignore_ascii_case("Shell_TrayWnd")
        || cls.eq_ignore_ascii_case("Shell_SecondaryTrayWnd")
        || cls.eq_ignore_ascii_case("MSTaskListWClass")
        || cls.eq_ignore_ascii_case("MSTaskSwWClass")
        || cls.eq_ignore_ascii_case("NotifyIconOverflowWindow")
    {
        return "Taakbalk".to_string();
    }
    if cls.eq_ignore_ascii_case("Progman")
        || cls.eq_ignore_ascii_case("WorkerW")
        || window_title.eq_ignore_ascii_case("Program Manager")
    {
        return "Bureaublad".to_string();
    }
    base_app.to_string()
}

/// Localizes built-in Windows shell app names ("Windows Verkenner" <-> "File Explorer",
/// "Taakbalk" <-> "Taskbar", "Bureaublad" <-> "Desktop", "Kladblok" <-> "Notepad")
/// so non-Dutch guides never leak Dutch app names.
pub fn localize_app_name(app_name: &str, lang: &str) -> String {
    crate::model::localize_builtin_app_name(app_name, lang)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn popup_classifier_identifies_win11_xaml_classic_and_office_context_menus() {
        // Classic Win32 context menu
        assert!(is_popup_class_or_style("#32768", 0));
        // Windows 11 File Explorer modern XAML / WinUI 3 context menu classes
        assert!(is_popup_class_or_style("Xaml_WindowedPopupClass", 0));
        assert!(is_popup_class_or_style("Microsoft.UI.Content.PopupWindowSiteBridge", 0));
        assert!(is_popup_class_or_style("PopupHost", 0));
        // Office & browser popups/tooltips
        assert!(is_popup_class_or_style("Net UI HWND", 0));
        assert!(is_popup_class_or_style("tooltips_class32", 0));
        // Borderless WS_POPUP without caption/thickframe (e.g. Chrome/Edge context menu)
        assert!(is_popup_class_or_style("Chrome_WidgetWin_2", 0x8000_0000));
        // Normal top-level application windows MUST NOT be classified as popups
        assert!(!is_popup_class_or_style("CabinetWClass", 0x14CF_0000));
        assert!(!is_popup_class_or_style("Chrome_WidgetWin_1", 0x16CF_0000));
        assert!(!is_popup_class_or_style("Notepad", 0x14CF_0000));
    }

    #[test]
    fn union_pixel_rects_combines_explorer_window_and_overhanging_context_menu() {
        let mon = MonitorRect {
            left: 0,
            top: 0,
            width: 3840,
            height: 2160,
        };
        // File Explorer window (x: 1100..2900, y: 300..1500) + right-click menu overhanging right/bottom (x: 2750..3150, y: 1200..1780)
        let u = union_pixel_rects((1100, 300, 2900, 1500), (2750, 1200, 3150, 1780), mon)
            .expect("union rect");
        assert!((u.x - 1100.0 / 3840.0).abs() < 0.001);
        assert!((u.y - 300.0 / 2160.0).abs() < 0.001);
        assert!((u.w - (3150.0 - 1100.0) / 3840.0).abs() < 0.001);
        assert!((u.h - (1780.0 - 300.0) / 2160.0).abs() < 0.001);
    }

    #[test]
    fn union_pixel_rects_clamps_to_secondary_monitor_bounds() {
        let mon = MonitorRect {
            left: 1920,
            top: 0,
            width: 1920,
            height: 1080,
        };
        let u = union_pixel_rects((1800, -20, 2600, 800), (2500, 700, 3900, 1200), mon)
            .expect("clamped union rect");
        assert!((u.x - 0.0).abs() < 0.001);
        assert!((u.y - 0.0).abs() < 0.001);
        assert!((u.w - 1.0).abs() < 0.001);
        assert!((u.h - 1.0).abs() < 0.001);
    }
}
