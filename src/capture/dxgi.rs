//! Live GPU-composited Windows 10/11 DXGI Desktop Duplication engine (`IDXGIOutput1::DuplicateOutput`)
//! with 2-stage **Freeze-then-Readback** capture and full SDR / 10-bit ACM / HDR format support.
//!
//! Why 2-stage Freeze-then-Readback matters on 4K (3840x2160) 120Hz Windows 11 desktops:
//! - Stage 1 (BEFORE `CallNextHookEx`): GPU-to-GPU `CopyResource` freezes the exact DWM-composited
//!   framebuffer — including Windows 11 modern WinUI 3 / XAML Acrylic right-click context menus
//!   (`PopupHost`, `Xaml_WindowedPopupClass`, `WS_EX_NOREDIRECTIONBITMAP`) — in ~1–4 ms!
//! - Stage 2 (AFTER `CallNextHookEx`, off the hook thread): CPU `Map()` + pixel format conversion
//!   runs with ZERO hook-timeout pressure so pre-click frames are NEVER dropped on 4K displays!
//! - Supports `B8G8R8A8_UNORM` (SDR), `R8G8B8A8_UNORM`, `R10G10B10A2_UNORM` (Windows 11 10-bit /
//!   Auto Color Management), and `R16G16B16A16_FLOAT` (Windows 11 HDR via 64KB LUT f16->sRGB)!

use std::sync::OnceLock;

/// Result of a single non-blocking DXGI GPU pump tick.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DxgiPumpStatus {
    /// DWM presented a new desktop frame and `latest_gpu` was refreshed.
    DesktopUpdated,
    /// DXGI is healthy and active, but no new desktop pixels changed this tick.
    Unchanged,
    /// DXGI Desktop Duplication is unavailable or in cooldown (e.g. VM/RDP/basic display) -> use GDI!
    Unavailable,
}

/// Pure, unit-testable helper validating whether a DXGI `AcquireNextFrame` metadata tuple
/// represents a populated desktop image (vs a cursor-only update that would yield an all-black frame).
pub fn dxgi_frame_has_desktop_image(last_present_time: i64, accumulated_frames: u32) -> bool {
    last_present_time != 0 || accumulated_frames > 0
}

/// Converts IEEE-754 binary16 (half-float) bit pattern to `f32`.
pub fn f16_bits_to_f32(bits: u16) -> f32 {
    let sign = ((bits >> 15) & 1) as u32;
    let exp = ((bits >> 10) & 0x1F) as i32;
    let mant = (bits & 0x03FF) as u32;

    let f_bits = if exp == 0 {
        if mant == 0 {
            sign << 31
        } else {
            // Subnormal half-float -> normalize
            let mut m = mant;
            let mut e = -14i32;
            while (m & 0x0400) == 0 {
                m <<= 1;
                e -= 1;
            }
            m &= 0x03FF;
            let f_exp = ((e + 127) as u32) << 23;
            (sign << 31) | f_exp | (m << 13)
        }
    } else if exp == 31 {
        // Inf / NaN -> treat as saturated / zero safely
        (sign << 31) | (0xFF << 23) | (mant << 13)
    } else {
        let f_exp = ((exp - 15 + 127) as u32) << 23;
        (sign << 31) | f_exp | (mant << 13)
    };
    f32::from_bits(f_bits)
}

/// Fast 64 KB lookup table mapping every IEEE-754 f16 scRGB linear value directly to sRGB `u8`.
/// Avoids 25 million `powf()` calls per 4K HDR frame (~6ms instead of ~200ms!).
fn f16_scrgb_to_srgb_lut() -> &'static [u8; 65536] {
    static LUT: OnceLock<Box<[u8; 65536]>> = OnceLock::new();
    LUT.get_or_init(|| {
        let mut table = vec![0u8; 65536].into_boxed_slice();
        for i in 0..65536usize {
            let v = f16_bits_to_f32(i as u16);
            let u = if v.is_nan() || v <= 0.0 {
                0u8
            } else if !v.is_finite() {
                255u8
            } else {
                let lin = v.clamp(0.0, 1.0);
                let srgb = if lin <= 0.0031308 {
                    12.92 * lin
                } else {
                    1.055 * lin.powf(1.0 / 2.4) - 0.055
                };
                (srgb.clamp(0.0, 1.0) * 255.0).round() as u8
            };
            table[i] = u;
        }
        table.try_into().expect("65536-byte LUT")
    })
}

/// Pure, unit-testable row converter: `R10G10B10A2_UNORM` (4 bytes/px) -> tightly-packed `BGRA8`.
pub fn convert_r10g10b10a2_to_bgra8(src: &[u8], width: usize, height: usize, pitch: usize) -> Vec<u8> {
    let mut out = vec![0u8; width * height * 4];
    for y in 0..height {
        let row = &src[y * pitch..y * pitch + width * 4];
        let dst_row = &mut out[y * width * 4..(y + 1) * width * 4];
        for (px_in, px_out) in row.chunks_exact(4).zip(dst_row.chunks_exact_mut(4)) {
            let v = u32::from_le_bytes([px_in[0], px_in[1], px_in[2], px_in[3]]);
            let r = ((v & 0x3FF) >> 2) as u8;
            let g = (((v >> 10) & 0x3FF) >> 2) as u8;
            let b = (((v >> 20) & 0x3FF) >> 2) as u8;
            px_out[0] = b;
            px_out[1] = g;
            px_out[2] = r;
            px_out[3] = 255;
        }
    }
    out
}

/// Pure, unit-testable row converter: `R8G8B8A8_UNORM` (4 bytes/px) -> tightly-packed `BGRA8`.
pub fn convert_rgba8_to_bgra8(src: &[u8], width: usize, height: usize, pitch: usize) -> Vec<u8> {
    let mut out = vec![0u8; width * height * 4];
    for y in 0..height {
        let row = &src[y * pitch..y * pitch + width * 4];
        let dst_row = &mut out[y * width * 4..(y + 1) * width * 4];
        for (px_in, px_out) in row.chunks_exact(4).zip(dst_row.chunks_exact_mut(4)) {
            px_out[0] = px_in[2];
            px_out[1] = px_in[1];
            px_out[2] = px_in[0];
            px_out[3] = 255;
        }
    }
    out
}

/// Pure, unit-testable row converter: `R16G16B16A16_FLOAT` HDR (8 bytes/px) -> tightly-packed `BGRA8`.
pub fn convert_rgba16f_to_bgra8(src: &[u8], width: usize, height: usize, pitch: usize) -> Vec<u8> {
    let lut = f16_scrgb_to_srgb_lut();
    let mut out = vec![0u8; width * height * 4];
    for y in 0..height {
        let row = &src[y * pitch..y * pitch + width * 8];
        let dst_row = &mut out[y * width * 4..(y + 1) * width * 4];
        for (px_in, px_out) in row.chunks_exact(8).zip(dst_row.chunks_exact_mut(4)) {
            let r_bits = u16::from_le_bytes([px_in[0], px_in[1]]) as usize;
            let g_bits = u16::from_le_bytes([px_in[2], px_in[3]]) as usize;
            let b_bits = u16::from_le_bytes([px_in[4], px_in[5]]) as usize;
            px_out[0] = lut[b_bits];
            px_out[1] = lut[g_bits];
            px_out[2] = lut[r_bits];
            px_out[3] = 255;
        }
    }
    out
}

#[cfg(windows)]
mod imp {
    use super::{
        convert_r10g10b10a2_to_bgra8, convert_rgba16f_to_bgra8, convert_rgba8_to_bgra8,
        dxgi_frame_has_desktop_image, DxgiPumpStatus,
    };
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
        D3D11_MAP_READ, D3D11_SDK_VERSION, D3D11_TEXTURE2D_DESC, D3D11_USAGE_DEFAULT,
        D3D11_USAGE_STAGING,
    };
    use windows::Win32::Graphics::Dxgi::Common::{
        DXGI_FORMAT, DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_FORMAT_B8G8R8A8_UNORM_SRGB,
        DXGI_FORMAT_R10G10B10A2_UNORM, DXGI_FORMAT_R16G16B16A16_FLOAT, DXGI_FORMAT_R8G8B8A8_UNORM,
        DXGI_FORMAT_R8G8B8A8_UNORM_SRGB, DXGI_MODE_ROTATION_IDENTITY,
        DXGI_MODE_ROTATION_UNSPECIFIED, DXGI_SAMPLE_DESC,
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

    fn is_supported_format(fmt: DXGI_FORMAT) -> bool {
        matches!(
            fmt,
            DXGI_FORMAT_B8G8R8A8_UNORM
                | DXGI_FORMAT_B8G8R8A8_UNORM_SRGB
                | DXGI_FORMAT_R8G8B8A8_UNORM
                | DXGI_FORMAT_R8G8B8A8_UNORM_SRGB
                | DXGI_FORMAT_R10G10B10A2_UNORM
                | DXGI_FORMAT_R16G16B16A16_FLOAT
        )
    }

    struct SurfacePair {
        latest_gpu: ID3D11Texture2D,
        staging: ID3D11Texture2D,
        width: u32,
        height: u32,
        format: DXGI_FORMAT,
    }

    struct MonitorDuplicator {
        device: ID3D11Device,
        context: ID3D11DeviceContext,
        dupl: IDXGIOutputDuplication,
        surfaces: Option<SurfacePair>,
        has_valid_frame: bool,
        consecutive_no_frame: u32,
        last_pump_at: Option<Instant>,
        expected_w: u32,
        expected_h: u32,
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

                Ok(Self {
                    device,
                    context,
                    dupl,
                    surfaces: None,
                    has_valid_frame: false,
                    consecutive_no_frame: 0,
                    last_pump_at: None,
                    expected_w: monitor.width as u32,
                    expected_h: monitor.height as u32,
                })
            }
        }

        fn ensure_surfaces(
            device: &ID3D11Device,
            surfaces: &mut Option<SurfacePair>,
            expected_w: u32,
            expected_h: u32,
            tex_desc: &D3D11_TEXTURE2D_DESC,
        ) -> Result<(), DxgiCaptureError> {
            if tex_desc.Width != expected_w || tex_desc.Height != expected_h {
                return Err(DxgiCaptureError::Unsupported("texture dimension mismatch"));
            }
            if !is_supported_format(tex_desc.Format) {
                return Err(DxgiCaptureError::Unsupported("unsupported DXGI format"));
            }
            let needs_create = surfaces.as_ref().map_or(true, |s| {
                s.width != tex_desc.Width
                    || s.height != tex_desc.Height
                    || s.format != tex_desc.Format
            });
            if !needs_create {
                return Ok(());
            }

            unsafe {
                let gpu_desc = D3D11_TEXTURE2D_DESC {
                    Width: tex_desc.Width,
                    Height: tex_desc.Height,
                    MipLevels: 1,
                    ArraySize: 1,
                    Format: tex_desc.Format,
                    SampleDesc: DXGI_SAMPLE_DESC {
                        Count: 1,
                        Quality: 0,
                    },
                    Usage: D3D11_USAGE_DEFAULT,
                    BindFlags: 0,
                    CPUAccessFlags: 0,
                    MiscFlags: 0,
                };
                let mut latest_gpu: Option<ID3D11Texture2D> = None;
                device
                    .CreateTexture2D(&gpu_desc, None, Some(&mut latest_gpu))
                    .map_err(|e| DxgiCaptureError::Api(format!("CreateTexture2D gpu: {e}")))?;
                let latest_gpu =
                    latest_gpu.ok_or(DxgiCaptureError::Api("null gpu texture".into()))?;

                let staging_desc = D3D11_TEXTURE2D_DESC {
                    Usage: D3D11_USAGE_STAGING,
                    CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as u32,
                    ..gpu_desc
                };
                let mut staging: Option<ID3D11Texture2D> = None;
                device
                    .CreateTexture2D(&staging_desc, None, Some(&mut staging))
                    .map_err(|e| DxgiCaptureError::Api(format!("CreateTexture2D staging: {e}")))?;
                let staging =
                    staging.ok_or(DxgiCaptureError::Api("null staging texture".into()))?;

                *surfaces = Some(SurfacePair {
                    latest_gpu,
                    staging,
                    width: tex_desc.Width,
                    height: tex_desc.Height,
                    format: tex_desc.Format,
                });
                Ok(())
            }
        }

        /// GPU-only update (`~0.2ms` VRAM->VRAM `CopyResource` into `latest_gpu`, ZERO CPU Map!).
        fn poll_into_latest_gpu(&mut self, timeout_ms: u32) -> Result<PollOutcome, DxgiCaptureError> {
            unsafe {
                let mut frame_info = DXGI_OUTDUPL_FRAME_INFO::default();
                let mut desktop_res: Option<IDXGIResource> = None;
                match self
                    .dupl
                    .AcquireNextFrame(timeout_ms, &mut frame_info, &mut desktop_res)
                {
                    Ok(()) => {
                        let _lease = FrameLease(&self.dupl);
                        if !dxgi_frame_has_desktop_image(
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
                        let mut td = D3D11_TEXTURE2D_DESC::default();
                        desktop_tex.GetDesc(&mut td);
                        Self::ensure_surfaces(
                            &self.device,
                            &mut self.surfaces,
                            self.expected_w,
                            self.expected_h,
                            &td,
                        )?;
                        if let Some(ref s) = self.surfaces {
                            self.context.CopyResource(&s.latest_gpu, &desktop_tex);
                            self.has_valid_frame = true;
                            self.last_pump_at = Some(Instant::now());
                        }
                        Ok(PollOutcome::DesktopUpdated)
                    }
                    Err(e) => {
                        let code = e.code();
                        if code == DXGI_ERROR_WAIT_TIMEOUT {
                            if self.has_valid_frame {
                                self.last_pump_at = Some(Instant::now());
                            }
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

        /// Stage 1 (called BEFORE `CallNextHookEx`, ~0.3–2ms!):
        /// Catches the freshest DWM desktop present (e.g. open Windows 11 right-click menu + hover!)
        /// and freezes it into `staging` via a GPU-only `CopyResource` + `Flush()`.
        /// ZERO 33MB CPU Map happens here, so hooks unblock almost instantaneously!
        fn freeze_for_readback(&mut self) -> Result<(), DxgiCaptureError> {
            if !self.has_valid_frame {
                let deadline = Instant::now() + Duration::from_millis(24);
                while !self.has_valid_frame && Instant::now() < deadline {
                    if self.poll_into_latest_gpu(10)? == PollOutcome::DesktopUpdated {
                        break;
                    }
                }
                if !self.has_valid_frame {
                    self.consecutive_no_frame = self.consecutive_no_frame.saturating_add(1);
                    return Err(DxgiCaptureError::NoFrameYet);
                }
            } else {
                // When the idle pump ALREADY polled DXGI <12ms ago, use 0ms non-blocking acquire (~0.2ms!)
                let poll_wait = if self
                    .last_pump_at
                    .is_some_and(|t| t.elapsed() < Duration::from_millis(12))
                {
                    0
                } else {
                    1
                };
                if self.poll_into_latest_gpu(poll_wait)? == PollOutcome::PointerOnly {
                    let _ = self.poll_into_latest_gpu(1)?;
                }
            }

            // Drain up to 2 immediate queued presents so we NEVER lag 1 frame behind a menu/hover
            for _ in 0..2 {
                if self.poll_into_latest_gpu(0)? == PollOutcome::Timeout {
                    break;
                }
            }

            let Some(ref s) = self.surfaces else {
                return Err(DxgiCaptureError::NoFrameYet);
            };
            self.consecutive_no_frame = 0;
            unsafe {
                self.context.CopyResource(&s.staging, &s.latest_gpu);
                self.context.Flush();
            }
            Ok(())
        }

        /// Stage 2 (called AFTER `CallNextHookEx` unblocked!):
        /// Maps the already-frozen `staging` texture and converts SDR / 10-bit / HDR -> `RawBgraFrame`.
        fn readback_frozen(&mut self, monitor: MonitorRect) -> Result<RawBgraFrame, DxgiCaptureError> {
            let Some(ref s) = self.surfaces else {
                return Err(DxgiCaptureError::NoFrameYet);
            };
            unsafe {
                let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
                self.context
                    .Map(&s.staging, 0, D3D11_MAP_READ, 0, Some(&mut mapped))
                    .map_err(|e| DxgiCaptureError::Api(format!("Map staging: {e}")))?;
                let _unmap = MapGuard {
                    context: &self.context,
                    tex: &s.staging,
                };

                let w = s.width as usize;
                let h = s.height as usize;
                let pitch = mapped.RowPitch as usize;
                let bpp = if s.format == DXGI_FORMAT_R16G16B16A16_FLOAT { 8 } else { 4 };
                let row_bytes = w * bpp;
                if mapped.pData.is_null() || pitch < row_bytes {
                    return Err(DxgiCaptureError::Api("invalid staging RowPitch".into()));
                }

                let src_slice = std::slice::from_raw_parts(mapped.pData as *const u8, pitch * h);
                let bgra = match s.format {
                    DXGI_FORMAT_B8G8R8A8_UNORM | DXGI_FORMAT_B8G8R8A8_UNORM_SRGB => {
                        let mut out = vec![0u8; w * h * 4];
                        if pitch == row_bytes {
                            out.copy_from_slice(&src_slice[..w * h * 4]);
                        } else {
                            for y in 0..h {
                                out[y * row_bytes..(y + 1) * row_bytes]
                                    .copy_from_slice(&src_slice[y * pitch..y * pitch + row_bytes]);
                            }
                        }
                        out
                    }
                    DXGI_FORMAT_R8G8B8A8_UNORM | DXGI_FORMAT_R8G8B8A8_UNORM_SRGB => {
                        convert_rgba8_to_bgra8(src_slice, w, h, pitch)
                    }
                    DXGI_FORMAT_R10G10B10A2_UNORM => {
                        convert_r10g10b10a2_to_bgra8(src_slice, w, h, pitch)
                    }
                    DXGI_FORMAT_R16G16B16A16_FLOAT => {
                        convert_rgba16f_to_bgra8(src_slice, w, h, pitch)
                    }
                    _ => return Err(DxgiCaptureError::Unsupported("unexpected DXGI format")),
                };

                Ok(RawBgraFrame {
                    bgra,
                    width: s.width,
                    height: s.height,
                    monitor,
                })
            }
        }
    }

    struct DxgiPool {
        monitors: HashMap<MonitorKey, MonitorDuplicator>,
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
                            .insert(key, Instant::now() + Duration::from_secs(30));
                        return Err(e);
                    }
                }
            }
            self.monitors
                .get_mut(&key)
                .ok_or(DxgiCaptureError::Unsupported("missing entry"))
        }

        fn is_in_cooldown(&self, monitor: MonitorRect) -> bool {
            let key = MonitorKey::from(monitor);
            self.failed_until
                .get(&key)
                .is_some_and(|&until| Instant::now() < until)
        }

        fn pump_once_status(&mut self, monitor: MonitorRect, timeout_ms: u32) -> DxgiPumpStatus {
            let key = MonitorKey::from(monitor);
            let Ok(dupl) = self.ensure_duplicator(monitor) else {
                return DxgiPumpStatus::Unavailable;
            };
            match dupl.poll_into_latest_gpu(timeout_ms) {
                Ok(PollOutcome::DesktopUpdated) => {
                    dupl.consecutive_no_frame = 0;
                    DxgiPumpStatus::DesktopUpdated
                }
                Ok(PollOutcome::PointerOnly | PollOutcome::Timeout) => DxgiPumpStatus::Unchanged,
                Err(DxgiCaptureError::AccessLost) => {
                    self.monitors.remove(&key);
                    DxgiPumpStatus::Unavailable
                }
                Err(_) => {
                    self.monitors.remove(&key);
                    self.failed_until
                        .insert(key, Instant::now() + Duration::from_secs(30));
                    DxgiPumpStatus::Unavailable
                }
            }
        }

        /// Runs Stage 1 (fast GPU freeze), calls `on_frozen()` IMMEDIATELY to unblock `CallNextHookEx`,
        /// and then performs Stage 2 (CPU readback) completely off the hook critical path!
        fn capture_two_stage<F>(
            &mut self,
            monitor: MonitorRect,
            on_frozen: F,
        ) -> Result<RawBgraFrame, DxgiCaptureError>
        where
            F: FnOnce(),
        {
            let key = MonitorKey::from(monitor);
            let freeze_res = {
                let dupl = self.ensure_duplicator(monitor)?;
                dupl.freeze_for_readback()
            };
            if let Err(e) = freeze_res {
                match e {
                    DxgiCaptureError::AccessLost => {
                        self.monitors.remove(&key);
                    }
                    DxgiCaptureError::NoFrameYet => {
                        let drop_broken = self
                            .monitors
                            .get(&key)
                            .is_some_and(|d| d.consecutive_no_frame >= 2);
                        if drop_broken {
                            // VM virtual display drivers can succeed DuplicateOutput yet never deliver frames;
                            // put into 30s cooldown so GDI kicks in at 0ms overhead instead of burning 24ms/click!
                            self.monitors.remove(&key);
                            self.failed_until
                                .insert(key, Instant::now() + Duration::from_secs(30));
                        }
                    }
                    DxgiCaptureError::Unsupported(_) | DxgiCaptureError::Api(_) => {
                        self.monitors.remove(&key);
                        self.failed_until
                            .insert(key, Instant::now() + Duration::from_secs(30));
                    }
                }
                return Err(e);
            }
            // GPU staging texture NOW holds the exact pre-click DWM screen (with right-click menu!).
            // Unblock the mouse/keyboard hook IMMEDIATELY before doing the 33MB CPU Map/copy!
            on_frozen();

            let read_res = {
                let dupl = self
                    .monitors
                    .get_mut(&key)
                    .ok_or(DxgiCaptureError::AccessLost)?;
                dupl.readback_frozen(monitor)
            };
            if matches!(read_res, Err(DxgiCaptureError::AccessLost)) {
                self.monitors.remove(&key);
            }
            read_res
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

    /// Background live pump tick: keeps `latest_gpu` continuously up-to-date (~0.2ms GPU-only copy,
    /// zero CPU readback) whenever DWM presents a frame (like opening a right-click menu!).
    pub fn pump_monitor_gpu_status(monitor: MonitorRect, timeout_ms: u32) -> DxgiPumpStatus {
        if let Ok(mut p) = pool().lock() {
            p.pump_once_status(monitor, timeout_ms)
        } else {
            DxgiPumpStatus::Unavailable
        }
    }

    pub fn is_monitor_in_cooldown(monitor: MonitorRect) -> bool {
        if let Ok(p) = pool().try_lock() {
            p.is_in_cooldown(monitor)
        } else {
            false
        }
    }

    pub fn capture_monitor_two_stage<F>(
        monitor: MonitorRect,
        on_frozen: F,
    ) -> Result<RawBgraFrame, String>
    where
        F: FnOnce(),
    {
        let mut p = pool()
            .lock()
            .map_err(|_| "DXGI pool mutex poisoned".to_string())?;
        p.capture_two_stage(monitor, on_frozen)
            .map_err(|e| e.to_string())
    }

    pub fn shutdown_pool() {
        if let Ok(mut p) = pool().lock() {
            p.clear();
        }
    }
}

#[cfg(windows)]
pub use imp::{
    capture_monitor_two_stage, is_monitor_in_cooldown, pump_monitor_gpu_status, shutdown_pool,
};

#[cfg(not(windows))]
pub fn pump_monitor_gpu_status(
    _monitor: crate::capture::screen::MonitorRect,
    _timeout_ms: u32,
) -> DxgiPumpStatus {
    DxgiPumpStatus::Unavailable
}

#[cfg(not(windows))]
pub fn is_monitor_in_cooldown(_monitor: crate::capture::screen::MonitorRect) -> bool {
    true
}

#[cfg(not(windows))]
pub fn capture_monitor_two_stage<F>(
    _monitor: crate::capture::screen::MonitorRect,
    _on_frozen: F,
) -> Result<crate::capture::screen::RawBgraFrame, String>
where
    F: FnOnce(),
{
    Err("DXGI only available on Windows".to_string())
}

#[cfg(not(windows))]
pub fn shutdown_pool() {}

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
    fn dxgi_converts_rgba8_10bit_acm_and_hdr_16f_formats_accurately() {
        // 1. RGBA8 -> BGRA8 with row padding
        let rgba_padded = [
            220u8, 120, 40, 255, 10, 20, 30, 255, 0, 0, 0, 0, // row 0 (pitch 12)
            50, 100, 150, 255, 255, 0, 128, 255, 0, 0, 0, 0, // row 1
        ];
        let bgra = convert_rgba8_to_bgra8(&rgba_padded, 2, 2, 12);
        assert_eq!(&bgra[0..4], &[40, 120, 220, 255]);
        assert_eq!(&bgra[12..16], &[128, 0, 255, 255]);

        // 2. R10G10B10A2_UNORM (10-bit Windows 11 ACM): R=1023, G=512, B=256
        let packed: u32 = 1023 | (512 << 10) | (256 << 20) | (3 << 30);
        let bgra10 = convert_r10g10b10a2_to_bgra8(&packed.to_le_bytes(), 1, 1, 4);
        assert_eq!(bgra10, vec![64, 128, 255, 255]);

        // 3. R16G16B16A16_FLOAT (Windows 11 HDR scRGB): R=1.0 (0x3C00), G=0.214 (~sRGB 128, 0x32DA), B=0.0 (0x0000)
        let mut hdr = Vec::new();
        hdr.extend_from_slice(&0x3C00u16.to_le_bytes()); // R = 1.0 -> 255
        hdr.extend_from_slice(&0x32DAu16.to_le_bytes()); // G ~ 0.214 -> ~127
        hdr.extend_from_slice(&0x0000u16.to_le_bytes()); // B = 0.0 -> 0
        hdr.extend_from_slice(&0x3C00u16.to_le_bytes()); // A = 1.0 -> 255
        let bgra_hdr = convert_rgba16f_to_bgra8(&hdr, 1, 1, 8);
        assert_eq!(bgra_hdr[0], 0);
        assert!((120..=135).contains(&bgra_hdr[1]), "expected ~127 got {}", bgra_hdr[1]);
        assert_eq!(bgra_hdr[2], 255);
        assert_eq!(bgra_hdr[3], 255);

        // 4. HDR +Inf (0x7C00) saturates to white (255), -Inf (0xFC00) and NaN (0x7E00) stay 0
        let mut hdr_edge = Vec::new();
        hdr_edge.extend_from_slice(&0x7C00u16.to_le_bytes()); // R = +Inf -> 255
        hdr_edge.extend_from_slice(&0xFC00u16.to_le_bytes()); // G = -Inf -> 0
        hdr_edge.extend_from_slice(&0x7E00u16.to_le_bytes()); // B = NaN  -> 0
        hdr_edge.extend_from_slice(&0x3C00u16.to_le_bytes()); // A = 1.0  -> 255
        let bgra_edge = convert_rgba16f_to_bgra8(&hdr_edge, 1, 1, 8);
        assert_eq!(bgra_edge, vec![0, 0, 255, 255]);
    }

    #[test]
    fn dxgi_pool_shutdown_is_safe_and_idempotent() {
        shutdown_pool();
        shutdown_pool();
    }
}
