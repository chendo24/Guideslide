use crate::model::{BrandingConfig, CropMode, NormRect, Step};
use fontdue::{Font, FontSettings};
use image::{imageops, Rgba, RgbaImage};
use std::fs;
use std::path::Path;
use std::sync::OnceLock;

pub struct FontSet {
    pub regular: Option<Font>,
    pub bold: Option<Font>,
    pub fallback: Option<Font>,
    /// Lazy-loaded CJK/Indic fallback fonts (~50 MB): only read from disk if a rendered string
    /// actually contains characters missing from `regular`, `bold`, and `fallback`!
    extra_fallbacks: OnceLock<Vec<Font>>,
}

static GLOBAL_FONT_SET: OnceLock<FontSet> = OnceLock::new();

impl FontSet {
    /// Returns a process-wide cached `FontSet` (avoids re-reading TTFs on every export).
    pub fn global() -> &'static Self {
        GLOBAL_FONT_SET.get_or_init(Self::load)
    }

    pub fn load() -> Self {
        let (reg_paths, bold_paths, fb_paths): (&[&str], &[&str], &[&str]) = (
            &[
                r"C:\Windows\Fonts\segoeui.ttf",
                r"C:\Windows\Fonts\arial.ttf",
                r"C:\Windows\Fonts\calibri.ttf",
                r"C:\Windows\Fonts\tahoma.ttf",
            ],
            &[
                r"C:\Windows\Fonts\segoeuib.ttf",
                r"C:\Windows\Fonts\arialbd.ttf",
                r"C:\Windows\Fonts\calibrib.ttf",
                r"C:\Windows\Fonts\tahomabd.ttf",
            ],
            &[
                r"C:\Windows\Fonts\seguisym.ttf",
                r"C:\Windows\Fonts\cambria.ttc",
                r"C:\Windows\Fonts\arial.ttf",
            ],
        );

        let regular = load_first_font(reg_paths);
        let bold = load_first_font(bold_paths).or_else(|| load_first_font(reg_paths));
        let fallback = load_first_font(fb_paths);
        Self {
            regular,
            bold,
            fallback,
            extra_fallbacks: OnceLock::new(),
        }
    }

    fn extra_fallbacks(&self) -> &[Font] {
        self.extra_fallbacks.get_or_init(|| {
            let extra_paths: &[&str] = &[
                r"C:\Windows\Fonts\msyh.ttc",
                r"C:\Windows\Fonts\meiryo.ttc",
                r"C:\Windows\Fonts\malgun.ttf",
                r"C:\Windows\Fonts\Nirmala.ttf",
                r"C:\Windows\Fonts\simsun.ttc",
            ];
            let mut loaded = Vec::new();
            for p in extra_paths {
                if let Ok(bytes) = fs::read(p) {
                    if let Ok(f) = Font::from_bytes(bytes, FontSettings::default()) {
                        loaded.push(f);
                    }
                }
            }
            loaded
        })
    }

    pub fn pick(&self, bold: bool) -> Option<&Font> {
        if bold {
            self.bold.as_ref().or(self.regular.as_ref())
        } else {
            self.regular.as_ref().or(self.bold.as_ref())
        }
    }

    /// Resolves a character to a font that ACTUALLY contains a real glyph (never `.notdef` tofu `▯`!).
    pub fn pick_glyph(&self, bold: bool, raw_ch: char) -> Option<(&Font, char)> {
        let ch = normalize_render_char(raw_ch)?;
        let primary = self.pick(bold)?;
        if ch.is_whitespace() || primary.lookup_glyph_index(ch) != 0 {
            return Some((primary, ch));
        }
        if let Some(ref fb) = self.fallback {
            if fb.lookup_glyph_index(ch) != 0 {
                return Some((fb, ch));
            }
        }
        if let Some(ascii_fb) = ascii_fallback_char(ch) {
            if primary.lookup_glyph_index(ascii_fb) != 0 {
                return Some((primary, ascii_fb));
            }
        }
        for fb in self.extra_fallbacks() {
            if fb.lookup_glyph_index(ch) != 0 {
                return Some((fb, ch));
            }
        }
        None
    }
}

/// Normalizes exotic Unicode punctuation/dots/spaces (like Cloudflare's U+30FB `・` or U+2219 `∙`)
/// into standard glyphs supported across Windows fonts and PDF WinAnsi, and strips invisible format chars.
pub fn normalize_render_char(ch: char) -> Option<char> {
    match ch {
        // Zero-width spaces, joiners, BOM, variation selectors, soft hyphen -> skip silently
        '\u{200B}'..='\u{200F}'
        | '\u{202A}'..='\u{202E}'
        | '\u{2060}'..='\u{206F}'
        | '\u{FE00}'..='\u{FE0F}'
        | '\u{FEFF}'
        | '\u{00AD}' => None,
        // Non-breaking & Unicode typographic spaces -> regular space
        '\u{00A0}' | '\u{1680}' | '\u{2000}'..='\u{200A}' | '\u{202F}' | '\u{205F}' | '\u{3000}' => {
            Some(' ')
        }
        // Exotic middle dots & bullets (e.g. Cloudflare "Sign in ・ Cloudflare Access") -> standard middle dot
        '\u{30FB}' | '\u{FF65}' | '\u{2219}' | '\u{22C5}' | '\u{2027}' | '\u{25CF}' | '\u{25AA}'
        | '\u{25E6}' | '\u{2024}' => Some('·'),
        // Exotic hyphens & minus signs -> standard hyphen
        '\u{2010}' | '\u{2011}' | '\u{2012}' | '\u{2212}' => Some('-'),
        other => Some(other),
    }
}

fn ascii_fallback_char(ch: char) -> Option<char> {
    match ch {
        '·' | '•' => Some('-'),
        '—' | '–' => Some('-'),
        '‘' | '’' | '‚' => Some('\''),
        '“' | '”' | '„' => Some('"'),
        '→' | '➜' | '➔' | '⟶' | '▸' | '▶' => Some('>'),
        '←' | '⟵' | '◂' | '◀' => Some('<'),
        '×' | '✕' | '✖' => Some('x'),
        '✓' | '✔' | '☑' => Some('v'),
        '…' => Some('.'),
        '★' | '☆' => Some('*'),
        _ => None,
    }
}

fn load_first_font(paths: &[&str]) -> Option<Font> {
    for p in paths {
        if Path::new(p).exists() {
            if let Ok(bytes) = fs::read(p) {
                if let Ok(font) = Font::from_bytes(bytes, FontSettings::default()) {
                    return Some(font);
                }
            }
        }
    }
    None
}

#[derive(Debug, Clone, Copy)]
pub struct CropBox {
    pub x: u32,
    pub y: u32,
    pub w: u32,
    pub h: u32,
}

impl CropBox {
    pub fn map_point(&self, nx: f32, ny: f32, orig_w: u32, orig_h: u32) -> (f32, f32) {
        let px = nx * orig_w as f32;
        let py = ny * orig_h as f32;
        let cx = ((px - self.x as f32) / self.w.max(1) as f32).clamp(0.0, 1.0);
        let cy = ((py - self.y as f32) / self.h.max(1) as f32).clamp(0.0, 1.0);
        (cx, cy)
    }

    pub fn map_rect(&self, r: NormRect, orig_w: u32, orig_h: u32) -> Option<NormRect> {
        let x0 = (r.x * orig_w as f32 - self.x as f32) / self.w.max(1) as f32;
        let y0 = (r.y * orig_h as f32 - self.y as f32) / self.h.max(1) as f32;
        let x1 = ((r.x + r.w) * orig_w as f32 - self.x as f32) / self.w.max(1) as f32;
        let y1 = ((r.y + r.h) * orig_h as f32 - self.y as f32) / self.h.max(1) as f32;

        let cx0 = x0.clamp(0.0, 1.0);
        let cy0 = y0.clamp(0.0, 1.0);
        let cx1 = x1.clamp(0.0, 1.0);
        let cy1 = y1.clamp(0.0, 1.0);
        let cw = cx1 - cx0;
        let ch = cy1 - cy0;
        if cw < 0.004 || ch < 0.004 {
            return None;
        }
        Some(NormRect {
            x: cx0,
            y: cy0,
            w: cw,
            h: ch,
        })
    }
}

pub fn compute_crop_box(step: &Step, img_w: u32, img_h: u32) -> CropBox {
    let full = CropBox {
        x: 0,
        y: 0,
        w: img_w.max(1),
        h: img_h.max(1),
    };

    match step.crop_mode {
        CropMode::FullScreen => full,
        CropMode::ActiveWindow => {
            if let Some(wr) = step.ui_info.window_rect {
                let x = (wr.x * img_w as f32).round().max(0.0) as u32;
                let y = (wr.y * img_h as f32).round().max(0.0) as u32;
                let w = ((wr.w * img_w as f32).round() as u32)
                    .max(120)
                    .min(img_w.saturating_sub(x));
                let h = ((wr.h * img_h as f32).round() as u32)
                    .max(90)
                    .min(img_h.saturating_sub(y));
                if w >= 120 && h >= 90 {
                    return CropBox { x, y, w, h };
                }
            }
            full
        }
        CropMode::SmartZoom => {
            let zoom = step.zoom_level.clamp(1.0, 5.0);
            if zoom <= 1.02 {
                return full;
            }
            let (cx, cy) = step
                .click_pos
                .or_else(|| {
                    step.ui_info.element_rect.map(|r| {
                        if step.kind == crate::model::StepKind::TypeText {
                            ((r.x + (r.w * 0.5).min(0.14)).clamp(0.0, 1.0), (r.y + r.h * 0.5).clamp(0.0, 1.0))
                        } else {
                            r.center()
                        }
                    })
                })
                .unwrap_or((0.5, 0.5));
            let cw = ((img_w as f32 / zoom).round() as u32).clamp(160.min(img_w), img_w);
            let ch = ((img_h as f32 / zoom).round() as u32).clamp(100.min(img_h), img_h);

            let center_x = (cx * img_w as f32).round() as i32;
            let center_y = (cy * img_h as f32).round() as i32;
            let max_x = (img_w - cw) as i32;
            let max_y = (img_h - ch) as i32;
            let mut x = (center_x - (cw as i32) / 2).clamp(0, max_x) as u32;
            let y = (center_y - (ch as i32) / 2).clamp(0, max_y) as u32;

            // For TypeText steps, keep the LEFT edge of the input field inside the zoom crop
            // (so LTR typed text at the start of wide address/search bars is NEVER cropped off!).
            if step.kind == crate::model::StepKind::TypeText {
                if let Some(er) = step.ui_info.element_rect {
                    let focus_near_er = step.click_pos.map_or(true, |(px, py)| {
                        px >= er.x - 0.05 && px <= er.x + er.w + 0.05 && py >= er.y - 0.08 && py <= er.y + er.h + 0.08
                    });
                    if focus_near_er {
                        let desired_left = ((er.x - 0.04).max(0.0) * img_w as f32).round() as u32;
                        if x > desired_left {
                            x = desired_left.min(max_x.max(0) as u32);
                        }
                    }
                }
            }
            CropBox { x, y, w: cw, h: ch }
        }
    }
}

pub struct RenderedStepImage {
    pub image: RgbaImage,
    pub click_pos: Option<(f32, f32)>,
    pub drag_to_pos: Option<(f32, f32)>,
    pub element_rect: Option<NormRect>,
    pub highlight_rects: Vec<NormRect>,
}

/// Applies genuine privacy blur, crops according to CropMode/SmartZoom,
/// and optionally renders click indicator + element highlight + step number badge.
pub fn render_step_image(
    source: &RgbaImage,
    step: &Step,
    step_number: usize,
    branding: &BrandingConfig,
    fonts: &FontSet,
    include_annotations: bool,
) -> RenderedStepImage {
    let orig_w = source.width();
    let orig_h = source.height();

    // 1. Crop first to avoid cloning full 4K buffers when blur_rects is empty!
    let crop = compute_crop_box(step, orig_w, orig_h);
    let is_full = crop.x == 0 && crop.y == 0 && crop.w == orig_w && crop.h == orig_h;
    let mut out = if step.blur_rects.is_empty() {
        if is_full {
            source.clone()
        } else {
            imageops::crop_imm(source, crop.x, crop.y, crop.w, crop.h).to_image()
        }
    } else {
        // Apply privacy blur on cropped output by mapping each blur rect directly to integer
        // crop pixels (never discard thin/edge redactions via CropBox::map_rect's 0.004 UI threshold!)
        let mut img = if is_full {
            source.clone()
        } else {
            imageops::crop_imm(source, crop.x, crop.y, crop.w, crop.h).to_image()
        };
        let (ow, oh) = (img.width() as i32, img.height() as i32);
        let (fw, fh) = (orig_w as f32, orig_h as f32);
        for br in &step.blur_rects {
            let sx0 = (br.x * fw).floor() as i32;
            let sy0 = (br.y * fh).floor() as i32;
            let sx1 = ((br.x + br.w) * fw).ceil() as i32;
            let sy1 = ((br.y + br.h) * fh).ceil() as i32;
            let lx0 = (sx0 - crop.x as i32).clamp(0, ow);
            let ly0 = (sy0 - crop.y as i32).clamp(0, oh);
            let lx1 = (sx1 - crop.x as i32).clamp(0, ow);
            let ly1 = (sy1 - crop.y as i32).clamp(0, oh);
            if lx1 > lx0 && ly1 > ly0 {
                apply_privacy_blur(
                    &mut img,
                    lx0 as u32,
                    ly0 as u32,
                    (lx1 - lx0) as u32,
                    (ly1 - ly0) as u32,
                );
            }
        }
        img
    };

    // 3. Map click_pos, drag_to_pos and element_rect into the cropped image coordinate system
    let mapped_click = step
        .click_pos
        .map(|(nx, ny)| crop.map_point(nx, ny, orig_w, orig_h));
    let mapped_drag_to = step
        .drag_to_pos
        .map(|(nx, ny)| crop.map_point(nx, ny, orig_w, orig_h));
    let mapped_elem = step
        .ui_info
        .element_rect
        .and_then(|r| crop.map_rect(r, orig_w, orig_h));
    let mapped_highlights: Vec<NormRect> = step
        .effective_highlight_rects()
        .into_iter()
        .filter_map(|r| crop.map_rect(r, orig_w, orig_h))
        .collect();

    // 4. Draw visual annotations if requested
    if include_annotations {
        draw_step_annotations(
            &mut out,
            step,
            step_number,
            mapped_click,
            mapped_drag_to,
            &mapped_highlights,
            branding,
            fonts,
            1.0,
        );
    }

    RenderedStepImage {
        image: out,
        click_pos: mapped_click,
        drag_to_pos: mapped_drag_to,
        element_rect: mapped_highlights.first().copied().or(mapped_elem),
        highlight_rects: mapped_highlights,
    }
}

/// Renders click indicator, drag-and-drop arrow, highlight box, and step badge onto an image.
/// `ripple_phase` in `0.0..=1.0` can be animated during MP4 generation!
#[allow(clippy::too_many_arguments)]
pub fn draw_step_annotations(
    img: &mut RgbaImage,
    step: &Step,
    step_number: usize,
    mapped_click: Option<(f32, f32)>,
    mapped_drag_to: Option<(f32, f32)>,
    mapped_highlights: &[NormRect],
    branding: &BrandingConfig,
    fonts: &FontSet,
    ripple_phase: f32,
) {
    let w = img.width() as f32;
    let h = img.height() as f32;
    let scale = (w.min(h) / 720.0).clamp(0.65, 2.2);
    let [ar, ag, ab] = branding.accent_color;

    // 1. Rounded accent button/field/region outlines (`Kaders`) — supports 0, 1, or multiple!
    if step.should_show_field_highlight() {
        let mut rects: Vec<NormRect> = mapped_highlights.to_vec();
        if rects.is_empty() && step.kind == crate::model::StepKind::TypeText {
            if let Some((cx_n, cy_n)) = mapped_click {
                let rw = 0.26f32;
                let rh = 0.062f32;
                rects.push(NormRect::new(
                    (cx_n - rw * 0.5).clamp(0.015, 1.0 - rw - 0.015),
                    (cy_n - rh * 0.5).clamp(0.015, 1.0 - rh - 0.015),
                    rw,
                    rh,
                ));
            }
        }

        for er in rects {
            let pad = 4.0 * scale;
            let rx = (er.x * w - pad).clamp(3.0 * scale, (w - 24.0 * scale).max(3.0 * scale));
            let ry = (er.y * h - pad).clamp(3.0 * scale, (h - 20.0 * scale).max(3.0 * scale));
            let rw = (er.w * w + pad * 2.0)
                .clamp(24.0 * scale, (w - rx - 3.0 * scale).max(24.0 * scale));
            let rh = (er.h * h + pad * 2.0)
                .clamp(20.0 * scale, (h - ry - 3.0 * scale).max(20.0 * scale));
            let radius = (9.0 * scale).min(rw * 0.35).min(rh * 0.45);

            // Soft animated outer glow during MP4 (subtle static aura in static exports)
            if ripple_phase > 0.01 {
                let expand = (2.0 + 6.0 * ripple_phase) * scale;
                let glow_alpha = ((1.0 - ripple_phase * 0.65) * 95.0).clamp(15.0, 100.0) as u8;
                draw_rounded_rect_outline_aa(
                    img,
                    rx - expand,
                    ry - expand,
                    rw + expand * 2.0,
                    rh + expand * 2.0,
                    radius + expand * 0.5,
                    2.5 * scale,
                    Rgba([ar, ag, ab, glow_alpha]),
                );
            }

            // Very gentle interior tint so button & input text remains 100% crisp and readable
            draw_rounded_rect_filled_aa(img, rx, ry, rw, rh, radius, Rgba([ar, ag, ab, 22]));
            // Crisp white outer contrast halo (pops equally well on dark & light apps!)
            draw_rounded_rect_outline_aa(
                img,
                rx - 1.5 * scale,
                ry - 1.5 * scale,
                rw + 3.0 * scale,
                rh + 3.0 * scale,
                radius + 1.5 * scale,
                5.4 * scale,
                Rgba([255, 255, 255, 235]),
            );
            // Vibrant signature accent border
            draw_rounded_rect_outline_aa(
                img,
                rx,
                ry,
                rw,
                rh,
                radius,
                3.2 * scale,
                Rgba([ar, ag, ab, 255]),
            );

            if branding.show_step_numbers && step_number > 0 {
                let badge_r = 15.0 * scale;
                let margin = badge_r + 6.0 * scale;
                let bx = (rx + rw - 2.0 * scale).clamp(margin, (w - margin).max(margin));
                let by = (if ry > margin + 8.0 * scale {
                    ry - 2.0 * scale
                } else {
                    ry + rh + 2.0 * scale
                })
                .clamp(margin, (h - margin).max(margin));
                draw_step_badge_at(img, bx, by, badge_r, scale, [ar, ag, ab], fonts, step_number);
            }
        }
    }

    // 2. Drag-and-drop arrow (start -> destination) + click indicator + step number badge
    if step.show_click_indicator {
        if let Some((cx_n, cy_n)) = mapped_click {
            let cx = cx_n * w;
            let cy = cy_n * h;

            // Draw crisp FROM -> TO drag arrow & drop target ring BEFORE the start ring so the start badge sits cleanly on top
            if let Some((tx_n, ty_n)) = mapped_drag_to {
                draw_drag_arrow_aa(
                    img,
                    cx,
                    cy,
                    tx_n * w,
                    ty_n * h,
                    scale,
                    [ar, ag, ab],
                    ripple_phase,
                );
            }

            // Expanding soft ripple ring
            let ripple_r = (22.0 + 26.0 * ripple_phase) * scale;
            let ripple_alpha = ((1.0 - ripple_phase * 0.55) * 120.0).clamp(25.0, 140.0) as u8;
            draw_ring_aa(img, cx, cy, ripple_r, 3.0 * scale, Rgba([ar, ag, ab, ripple_alpha]));

            // Translucent inner spotlight
            draw_filled_circle_aa(img, cx, cy, 22.0 * scale, Rgba([ar, ag, ab, 65]));
            // Crisp white outer ring + accent ring
            draw_ring_aa(img, cx, cy, 22.0 * scale, 5.0 * scale, Rgba([255, 255, 255, 240]));
            draw_ring_aa(img, cx, cy, 20.0 * scale, 3.2 * scale, Rgba([ar, ag, ab, 255]));
            // Center dot
            draw_filled_circle_aa(img, cx, cy, 5.0 * scale, Rgba([ar, ag, ab, 255]));

            if branding.show_step_numbers && step_number > 0 {
                let badge_r = 16.0 * scale;
                let margin = badge_r + 6.0 * scale;
                // Place badge neatly near click circle, ALWAYS clamped inside the frame
                let bx = (if cx + 36.0 * scale < w - margin {
                    cx + 26.0 * scale
                } else {
                    cx - 26.0 * scale
                })
                .clamp(margin, (w - margin).max(margin));
                let by = (if cy - 34.0 * scale > margin {
                    cy - 24.0 * scale
                } else {
                    cy + 26.0 * scale
                })
                .clamp(margin, (h - margin).max(margin));

                draw_step_badge_at(img, bx, by, badge_r, scale, [ar, ag, ab], fonts, step_number);
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_step_badge_at(
    img: &mut RgbaImage,
    bx: f32,
    by: f32,
    badge_r: f32,
    scale: f32,
    accent: [u8; 3],
    fonts: &FontSet,
    step_number: usize,
) {
    let [ar, ag, ab] = accent;
    draw_filled_circle_aa(
        img,
        bx + 1.5 * scale,
        by + 2.5 * scale,
        badge_r + 2.0 * scale,
        Rgba([15, 23, 42, 90]),
    );
    draw_filled_circle_aa(img, bx, by, badge_r + 2.5 * scale, Rgba([255, 255, 255, 255]));
    draw_filled_circle_aa(img, bx, by, badge_r, Rgba([ar, ag, ab, 255]));

    let num_txt = step_number.to_string();
    let font_px = if step_number >= 10 {
        15.5 * scale
    } else {
        18.0 * scale
    };
    let tw = measure_text_width(fonts, true, font_px, &num_txt);
    let tx = (bx - tw * 0.5).round() as i32;
    let ty = (by - font_px * 0.54).round() as i32;
    draw_text_rgba(
        img,
        fonts,
        true,
        font_px,
        tx,
        ty,
        &num_txt,
        Rgba([255, 255, 255, 255]),
    );
}

#[allow(clippy::too_many_arguments)]
fn draw_drag_arrow_aa(
    img: &mut RgbaImage,
    sx: f32,
    sy: f32,
    tx: f32,
    ty: f32,
    scale: f32,
    accent: [u8; 3],
    ripple_phase: f32,
) {
    let dx = tx - sx;
    let dy = ty - sy;
    let len = (dx * dx + dy * dy).sqrt();
    if len < 18.0 * scale {
        return;
    }
    let ux = dx / len;
    let uy = dy / len;
    let px = -uy;
    let py = ux;
    let [ar, ag, ab] = accent;

    // 1. Target drop-zone ring at destination (tx, ty)
    let target_r = 18.0 * scale;
    let ripple_r = (target_r + 18.0 * ripple_phase) * 1.0;
    let ripple_alpha = ((1.0 - ripple_phase * 0.6) * 105.0).clamp(20.0, 120.0) as u8;
    draw_ring_aa(img, tx, ty, ripple_r, 2.6 * scale, Rgba([ar, ag, ab, ripple_alpha]));
    draw_filled_circle_aa(img, tx, ty, target_r, Rgba([ar, ag, ab, 48]));
    draw_ring_aa(img, tx, ty, target_r, 4.6 * scale, Rgba([255, 255, 255, 235]));
    draw_ring_aa(img, tx, ty, target_r - 1.2 * scale, 2.8 * scale, Rgba([ar, ag, ab, 255]));
    draw_filled_circle_aa(img, tx, ty, 4.5 * scale, Rgba([ar, ag, ab, 255]));

    // 2. Shaft from outer rim of start circle to base of arrowhead
    let start_trim = (21.0 * scale).min(len * 0.25);
    let tip_trim = (target_r + 4.0 * scale).min(len * 0.35);
    let head_len = (20.0 * scale).min((len - start_trim - tip_trim).max(10.0 * scale));
    let head_half_w = 11.5 * scale;

    let tip_x = tx - ux * tip_trim;
    let tip_y = ty - uy * tip_trim;
    let base_x = tip_x - ux * head_len;
    let base_y = tip_y - uy * head_len;
    let shaft_start_x = sx + ux * start_trim;
    let shaft_start_y = sy + uy * start_trim;
    let shaft_end_x = base_x + ux * (2.0 * scale);
    let shaft_end_y = base_y + uy * (2.0 * scale);

    // White contrast halo behind shaft & arrowhead
    if len > start_trim + tip_trim + head_len * 0.5 {
        draw_line_aa(
            img,
            shaft_start_x,
            shaft_start_y,
            shaft_end_x,
            shaft_end_y,
            9.2 * scale,
            Rgba([255, 255, 255, 235]),
        );
    }
    let halo_pad = 3.0 * scale;
    draw_filled_triangle_aa(
        img,
        (tip_x + ux * halo_pad, tip_y + uy * halo_pad),
        (
            base_x - ux * (halo_pad * 0.65) + px * (head_half_w + halo_pad),
            base_y - uy * (halo_pad * 0.65) + py * (head_half_w + halo_pad),
        ),
        (
            base_x - ux * (halo_pad * 0.65) - px * (head_half_w + halo_pad),
            base_y - uy * (halo_pad * 0.65) - py * (head_half_w + halo_pad),
        ),
        Rgba([255, 255, 255, 235]),
    );

    // Solid vibrant accent shaft + triangular arrowhead
    if len > start_trim + tip_trim + head_len * 0.5 {
        draw_line_aa(
            img,
            shaft_start_x,
            shaft_start_y,
            shaft_end_x,
            shaft_end_y,
            4.8 * scale,
            Rgba([ar, ag, ab, 255]),
        );
    }
    draw_filled_triangle_aa(
        img,
        (tip_x, tip_y),
        (base_x + px * head_half_w, base_y + py * head_half_w),
        (base_x - px * head_half_w, base_y - py * head_half_w),
        Rgba([ar, ag, ab, 255]),
    );
}

pub fn draw_line_aa(
    img: &mut RgbaImage,
    x1: f32,
    y1: f32,
    x2: f32,
    y2: f32,
    thickness: f32,
    color: Rgba<u8>,
) {
    if thickness <= 0.1 || color[3] == 0 {
        return;
    }
    let half_t = thickness * 0.5;
    let abx = x2 - x1;
    let aby = y2 - y1;
    let ab_len2 = abx * abx + aby * aby;
    if ab_len2 < 1e-4 {
        draw_filled_circle_aa(img, x1, y1, half_t, color);
        return;
    }
    let pad = half_t + 1.5;
    let min_x = (x1.min(x2) - pad).floor().max(0.0) as i32;
    let max_x = (x1.max(x2) + pad).ceil().min(img.width() as f32 - 1.0) as i32;
    let min_y = (y1.min(y2) - pad).floor().max(0.0) as i32;
    let max_y = (y1.max(y2) + pad).ceil().min(img.height() as f32 - 1.0) as i32;
    let outer_sq = (half_t + 1.0) * (half_t + 1.0);

    for py in min_y..=max_y {
        let pfy = py as f32 + 0.5;
        for px in min_x..=max_x {
            let pfx = px as f32 + 0.5;
            let t = (((pfx - x1) * abx + (pfy - y1) * aby) / ab_len2).clamp(0.0, 1.0);
            let dx = pfx - (x1 + t * abx);
            let dy = pfy - (y1 + t * aby);
            let d2 = dx * dx + dy * dy;
            if d2 > outer_sq {
                continue;
            }
            let cov = (half_t + 0.5 - d2.sqrt()).clamp(0.0, 1.0);
            if cov > 0.0 {
                let a = ((color[3] as f32) * cov).round() as u8;
                blend_pixel(img, px, py, Rgba([color[0], color[1], color[2], a]));
            }
        }
    }
}

pub fn draw_filled_triangle_aa(
    img: &mut RgbaImage,
    a: (f32, f32),
    mut b: (f32, f32),
    mut c: (f32, f32),
    color: Rgba<u8>,
) {
    if color[3] == 0 {
        return;
    }
    let area2 = (b.0 - a.0) * (c.1 - a.1) - (b.1 - a.1) * (c.0 - a.0);
    if area2.abs() < 1e-4 {
        return;
    }
    if area2 < 0.0 {
        std::mem::swap(&mut b, &mut c);
    }

    let edge_norm = |p0: (f32, f32), p1: (f32, f32)| -> (f32, f32) {
        let ex = p1.0 - p0.0;
        let ey = p1.1 - p0.1;
        let len = (ex * ex + ey * ey).sqrt().max(1e-6);
        (ey / len, -ex / len)
    };
    let n0 = edge_norm(a, b);
    let n1 = edge_norm(b, c);
    let n2 = edge_norm(c, a);

    let min_x = (a.0.min(b.0).min(c.0) - 1.5).floor().max(0.0) as i32;
    let max_x = (a.0.max(b.0).max(c.0) + 1.5).ceil().min(img.width() as f32 - 1.0) as i32;
    let min_y = (a.1.min(b.1).min(c.1) - 1.5).floor().max(0.0) as i32;
    let max_y = (a.1.max(b.1).max(c.1) + 1.5).ceil().min(img.height() as f32 - 1.0) as i32;

    for py in min_y..=max_y {
        let pfy = py as f32 + 0.5;
        for px in min_x..=max_x {
            let pfx = px as f32 + 0.5;
            let d0 = (pfx - a.0) * n0.0 + (pfy - a.1) * n0.1;
            let d1 = (pfx - b.0) * n1.0 + (pfy - b.1) * n1.1;
            let d2 = (pfx - c.0) * n2.0 + (pfy - c.1) * n2.1;
            let max_d = d0.max(d1).max(d2);
            let cov = (0.5 - max_d).clamp(0.0, 1.0);
            if cov > 0.0 {
                let alpha = ((color[3] as f32) * cov).round() as u8;
                blend_pixel(img, px, py, Rgba([color[0], color[1], color[2], alpha]));
            }
        }
    }
}

/// Genuine irreversible privacy pixelation + box blur on a rectangular region.
pub fn apply_privacy_blur(img: &mut RgbaImage, x: u32, y: u32, w: u32, h: u32) {
    let img_w = img.width();
    let img_h = img.height();
    let x0 = x.min(img_w);
    let y0 = y.min(img_h);
    let x1 = x.saturating_add(w).min(img_w);
    let y1 = y.saturating_add(h).min(img_h);
    if x1 <= x0 || y1 <= y0 {
        return;
    }

    let block = ((x1 - x0).min(y1 - y0) / 3).clamp(8, 18);

    // Mosaic pixelation destroys fine text strokes completely
    let mut by = y0;
    while by < y1 {
        let bh = (y1 - by).min(block);
        let mut bx = x0;
        while bx < x1 {
            let bw = (x1 - bx).min(block);
            let mut r_sum = 0u64;
            let mut g_sum = 0u64;
            let mut b_sum = 0u64;
            let mut count = 0u64;
            for py in by..by + bh {
                for px in bx..bx + bw {
                    let p = img.get_pixel(px, py);
                    r_sum += p[0] as u64;
                    g_sum += p[1] as u64;
                    b_sum += p[2] as u64;
                    count += 1;
                }
            }
            if count > 0 {
                let avg = Rgba([
                    (r_sum / count) as u8,
                    (g_sum / count) as u8,
                    (b_sum / count) as u8,
                    255,
                ]);
                for py in by..by + bh {
                    for px in bx..bx + bw {
                        img.put_pixel(px, py, avg);
                    }
                }
            }
            bx += block;
        }
        by += block;
    }
}

#[inline]
pub fn blend_pixel(img: &mut RgbaImage, x: i32, y: i32, src: Rgba<u8>) {
    if x < 0 || y < 0 || x >= img.width() as i32 || y >= img.height() as i32 {
        return;
    }
    let a = src[3] as u32;
    if a == 0 {
        return;
    }
    if a == 255 {
        img.put_pixel(x as u32, y as u32, src);
        return;
    }
    let dst = img.get_pixel(x as u32, y as u32);
    let inv = 255 - a;
    let r = ((src[0] as u32 * a + dst[0] as u32 * inv) / 255) as u8;
    let g = ((src[1] as u32 * a + dst[1] as u32 * inv) / 255) as u8;
    let b = ((src[2] as u32 * a + dst[2] as u32 * inv) / 255) as u8;
    img.put_pixel(x as u32, y as u32, Rgba([r, g, b, 255]));
}

pub fn draw_filled_rect(img: &mut RgbaImage, x: i32, y: i32, w: i32, h: i32, color: Rgba<u8>) {
    if w <= 0 || h <= 0 || color[3] == 0 {
        return;
    }
    let img_w = img.width() as i32;
    let img_h = img.height() as i32;
    let x0 = x.max(0) as usize;
    let y0 = y.max(0) as usize;
    let x1 = (x + w).min(img_w).max(0) as usize;
    let y1 = (y + h).min(img_h).max(0) as usize;
    if x1 <= x0 || y1 <= y0 {
        return;
    }
    let stride = img.width() as usize * 4;
    let buf = img.as_mut();
    let a = color[3] as u32;
    if a == 255 {
        let px_bytes = [color[0], color[1], color[2], 255];
        for py in y0..y1 {
            let row = &mut buf[py * stride + x0 * 4..py * stride + x1 * 4];
            for chunk in row.chunks_exact_mut(4) {
                chunk.copy_from_slice(&px_bytes);
            }
        }
    } else {
        let inv = 255 - a;
        let sr = color[0] as u32 * a;
        let sg = color[1] as u32 * a;
        let sb = color[2] as u32 * a;
        for py in y0..y1 {
            let row = &mut buf[py * stride + x0 * 4..py * stride + x1 * 4];
            for chunk in row.chunks_exact_mut(4) {
                chunk[0] = ((sr + chunk[0] as u32 * inv) / 255) as u8;
                chunk[1] = ((sg + chunk[1] as u32 * inv) / 255) as u8;
                chunk[2] = ((sb + chunk[2] as u32 * inv) / 255) as u8;
                chunk[3] = 255;
            }
        }
    }
}

pub fn draw_rect_outline(
    img: &mut RgbaImage,
    x: i32,
    y: i32,
    w: i32,
    h: i32,
    thickness: i32,
    color: Rgba<u8>,
) {
    let t = thickness.max(1);
    draw_filled_rect(img, x, y, w, t, color);
    draw_filled_rect(img, x, y + h - t, w, t, color);
    draw_filled_rect(img, x, y + t, t, (h - 2 * t).max(0), color);
    draw_filled_rect(img, x + w - t, y + t, t, (h - 2 * t).max(0), color);
}

#[inline]
fn rounded_rect_sdf(px: f32, py: f32, cx: f32, cy: f32, half_w: f32, half_h: f32, r: f32) -> f32 {
    let qx = (px - cx).abs() - (half_w - r).max(0.0);
    let qy = (py - cy).abs() - (half_h - r).max(0.0);
    let out = (qx.max(0.0).powi(2) + qy.max(0.0).powi(2)).sqrt();
    let inside = qx.max(qy).min(0.0);
    out + inside - r
}

pub fn draw_rounded_rect_filled_aa(
    img: &mut RgbaImage,
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    radius: f32,
    color: Rgba<u8>,
) {
    if w <= 1.0 || h <= 1.0 || color[3] == 0 {
        return;
    }
    let half_w = w * 0.5;
    let half_h = h * 0.5;
    let cx = x + half_w;
    let cy = y + half_h;
    let r = radius.clamp(0.0, half_w.min(half_h));

    let min_x = (x - 1.5).floor().max(0.0) as i32;
    let max_x = (x + w + 1.5).ceil().min(img.width() as f32 - 1.0) as i32;
    let min_y = (y - 1.5).floor().max(0.0) as i32;
    let max_y = (y + h + 1.5).ceil().min(img.height() as f32 - 1.0) as i32;

    // Fast-path solid interior band (guaranteed coverage == 1.0 -> zero SDF/sqrt calls!)
    let inner_x0 = (x + r + 1.5).ceil() as i32;
    let inner_x1 = (x + w - r - 1.5).floor() as i32;
    let inner_y0 = (y + 1.5).ceil() as i32;
    let inner_y1 = (y + h - 1.5).floor() as i32;

    for py in min_y..=max_y {
        let in_y = py >= inner_y0 && py <= inner_y1;
        let mut px = min_x;
        while px <= max_x {
            if in_y && inner_x0 <= inner_x1 && px >= inner_x0 && px <= inner_x1 {
                let span_end = inner_x1.min(max_x);
                draw_filled_rect(img, px, py, span_end - px + 1, 1, color);
                px = span_end + 1;
                continue;
            }
            let d = rounded_rect_sdf(px as f32 + 0.5, py as f32 + 0.5, cx, cy, half_w, half_h, r);
            let cov = (0.5 - d).clamp(0.0, 1.0);
            if cov > 0.0 {
                let a = (color[3] as f32 * cov).round() as u8;
                blend_pixel(img, px, py, Rgba([color[0], color[1], color[2], a]));
            }
            px += 1;
        }
    }
}

pub fn draw_rounded_rect_outline_aa(
    img: &mut RgbaImage,
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    radius: f32,
    thickness: f32,
    color: Rgba<u8>,
) {
    if w <= 1.0 || h <= 1.0 || thickness <= 0.2 || color[3] == 0 {
        return;
    }
    let half_w = w * 0.5;
    let half_h = h * 0.5;
    let cx = x + half_w;
    let cy = y + half_h;
    let r = radius.clamp(0.0, half_w.min(half_h));
    let half_t = thickness * 0.5;

    let min_x = (x - half_t - 1.5).floor().max(0.0) as i32;
    let max_x = (x + w + half_t + 1.5).ceil().min(img.width() as f32 - 1.0) as i32;
    let min_y = (y - half_t - 1.5).floor().max(0.0) as i32;
    let max_y = (y + h + half_t + 1.5).ceil().min(img.height() as f32 - 1.0) as i32;

    // Skip interior pixels strictly farther than `half_t + 2.0` from all 4 edges & corners (>90% fewer SDF evals!)
    let inset = half_t + 2.0;
    let inner_x0 = (x + inset).ceil() as i32;
    let inner_x1 = (x + w - inset).floor() as i32;
    let inner_y0 = (y + r.max(inset)).ceil() as i32;
    let inner_y1 = (y + h - r.max(inset)).floor() as i32;

    for py in min_y..=max_y {
        let can_skip_mid = py >= inner_y0 && py <= inner_y1 && inner_x0 <= inner_x1;
        let mut px = min_x;
        while px <= max_x {
            if can_skip_mid && px == inner_x0 {
                px = inner_x1 + 1;
                continue;
            }
            let d = rounded_rect_sdf(px as f32 + 0.5, py as f32 + 0.5, cx, cy, half_w, half_h, r);
            let dist_to_stroke = d.abs() - half_t;
            let cov = (0.5 - dist_to_stroke).clamp(0.0, 1.0);
            if cov > 0.0 {
                let a = (color[3] as f32 * cov).round() as u8;
                blend_pixel(img, px, py, Rgba([color[0], color[1], color[2], a]));
            }
            px += 1;
        }
    }
}

pub fn draw_filled_circle_aa(img: &mut RgbaImage, cx: f32, cy: f32, radius: f32, color: Rgba<u8>) {
    if radius <= 0.1 || color[3] == 0 {
        return;
    }
    let min_x = (cx - radius - 1.5).floor().max(0.0) as i32;
    let max_x = (cx + radius + 1.5).ceil().min(img.width() as f32 - 1.0) as i32;
    let min_y = (cy - radius - 1.5).floor().max(0.0) as i32;
    let max_y = (cy + radius + 1.5).ceil().min(img.height() as f32 - 1.0) as i32;
    let outer_sq = (radius + 1.0) * (radius + 1.0);
    let inner_sq = (radius - 1.0).max(0.0) * (radius - 1.0).max(0.0);

    for py in min_y..=max_y {
        let dy = py as f32 + 0.5 - cy;
        let dy2 = dy * dy;
        for px in min_x..=max_x {
            let dx = px as f32 + 0.5 - cx;
            let d2 = dx * dx + dy2;
            if d2 > outer_sq {
                continue;
            }
            if d2 <= inner_sq {
                blend_pixel(img, px, py, color);
            } else {
                let cov = (radius + 0.5 - d2.sqrt()).clamp(0.0, 1.0);
                if cov > 0.0 {
                    let a = ((color[3] as f32) * cov).round() as u8;
                    blend_pixel(img, px, py, Rgba([color[0], color[1], color[2], a]));
                }
            }
        }
    }
}

pub fn draw_ring_aa(
    img: &mut RgbaImage,
    cx: f32,
    cy: f32,
    radius: f32,
    thickness: f32,
    color: Rgba<u8>,
) {
    if color[3] == 0 {
        return;
    }
    let half = thickness * 0.5;
    let outer = radius + half;
    let inner = (radius - half - 1.2).max(0.0);
    let outer_sq = (outer + 1.2) * (outer + 1.2);
    let inner_sq = inner * inner;
    let min_x = (cx - outer - 1.5).floor().max(0.0) as i32;
    let max_x = (cx + outer + 1.5).ceil().min(img.width() as f32 - 1.0) as i32;
    let min_y = (cy - outer - 1.5).floor().max(0.0) as i32;
    let max_y = (cy + outer + 1.5).ceil().min(img.height() as f32 - 1.0) as i32;

    for py in min_y..=max_y {
        let dy = py as f32 + 0.5 - cy;
        let dy2 = dy * dy;
        for px in min_x..=max_x {
            let dx = px as f32 + 0.5 - cx;
            let d2 = dx * dx + dy2;
            if d2 > outer_sq || d2 < inner_sq {
                continue;
            }
            let d = (d2.sqrt() - radius).abs();
            let cov = (half + 0.6 - d).clamp(0.0, 1.0);
            if cov > 0.0 {
                let a = ((color[3] as f32) * cov).round() as u8;
                blend_pixel(img, px, py, Rgba([color[0], color[1], color[2], a]));
            }
        }
    }
}

pub fn measure_text_width(fonts: &FontSet, bold: bool, size: f32, text: &str) -> f32 {
    if fonts.pick(bold).is_none() {
        return text.chars().count() as f32 * size * 0.55;
    }
    let mut width = 0.0f32;
    for ch in text.chars() {
        if let Some((font, resolved)) = fonts.pick_glyph(bold, ch) {
            let metrics = font.metrics(resolved, size);
            width += metrics.advance_width;
        }
    }
    width
}

pub fn draw_text_rgba(
    img: &mut RgbaImage,
    fonts: &FontSet,
    bold: bool,
    size: f32,
    x: i32,
    y: i32,
    text: &str,
    color: Rgba<u8>,
) {
    let Some(primary) = fonts.pick(bold) else {
        return;
    };
    let ascent = primary
        .horizontal_line_metrics(size)
        .map(|m| m.ascent)
        .unwrap_or(size * 0.8);
    let baseline = y as f32 + ascent;
    let mut cursor_x = x as f32;

    for ch in text.chars() {
        let Some((font, resolved)) = fonts.pick_glyph(bold, ch) else {
            continue;
        };
        let (metrics, bitmap) = font.rasterize(resolved, size);
        let gx0 = (cursor_x + metrics.xmin as f32).round() as i32;
        let gy0 = (baseline - metrics.ymin as f32 - metrics.height as f32).round() as i32;

        for gy in 0..metrics.height {
            for gx in 0..metrics.width {
                let cov = bitmap[gy * metrics.width + gx];
                if cov > 0 {
                    let a = ((color[3] as u32 * cov as u32) / 255) as u8;
                    blend_pixel(
                        img,
                        gx0 + gx as i32,
                        gy0 + gy as i32,
                        Rgba([color[0], color[1], color[2], a]),
                    );
                }
            }
        }
        cursor_x += metrics.advance_width;
    }
}

pub fn wrap_text_lines(fonts: &FontSet, bold: bool, size: f32, text: &str, max_width: f32) -> Vec<String> {
    let mut lines = Vec::new();
    for para in text.split('\n') {
        let mut current = String::new();
        for word in para.split_whitespace() {
            let candidate = if current.is_empty() {
                word.to_string()
            } else {
                format!("{current} {word}")
            };
            if measure_text_width(fonts, bold, size, &candidate) <= max_width {
                current = candidate;
            } else {
                if !current.is_empty() {
                    lines.push(current);
                    current = String::new();
                }
                if measure_text_width(fonts, bold, size, word) <= max_width {
                    current = word.to_string();
                } else {
                    // Split overly long unbroken tokens (URLs, file paths) char-by-char so they never bleed off-frame
                    for ch in word.chars() {
                        let next = format!("{current}{ch}");
                        if !current.is_empty() && measure_text_width(fonts, bold, size, &next) > max_width {
                            lines.push(current);
                            current = ch.to_string();
                        } else {
                            current = next;
                        }
                    }
                }
            }
        }
        if !current.is_empty() {
            lines.push(current);
        }
    }
    if lines.is_empty() {
        lines.push(String::new());
    }
    lines
}

pub fn draw_wrapped_text_rgba(
    img: &mut RgbaImage,
    fonts: &FontSet,
    bold: bool,
    size: f32,
    x: i32,
    y: i32,
    max_width: f32,
    max_lines: usize,
    text: &str,
    color: Rgba<u8>,
) -> i32 {
    let lines = wrap_text_lines(fonts, bold, size, text, max_width);
    let line_h = (size * 1.32).round() as i32;
    let mut cy = y;
    for (i, line) in lines.iter().take(max_lines).enumerate() {
        let mut to_draw = line.clone();
        if i + 1 == max_lines && lines.len() > max_lines {
            to_draw.push('…');
        }
        draw_text_rgba(img, fonts, bold, size, x, cy, &to_draw, color);
        cy += line_h;
    }
    cy
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{CropMode, NormRect, Step};

    #[test]
    fn smart_zoom_keeps_click_inside_crop_and_maps_back() {
        let mut step = Step::new_manual("Test", "Desc");
        step.crop_mode = CropMode::SmartZoom;
        step.zoom_level = 2.0;
        step.click_pos = Some((0.85, 0.2));

        let crop = compute_crop_box(&step, 1920, 1080);
        assert_eq!(crop.w, 960);
        assert_eq!(crop.h, 540);
        assert!(crop.x + crop.w <= 1920);
        assert!(crop.y + crop.h <= 1080);

        let (mx, my) = crop.map_point(0.85, 0.2, 1920, 1080);
        assert!(mx > 0.1 && mx < 0.99);
        assert!(my > 0.1 && my < 0.99);
    }

    #[test]
    fn smart_zoom_typing_wide_bar_keeps_left_text_visible() {
        let mut step = Step::new_manual("Typ in adresbalk", "Typ 'hyves'");
        step.kind = crate::model::StepKind::TypeText;
        step.crop_mode = CropMode::SmartZoom;
        step.zoom_level = 1.55;
        // Wide Edge address bar starting at x=12%, spanning 76% of monitor width
        step.ui_info.element_rect = Some(NormRect::new(0.12, 0.04, 0.76, 0.035));
        // Even if legacy click_pos was stored at the horizontal center (0.50), crop MUST keep x=0.12 in frame!
        step.click_pos = Some((0.50, 0.057));

        let crop = compute_crop_box(&step, 1920, 1080);
        let left_px = (0.12 * 1920.0) as u32;
        assert!(
            crop.x <= left_px,
            "SmartZoom cropped off left side of typed input: crop.x={} > input_left={}",
            crop.x,
            left_px
        );
    }

    #[test]
    fn privacy_blur_alters_distinct_pixels() {
        let mut img = RgbaImage::from_pixel(100, 100, Rgba([255, 255, 255, 255]));
        // Draw sharp black stripe inside target region
        for y in 20..40 {
            for x in 20..60 {
                if (x + y) % 2 == 0 {
                    img.put_pixel(x, y, Rgba([0, 0, 0, 255]));
                }
            }
        }
        apply_privacy_blur(&mut img, 20, 20, 40, 20);
        // After mosaic averaging, checkerboard black/white pixels become grey (~127)
        let mid = img.get_pixel(30, 30);
        assert!(mid[0] > 80 && mid[0] < 180, "expected blurred grey, got {:?}", mid);
    }

    #[test]
    fn norm_rect_clamps_safely() {
        let r = NormRect::from_pixels(-50, 10, 200, 100, 1000, 500).unwrap();
        assert_eq!(r.x, 0.0);
        assert!((r.w - 0.15).abs() < 0.01);
    }

    #[test]
    fn type_text_draws_rounded_field_highlight_without_click_circle() {
        let mut img = RgbaImage::from_pixel(640, 360, Rgba([24, 24, 28, 255]));
        let mut step = Step::new_manual("Typ 'tuta'", "Typ 'tuta' in de adresbalk");
        step.kind = crate::model::StepKind::TypeText;
        step.show_click_indicator = false;
        step.show_field_highlight = None; // Backwards-compatible default = true for TypeText
        let field = NormRect::new(0.15, 0.12, 0.55, 0.10);
        step.ui_info.element_rect = Some(field);
        let branding = BrandingConfig::default();
        let fonts = FontSet::load();

        draw_step_annotations(&mut img, &step, 2, Some((0.25, 0.17)), None, &[field], &branding, &fonts, 0.0);

        // Top border of the rounded field outline should be bright (white halo or accent), not dark bg!
        let border_px = img.get_pixel((0.35 * 640.0) as u32, ((0.12 * 360.0) as u32).saturating_sub(4));
        assert!(
            border_px[0] > 40 || border_px[1] > 40 || border_px[2] > 120,
            "Expected visible field highlight outline, got {:?}",
            border_px
        );
    }

    #[test]
    fn drag_drop_draws_arrow_and_drop_target_ring() {
        let src = RgbaImage::from_pixel(800, 450, Rgba([20, 24, 32, 255]));
        let mut step = Step::new_manual("Sleep 'Projecten' naar 'Bureaublad'", "Sleep de map.");
        step.kind = crate::model::StepKind::DragDrop;
        step.crop_mode = CropMode::FullScreen;
        step.show_click_indicator = true;
        step.show_field_highlight = Some(false);
        step.click_pos = Some((0.20, 0.50));
        step.drag_to_pos = Some((0.75, 0.50));
        let branding = BrandingConfig::default();
        let fonts = FontSet::load();

        let rendered = render_step_image(&src, &step, 3, &branding, &fonts, true);
        assert_eq!(rendered.drag_to_pos, Some((0.75, 0.50)));
        // Midpoint along horizontal drag shaft (x = 47.5%, y = 50%) must be painted in accent color (not dark bg!)
        let mid_px = rendered.image.get_pixel((0.475 * 800.0) as u32, (0.50 * 450.0) as u32);
        assert!(
            mid_px[2] > 120 || mid_px[0] > 120,
            "Expected visible drag arrow shaft at midpoint, got {:?}",
            mid_px
        );
        // Destination target zone (x = 75%, y = 50%) must also have visible tint/ring!
        let dst_px = rendered.image.get_pixel((0.75 * 800.0) as u32, (0.50 * 450.0) as u32);
        assert_ne!(dst_px, &Rgba([20, 24, 32, 255]), "Expected visible drop target at destination");
    }

    #[test]
    fn drag_drop_active_window_crop_maps_both_start_and_end_accurately() {
        let src = RgbaImage::from_pixel(1920, 1080, Rgba([18, 22, 30, 255]));
        let mut step = Step::new_manual(
            "Drag 'GuideSlide-Setup.exe' to 'Documents'",
            "Drag 'GuideSlide-Setup.exe' from 'Downloads' to 'Documents' in File Explorer.",
        );
        step.kind = crate::model::StepKind::DragDrop;
        step.crop_mode = CropMode::ActiveWindow;
        step.show_click_indicator = true;
        step.show_field_highlight = Some(false);
        // Explorer window centered on screen (x=0.15..0.85, y=0.10..0.80)
        step.ui_info.window_rect = Some(NormRect::new(0.15, 0.10, 0.70, 0.70));
        // Drag from right list (0.60, 0.45) to left sidebar Documents (0.25, 0.35)
        step.click_pos = Some((0.60, 0.45));
        step.drag_to_pos = Some((0.25, 0.35));

        let branding = BrandingConfig::default();
        let fonts = FontSet::load();
        let rendered = render_step_image(&src, &step, 12, &branding, &fonts, true);

        // Cropped image must match ActiveWindow dimensions (70% of 1920 x 1080 = 1344 x 756)
        assert_eq!(rendered.image.width(), 1344);
        assert_eq!(rendered.image.height(), 756);

        let (sx, sy) = rendered.click_pos.unwrap();
        let (tx, ty) = rendered.drag_to_pos.unwrap();
        assert!((sx - ((0.60 - 0.15) / 0.70)).abs() < 0.01);
        assert!((sy - ((0.45 - 0.10) / 0.70)).abs() < 0.01);
        assert!((tx - ((0.25 - 0.15) / 0.70)).abs() < 0.01);
        assert!((ty - ((0.35 - 0.10) / 0.70)).abs() < 0.01);

        // Midpoint along diagonal shaft inside cropped image MUST be painted!
        let mx = (((sx + tx) * 0.5) * rendered.image.width() as f32).round() as u32;
        let my = (((sy + ty) * 0.5) * rendered.image.height() as f32).round() as u32;
        let mid_px = rendered.image.get_pixel(mx, my);
        assert_ne!(
            mid_px,
            &Rgba([18, 22, 30, 255]),
            "ActiveWindow DragDrop arrow shaft must be visible at cropped midpoint ({mx},{my})"
        );
    }

    #[test]
    fn unicode_middle_dot_and_symbols_never_resolve_to_tofu() {
        let fonts = FontSet::load();
        if fonts.pick(false).is_some() {
            // Cloudflare's Katakana middle dot U+30FB & bullet operator U+2219 MUST resolve to real non-zero glyphs!
            for ch in ['\u{30FB}', '\u{2219}', '\u{2022}', '\u{00B7}', '→', '✓'] {
                let resolved = fonts.pick_glyph(false, ch);
                assert!(resolved.is_some(), "Expected clean glyph for {:?}", ch);
                let (font, mapped) = resolved.unwrap();
                assert_ne!(
                    font.lookup_glyph_index(mapped),
                    0,
                    "Char {:?} (mapped {:?}) fell back to .notdef tofu box!",
                    ch,
                    mapped
                );
            }
            // Zero-width space must be stripped cleanly
            assert!(fonts.pick_glyph(false, '\u{200B}').is_none());
        }
    }

    #[test]
    fn multi_highlight_frames_render_independently_alongside_click_circle() {
        let src = RgbaImage::from_pixel(1280, 720, Rgba([245, 247, 250, 255]));
        let mut step = Step::new_manual("Meerdere kaders", "Uitleg");
        step.kind = crate::model::StepKind::LeftClick;
        step.crop_mode = CropMode::FullScreen;
        step.show_click_indicator = true;
        step.click_pos = Some((0.50, 0.50));
        step.show_field_highlight = Some(true);
        let r1 = NormRect::new(0.12, 0.18, 0.16, 0.07);
        let r2 = NormRect::new(0.68, 0.72, 0.18, 0.07);
        step.highlight_rects = vec![r1, r2];
        let branding = BrandingConfig {
            accent_color: [37, 99, 235],
            show_step_numbers: true,
            ..Default::default()
        };
        let fonts = FontSet::load();

        let rendered = render_step_image(&src, &step, 4, &branding, &fonts, true);
        assert_eq!(rendered.highlight_rects.len(), 2);

        // Both frame regions AND the independent center click circle must show accent pixels!
        let has_accent = |x0: u32, y0: u32, x1: u32, y1: u32| -> bool {
            for y in y0..y1 {
                for x in x0..x1 {
                    let p = rendered.image.get_pixel(x, y);
                    if p[2] > 180 && p[0] < 120 {
                        return true;
                    }
                }
            }
            false
        };
        assert!(has_accent(140, 115, 380, 195), "First frame must render");
        assert!(has_accent(855, 505, 1125, 585), "Second frame must render");
        assert!(has_accent(610, 330, 670, 390), "Independent click circle must render");
    }
}

