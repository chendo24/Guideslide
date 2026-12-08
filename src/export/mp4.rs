use crate::export::{contrast_ink_on_accent, prepare_brand_logo, PreparedBrandLogo};
use crate::model::{Mp4Quality, NormRect, Project, Step};
use crate::render::{
    apply_privacy_blur, compute_crop_box, draw_filled_circle_aa, draw_filled_rect,
    draw_rounded_rect_filled_aa, draw_rounded_rect_outline_aa, draw_step_annotations,
    draw_text_rgba, draw_wrapped_text_rgba, measure_text_width, FontSet,
};
use image::{imageops, Rgba, RgbaImage};
use std::path::Path;

/// Exports an animated H.264 MP4 walkthrough video natively using
/// Windows Media Foundation (`IMFSinkWriter`) at the user's chosen resolution, fps & bitrate.
pub fn export_mp4(
    project: &Project,
    project_dir: &Path,
    output_path: &Path,
    quality: Mp4Quality,
    pace_secs: Option<f32>,
    mut on_progress: impl FnMut(f32, String),
) -> Result<(), String> {
    #[cfg(not(windows))]
    {
        let _ = (project, project_dir, output_path, quality, pace_secs, &mut on_progress);
        return Err("MP4-export vereist Windows Media Foundation.".to_string());
    }

    #[cfg(windows)]
    {
        export_mp4_windows(project, project_dir, output_path, quality, pace_secs, &mut on_progress)
    }
}

fn decode_step_with_blurs(project_dir: &Path, step: &Step) -> Option<RgbaImage> {
    let path = Project::resolve_screenshot_path(project_dir, step)?;
    let mut rgba = image::open(path).ok()?.to_rgba8();
    let (ow, oh) = (rgba.width(), rgba.height());
    for br in &step.blur_rects {
        apply_privacy_blur(
            &mut rgba,
            (br.x * ow as f32).floor().max(0.0) as u32,
            (br.y * oh as f32).floor().max(0.0) as u32,
            (br.w * ow as f32).ceil().max(1.0) as u32,
            (br.h * oh as f32).ceil().max(1.0) as u32,
        );
    }
    Some(rgba)
}

/// High-speed MP4 frame generator feeding Windows Media Foundation (`IMFSinkWriter`):
/// - Parallel screenshot decoding & privacy blur via `std::thread::scope`
/// - Pre-rendered static lower-third bar per step (1× instead of 120× per step)
/// - Zero redundant zoom resampling on uncropped steps
/// - Single reused full-frame canvas + fast row-slice blit (no per-frame 8–15 MB allocations!)
pub fn render_mp4_frames(
    project: &Project,
    project_dir: &Path,
    quality: Mp4Quality,
    pace_secs: Option<f32>,
    mut on_frame: impl FnMut(&RgbaImage, usize, usize) -> Result<(), String>,
    mut on_progress: impl FnMut(f32, String),
) -> Result<(), String> {
    let (video_w, video_h) = quality.resolution();
    let fps = quality.fps();
    let filter = if quality.high_quality_filter() {
        imageops::FilterType::CatmullRom
    } else {
        imageops::FilterType::Triangle
    };

    let fonts = FontSet::global();
    let [ar, ag, ab] = project.branding.accent_color;
    let accent = Rgba([ar, ag, ab, 255]);

    let intro_frames = (2.0 * fps as f32) as usize;
    let outro_frames = (1.8 * fps as f32) as usize;
    let step_frame_counts: Vec<usize> = project
        .steps
        .iter()
        .map(|s| {
            let secs = pace_secs.unwrap_or(s.duration_secs).clamp(1.5, 15.0);
            (secs * fps as f32).round() as usize
        })
        .collect();
    let total_frames = intro_frames + step_frame_counts.iter().sum::<usize>() + outro_frames;

    let decode_step = |step: &Step| -> Option<RgbaImage> { decode_step_with_blurs(project_dir, step) };

    let sc = video_h as f32 / 720.0;
    let caption_h = (132.0 * sc).round() as u32;
    let stage_h = video_h.saturating_sub(caption_h);
    let bar_h = s_i32(6.0, sc).max(4);

    // Load & analyze the template brand logo ONCE for intro, step lower-thirds & outro!
    let brand_logo = prepare_brand_logo(project.branding.logo_path.as_deref());
    let lower_third_logo_badge = brand_logo.as_ref().map(|logo| {
        render_logo_badge(
            logo,
            156.0 * sc,
            46.0 * sc,
            11.0 * sc,
            7.0 * sc,
            9.0 * sc,
            sc,
        )
    });

    // Reusable full-frame buffers (eliminates hundreds of 8–15 MB allocations!)
    let mut canvas = RgbaImage::from_pixel(video_w, video_h, Rgba([9, 11, 18, 255]));
    let mut fade_buf = RgbaImage::new(video_w, video_h);
    let mut frame_index = 0usize;

    // 1. Intro Card
    let intro_base = render_intro_card(
        project,
        brand_logo.as_ref(),
        fonts,
        accent,
        video_w,
        video_h,
    );
    for f in 0..intro_frames {
        let t = (f as f32 / (fps as f32 * 0.55)).min(1.0);
        if t >= 0.995 {
            on_frame(&intro_base, frame_index, total_frames)?;
        } else {
            apply_fade_into(&intro_base, &mut fade_buf, t);
            on_frame(&fade_buf, frame_index, total_frames)?;
        }
        frame_index += 1;
        if frame_index.is_multiple_of(15) {
            on_progress(
                frame_index as f32 / total_frames.max(1) as f32,
                format!("Intro renderen ({video_w}x{video_h})..."),
            );
        }
    }

    // 2. Steps (pre-rendered lower-third + settled stage cache + 1-step bounded lookahead decode)
    // Decoding step N+1 on a helper thread while step N encodes overlaps PNG decode & blur with H.264!
    let mut prefetched_next: Option<std::thread::JoinHandle<Option<RgbaImage>>> =
        project.steps.first().map(|first_step| {
            let step_clone = first_step.clone();
            let dir_clone = project_dir.to_path_buf();
            std::thread::spawn(move || decode_step_with_blurs(&dir_clone, &step_clone))
        });

    for (s_idx, step) in project.steps.iter().enumerate() {
        let n_frames = step_frame_counts[s_idx];
        let step_num = s_idx + 1;
        let mut settled_bg: Option<(
            RgbaImage,
            Option<(f32, f32)>,
            Option<(f32, f32)>,
            Option<NormRect>,
            u32,
            u32,
        )> = None;
        let mut stage_scratch = RgbaImage::new(1, 1);

        // Pre-render the static lower-third bar ONCE for this entire step!
        let es = project.export_strings();
        let lower_third = render_step_lower_third(
            step,
            step_num,
            project.steps.len(),
            es.step_title,
            &project.branding,
            lower_third_logo_badge.as_ref(),
            fonts,
            video_w,
            caption_h,
            sc,
        );

        // Collect already-prefetched decode for current step and kick off lookahead for step N+1
        let decoded_src = prefetched_next
            .take()
            .and_then(|h| h.join().ok())
            .flatten()
            .or_else(|| decode_step(step));
        prefetched_next = project.steps.get(s_idx + 1).map(|next_step| {
            let step_clone = next_step.clone();
            let dir_clone = project_dir.to_path_buf();
            std::thread::spawn(move || decode_step_with_blurs(&dir_clone, &step_clone))
        });
        let src_ref = decoded_src.as_ref();
        // Check if this step actually animates zoom; if full-frame, reuse settled_bg from frame 0!
        let has_zoom_anim = src_ref.is_some_and(|src| {
            let tc = compute_crop_box(step, src.width().max(1), src.height().max(1));
            tc.x > 0 || tc.y > 0 || tc.w < src.width() || tc.h < src.height()
        });

        let fade_frames = (fps as f32 * 0.25).round() as usize;

        for f in 0..n_frames {
            let progress_in_step = f as f32 / (n_frames.max(1) as f32);
            let overall_progress =
                (s_idx as f32 + progress_in_step) / project.steps.len().max(1) as f32;

            // Clear stage area to dark backdrop
            fill_top_rows(&mut canvas, stage_h, [9, 11, 18, 255]);

            if let Some(src) = src_ref {
                let ripple_phase = (progress_in_step * 2.4).fract();
                let zoom_settled = !has_zoom_anim || progress_in_step >= 0.45;

                let (mapped_click, mapped_drag_to, mapped_elem, ox, oy) = if zoom_settled {
                    if settled_bg.is_none() {
                        settled_bg = Some(build_zoomed_stage(src, step, 1.0, video_w, stage_h, filter));
                    }
                    let (cached_img, mc, md, me, cox, coy) = settled_bg.as_ref().unwrap();
                    if stage_scratch.dimensions() != cached_img.dimensions() {
                        stage_scratch = cached_img.clone();
                    } else {
                        stage_scratch.as_mut().copy_from_slice(cached_img.as_raw());
                    }
                    (*mc, *md, *me, *cox, *coy)
                } else {
                    let ease = ease_out_cubic((progress_in_step / 0.45).min(1.0));
                    let (built_img, mc, md, me, cox, coy) =
                        build_zoomed_stage(src, step, ease, video_w, stage_h, filter);
                    stage_scratch = built_img;
                    (mc, md, me, cox, coy)
                };

                draw_step_annotations(
                    &mut stage_scratch,
                    step,
                    step_num,
                    mapped_click,
                    mapped_drag_to,
                    mapped_elem,
                    &project.branding,
                    fonts,
                    ripple_phase,
                );

                blit_opaque_rgba(&mut canvas, &stage_scratch, ox, oy);
            } else {
                // Clean editorial card on the stage for text-only ManualNote slides (never a blank void!)
                let card_w = (video_w as f32 * 0.72).round() as i32;
                let card_h = (stage_h as f32 * 0.64).round() as i32;
                let card_x = (video_w as i32 - card_w) / 2;
                let card_y = (stage_h as i32 - card_h) / 2;
                draw_filled_rect(&mut canvas, card_x, card_y, card_w, card_h, Rgba([22, 28, 42, 255]));
                draw_filled_rect(&mut canvas, card_x, card_y, (6.0 * (video_h as f32 / 1080.0)).round().max(4.0) as i32, card_h, accent);
                let sc = video_h as f32 / 1080.0;
                let pad_x = (54.0 * sc).round() as i32;
                let title_sz = 38.0 * sc;
                let body_sz = 25.0 * sc;
                let text_w = (card_w - pad_x * 2) as f32;
                let title_end_y = draw_wrapped_text_rgba(
                    &mut canvas,
                    fonts,
                    true,
                    title_sz,
                    card_x + pad_x,
                    card_y + (56.0 * sc).round() as i32,
                    text_w,
                    2,
                    &step.title,
                    Rgba([248, 250, 252, 255]),
                );
                let _ = draw_wrapped_text_rgba(
                    &mut canvas,
                    fonts,
                    false,
                    body_sz,
                    card_x + pad_x,
                    title_end_y + (22.0 * sc).round() as i32,
                    text_w,
                    8,
                    &step.description,
                    Rgba([203, 213, 225, 255]),
                );
            }

            // Copy pre-rendered lower-third bar in one fast memcpy + paint dynamic progress strip
            blit_opaque_rgba(&mut canvas, &lower_third, 0, stage_h);
            let prog_w = ((video_w as f32) * overall_progress.clamp(0.0, 1.0)).round() as i32;
            draw_filled_rect(
                &mut canvas,
                0,
                video_h as i32 - bar_h,
                video_w as i32,
                bar_h,
                Rgba([30, 41, 59, 255]),
            );
            draw_filled_rect(
                &mut canvas,
                0,
                video_h as i32 - bar_h,
                prog_w,
                bar_h,
                accent,
            );

            if f < fade_frames {
                let alpha = (f as f32 + 1.0) / fade_frames.max(1) as f32;
                apply_fade_in_place(&mut canvas, alpha);
            }

            on_frame(&canvas, frame_index, total_frames)?;
            frame_index += 1;
            if frame_index.is_multiple_of(15) {
                on_progress(
                    frame_index as f32 / total_frames.max(1) as f32,
                    format!(
                        "Dia {step_num}/{} renderen ({video_w}x{video_h} @ {fps}fps)...",
                        project.steps.len()
                    ),
                );
            }
        }
    }

    // 3. Outro Card
    let outro_base = render_outro_card(
        project,
        brand_logo.as_ref(),
        fonts,
        accent,
        video_w,
        video_h,
    );
    for f in 0..outro_frames {
        let fade_in = (f as f32 / (fps as f32 * 0.35)).min(1.0);
        let fade_out = ((outro_frames - f) as f32 / (fps as f32 * 0.4)).min(1.0);
        let alpha = fade_in.min(fade_out);
        if alpha >= 0.995 {
            on_frame(&outro_base, frame_index, total_frames)?;
        } else {
            apply_fade_into(&outro_base, &mut fade_buf, alpha);
            on_frame(&fade_buf, frame_index, total_frames)?;
        }
        frame_index += 1;
    }

    Ok(())
}

#[cfg(windows)]
struct ComGuard(bool);
#[cfg(windows)]
impl Drop for ComGuard {
    fn drop(&mut self) {
        if self.0 {
            unsafe {
                windows::Win32::System::Com::CoUninitialize();
            }
        }
    }
}

#[cfg(windows)]
fn export_mp4_windows(
    project: &Project,
    project_dir: &Path,
    output_path: &Path,
    quality: Mp4Quality,
    pace_secs: Option<f32>,
    on_progress: &mut impl FnMut(f32, String),
) -> Result<(), String> {
    use windows::core::HSTRING;
    use windows::Win32::Media::MediaFoundation::{
        MFCreateMediaType, MFCreateMemoryBuffer, MFCreateSample, MFCreateSinkWriterFromURL,
        MFMediaType_Video, MFShutdown, MFStartup, MFVideoFormat_H264, MFVideoFormat_RGB32,
        MFVideoInterlace_Progressive, MFSTARTUP_NOSOCKET, MF_MT_AVG_BITRATE,
        MF_MT_DEFAULT_STRIDE, MF_MT_FRAME_RATE, MF_MT_FRAME_SIZE, MF_MT_INTERLACE_MODE,
        MF_MT_MAJOR_TYPE, MF_MT_PIXEL_ASPECT_RATIO, MF_MT_SUBTYPE, MF_VERSION,
    };
    use windows::Win32::System::Com::{CoInitializeEx, COINIT_APARTMENTTHREADED};

    let (video_w, video_h) = quality.resolution();
    let fps = quality.fps();
    let bitrate = quality.bitrate();

    on_progress(
        0.02,
        format!("H.264 encoder starten ({video_w}x{video_h} @ {fps}fps)..."),
    );

    if let Some(parent) = output_path.parent() {
        if !parent.as_os_str().is_empty() {
            let _ = std::fs::create_dir_all(parent);
        }
    }
    // Use a unique sibling `.tmp.mp4` file so Media Foundation recognizes the `.mp4` container
    // AND existing output files are never corrupted on error/cancel!
    let mut tmp_os = std::ffi::OsString::from(output_path.as_os_str());
    tmp_os.push(format!(".{}.tmp.mp4", uuid::Uuid::new_v4().simple()));
    let tmp_path = std::path::PathBuf::from(tmp_os);

    struct MfGuard;
    impl Drop for MfGuard {
        fn drop(&mut self) {
            unsafe {
                let _ = MFShutdown();
            }
        }
    }

    let encode_result = unsafe {
        let _com_guard = ComGuard(CoInitializeEx(None, COINIT_APARTMENTTHREADED).is_ok());
        MFStartup(MF_VERSION, MFSTARTUP_NOSOCKET)
            .map_err(|e| format!("MFStartup mislukt: {e}"))?;
        let _mf_guard = MfGuard;

        (|| -> Result<(), String> {
            let out_hstr = HSTRING::from(tmp_path.as_os_str());
            let writer = MFCreateSinkWriterFromURL(&out_hstr, None, None)
                .map_err(|e| format!("Kan MP4 SinkWriter niet aanmaken: {e}"))?;

            let out_type = MFCreateMediaType().map_err(|e| e.to_string())?;
            out_type
                .SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)
                .map_err(|e| e.to_string())?;
            out_type
                .SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_H264)
                .map_err(|e| e.to_string())?;
            out_type
                .SetUINT32(&MF_MT_AVG_BITRATE, bitrate)
                .map_err(|e| e.to_string())?;
            out_type
                .SetUINT32(&MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive.0 as u32)
                .map_err(|e| e.to_string())?;
            out_type
                .SetUINT64(&MF_MT_FRAME_SIZE, pack_u32_pair(video_w, video_h))
                .map_err(|e| e.to_string())?;
            out_type
                .SetUINT64(&MF_MT_FRAME_RATE, pack_u32_pair(fps, 1))
                .map_err(|e| e.to_string())?;
            out_type
                .SetUINT64(&MF_MT_PIXEL_ASPECT_RATIO, pack_u32_pair(1, 1))
                .map_err(|e| e.to_string())?;

            let stream_idx = writer
                .AddStream(&out_type)
                .map_err(|e| format!("H.264 stream toevoegen mislukt: {e}"))?;

            let in_type = MFCreateMediaType().map_err(|e| e.to_string())?;
            in_type
                .SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)
                .map_err(|e| e.to_string())?;
            in_type
                .SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_RGB32)
                .map_err(|e| e.to_string())?;
            in_type
                .SetUINT32(&MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive.0 as u32)
                .map_err(|e| e.to_string())?;
            in_type
                .SetUINT64(&MF_MT_FRAME_SIZE, pack_u32_pair(video_w, video_h))
                .map_err(|e| e.to_string())?;
            in_type
                .SetUINT64(&MF_MT_FRAME_RATE, pack_u32_pair(fps, 1))
                .map_err(|e| e.to_string())?;
            in_type
                .SetUINT64(&MF_MT_PIXEL_ASPECT_RATIO, pack_u32_pair(1, 1))
                .map_err(|e| e.to_string())?;
            in_type
                .SetUINT32(&MF_MT_DEFAULT_STRIDE, video_w * 4)
                .map_err(|e| e.to_string())?;

            writer
                .SetInputMediaType(stream_idx, &in_type, None)
                .map_err(|e| format!("RGB32 input type instellen mislukt: {e}"))?;

            writer
                .BeginWriting()
                .map_err(|e| format!("MP4 BeginWriting mislukt: {e}"))?;

            let frame_duration_100ns: i64 = 10_000_000 / fps as i64;
            let frame_bytes = (video_w * video_h * 4) as u32;

            render_mp4_frames(
                project,
                project_dir,
                quality,
                pace_secs,
                |rgba_frame, idx, _total| {
                    let media_buf = MFCreateMemoryBuffer(frame_bytes)
                        .map_err(|e| format!("MFCreateMemoryBuffer fout: {e}"))?;
                    let mut ptr = std::ptr::null_mut();
                    media_buf
                        .Lock(&mut ptr, None, None)
                        .map_err(|e| format!("Buffer lock fout: {e}"))?;
                    // Swizzle RGBA -> BGRA directly into locked Media Foundation buffer (zero extra copy!)
                    let dst_slice = std::slice::from_raw_parts_mut(ptr, frame_bytes as usize);
                    let src_raw = rgba_frame.as_raw();
                    for (src, dst) in src_raw.chunks_exact(4).zip(dst_slice.chunks_exact_mut(4)) {
                        dst[0] = src[2];
                        dst[1] = src[1];
                        dst[2] = src[0];
                        dst[3] = 255;
                    }
                    media_buf
                        .Unlock()
                        .map_err(|e| format!("Buffer unlock fout: {e}"))?;
                    media_buf
                        .SetCurrentLength(frame_bytes)
                        .map_err(|e| e.to_string())?;

                    let sample = MFCreateSample().map_err(|e| e.to_string())?;
                    sample.AddBuffer(&media_buf).map_err(|e| e.to_string())?;
                    sample
                        .SetSampleTime(idx as i64 * frame_duration_100ns)
                        .map_err(|e| e.to_string())?;
                    sample
                        .SetSampleDuration(frame_duration_100ns)
                        .map_err(|e| e.to_string())?;

                    writer
                        .WriteSample(stream_idx, &sample)
                        .map_err(|e| format!("WriteSample fout bij frame {idx}: {e}"))?;
                    Ok(())
                },
                |frac, txt| on_progress(frac, txt),
            )?;

            on_progress(0.98, "MP4 afronden...".to_string());
            writer
                .Finalize()
                .map_err(|e| format!("MP4 Finalize mislukt: {e}"))?;
            on_progress(1.0, format!("MP4 ({video_w}x{video_h} @ {fps}fps) voltooid!"));
            Ok(())
        })()
    };

    if let Err(e) = encode_result {
        let _ = std::fs::remove_file(&tmp_path);
        return Err(e);
    }
    crate::export::atomic_replace_file(&tmp_path, output_path)
}

#[cfg(windows)]
fn pack_u32_pair(high: u32, low: u32) -> u64 {
    ((high as u64) << 32) | (low as u64)
}

fn s_i32(val: f32, scale: f32) -> i32 {
    (val * scale).round() as i32
}

fn fill_top_rows(img: &mut RgbaImage, rows: u32, rgba: [u8; 4]) {
    let w = img.width() as usize;
    let h = rows.min(img.height()) as usize;
    let slice = &mut img.as_mut()[..w * h * 4];
    for px in slice.chunks_exact_mut(4) {
        px.copy_from_slice(&rgba);
    }
}

/// Fast row-slice memcpy for opaque images (10x faster than `imageops::overlay` alpha blending!).
fn blit_opaque_rgba(dst: &mut RgbaImage, src: &RgbaImage, ox: u32, oy: u32) {
    let dst_w = dst.width() as usize;
    let dst_h = dst.height() as usize;
    let src_w = src.width() as usize;
    let src_h = src.height() as usize;
    let ox_u = ox as usize;
    let oy_u = oy as usize;
    if ox_u >= dst_w || oy_u >= dst_h {
        return;
    }
    let copy_w = src_w.min(dst_w - ox_u);
    let copy_h = src_h.min(dst_h - oy_u);
    let dst_raw = dst.as_mut();
    let src_raw = src.as_raw();
    let row_bytes = copy_w * 4;
    for y in 0..copy_h {
        let s_off = y * src_w * 4;
        let d_off = ((oy_u + y) * dst_w + ox_u) * 4;
        dst_raw[d_off..d_off + row_bytes].copy_from_slice(&src_raw[s_off..s_off + row_bytes]);
    }
}

/// Renders the brand logo inside a studio-grade anti-aliased rounded plate with subtle shadow,
/// crisp 1px border, and Lanczos3 downscaling so every logo (light, dark, transparent, or JPEG)
/// looks intentional and sharp in the MP4 video.
fn render_logo_badge(
    logo: &PreparedBrandLogo,
    max_w: f32,
    max_h: f32,
    pad_x: f32,
    pad_y: f32,
    radius: f32,
    sc: f32,
) -> RgbaImage {
    let inner_max_w = (max_w - pad_x * 2.0).max(16.0);
    let inner_max_h = (max_h - pad_y * 2.0).max(12.0);
    let aspect = logo.image.width() as f32 / logo.image.height().max(1) as f32;
    let (dw, dh) = if inner_max_h * aspect <= inner_max_w {
        (
            (inner_max_h * aspect).round().max(1.0) as u32,
            inner_max_h.round().max(1.0) as u32,
        )
    } else {
        (
            inner_max_w.round().max(1.0) as u32,
            (inner_max_w / aspect).round().max(1.0) as u32,
        )
    };

    let resized = imageops::resize(&logo.image, dw, dh, imageops::FilterType::Lanczos3);
    let plate_w = (dw as f32 + pad_x * 2.0).round();
    let plate_h = (dh as f32 + pad_y * 2.0).round();
    let shadow_pad = (5.0 * sc).ceil().max(3.0);
    let canvas_w = (plate_w + shadow_pad * 2.0).ceil() as u32;
    let canvas_h = (plate_h + shadow_pad * 2.0 + (2.0 * sc).ceil()).ceil() as u32;

    let mut badge = RgbaImage::from_pixel(canvas_w, canvas_h, Rgba([0, 0, 0, 0]));
    let px = shadow_pad;
    let py = shadow_pad;

    // Soft two-step ambient drop shadow beneath plate
    draw_rounded_rect_filled_aa(
        &mut badge,
        px,
        py + 2.5 * sc,
        plate_w,
        plate_h,
        radius,
        Rgba([0, 0, 0, 72]),
    );
    draw_rounded_rect_filled_aa(
        &mut badge,
        px,
        py + 1.0 * sc,
        plate_w,
        plate_h,
        radius,
        Rgba([0, 0, 0, 48]),
    );

    let (plate_fill, plate_border) = if logo.needs_light_plate {
        let fill = if logo.opaque_white_bg {
            Rgba([255, 255, 255, 255])
        } else {
            Rgba([252, 252, 253, 246])
        };
        (fill, Rgba([226, 232, 240, 220]))
    } else {
        (Rgba([255, 255, 255, 20]), Rgba([255, 255, 255, 52]))
    };

    draw_rounded_rect_filled_aa(&mut badge, px, py, plate_w, plate_h, radius, plate_fill);
    draw_rounded_rect_outline_aa(
        &mut badge,
        px,
        py,
        plate_w,
        plate_h,
        radius,
        (1.2 * sc).max(1.0),
        plate_border,
    );

    let logo_x = (px + (plate_w - dw as f32) * 0.5).round() as i64;
    let logo_y = (py + (plate_h - dh as f32) * 0.5).round() as i64;
    imageops::overlay(&mut badge, &resized, logo_x, logo_y);
    badge
}

#[allow(clippy::too_many_arguments)]
fn render_step_lower_third(
    step: &Step,
    step_num: usize,
    total_steps: usize,
    step_title_word: &str,
    branding: &crate::model::BrandingConfig,
    logo_badge: Option<&RgbaImage>,
    fonts: &FontSet,
    video_w: u32,
    caption_h: u32,
    sc: f32,
) -> RgbaImage {
    let mut bar = RgbaImage::from_pixel(video_w, caption_h, Rgba([13, 16, 26, 255]));
    let [ar, ag, ab] = branding.accent_color;
    let accent_ink = contrast_ink_on_accent(branding.accent_color);
    draw_filled_rect(
        &mut bar,
        0,
        0,
        video_w as i32,
        s_i32(3.0, sc).max(2),
        Rgba([ar, ag, ab, 255]),
    );

    draw_filled_circle_aa(&mut bar, 58.0 * sc, 62.0 * sc, 27.0 * sc, Rgba([ar, ag, ab, 255]));
    let num_s = step_num.to_string();
    let nw = measure_text_width(fonts, true, 25.0 * sc, &num_s);
    draw_text_rgba(
        &mut bar,
        fonts,
        true,
        25.0 * sc,
        (58.0 * sc - nw * 0.5).round() as i32,
        s_i32(47.0, sc),
        &num_s,
        accent_ink,
    );

    let right_margin = 30.0 * sc;
    let counter = format!("{step_title_word} {step_num} / {total_steps}");
    let cw_txt = measure_text_width(fonts, true, 16.0 * sc, &counter);
    let logo_reserve = logo_badge.map_or(0.0, |b| b.width() as f32 + 20.0 * sc);
    let right_col_w = cw_txt.max(logo_reserve);

    let max_title_w = (video_w as f32 - 106.0 * sc - right_col_w - right_margin - 24.0 * sc).max(200.0 * sc);
    let fitted_title = fit_text_width(fonts, true, 25.0 * sc, &step.title, max_title_w);
    draw_text_rgba(
        &mut bar,
        fonts,
        true,
        25.0 * sc,
        s_i32(106.0, sc),
        s_i32(18.0, sc),
        &fitted_title,
        Rgba([255, 255, 255, 255]),
    );

    draw_text_rgba(
        &mut bar,
        fonts,
        true,
        16.0 * sc,
        (video_w as f32 - cw_txt - right_margin) as i32,
        s_i32(20.0, sc),
        &counter,
        Rgba([148, 163, 184, 255]),
    );

    if let Some(badge) = logo_badge {
        let bx = (video_w as i64 - badge.width() as i64 - right_margin.round() as i64).max(0);
        // Vertically center the logo badge in the lower-right slot beneath the step counter
        let slot_top = s_i32(48.0, sc);
        let slot_h = (caption_h as i32 - slot_top - s_i32(10.0, sc)).max(badge.height() as i32);
        let by = (slot_top + (slot_h - badge.height() as i32) / 2).max(0) as i64;
        imageops::overlay(&mut bar, badge, bx, by);
    }

    let body = if step.tip.trim().is_empty() {
        step.description.clone()
    } else {
        format!("{}  —  Tip: {}", step.description, step.tip.trim())
    };
    let max_desc_w = (video_w as f32 - 106.0 * sc - logo_reserve - right_margin - 24.0 * sc)
        .min(1120.0 * sc)
        .max(280.0 * sc);
    draw_wrapped_text_rgba(
        &mut bar,
        fonts,
        false,
        18.0 * sc,
        s_i32(106.0, sc),
        s_i32(55.0, sc),
        max_desc_w,
        2,
        &body,
        Rgba([203, 213, 225, 255]),
    );
    bar
}

fn render_intro_card(
    project: &Project,
    brand_logo: Option<&PreparedBrandLogo>,
    fonts: &FontSet,
    accent: Rgba<u8>,
    video_w: u32,
    video_h: u32,
) -> RgbaImage {
    let es = project.export_strings();
    let sc = video_h as f32 / 720.0;
    let mut img = RgbaImage::from_pixel(video_w, video_h, Rgba([9, 11, 18, 255]));
    let accent_ink = contrast_ink_on_accent(project.branding.accent_color);

    // Left vertical brand accent rail
    draw_filled_rect(&mut img, 0, 0, s_i32(14.0, sc), video_h as i32, accent);

    // Top aligned header row: rounded GUIDE pill on left + studio brand logo badge on right
    let pill_w = (measure_text_width(fonts, true, 17.0 * sc, es.guide_upper) + 46.0 * sc).max(152.0 * sc);
    let pill_h = 40.0 * sc;
    let pill_x = 96.0 * sc;
    let pill_y = 104.0 * sc;
    draw_rounded_rect_filled_aa(&mut img, pill_x, pill_y, pill_w, pill_h, 10.0 * sc, accent);
    draw_text_rgba(
        &mut img,
        fonts,
        true,
        17.0 * sc,
        (pill_x + 23.0 * sc).round() as i32,
        (pill_y + 11.0 * sc).round() as i32,
        es.guide_upper,
        accent_ink,
    );

    if let Some(logo) = brand_logo {
        let badge = render_logo_badge(
            logo,
            268.0 * sc,
            82.0 * sc,
            18.0 * sc,
            12.0 * sc,
            14.0 * sc,
            sc,
        );
        let lx = (video_w as i64 - badge.width() as i64 - s_i32(80.0, sc) as i64).max(0);
        // Align badge center cleanly with the top pill header row
        let header_cy = pill_y + pill_h * 0.5;
        let ly = (header_cy - badge.height() as f32 * 0.5)
            .round()
            .max(36.0 * sc) as i64;
        imageops::overlay(&mut img, &badge, lx, ly);
    }

    draw_wrapped_text_rgba(
        &mut img,
        fonts,
        true,
        52.0 * sc,
        s_i32(96.0, sc),
        s_i32(214.0, sc),
        1060.0 * sc,
        2,
        &project.title,
        Rgba([255, 255, 255, 255]),
    );

    draw_wrapped_text_rgba(
        &mut img,
        fonts,
        false,
        24.0 * sc,
        s_i32(96.0, sc),
        s_i32(360.0, sc),
        980.0 * sc,
        2,
        &project.subtitle,
        Rgba([148, 163, 184, 255]),
    );

    draw_wrapped_text_rgba(
        &mut img,
        fonts,
        false,
        20.0 * sc,
        s_i32(96.0, sc),
        s_i32(442.0, sc),
        960.0 * sc,
        3,
        &project.introduction,
        Rgba([203, 213, 225, 255]),
    );

    // Subtle studio divider above footer metadata
    draw_filled_rect(
        &mut img,
        s_i32(96.0, sc),
        s_i32(604.0, sc),
        video_w as i32 - s_i32(180.0, sc),
        s_i32(1.5, sc).max(1),
        Rgba([30, 41, 59, 255]),
    );

    let brand_lbl = project.branding.company_name.trim();
    let step_word = if project.steps.len() == 1 {
        es.step_lower
    } else {
        es.steps_lower
    };
    let meta = if brand_lbl.is_empty() {
        format!("{} {step_word}", project.steps.len())
    } else {
        format!("{brand_lbl}  •  {} {step_word}", project.steps.len())
    };
    draw_text_rgba(
        &mut img,
        fonts,
        false,
        18.0 * sc,
        s_i32(96.0, sc),
        s_i32(628.0, sc),
        &meta,
        Rgba([148, 163, 184, 255]),
    );

    img
}

fn render_outro_card(
    project: &Project,
    brand_logo: Option<&PreparedBrandLogo>,
    fonts: &FontSet,
    accent: Rgba<u8>,
    video_w: u32,
    video_h: u32,
) -> RgbaImage {
    let sc = video_h as f32 / 720.0;
    let mut img = RgbaImage::from_pixel(video_w, video_h, Rgba([9, 11, 18, 255]));
    draw_filled_rect(&mut img, 0, 0, video_w as i32, s_i32(10.0, sc), accent);

    let cx = video_w as f32 * 0.5;
    let shift_up = if brand_logo.is_some() { 36.0 * sc } else { 0.0 };

    draw_filled_circle_aa(&mut img, cx, 236.0 * sc - shift_up, 48.0 * sc, Rgba([5, 150, 105, 255]));
    let ok_w = measure_text_width(fonts, true, 38.0 * sc, "OK");
    draw_text_rgba(
        &mut img,
        fonts,
        true,
        38.0 * sc,
        (cx - ok_w * 0.5).round() as i32,
        (215.0 * sc - shift_up).round() as i32,
        "OK",
        Rgba([255, 255, 255, 255]),
    );

    let es = project.export_strings();
    let title = es.outro_title;
    let tw = measure_text_width(fonts, true, 44.0 * sc, title);
    draw_text_rgba(
        &mut img,
        fonts,
        true,
        44.0 * sc,
        ((video_w as f32 - tw) * 0.5) as i32,
        (322.0 * sc - shift_up).round() as i32,
        title,
        Rgba([255, 255, 255, 255]),
    );

    let sub = es.outro_subtitle(project.steps.len(), &project.title, true);
    let max_sub_w = (video_w as f32 - 180.0 * sc).max(240.0 * sc);
    let sw = measure_text_width(fonts, false, 22.0 * sc, &sub);
    if sw <= max_sub_w {
        draw_text_rgba(
            &mut img,
            fonts,
            false,
            22.0 * sc,
            ((video_w as f32 - sw) * 0.5) as i32,
            (396.0 * sc - shift_up).round() as i32,
            &sub,
            Rgba([203, 213, 225, 255]),
        );
    } else {
        draw_wrapped_text_rgba(
            &mut img,
            fonts,
            false,
            22.0 * sc,
            s_i32(90.0, sc),
            (390.0 * sc - shift_up).round() as i32,
            max_sub_w,
            2,
            &sub,
            Rgba([203, 213, 225, 255]),
        );
    }

    // Centered branded sign-off lockup (logo badge + company name)
    let brand_lbl = project.branding.company_name.trim();
    if let Some(logo) = brand_logo {
        let badge = render_logo_badge(
            logo,
            220.0 * sc,
            66.0 * sc,
            16.0 * sc,
            10.0 * sc,
            12.0 * sc,
            sc,
        );
        let bx = ((video_w as f32 - badge.width() as f32) * 0.5).round().max(0.0) as i64;
        let by = s_i32(512.0, sc) as i64;
        imageops::overlay(&mut img, &badge, bx, by);
        if !brand_lbl.is_empty() {
            let fw = measure_text_width(fonts, false, 17.0 * sc, brand_lbl);
            draw_text_rgba(
                &mut img,
                fonts,
                false,
                17.0 * sc,
                ((video_w as f32 - fw) * 0.5) as i32,
                by as i32 + badge.height() as i32 + s_i32(12.0, sc),
                brand_lbl,
                Rgba([148, 163, 184, 255]),
            );
        }
    } else if !brand_lbl.is_empty() {
        let fw = measure_text_width(fonts, false, 18.0 * sc, brand_lbl);
        draw_text_rgba(
            &mut img,
            fonts,
            false,
            18.0 * sc,
            ((video_w as f32 - fw) * 0.5) as i32,
            s_i32(616.0, sc),
            brand_lbl,
            Rgba([148, 163, 184, 255]),
        );
    }

    img
}

fn build_zoomed_stage(
    src: &RgbaImage,
    step: &Step,
    ease: f32,
    video_w: u32,
    stage_h: u32,
    filter: imageops::FilterType,
) -> (RgbaImage, Option<(f32, f32)>, Option<(f32, f32)>, Option<NormRect>, u32, u32) {
    let orig_w = src.width().max(1);
    let orig_h = src.height().max(1);
    let target_crop = compute_crop_box(step, orig_w, orig_h);

    let cx = (target_crop.x as f32 * ease)
        .round()
        .clamp(0.0, orig_w.saturating_sub(1) as f32) as u32;
    let cy = (target_crop.y as f32 * ease)
        .round()
        .clamp(0.0, orig_h.saturating_sub(1) as f32) as u32;
    let max_cw = orig_w.saturating_sub(cx).max(1) as f32;
    let max_ch = orig_h.saturating_sub(cy).max(1) as f32;
    let min_cw = 120.0_f32.min(max_cw);
    let min_ch = 90.0_f32.min(max_ch);
    let cw = (orig_w as f32 + (target_crop.w as f32 - orig_w as f32) * ease)
        .round()
        .clamp(min_cw, max_cw) as u32;
    let ch = (orig_h as f32 + (target_crop.h as f32 - orig_h as f32) * ease)
        .round()
        .clamp(min_ch, max_ch) as u32;

    let cur_crop = crate::render::CropBox {
        x: cx,
        y: cy,
        w: cw,
        h: ch,
    };

    let cropped =
        imageops::crop_imm(src, cur_crop.x, cur_crop.y, cur_crop.w, cur_crop.h).to_image();

    let img_aspect = cropped.width() as f32 / cropped.height().max(1) as f32;
    let stage_aspect = video_w as f32 / stage_h.max(1) as f32;
    let (dw, dh) = if img_aspect > stage_aspect {
        (
            video_w,
            ((video_w as f32) / img_aspect).round().clamp(1.0, stage_h.max(1) as f32) as u32,
        )
    } else {
        (
            ((stage_h as f32) * img_aspect).round().clamp(1.0, video_w.max(1) as f32) as u32,
            stage_h.max(1),
        )
    };

    let resized = imageops::resize(&cropped, dw.clamp(1, video_w.max(1)), dh.clamp(1, stage_h.max(1)), filter);
    let mapped_click = step
        .click_pos
        .map(|(nx, ny)| cur_crop.map_point(nx, ny, orig_w, orig_h));
    let mapped_drag_to = step
        .drag_to_pos
        .map(|(nx, ny)| cur_crop.map_point(nx, ny, orig_w, orig_h));
    let mapped_elem = step
        .ui_info
        .element_rect
        .and_then(|r| cur_crop.map_rect(r, orig_w, orig_h));
    let ox = video_w.saturating_sub(resized.width()) / 2;
    let oy = stage_h.saturating_sub(resized.height()) / 2;
    (resized, mapped_click, mapped_drag_to, mapped_elem, ox, oy)
}

fn fit_text_width(fonts: &FontSet, bold: bool, size: f32, text: &str, max_w: f32) -> String {
    if measure_text_width(fonts, bold, size, text) <= max_w {
        return text.to_string();
    }
    let chars: Vec<char> = text.chars().collect();
    let mut lo = 0usize;
    let mut hi = chars.len();
    while lo < hi {
        let mid = (lo + hi).div_ceil(2);
        let mut cand: String = chars[..mid].iter().collect();
        cand.push('…');
        if measure_text_width(fonts, bold, size, &cand) <= max_w {
            lo = mid;
        } else {
            hi = mid - 1;
        }
    }
    let mut out: String = chars[..lo].iter().collect();
    let trimmed = out.trim_end().to_string();
    out = trimmed;
    out.push('…');
    out
}

fn ease_out_cubic(t: f32) -> f32 {
    let inv = 1.0 - t.clamp(0.0, 1.0);
    1.0 - inv * inv * inv
}

fn apply_fade_in_place(img: &mut RgbaImage, factor: f32) {
    if factor >= 0.995 {
        return;
    }
    let scale = (factor.clamp(0.0, 1.0) * 256.0).round() as u32;
    for px in img.as_mut().chunks_exact_mut(4) {
        px[0] = ((px[0] as u32 * scale) >> 8) as u8;
        px[1] = ((px[1] as u32 * scale) >> 8) as u8;
        px[2] = ((px[2] as u32 * scale) >> 8) as u8;
    }
}

fn apply_fade_into(src: &RgbaImage, dst: &mut RgbaImage, factor: f32) {
    let scale = (factor.clamp(0.0, 1.0) * 256.0).round() as u32;
    for (s, d) in src.as_raw().chunks_exact(4).zip(dst.as_mut().chunks_exact_mut(4)) {
        d[0] = ((s[0] as u32 * scale) >> 8) as u8;
        d[1] = ((s[1] as u32 * scale) >> 8) as u8;
        d[2] = ((s[2] as u32 * scale) >> 8) as u8;
        d[3] = 255;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{CropMode, StepKind};

    #[test]
    fn build_zoomed_stage_handles_tiny_screenshots() {
        let tiny = RgbaImage::from_pixel(64, 48, Rgba([20, 30, 40, 255]));
        let mut step = Step::new_manual("Klein scherm", "Uitleg");
        step.kind = StepKind::LeftClick;
        step.crop_mode = CropMode::SmartZoom;
        step.click_pos = Some((0.95, 0.95));
        step.zoom_level = 2.0;

        let (img, _, _, _, _, _) =
            build_zoomed_stage(&tiny, &step, 1.0, 1280, 588, imageops::FilterType::Triangle);
        assert!(img.width() >= 1 && img.height() >= 1);
    }

    #[test]
    fn brand_logo_analyzer_chooses_right_plate_and_trims_margins() {
        use crate::export::analyze_brand_logo;
        // Dark wordmark on transparent canvas with generous empty margin -> light plate & trimmed!
        let mut dark_trans = RgbaImage::from_pixel(200, 100, Rgba([0, 0, 0, 0]));
        draw_filled_rect(&mut dark_trans, 40, 25, 120, 50, Rgba([20, 24, 34, 255]));
        let p_dark = analyze_brand_logo(dark_trans);
        assert!(p_dark.needs_light_plate);
        assert!(!p_dark.opaque_white_bg);
        assert_eq!(p_dark.image.dimensions(), (120, 50));

        // Pure white mark on transparent canvas -> dark frosted glass plate!
        let mut white_trans = RgbaImage::from_pixel(160, 80, Rgba([0, 0, 0, 0]));
        draw_filled_rect(&mut white_trans, 20, 15, 120, 50, Rgba([255, 255, 255, 255]));
        let p_white = analyze_brand_logo(white_trans);
        assert!(!p_white.needs_light_plate);
        assert!(p_white.needs_dark_plate_on_light);

        // Opaque white JPEG-style logo -> pure white seamless plate!
        let mut jpg_logo = RgbaImage::from_pixel(180, 90, Rgba([255, 255, 255, 255]));
        draw_filled_rect(&mut jpg_logo, 30, 20, 120, 50, Rgba([43, 89, 240, 255]));
        let p_jpg = analyze_brand_logo(jpg_logo);
        assert!(p_jpg.needs_light_plate);
        assert!(p_jpg.opaque_white_bg);
        assert_eq!(p_jpg.image.dimensions(), (120, 50));

        let badge = render_logo_badge(&p_dark, 240.0, 72.0, 16.0, 10.0, 12.0, 1.5);
        assert!(badge.width() > 40 && badge.height() > 24);
    }
}
