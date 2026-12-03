//! GPU-composited Windows 10/11 DXGI Desktop Duplication capturer (`IDXGIOutput1::DuplicateOutput`).
//!
//! Captures the final Desktop Window Manager (DWM) compositor output directly from the GPU,
//! guaranteeing 100% WYSIWYG capture of:
//! - Windows 11 modern WinUI 3 / XAML Acrylic right-click context menus (`PopupHost`,
//!   `Microsoft.UI.Content.PopupWindowSiteBridge`, `WS_EX_NOREDIRECTIONBITMAP`)
//! - Classic Win32 `#32768` context menus, submenus, tooltips, and ComboBox popups
//! - Browser/Electron/Office dropdowns, Start menu flyouts, and layered windows (`WS_EX_LAYERED`)
//! - `WDA_EXCLUDEFROMCAPTURE` (GuideSlide's own recording toolbar stays invisible!)
//!
//! Falls back transparently to GDI `CreateDIBSection` + `BitBlt(SRCCOPY | CAPTUREBLT)` when
//! DXGI is unavailable (RDP sessions, HDR non-BGRA8 formats, rotated monitors, or mode switches).

#[cfg(windows)]
mod imp {
    use crate::capture::screen::{MonitorRect, RawBgraFrame};
    use std::collections::HashMap;
    use std::sync::{Mutex, OnceLock};
    use std::time::{Duration, Instant};
    use windows::core::Interface;
    use windows::Win32::Foundation::HMODULE;
    use windows::Win32::Graphics::Direct3D::{
        D3D_DRIVER_TYPE_UNKNOWN, D3D_FEATURE_LEVEL_10_0, D3D_FEATURE_LEVEL_10_1,
        D3D_FEATURE_LEVEL_11_0, D3D_FEATURE_LEVEL_11_1,
    };
    use windows::Win32::Graphics::Direct3D11::{
        D3D11CreateDevice, ID3D11Device, ID3D11DeviceContext, ID3D11Texture2D,
        D3D11_CPU_ACCESS_READ, D3D11_CREATE_DEVICE_BGRA_SUPPORT, D3D11_MAPPED_SUBRESOURCE,
        D3D11_MAP_READ, D3D11_SDK_VERSION, D3D11_TEXTURE2D_DESC, D3D11_USAGE_STAGING,
    };
    use windows::Win32::Graphics::Dxgi::Common::{
        DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_MODE_ROTATION_IDENTITY, DXGI_MODE_ROTATION_UNSPECIFIED,
        DXGI_SAMPLE_DESC,
    };
    use windows::Win32::Graphics::Dxgi::{
        CreateDXGIFactory1, IDXGIAdapter, IDXGIFactory1, IDXGIOutput1, IDXGIOutputDuplication,
        IDXGIResource, DXGI_ERROR_ACCESS_LOST, DXGI_ERROR_INVALID_CALL, DXGI_ERROR_NOT_FOUND,
        DXGI_ERROR_WAIT_TIMEOUT, DXGI_OUTDUPL_FRAME_INFO,
    };

    #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
    struct MonitorKey {
        left: i32,
        top: i32,
        width: i32,
        height: i32,
    }

    impl From<MonitorRect> for MonitorKey {
        fn from(m: MonitorRect) -> Self {
            Self {
                left: m.left,
                top: m.top,
                width: m.width,
                height: m.height,
            }
        }
    }

    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    enum PollOutcome {
        DesktopUpdated,
        PointerOnly,
        Timeout,
    }

    #[derive(Debug)]
    pub enum DxgiCaptureError {
        AccessLost,
        NoFrameYet,
        Unsupported(&'static str),
        Api(String),
    }

    impl std::fmt::Display for DxgiCaptureError {
        fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            match self {
                Self::AccessLost => write!(f, "DXGI access lost"),
                Self::NoFrameYet => write!(f, "DXGI frame not ready yet"),
                Self::Unsupported(reason) => write!(f, "DXGI unsupported: {reason}"),
                Self::Api(msg) => write!(f, "DXGI error: {msg}"),
            }
        }
    }

    struct MonitorDuplicator {
        _device: ID3D11Device,
        context: ID3D11DeviceContext,
        dupl: IDXGIOutputDuplication,
        staging: ID3D11Texture2D,
        width: u32,
        height: u32,
        has_valid_frame: bool,
    }

    // All D3D11/DXGI access is serialized behind `DXGI_POOL`'s single Mutex so only one thread
    // ever touches `ID3D11DeviceContext` / `IDXGIOutputDuplication` at a time.
    unsafe impl Send for MonitorDuplicator {}

    struct FrameLease<'a>(&'a IDXGIOutputDuplication);
    impl Drop for FrameLease<'_> {
        fn drop(&mut self) {
            unsafe {
                let _ = self.0.ReleaseFrame();
            }
        }
    }

    struct MapGuard<'a> {
        context: &'a ID3D11DeviceContext,
        tex: &'a ID3D11Texture2D,
    }
    impl Drop for MapGuard<'_> {
        fn drop(&mut self) {
            unsafe {
                self.context.Unmap(self.tex, 0);
            }
        }
    }

    impl MonitorDuplicator {
        fn create(monitor: MonitorRect) -> Result<Self, DxgiCaptureError> {
            unsafe {
                let factory: IDXGIFactory1 = CreateDXGIFactory1()
                    .map_err(|e| DxgiCaptureError::Api(format!("CreateDXGIFactory1: {e}")))?;

                let mut matched = None;
                let mut adapter_idx = 0u32;
                while let Ok(adapter) = factory.EnumAdapters1(adapter_idx) {
                    adapter_idx += 1;
                    let mut output_idx = 0u32;
                    while let Ok(output) = adapter.EnumOutputs(output_idx) {
                        output_idx += 1;
                        let Ok(desc) = output.GetDesc() else {
                            continue;
                        };
                        if !desc.AttachedToDesktop.as_bool() {
                            continue;
                        }
                        let r = desc.DesktopCoordinates;
                        if r.left == monitor.left
                            && r.top == monitor.top
                            && (r.right - r.left) == monitor.width
                            && (r.bottom - r.top) == monitor.height
                        {
                            // Rotated displays are handled natively upright by GDI CAPTUREBLT fallback
                            if desc.Rotation != DXGI_MODE_ROTATION_IDENTITY
                                && desc.Rotation != DXGI_MODE_ROTATION_UNSPECIFIED
                            {
                                return Err(DxgiCaptureError::Unsupported("rotated monitor"));
                            }
                            matched = Some((adapter, output));
                            break;
                        }
                    }
                    if matched.is_some() {
                        break;
                    }
                }

                let Some((adapter1, output)) = matched else {
                    return Err(DxgiCaptureError::Unsupported("monitor not found in DXGI"));
                };
                let adapter_base: IDXGIAdapter = adapter1
                    .cast()
                    .map_err(|e| DxgiCaptureError::Api(format!("cast IDXGIAdapter: {e}")))?;

                let feature_levels = [
                    D3D_FEATURE_LEVEL_11_1,
                    D3D_FEATURE_LEVEL_11_0,
                    D3D_FEATURE_LEVEL_10_1,
                    D3D_FEATURE_LEVEL_10_0,
                ];
                let mut device: Option<ID3D11Device> = None;
                let mut context: Option<ID3D11DeviceContext> = None;
                D3D11CreateDevice(
                    &adapter_base,
                    D3D_DRIVER_TYPE_UNKNOWN,
                    HMODULE::default(),
                    D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                    Some(&feature_levels),
                    D3D11_SDK_VERSION,
                    Some(&mut device),
                    None,
                    Some(&mut context),
                )
                .map_err(|e| DxgiCaptureError::Api(format!("D3D11CreateDevice: {e}")))?;

                let device = device.ok_or(DxgiCaptureError::Api("null D3D11Device".into()))?;
                let context =
                    context.ok_or(DxgiCaptureError::Api("null D3D11DeviceContext".into()))?;

                let output1: IDXGIOutput1 = output
                    .cast()
                    .map_err(|e| DxgiCaptureError::Api(format!("cast IDXGIOutput1: {e}")))?;
                let dupl = output1
                    .DuplicateOutput(&device)
                    .map_err(|e| DxgiCaptureError::Api(format!("DuplicateOutput: {e}")))?;

                let dupl_desc = dupl.GetDesc();
                if dupl_desc.ModeDesc.Format != DXGI_FORMAT_B8G8R8A8_UNORM {
                    // HDR (R16G16B16A16_FLOAT / R10G10B10A2): let GDI CAPTUREBLT tonemap cleanly to SDR!
                    return Err(DxgiCaptureError::Unsupported("non-BGRA8/HDR format"));
                }
                let width = dupl_desc.ModeDesc.Width;
                let height = dupl_desc.ModeDesc.Height;
                if width == 0
                    || height == 0
                    || width != monitor.width as u32
                    || height != monitor.height as u32
                {
                    return Err(DxgiCaptureError::Unsupported("dimension mismatch"));
                }

                let staging_desc = D3D11_TEXTURE2D_DESC {
                    Width: width,
                    Height: height,
                    MipLevels: 1,
                    ArraySize: 1,
                    Format: DXGI_FORMAT_B8G8R8A8_UNORM,
                    SampleDesc: DXGI_SAMPLE_DESC {
                        Count: 1,
                        Quality: 0,
                    },
                    Usage: D3D11_USAGE_STAGING,
                    BindFlags: 0,
                    CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as u32,
                    MiscFlags: 0,
                };
                let mut staging: Option<ID3D11Texture2D> = None;
                device
                    .CreateTexture2D(&staging_desc, None, Some(&mut staging))
                    .map_err(|e| DxgiCaptureError::Api(format!("CreateTexture2D staging: {e}")))?;
                let staging =
                    staging.ok_or(DxgiCaptureError::Api("null staging texture".into()))?;

                Ok(Self {
                    _device: device,
                    context,
                    dupl,
                    staging,
                    width,
                    height,
                    has_valid_frame: false,
                })
            }
        }

        /// Attempts one `AcquireNextFrame(timeout_ms)`.
        /// Distinguishes real desktop presents (`LastPresentTime != 0 || AccumulatedFrames > 0`),
        /// pointer-only updates (never treated as valid initial desktop pixels!), and timeouts.
        fn poll_once(&mut self, timeout_ms: u32) -> Result<PollOutcome, DxgiCaptureError> {
            unsafe {
                let mut frame_info = DXGI_OUTDUPL_FRAME_INFO::default();
                let mut desktop_res: Option<IDXGIResource> = None;
                match self
                    .dupl
                    .AcquireNextFrame(timeout_ms, &mut frame_info, &mut desktop_res)
                {
                    Ok(()) => {
                        let _lease = FrameLease(&self.dupl);
                        // CRITICAL: ignore pointer-only updates (`LastPresentTime == 0 && AccumulatedFrames == 0`)
                        // so we NEVER capture an uninitialized all-black desktop surface!
                        if !super::dxgi_frame_has_desktop_image(
                            frame_info.LastPresentTime,
                            frame_info.AccumulatedFrames,
                        ) {
                            return Ok(PollOutcome::PointerOnly);
                        }
                        let Some(res) = desktop_res else {
                            return Ok(PollOutcome::PointerOnly);
                        };
                        let desktop_tex: ID3D11Texture2D = res.cast().map_err(|e| {
                            DxgiCaptureError::Api(format!("cast ID3D11Texture2D: {e}"))
                        })?;
                        self.context.CopyResource(&self.staging, &desktop_tex);
                        self.has_valid_frame = true;
                        Ok(PollOutcome::DesktopUpdated)
                    }
                    Err(e) => {
                        let code = e.code();
                        if code == DXGI_ERROR_WAIT_TIMEOUT {
                            Ok(PollOutcome::Timeout)
                        } else if code == DXGI_ERROR_ACCESS_LOST
                            || code == DXGI_ERROR_INVALID_CALL
                            || code == DXGI_ERROR_NOT_FOUND
                        {
                            Err(DxgiCaptureError::AccessLost)
                        } else {
                            Err(DxgiCaptureError::Api(format!("AcquireNextFrame: {e}")))
                        }
                    }
                }
            }
        }

        fn warmup(&mut self) -> Result<(), DxgiCaptureError> {
            let deadline = Instant::now() + Duration::from_millis(32);
            while !self.has_valid_frame && Instant::now() < deadline {
                if self.poll_once(14)? == PollOutcome::DesktopUpdated {
                    break;
                }
            }
            Ok(())
        }

        fn grab(&mut self, monitor: MonitorRect) -> Result<RawBgraFrame, DxgiCaptureError> {
            if !self.has_valid_frame {
                // Brand-new duplicator: wait briefly (<=28ms) for first real DWM present;
                // if screen is 100% static, return `NoFrameYet` so GDI CAPTUREBLT handles it without delay!
                let deadline = Instant::now() + Duration::from_millis(28);
                while !self.has_valid_frame && Instant::now() < deadline {
                    if self.poll_once(12)? == PollOutcome::DesktopUpdated {
                        break;
                    }
                }
                if !self.has_valid_frame {
                    return Err(DxgiCaptureError::NoFrameYet);
                }
            } else {
                // Warm duplicator: catch any pending DWM present (e.g. freshly opened right-click menu or hover!)
                if self.poll_once(8)? == PollOutcome::PointerOnly {
                    let _ = self.poll_once(6)?;
                }
            }

            // Drain up to 2 immediate queued presents so we NEVER lag behind a just-painted menu/hover!
            for _ in 0..2 {
                if self.poll_once(0)? == PollOutcome::Timeout {
                    break;
                }
            }

            // Copy staging texture from GPU-readable system memory into tightly-packed RawBgraFrame
            unsafe {
                let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
                self.context
                    .Map(&self.staging, 0, D3D11_MAP_READ, 0, Some(&mut mapped))
                    .map_err(|e| DxgiCaptureError::Api(format!("Map staging: {e}")))?;
                let _unmap = MapGuard {
                    context: &self.context,
                    tex: &self.staging,
                };

                let w = self.width as usize;
                let h = self.height as usize;
                let row_bytes = w * 4;
                let pitch = mapped.RowPitch as usize;
                if mapped.pData.is_null() || pitch < row_bytes {
                    return Err(DxgiCaptureError::Api("invalid staging RowPitch".into()));
                }

                let mut bgra = vec![0u8; row_bytes * h];
                let src = mapped.pData as *const u8;
                if pitch == row_bytes {
                    std::ptr::copy_nonoverlapping(src, bgra.as_mut_ptr(), bgra.len());
                } else {
                    for y in 0..h {
                        std::ptr::copy_nonoverlapping(
                            src.add(y * pitch),
                            bgra.as_mut_ptr().add(y * row_bytes),
                            row_bytes,
                        );
                    }
                }

                Ok(RawBgraFrame {
                    bgra,
                    width: self.width,
                    height: self.height,
                    monitor,
                })
            }
        }
    }

    struct DxgiPool {
        monitors: HashMap<MonitorKey, MonitorDuplicator>,
        /// Backoff per monitor if DXGI creation fails (e.g. RDP/HDR/rotated) so we don't retry every click.
        failed_until: HashMap<MonitorKey, Instant>,
    }

    impl DxgiPool {
        fn new() -> Self {
            Self {
                monitors: HashMap::new(),
                failed_until: HashMap::new(),
            }
        }

        fn ensure_duplicator(
            &mut self,
            monitor: MonitorRect,
        ) -> Result<&mut MonitorDuplicator, DxgiCaptureError> {
            let key = MonitorKey::from(monitor);
            if !self.monitors.contains_key(&key) {
                if let Some(&until) = self.failed_until.get(&key) {
                    if Instant::now() < until {
                        return Err(DxgiCaptureError::Unsupported("in cooldown"));
                    }
                }
                match MonitorDuplicator::create(monitor) {
                    Ok(d) => {
                        self.failed_until.remove(&key);
                        self.monitors.insert(key, d);
                    }
                    Err(e) => {
                        self.failed_until
                            .insert(key, Instant::now() + Duration::from_secs(10));
                        return Err(e);
                    }
                }
            }
            self.monitors
                .get_mut(&key)
                .ok_or(DxgiCaptureError::Unsupported("missing entry"))
        }

        fn warmup(&mut self, monitor: MonitorRect) {
            let key = MonitorKey::from(monitor);
            if let Ok(dupl) = self.ensure_duplicator(monitor) {
                if matches!(dupl.warmup(), Err(DxgiCaptureError::AccessLost)) {
                    self.monitors.remove(&key);
                }
            }
        }

        fn capture(&mut self, monitor: MonitorRect) -> Result<RawBgraFrame, DxgiCaptureError> {
            let key = MonitorKey::from(monitor);
            let res = {
                let dupl = self.ensure_duplicator(monitor)?;
                dupl.grab(monitor)
            };
            if matches!(res, Err(DxgiCaptureError::AccessLost)) {
                self.monitors.remove(&key);
            }
            res
        }

        fn clear(&mut self) {
            self.monitors.clear();
            self.failed_until.clear();
        }
    }

    static DXGI_POOL: OnceLock<Mutex<DxgiPool>> = OnceLock::new();

    fn pool() -> &'static Mutex<DxgiPool> {
        DXGI_POOL.get_or_init(|| Mutex::new(DxgiPool::new()))
    }

    pub fn warmup_monitor(monitor: MonitorRect) {
        if let Ok(mut p) = pool().lock() {
            p.warmup(monitor);
        }
    }

    pub fn capture_monitor_raw_bgra(monitor: MonitorRect) -> Result<RawBgraFrame, String> {
        let mut p = pool()
            .lock()
            .map_err(|_| "DXGI pool mutex poisoned".to_string())?;
        p.capture(monitor).map_err(|e| e.to_string())
    }

    pub fn shutdown_pool() {
        if let Ok(mut p) = pool().lock() {
            p.clear();
        }
    }
}

#[cfg(windows)]
pub use imp::{capture_monitor_raw_bgra, shutdown_pool, warmup_monitor};

#[cfg(not(windows))]
pub fn warmup_monitor(_monitor: crate::capture::screen::MonitorRect) {}

#[cfg(not(windows))]
pub fn capture_monitor_raw_bgra(
    _monitor: crate::capture::screen::MonitorRect,
) -> Result<crate::capture::screen::RawBgraFrame, String> {
    Err("DXGI only available on Windows".to_string())
}

#[cfg(not(windows))]
pub fn shutdown_pool() {}

/// Pure, unit-testable helper validating whether a DXGI `AcquireNextFrame` metadata tuple
/// represents a populated desktop image (vs a cursor-only update that would yield an all-black frame).
#[allow(dead_code)]
pub fn dxgi_frame_has_desktop_image(last_present_time: i64, accumulated_frames: u32) -> bool {
    last_present_time != 0 || accumulated_frames > 0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dxgi_rejects_cursor_only_frame_and_accepts_presented_frame() {
        assert!(!dxgi_frame_has_desktop_image(0, 0));
        assert!(dxgi_frame_has_desktop_image(123456, 0));
        assert!(dxgi_frame_has_desktop_image(0, 1));
        assert!(dxgi_frame_has_desktop_image(999, 2));
    }

    #[test]
    fn dxgi_pool_shutdown_is_safe_and_idempotent() {
        shutdown_pool();
        shutdown_pool();
    }
}
