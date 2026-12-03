use image::RgbaImage;
use std::mem::size_of;

#[derive(Debug, Clone, Copy)]
pub struct MonitorRect {
    pub left: i32,
    pub top: i32,
    pub width: i32,
    pub height: i32,
}

#[derive(Debug)]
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
pub fn capture_foreground_monitor() -> Result<CapturedScreen, String> {
    capture_rect(foreground_monitor_rect())
}

/// Ultra-fast raw BGRA capture of the foreground monitor (defers RGBA swizzle to worker thread).
#[cfg(windows)]
pub fn capture_foreground_raw_bgra() -> Result<RawBgraFrame, String> {
    capture_rect_raw_bgra(foreground_monitor_rect())
}

/// Ultra-fast raw BGRA capture of the monitor containing screen point `(x, y)`.
#[cfg(windows)]
pub fn capture_monitor_at_raw_bgra(x: i32, y: i32) -> Result<RawBgraFrame, String> {
    capture_rect_raw_bgra(get_monitor_rect_at(x, y))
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

/// Captures exact root window metadata AND titlebar caption button hit-testing (`Close`, `Maximize`,
/// `Minimize`) at `(x, y)` BEFORE `CallNextHookEx` delivers the click to Windows!
#[cfg(windows)]
pub fn pre_click_window_snapshot(x: i32, y: i32, monitor: MonitorRect) -> PreClickWindowSnap {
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
        let window_title = String::from_utf16_lossy(&title_buf[..len as usize])
            .trim()
            .to_string();

        let mut pid = 0u32;
        GetWindowThreadProcessId(target, Some(&mut pid));
        let app_name = friendly_process_name(pid);

        let vis_rect = visible_window_rect(target);
        let window_rect = vis_rect.and_then(|rect| {
            crate::model::NormRect::from_pixels(
                rect.left - monitor.left,
                rect.top - monitor.top,
                rect.right - rect.left,
                rect.bottom - rect.top,
                monitor.width as u32,
                monitor.height as u32,
            )
        });

        // 1) Fast bounded WM_NCHITTEST (10ms timeout) to detect native caption buttons immediately!
        let lparam = LPARAM(((((y as i16 as u16) as usize) << 16) | ((x as i16 as u16) as usize)) as isize);
        let mut hit_res: usize = 0;
        let mut caption_button = if SendMessageTimeoutW(
            target,
            WM_NCHITTEST,
            WPARAM(0),
            lparam,
            SMTO_ABORTIFHUNG | SMTO_BLOCK,
            10,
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
        };

        // 2) Windows 11 custom titlebar fallback (WinUI3 File Explorer, Edge, Chrome draw caption buttons
        //    in client area so WM_NCHITTEST can return HTCLIENT): detect standard top-right 3x46px caption strip!
        if caption_button.is_none() {
            if let Some(rect) = vis_rect {
                let style = GetWindowLongW(target, GWL_STYLE) as u32;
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

#[cfg(not(windows))]
pub fn pre_click_window_snapshot(_x: i32, _y: i32, _monitor: MonitorRect) -> PreClickWindowSnap {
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

#[cfg(windows)]
pub fn capture_rect_raw_bgra(monitor: MonitorRect) -> Result<RawBgraFrame, String> {
    use windows::Win32::Foundation::HWND;
    use windows::Win32::Graphics::Gdi::{
        BitBlt, CreateCompatibleBitmap, CreateCompatibleDC, DeleteDC, DeleteObject, GetDC,
        GetDIBits, ReleaseDC, SelectObject, BITMAPINFO, BITMAPINFOHEADER, BI_RGB, DIB_RGB_COLORS,
        SRCCOPY,
    };

    let w = monitor.width;
    let h = monitor.height;
    if w <= 0 || h <= 0 {
        return Err("Ongeldige schermresolutie.".to_string());
    }

    unsafe {
        let hdc_screen = GetDC(HWND::default());
        if hdc_screen.is_invalid() {
            return Err("GetDC mislukt.".to_string());
        }

        let hdc_mem = CreateCompatibleDC(hdc_screen);
        if hdc_mem.is_invalid() {
            ReleaseDC(HWND::default(), hdc_screen);
            return Err("CreateCompatibleDC mislukt.".to_string());
        }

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
            SRCCOPY,
        );

        let mut bmi = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: w,
                biHeight: -h, // top-down DIB
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };

        // Win32 GetDIBits contract: hbm MUST NOT be selected into any DC during GetDIBits!
        SelectObject(hdc_mem, old_obj);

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
        GetAncestor, GetWindowTextW, GetWindowThreadProcessId, WindowFromPoint, GA_ROOT,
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

/// Localizes built-in Windows shell app names ("Windows Verkenner" <-> "File Explorer",
/// "Kladblok" <-> "Notepad") so English/German/French guides never leak Dutch app names.
pub fn localize_app_name(app_name: &str, lang: &str) -> String {
    let base = lang.to_ascii_lowercase();
    let base = base.split(['-', '_']).next().unwrap_or("en");
    match app_name.trim() {
        "Windows Verkenner" | "File Explorer" | "Explorer" => match base {
            "nl" => "Windows Verkenner".to_string(),
            "de" => "Datei-Explorer".to_string(),
            "fr" => "Explorateur de fichiers".to_string(),
            "es" => "Explorador de archivos".to_string(),
            _ => "File Explorer".to_string(),
        },
        "Kladblok" | "Notepad" => match base {
            "nl" => "Kladblok".to_string(),
            "de" => "Editor".to_string(),
            "fr" => "Bloc-notes".to_string(),
            "es" => "Bloc de notas".to_string(),
            _ => "Notepad".to_string(),
        },
        other => other.to_string(),
    }
}
