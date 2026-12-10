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
    let high_quality = quality.high_quality_filter();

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
    let mut zoom_scratch = SubpixelZoomScratch::default();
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
        let mut initial_bg: Option<ZoomedStageFrame> = None;
        let mut settled_bg: Option<ZoomedStageFrame> = None;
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

        // Keep fade-in brief and finish it BEFORE zoom starts so H.264 never has to encode
        // a full-screen luminance ramp AND peak zoom motion on the exact same frames!
        let fade_frames = ((fps as f32 * 0.18).round() as usize).min(n_frames / 4);
        let zoom_start_frame = fade_frames;
        let zoom_span_frames = ((n_frames as f32 * 0.42).round() as usize)
            .max(((fps as f32 * 0.75).round() as usize).min(n_frames.saturating_sub(zoom_start_frame + 1)))
            .max(1);
        let zoom_end_frame = (zoom_start_frame + zoom_span_frames).min(n_frames.saturating_sub(1));

        for f in 0..n_frames {
            let progress_in_step = f as f32 / (n_frames.max(1) as f32);
            let overall_progress =
                (s_idx as f32 + progress_in_step) / project.steps.len().max(1) as f32;

            // Clear stage area to dark backdrop
            fill_top_rows(&mut canvas, stage_h, [9, 11, 18, 255]);

            if let Some(src) = src_ref {
                let ripple_phase = (progress_in_step * 2.4).fract();
                let zoom_settled = !has_zoom_anim || f >= zoom_end_frame;
                let zoom_not_started = has_zoom_anim && f < zoom_start_frame;

                let (mapped_click, mapped_drag_to, mapped_highlights, ox, oy) = if zoom_settled {
                    if settled_bg.is_none() {
                        settled_bg = Some(build_zoomed_stage(
                            src,
                            step,
                            1.0,
                            video_w,
                            stage_h,
                            high_quality,
                            &mut zoom_scratch,
                        ));
                    }
                    let (cached_img, mc, md, mh, cox, coy) = settled_bg.as_ref().unwrap();
                    if stage_scratch.dimensions() != cached_img.dimensions() {
                        stage_scratch = cached_img.clone();
                    } else {
                        stage_scratch.as_mut().copy_from_slice(cached_img.as_raw());
                    }
                    (*mc, *md, mh.clone(), *cox, *coy)
                } else if zoom_not_started {
                    if initial_bg.is_none() {
                        initial_bg = Some(build_zoomed_stage(
                            src,
                            step,
                            0.0,
                            video_w,
                            stage_h,
                            high_quality,
                            &mut zoom_scratch,
                        ));
                    }
                    let (cached_img, mc, md, mh, cox, coy) = initial_bg.as_ref().unwrap();
                    if stage_scratch.dimensions() != cached_img.dimensions() {
                        stage_scratch = cached_img.clone();
                    } else {
                        stage_scratch.as_mut().copy_from_slice(cached_img.as_raw());
                    }
                    (*mc, *md, mh.clone(), *cox, *coy)
                } else {
                    let zoom_t = ((f - zoom_start_frame) as f32
                        / (zoom_end_frame.saturating_sub(zoom_start_frame).max(1) as f32))
                        .clamp(0.0, 1.0);
                    let ease = ease_in_out_cubic(zoom_t);
                    let (built_img, mc, md, mh, cox, coy) = build_zoomed_stage(
                        src,
                        step,
                        ease,
                        video_w,
                        stage_h,
                        high_quality,
                        &mut zoom_scratch,
                    );
                    stage_scratch = built_img;
                    (mc, md, mh, cox, coy)
                };

                draw_step_annotations(
                    &mut stage_scratch,
                    step,
                    step_num,
                    mapped_click,
                    mapped_drag_to,
                    &mapped_highlights,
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
        eAVEncCommonRateControlMode_PeakConstrainedVBR, eAVEncCommonRateControlMode_Quality,
        eAVEncH264VProfile_High, eAVEncH264VProfile_Main, IMFAttributes, MFCreateAttributes,
        MFCreateMediaType, MFCreateMemoryBuffer, MFCreateSample, MFCreateSinkWriterFromURL,
        MFMediaType_Video, MFShutdown, MFStartup, MFVideoFormat_H264, MFVideoFormat_RGB32,
        MFVideoInterlace_Progressive, CODECAPI_AVEncCommonBufferSize,
        CODECAPI_AVEncCommonMaxBitRate, CODECAPI_AVEncCommonQuality,
        CODECAPI_AVEncCommonQualityVsSpeed, CODECAPI_AVEncCommonRateControlMode,
        CODECAPI_AVEncMPVGOPSize, MFSTARTUP_NOSOCKET, MF_MT_AVG_BITRATE, MF_MT_DEFAULT_STRIDE,
        MF_MT_FRAME_RATE, MF_MT_FRAME_SIZE, MF_MT_INTERLACE_MODE, MF_MT_MAJOR_TYPE,
        MF_MT_MPEG2_PROFILE, MF_MT_PIXEL_ASPECT_RATIO, MF_MT_SUBTYPE, MF_VERSION,
    };
    use windows::Win32::System::Com::{CoInitializeEx, COINIT_APARTMENTTHREADED};

    let (video_w, video_h) = quality.resolution();
    let fps = quality.fps();
    let bitrate = quality.bitrate();
    let vbr_quality = quality.vbr_quality();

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

            // Prefer H.264 High Profile (CABAC + 8x8 adaptive DCT) for razor-sharp UI screenshots
            // and clean motion prediction during zooms; fall back to Main / default if rejected.
            let build_out_type = |profile: Option<u32>| -> Result<_, String> {
                let ot = MFCreateMediaType().map_err(|e| e.to_string())?;
                ot.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)
                    .map_err(|e| e.to_string())?;
                ot.SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_H264)
                    .map_err(|e| e.to_string())?;
                ot.SetUINT32(&MF_MT_AVG_BITRATE, bitrate)
                    .map_err(|e| e.to_string())?;
                ot.SetUINT32(&MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive.0 as u32)
                    .map_err(|e| e.to_string())?;
                ot.SetUINT64(&MF_MT_FRAME_SIZE, pack_u32_pair(video_w, video_h))
                    .map_err(|e| e.to_string())?;
                ot.SetUINT64(&MF_MT_FRAME_RATE, pack_u32_pair(fps, 1))
                    .map_err(|e| e.to_string())?;
                ot.SetUINT64(&MF_MT_PIXEL_ASPECT_RATIO, pack_u32_pair(1, 1))
                    .map_err(|e| e.to_string())?;
                if let Some(p) = profile {
                    let _ = ot.SetUINT32(&MF_MT_MPEG2_PROFILE, p);
                }
                Ok(ot)
            };

            let out_high = build_out_type(Some(eAVEncH264VProfile_High.0 as u32))?;
            let stream_idx = match writer.AddStream(&out_high) {
                Ok(idx) => idx,
                Err(_) => {
                    let out_main = build_out_type(Some(eAVEncH264VProfile_Main.0 as u32))?;
                    match writer.AddStream(&out_main) {
                        Ok(idx) => idx,
                        Err(_) => {
                            let out_default = build_out_type(None)?;
                            writer
                                .AddStream(&out_default)
                                .map_err(|e| format!("H.264 stream toevoegen mislukt: {e}"))?
                        }
                    }
                }
            };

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

            // Configure H.264 rate control to Quality-based VBR (constant visual quality) instead of
            // Media Foundation's default tight-VBV 1-pass CBR, which starves bitrate and macroblocks
            // whenever a full-screen zoom animates every pixel simultaneously!
            let make_attrs = |cap: u32| -> Option<IMFAttributes> {
                let mut attrs: Option<IMFAttributes> = None;
                MFCreateAttributes(&mut attrs, cap).ok()?;
                attrs
            };
            let gop_frames = fps.saturating_mul(2).max(30);

            let enc_quality_full = make_attrs(4).map(|a| {
                let _ = a.SetUINT32(
                    &CODECAPI_AVEncCommonRateControlMode,
                    eAVEncCommonRateControlMode_Quality.0 as u32,
                );
                let _ = a.SetUINT32(&CODECAPI_AVEncCommonQuality, vbr_quality);
                let _ = a.SetUINT32(&CODECAPI_AVEncCommonQualityVsSpeed, 75);
                let _ = a.SetUINT32(&CODECAPI_AVEncMPVGOPSize, gop_frames);
                a
            });
            let enc_quality_min = make_attrs(2).map(|a| {
                let _ = a.SetUINT32(
                    &CODECAPI_AVEncCommonRateControlMode,
                    eAVEncCommonRateControlMode_Quality.0 as u32,
                );
                let _ = a.SetUINT32(&CODECAPI_AVEncCommonQuality, vbr_quality);
                a
            });
            let enc_peak_vbr = make_attrs(4).map(|a| {
                let _ = a.SetUINT32(
                    &CODECAPI_AVEncCommonRateControlMode,
                    eAVEncCommonRateControlMode_PeakConstrainedVBR.0 as u32,
                );
                let _ = a.SetUINT32(&CODECAPI_AVEncCommonMaxBitRate, bitrate.saturating_mul(3));
                let _ = a.SetUINT32(
                    &CODECAPI_AVEncCommonBufferSize,
                    (bitrate / 2).max(2_000_000),
                );
                let _ = a.SetUINT32(&CODECAPI_AVEncMPVGOPSize, gop_frames);
                a
            });

            let set_input_ok = enc_quality_full
                .as_ref()
                .is_some_and(|a| writer.SetInputMediaType(stream_idx, &in_type, a).is_ok())
                || enc_quality_min
                    .as_ref()
                    .is_some_and(|a| writer.SetInputMediaType(stream_idx, &in_type, a).is_ok())
                || enc_peak_vbr
                    .as_ref()
                    .is_some_and(|a| writer.SetInputMediaType(stream_idx, &in_type, a).is_ok());

            if !set_input_ok {
                writer
                    .SetInputMediaType(stream_idx, &in_type, None)
                    .map_err(|e| format!("RGB32 input type instellen mislukt: {e}"))?;
            }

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

type ZoomedStageFrame = (
    RgbaImage,
    Option<(f32, f32)>,
    Option<(f32, f32)>,
    Vec<NormRect>,
    u32,
    u32,
);

/// Reusable scratch storage for the continuous sub-pixel floating-point zoom resampler.
#[derive(Default)]
struct SubpixelZoomScratch {
    horiz_rgb: Vec<[f32; 3]>,
    x_spans: Vec<(usize, usize)>,
    x_taps: Vec<(usize, f32)>,
    y_spans: Vec<(usize, usize)>,
    y_taps: Vec<(usize, f32)>,
}

#[inline]
fn catmull_rom_weight(x: f32) -> f32 {
    let ax = x.abs();
    if ax < 1.0 {
        (1.5 * ax - 2.5) * ax * ax + 1.0
    } else if ax < 2.0 {
        ((-0.5 * ax + 2.5) * ax - 4.0) * ax + 2.0
    } else {
        0.0
    }
}

#[inline]
fn triangle_weight(x: f32) -> f32 {
    (1.0 - x.abs()).max(0.0)
}

/// Builds a normalized 1D separable filter table mapping `dst_len` output pixels continuously
/// across the floating-point source interval `[src_start, src_start + src_span]`.
fn build_filter_table(
    src_len: u32,
    src_start: f32,
    src_span: f32,
    dst_len: u32,
    catmull_rom: bool,
    spans_out: &mut Vec<(usize, usize)>,
    taps_out: &mut Vec<(usize, f32)>,
) -> (usize, usize) {
    spans_out.clear();
    taps_out.clear();
    let max_idx = src_len.saturating_sub(1) as i32;
    let ratio = (src_span / dst_len.max(1) as f32).max(1e-5);
    let filter_scale = ratio.max(1.0);
    let inv_scale = 1.0 / filter_scale;
    let radius = if catmull_rom { 2.0 } else { 1.0 } * filter_scale;

    let mut min_src = usize::MAX;
    let mut max_src = 0usize;

    for i in 0..dst_len {
        let center = src_start + (i as f32 + 0.5) * ratio - 0.5;
        let left = (center - radius).floor() as i32;
        let right = (center + radius).ceil() as i32;
        let tap_start = taps_out.len();
        let mut weight_sum = 0.0_f32;

        for s in left..=right {
            let u = (s as f32 - center) * inv_scale;
            let w = if catmull_rom {
                catmull_rom_weight(u)
            } else {
                triangle_weight(u)
            };
            if w.abs() < 1e-6 {
                continue;
            }
            let clamped = s.clamp(0, max_idx) as usize;
            min_src = min_src.min(clamped);
            max_src = max_src.max(clamped);
            taps_out.push((clamped, w));
            weight_sum += w;
        }

        if taps_out.len() == tap_start || weight_sum.abs() < 1e-6 {
            taps_out.truncate(tap_start);
            let nearest = center.round().clamp(0.0, max_idx as f32) as usize;
            min_src = min_src.min(nearest);
            max_src = max_src.max(nearest);
            taps_out.push((nearest, 1.0));
            weight_sum = 1.0;
        }

        let inv_sum = 1.0 / weight_sum;
        for tap in &mut taps_out[tap_start..] {
            tap.1 *= inv_sum;
        }
        spans_out.push((tap_start, taps_out.len()));
    }

    if min_src > max_src {
        (0, 0)
    } else {
        (min_src, max_src)
    }
}

/// Resamples a continuous floating-point viewport `[fx..fx+fw, fy..fy+fh]` directly into `(dw, dh)`
/// using a 2-pass separable scaled Catmull-Rom / Triangle filter.
/// Eliminates integer crop-box snapping and 1px frame-to-frame shimmer during zoom animations,
/// producing dramatically cleaner motion vectors and steady bitrate in H.264!
fn resample_subpixel_region(
    src: &RgbaImage,
    fx: f32,
    fy: f32,
    fw: f32,
    fh: f32,
    dw: u32,
    dh: u32,
    high_quality: bool,
    scratch: &mut SubpixelZoomScratch,
) -> RgbaImage {
    let src_w = src.width().max(1);
    let src_h = src.height().max(1);
    let dw = dw.max(1);
    let dh = dh.max(1);

    let _ = build_filter_table(
        src_w,
        fx,
        fw,
        dw,
        high_quality,
        &mut scratch.x_spans,
        &mut scratch.x_taps,
    );
    let (y_min, y_max) = build_filter_table(
        src_h,
        fy,
        fh,
        dh,
        high_quality,
        &mut scratch.y_spans,
        &mut scratch.y_taps,
    );

    let needed_rows = (y_max - y_min + 1).max(1);
    let dw_u = dw as usize;
    let src_stride = src_w as usize * 4;
    let src_raw = src.as_raw();

    scratch.horiz_rgb.resize(needed_rows * dw_u, [0.0; 3]);

    // Pass 1: Horizontal filter across ONLY the active source rows [y_min..=y_max]
    for (row_idx, sy) in (y_min..=y_max).enumerate() {
        let row_off = sy * src_stride;
        let dst_row = &mut scratch.horiz_rgb[row_idx * dw_u..(row_idx + 1) * dw_u];
        for (dx, &(t0, t1)) in scratch.x_spans.iter().enumerate() {
            let mut r = 0.0_f32;
            let mut g = 0.0_f32;
            let mut b = 0.0_f32;
            for &(sx, w) in &scratch.x_taps[t0..t1] {
                let p = row_off + sx * 4;
                r += src_raw[p] as f32 * w;
                g += src_raw[p + 1] as f32 * w;
                b += src_raw[p + 2] as f32 * w;
            }
            dst_row[dx] = [r, g, b];
        }
    }

    // Pass 2: Vertical filter into final opaque RGBA output image
    let mut out = vec![0u8; dw_u * dh as usize * 4];
    for (dy, &(t0, t1)) in scratch.y_spans.iter().enumerate() {
        let out_row = &mut out[dy * dw_u * 4..(dy + 1) * dw_u * 4];
        for dx in 0..dw_u {
            let mut r = 0.0_f32;
            let mut g = 0.0_f32;
            let mut b = 0.0_f32;
            for &(sy, w) in &scratch.y_taps[t0..t1] {
                let px = scratch.horiz_rgb[(sy - y_min) * dw_u + dx];
                r += px[0] * w;
                g += px[1] * w;
                b += px[2] * w;
            }
            let o = dx * 4;
            out_row[o] = r.clamp(0.0, 255.0).round() as u8;
            out_row[o + 1] = g.clamp(0.0, 255.0).round() as u8;
            out_row[o + 2] = b.clamp(0.0, 255.0).round() as u8;
            out_row[o + 3] = 255;
        }
    }

    RgbaImage::from_raw(dw, dh, out).unwrap_or_else(|| RgbaImage::new(dw, dh))
}

fn map_point_float(
    nx: f32,
    ny: f32,
    orig_w: f32,
    orig_h: f32,
    fx: f32,
    fy: f32,
    fw: f32,
    fh: f32,
) -> (f32, f32) {
    let px = nx * orig_w;
    let py = ny * orig_h;
    (
        ((px - fx) / fw.max(1.0)).clamp(0.0, 1.0),
        ((py - fy) / fh.max(1.0)).clamp(0.0, 1.0),
    )
}

fn map_rect_float(
    r: NormRect,
    orig_w: f32,
    orig_h: f32,
    fx: f32,
    fy: f32,
    fw: f32,
    fh: f32,
) -> Option<NormRect> {
    let x1 = ((r.x * orig_w - fx) / fw.max(1.0)).clamp(0.0, 1.0);
    let y1 = ((r.y * orig_h - fy) / fh.max(1.0)).clamp(0.0, 1.0);
    let x2 = (((r.x + r.w) * orig_w - fx) / fw.max(1.0)).clamp(0.0, 1.0);
    let y2 = (((r.y + r.h) * orig_h - fy) / fh.max(1.0)).clamp(0.0, 1.0);
    let rw = x2 - x1;
    let rh = y2 - y1;
    if rw < 0.005 || rh < 0.005 {
        None
    } else {
        Some(NormRect::new(x1, y1, rw, rh))
    }
}

fn build_zoomed_stage(
    src: &RgbaImage,
    step: &Step,
    ease: f32,
    video_w: u32,
    stage_h: u32,
    high_quality: bool,
    scratch: &mut SubpixelZoomScratch,
) -> ZoomedStageFrame {
    let orig_w = src.width().max(1);
    let orig_h = src.height().max(1);
    let orig_wf = orig_w as f32;
    let orig_hf = orig_h as f32;
    let target_crop = compute_crop_box(step, orig_w, orig_h);
    let t = ease.clamp(0.0, 1.0);

    let fx = (target_crop.x as f32 * t).clamp(0.0, (orig_wf - 1.0).max(0.0));
    let fy = (target_crop.y as f32 * t).clamp(0.0, (orig_hf - 1.0).max(0.0));
    let max_fw = (orig_wf - fx).max(1.0);
    let max_fh = (orig_hf - fy).max(1.0);
    let min_fw = 120.0_f32.min(max_fw);
    let min_fh = 90.0_f32.min(max_fh);
    let fw = (orig_wf + (target_crop.w as f32 - orig_wf) * t).clamp(min_fw, max_fw);
    let fh = (orig_hf + (target_crop.h as f32 - orig_hf) * t).clamp(min_fh, max_fh);

    let img_aspect = fw / fh.max(1.0);
    let stage_aspect = video_w as f32 / stage_h.max(1) as f32;
    let (dw, dh) = if img_aspect > stage_aspect {
        (
            video_w.max(1),
            ((video_w as f32) / img_aspect)
                .round()
                .clamp(1.0, stage_h.max(1) as f32) as u32,
        )
    } else {
        (
            ((stage_h as f32) * img_aspect)
                .round()
                .clamp(1.0, video_w.max(1) as f32) as u32,
            stage_h.max(1),
        )
    };

    let resized = resample_subpixel_region(
        src,
        fx,
        fy,
        fw,
        fh,
        dw.clamp(1, video_w.max(1)),
        dh.clamp(1, stage_h.max(1)),
        high_quality,
        scratch,
    );
    let mapped_click = step
        .click_pos
        .map(|(nx, ny)| map_point_float(nx, ny, orig_wf, orig_hf, fx, fy, fw, fh));
    let mapped_drag_to = step
        .drag_to_pos
        .map(|(nx, ny)| map_point_float(nx, ny, orig_wf, orig_hf, fx, fy, fw, fh));
    let mapped_highlights: Vec<NormRect> = step
        .effective_highlight_rects()
        .into_iter()
        .filter_map(|r| map_rect_float(r, orig_wf, orig_hf, fx, fy, fw, fh))
        .collect();
    let ox = video_w.saturating_sub(resized.width()) / 2;
    let oy = stage_h.saturating_sub(resized.height()) / 2;
    (resized, mapped_click, mapped_drag_to, mapped_highlights, ox, oy)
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

fn ease_in_out_cubic(t: f32) -> f32 {
    let x = t.clamp(0.0, 1.0);
    if x < 0.5 {
        4.0 * x * x * x
    } else {
        1.0 - (-2.0 * x + 2.0).powi(3) * 0.5
    }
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

        let mut scratch = SubpixelZoomScratch::default();
        let (img, _, _, _, _, _) =
            build_zoomed_stage(&tiny, &step, 1.0, 1280, 588, false, &mut scratch);
        assert!(img.width() >= 1 && img.height() >= 1);
    }

    #[test]
    fn subpixel_zoom_maintains_constant_dimensions_and_smooth_coordinates() {
        let src = RgbaImage::from_pixel(1920, 1080, Rgba([24, 34, 52, 255]));
        let mut step = Step::new_manual("Zoom test", "Uitleg");
        step.kind = StepKind::LeftClick;
        step.crop_mode = CropMode::SmartZoom;
        step.click_pos = Some((0.72, 0.64));
        step.zoom_level = 2.0;

        let mut scratch = SubpixelZoomScratch::default();
        let mut expected_dims = None;
        let mut expected_origin = None;
        for i in 0..=20 {
            let ease = ease_in_out_cubic(i as f32 / 20.0);
            let (img, mapped_click, _, _, ox, oy) =
                build_zoomed_stage(&src, &step, ease, 1920, 882, true, &mut scratch);
            if let Some(dims) = expected_dims {
                // Zero 1px frame-size or placement jitter across the entire zoom curve!
                assert_eq!(img.dimensions(), dims);
                assert_eq!((ox, oy), expected_origin.unwrap());
            } else {
                expected_dims = Some(img.dimensions());
                expected_origin = Some((ox, oy));
            }
            let (cx, cy) = mapped_click.expect("mapped click");
            assert!((0.0..=1.0).contains(&cx) && (0.0..=1.0).contains(&cy));
        }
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
