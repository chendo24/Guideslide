pub mod docx;
pub mod html;
pub mod mp4;
pub mod pdf;
pub mod pptx;

use image::{imageops, Rgba, RgbaImage};
use std::ffi::OsString;
use std::path::{Path, PathBuf};

/// Preprocessed template logo ready for crisp, contrast-safe rendering across all exporters
/// (HTML, MP4, PDF, PPTX, DOCX).
#[derive(Debug, Clone)]
pub struct PreparedBrandLogo {
    pub image: RgbaImage,
    /// True when the logo contains dark text/marks or an opaque light background (e.g. JPEG)
    /// and needs a light plate on dark surfaces (MP4, PDF banner, PPTX cover, HTML dark mode).
    pub needs_light_plate: bool,
    /// True when the source logo had an opaque white/near-white rectangular background.
    pub opaque_white_bg: bool,
    /// True when the logo is predominantly bright/white on a transparent canvas and needs
    /// a subtle dark plate on light surfaces (HTML light mode, Word, PPTX step header).
    pub needs_dark_plate_on_light: bool,
}

pub fn srgb_luma(r: u8, g: u8, b: u8) -> f32 {
    (0.2126 * r as f32 + 0.7152 * g as f32 + 0.0722 * b as f32) / 255.0
}

pub fn contrast_ink_on_accent([r, g, b]: [u8; 3]) -> Rgba<u8> {
    if srgb_luma(r, g, b) > 0.62 {
        Rgba([25, 23, 21, 255])
    } else {
        Rgba([255, 255, 255, 255])
    }
}

/// Computes a WCAG-readable dark-mode accent color by lifting dark template accents smoothly.
pub fn dark_mode_lifted_accent([r, g, b]: [u8; 3]) -> [u8; 3] {
    let srgb_lin = |c: u8| -> f32 {
        let s = c as f32 / 255.0;
        if s <= 0.03928 {
            s / 12.92
        } else {
            ((s + 0.055) / 1.055).powf(2.4)
        }
    };
    let rel_lum = |rgb: [u8; 3]| -> f32 {
        0.2126 * srgb_lin(rgb[0]) + 0.7152 * srgb_lin(rgb[1]) + 0.0722 * srgb_lin(rgb[2])
    };
    let bg_lum = rel_lum([31, 30, 28]);
    let mut cur = [r, g, b];
    for _ in 0..12 {
        let l = rel_lum(cur);
        let ratio = (l.max(bg_lum) + 0.05) / (l.min(bg_lum) + 0.05);
        if ratio >= 4.6 {
            break;
        }
        cur = [
            (cur[0] as f32 + (255.0 - cur[0] as f32) * 0.22).round() as u8,
            (cur[1] as f32 + (255.0 - cur[1] as f32) * 0.22).round() as u8,
            (cur[2] as f32 + (255.0 - cur[2] as f32) * 0.22).round() as u8,
        ];
    }
    cur
}

/// Crops away empty transparent margins — or uniform solid-color JPEG/PNG borders — so logos
/// scale cleanly and sit optically centered in every export format.
pub fn trim_logo_padding(img: &RgbaImage) -> RgbaImage {
    let (w, h) = img.dimensions();
    if w <= 2 || h <= 2 {
        return img.clone();
    }

    let has_transparent = img.pixels().any(|p| p[3] < 240);
    let (mut min_x, mut min_y, mut max_x, mut max_y) = (w, h, 0u32, 0u32);

    if has_transparent {
        for (x, y, p) in img.enumerate_pixels() {
            if p[3] > 12 {
                min_x = min_x.min(x);
                min_y = min_y.min(y);
                max_x = max_x.max(x);
                max_y = max_y.max(y);
            }
        }
    } else {
        let bg = *img.get_pixel(0, 0);
        let corners_match = [
            *img.get_pixel(w - 1, 0),
            *img.get_pixel(0, h - 1),
            *img.get_pixel(w - 1, h - 1),
        ]
        .iter()
        .all(|c| {
            (c[0] as i16 - bg[0] as i16).abs() <= 14
                && (c[1] as i16 - bg[1] as i16).abs() <= 14
                && (c[2] as i16 - bg[2] as i16).abs() <= 14
        });
        if corners_match {
            for (x, y, p) in img.enumerate_pixels() {
                let diff = (p[0] as i16 - bg[0] as i16)
                    .abs()
                    .max((p[1] as i16 - bg[1] as i16).abs())
                    .max((p[2] as i16 - bg[2] as i16).abs());
                if diff > 16 {
                    min_x = min_x.min(x);
                    min_y = min_y.min(y);
                    max_x = max_x.max(x);
                    max_y = max_y.max(y);
                }
            }
        }
    }

    if min_x <= max_x && min_y <= max_y {
        let cw = (max_x - min_x + 1).max(1);
        let ch = (max_y - min_y + 1).max(1);
        if cw < w || ch < h {
            return imageops::crop_imm(img, min_x, min_y, cw, ch).to_image();
        }
    }
    img.clone()
}

pub fn analyze_brand_logo(rgba: RgbaImage) -> PreparedBrandLogo {
    let (w, h) = rgba.dimensions();
    let corners = if w > 0 && h > 0 {
        [
            *rgba.get_pixel(0, 0),
            *rgba.get_pixel(w - 1, 0),
            *rgba.get_pixel(0, h - 1),
            *rgba.get_pixel(w - 1, h - 1),
        ]
    } else {
        [Rgba([0, 0, 0, 0]); 4]
    };
    let opaque_white_bg = corners
        .iter()
        .all(|c| c[3] >= 235 && srgb_luma(c[0], c[1], c[2]) >= 0.88);
    let opaque_light_bg = corners
        .iter()
        .all(|c| c[3] >= 235 && srgb_luma(c[0], c[1], c[2]) >= 0.72);

    let orig_transparent = rgba.pixels().filter(|p| p[3] < 32).count() as u64;
    let orig_total = (w as u64 * h as u64).max(1);
    let orig_has_transparency = (orig_transparent as f32 / orig_total as f32) > 0.02;

    let trimmed = trim_logo_padding(&rgba);
    let mut visible = 0u64;
    let mut dark_pixels = 0u64;
    let mut very_bright_pixels = 0u64;
    let mut luma_sum = 0.0f64;
    let mut transparent_pixels = 0u64;
    let total = (trimmed.width() as u64 * trimmed.height() as u64).max(1);

    for p in trimmed.pixels() {
        if p[3] < 32 {
            transparent_pixels += 1;
        } else {
            visible += 1;
            let lum = srgb_luma(p[0], p[1], p[2]);
            luma_sum += lum as f64;
            if lum < 0.34 {
                dark_pixels += 1;
            }
            if lum > 0.82 {
                very_bright_pixels += 1;
            }
        }
    }

    let avg_luma = if visible > 0 {
        (luma_sum / visible as f64) as f32
    } else {
        0.5
    };
    let dark_frac = if visible > 0 {
        dark_pixels as f32 / visible as f32
    } else {
        0.0
    };
    let bright_frac = if visible > 0 {
        very_bright_pixels as f32 / visible as f32
    } else {
        0.0
    };
    let has_transparency = orig_has_transparency || (transparent_pixels as f32 / total as f32) > 0.04;

    let needs_light_plate =
        opaque_light_bg || !has_transparency || dark_frac >= 0.16 || avg_luma < 0.56;
    let needs_dark_plate_on_light =
        has_transparency && !opaque_light_bg && dark_frac < 0.08 && bright_frac >= 0.65 && avg_luma >= 0.80;

    PreparedBrandLogo {
        image: trimmed,
        needs_light_plate,
        opaque_white_bg,
        needs_dark_plate_on_light,
    }
}

pub fn prepare_brand_logo(logo_path: Option<&str>) -> Option<PreparedBrandLogo> {
    let lp = logo_path?.trim();
    if lp.is_empty() {
        return None;
    }
    let dyn_logo = image::open(lp).ok()?;
    Some(analyze_brand_logo(dyn_logo.to_rgba8()))
}

/// Encodes a `RgbaImage` to crisp fast PNG bytes (used by HTML, DOCX, PPTX).
pub fn encode_rgba_png(rgba: &RgbaImage) -> Option<Vec<u8>> {
    let mut png_bytes = Vec::new();
    let enc = image::codecs::png::PngEncoder::new_with_quality(
        std::io::Cursor::new(&mut png_bytes),
        image::codecs::png::CompressionType::Fast,
        image::codecs::png::FilterType::NoFilter,
    );
    image::ImageEncoder::write_image(
        enc,
        rgba.as_raw(),
        rgba.width(),
        rgba.height(),
        image::ExtendedColorType::Rgba8,
    )
    .ok()?;
    Some(png_bytes)
}

/// Builds a unique sibling temporary path (`<dest>.<uuid>.tmp`) without mutating extensions.
pub fn sibling_temp_path(dest: &Path) -> PathBuf {
    let mut os = OsString::from(dest.as_os_str());
    os.push(format!(".{}.tmp", uuid::Uuid::new_v4().simple()));
    PathBuf::from(os)
}

/// Atomically replaces `dest` with `tmp` on Windows (never deletes `dest` before replacement!).
/// Cleans up `tmp` on error so orphaned `.tmp` files are never left behind.
pub fn atomic_replace_file(tmp: &Path, dest: &Path) -> Result<(), String> {
    if let Some(parent) = dest.parent() {
        if !parent.as_os_str().is_empty() {
            let _ = std::fs::create_dir_all(parent);
        }
    }

    #[cfg(windows)]
    {
        use std::io::Write;
        use std::os::windows::ffi::OsStrExt;
        use windows::core::PCWSTR;
        use windows::Win32::Storage::FileSystem::{
            MoveFileExW, MOVEFILE_COPY_ALLOWED, MOVEFILE_REPLACE_EXISTING,
            MOVEFILE_WRITE_THROUGH,
        };
        let src_w: Vec<u16> = tmp.as_os_str().encode_wide().chain(Some(0)).collect();
        let dst_w: Vec<u16> = dest.as_os_str().encode_wide().chain(Some(0)).collect();

        // Short retry loop handles transient Defender/Explorer read locks cleanly;
        // MOVEFILE_COPY_ALLOWED also handles MSIX cross-volume junctions (e.g. apps installed on D:\).
        let mut last_err = None;
        for attempt in 0..4u64 {
            let res = unsafe {
                MoveFileExW(
                    PCWSTR(src_w.as_ptr()),
                    PCWSTR(dst_w.as_ptr()),
                    MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH | MOVEFILE_COPY_ALLOWED,
                )
            };
            if res.is_ok() {
                return Ok(());
            }
            last_err = res.err();
            std::thread::sleep(std::time::Duration::from_millis(45 * (attempt + 1)));
        }

        // Fallback for strict MSIX VFS overlay locks where MoveFileExW rejects replacing a merged file:
        // write the staged bytes directly in place and verify flush/sync before cleaning up tmp.
        if let Ok(bytes) = std::fs::read(tmp) {
            let direct_ok = std::fs::OpenOptions::new()
                .write(true)
                .create(true)
                .truncate(true)
                .open(dest)
                .and_then(|mut f| {
                    f.write_all(&bytes)?;
                    f.sync_all()
                })
                .is_ok();
            if direct_ok {
                let _ = std::fs::remove_file(tmp);
                return Ok(());
            }
        }

        let _ = std::fs::remove_file(tmp);
        return Err(format!(
            "Kon bestand '{}' niet opslaan (mogelijk geopend in een ander programma): {}",
            dest.display(),
            last_err.map(|e| e.to_string()).unwrap_or_default()
        ));
    }

    #[cfg(not(windows))]
    {
        if let Err(e) = std::fs::rename(tmp, dest) {
            let _ = std::fs::remove_file(tmp);
            return Err(format!("Kon bestand '{}' niet opslaan: {e}", dest.display()));
        }
        Ok(())
    }
}

/// Writes raw bytes atomically to `dest` (write temp -> flush -> sync_all -> MoveFileExW).
pub fn atomic_write_bytes(dest: &Path, bytes: &[u8]) -> Result<(), String> {
    use std::io::Write;
    if let Some(parent) = dest.parent() {
        if !parent.as_os_str().is_empty() {
            std::fs::create_dir_all(parent)
                .map_err(|e| format!("Kon map '{}' niet aanmaken: {e}", parent.display()))?;
        }
    }
    let tmp = sibling_temp_path(dest);
    let write_res: Result<(), String> = (|| {
        let mut f = std::fs::File::create(&tmp)
            .map_err(|e| format!("Kon tijdelijk bestand niet aanmaken: {e}"))?;
        f.write_all(bytes)
            .map_err(|e| format!("Kon bestand niet schrijven: {e}"))?;
        f.sync_all()
            .map_err(|e| format!("Kon bestand niet synchroniseren: {e}"))?;
        Ok(())
    })();
    if let Err(e) = write_res {
        let _ = std::fs::remove_file(&tmp);
        return Err(e);
    }
    atomic_replace_file(&tmp, dest)
}
