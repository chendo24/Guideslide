import Foundation
import SwiftUI

// MARK: - Core Snapshot & Dispatch Envelopes

struct GSResponseEnvelope: Decodable {
    let ok: Bool
    let error: String?
    let message: String?
    let snapshot: GSCoreSnapshot?
    let path: String?
    let steps_changed: Int?
    let used_llm: Bool?
    let warnings_found: Int?
    let photos_checked: Int?
    let update: GSUpdateCheckResult?
    let extra: GSDispatchExtra?
}

struct GSDispatchExtra: Decodable {
    let step_id: String?
    let title: String?
    let steps: [GSStepPathInfo]?
}

struct GSStepPathInfo: Decodable {
    let index: Int
    let step_id: String
    let path: String?
    let kind: String?
    let click_pos: [Float]?
    let element_rect: GSNormRect?
    let blur_rects: [GSNormRect]?
    let typed_text: String?
    let app_name: String?
    let element_name: String?
}

struct GSCoreSnapshot: Codable {
    var project: GSProject
    var project_dir_name: String
    var project_dir_path: String
    var selected_step_id: String?
    var settings: GSAppSettings
    var library: [GSLibraryEntry]
    var can_undo: Bool
    var can_redo: Bool
    var effective_language: String
    var detected_system_language: String
    var ai_backend: String
    var ai_installed: [String: Bool]
    var app_version: String
}

// MARK: - Project & Steps

struct GSProject: Codable, Identifiable {
    var id: String
    var title: String
    var subtitle: String
    var introduction: String
    var ai_context: String
    var created_at: String
    var updated_at: String
    var steps: [GSStep]
    var branding: GSBrandingConfig
}

struct GSNormRect: Codable, Equatable {
    var x: Float
    var y: Float
    var w: Float
    var h: Float
}

struct GSUiElementInfo: Codable, Equatable {
    var name: String
    var control_type: String
    var app_name: String
    var window_title: String
    var is_password: Bool?
    var element_rect: GSNormRect?
    var window_rect: GSNormRect?
}

/// 1:1 mirror of Rust `CropMode` (`FullScreen`, `ActiveWindow`, `SmartZoom`).
enum GSCropMode: String, Codable, Equatable, CaseIterable, Hashable {
    case fullScreen = "FullScreen"
    case activeWindow = "ActiveWindow"
    case smartZoom = "SmartZoom"

    init(from decoder: Decoder) throws {
        if let single = try? decoder.singleValueContainer(),
           let str = try? single.decode(String.self) {
            self = GSCropMode(rawValue: str) ?? .smartZoom
            return
        }
        self = .smartZoom
    }

    func encode(to encoder: Encoder) throws {
        var c = encoder.singleValueContainer()
        try c.encode(self.rawValue)
    }

    var jsonValue: String { rawValue }
}

struct GSStep: Codable, Identifiable, Equatable {
    var id: String
    var kind: String
    var title: String
    var description: String
    var tip: String
    var timestamp: String
    var screenshot_file: String?
    var image_width: UInt32
    var image_height: UInt32
    var click_pos: [Float]?
    var ui_info: GSUiElementInfo
    var typed_text: String?
    var clipboard_text: String?
    var mask_typed_text: Bool
    var crop_mode: GSCropMode
    var zoom_level: Float
    var show_click_indicator: Bool
    var show_field_highlight: Bool?
    var blur_rects: [GSNormRect]
    var duration_secs: Float
    var flagged_misclick: Bool
    var check_note: String

    var effectiveFieldHighlight: Bool {
        show_field_highlight ?? (kind == "TypeText")
    }

    var hasScreenshot: Bool {
        if let s = screenshot_file, !s.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty {
            return true
        }
        return false
    }

    /// Mirrors Rust `render.rs:369-384` fallback synthetic box for TypeText steps without element_rect.
    var effectiveFieldRect: GSNormRect? {
        if let er = ui_info.element_rect {
            return er
        }
        guard kind == "TypeText" && effectiveFieldHighlight else { return nil }
        if let cp = click_pos, cp.count == 2 {
            let w: Float = 0.26
            let h: Float = 0.062
            let x = Swift.min(Swift.max(cp[0] - w * 0.5, 0.01), 0.99 - w)
            let y = Swift.min(Swift.max(cp[1] - h * 0.5, 0.01), 0.99 - h)
            return GSNormRect(x: x, y: y, w: w, h: h)
        }
        return nil
    }
}

// MARK: - Settings & Profiles

struct GSBrandingConfig: Codable, Equatable {
    var accent_color: [UInt8]
    var company_name: String
    var show_step_numbers: Bool
    var font_name: String
    var logo_path: String?
    var docx_template_path: String?
    var pptx_template_path: String?
    var logo_source_name: String?
    var docx_source_name: String?
    var pptx_source_name: String?

    var swiftUIColor: Color {
        guard accent_color.count == 3 else { return Color(red: 43/255, green: 89/255, blue: 240/255) }
        return Color(
            red: Double(accent_color[0]) / 255.0,
            green: Double(accent_color[1]) / 255.0,
            blue: Double(accent_color[2]) / 255.0
        )
    }

    /// Readable tint color for controls in dark mode (lifts very dark ink accents cleanly).
    func readableControlColor(darkMode: Bool) -> Color {
        guard accent_color.count == 3 else { return swiftUIColor }
        var r = Double(accent_color[0]) / 255.0
        var g = Double(accent_color[1]) / 255.0
        var b = Double(accent_color[2]) / 255.0
        if darkMode {
            let lum = 0.2126 * r + 0.7152 * g + 0.0722 * b
            if lum < 0.32 {
                let lift = lum < 0.12 ? 0.65 : 0.38
                r = r + (1.0 - r) * lift
                g = g + (1.0 - g) * lift
                b = b + (1.0 - b) * lift
            }
        }
        return Color(red: r, green: g, blue: b)
    }
}

struct GSStyleProfile: Codable, Identifiable, Equatable {
    var id: String
    var name: String
    var branding: GSBrandingConfig
}

struct GSAiConfig: Codable, Equatable {
    var builtin_preset: String
    var tone: String
    var custom_instructions: String
}

struct GSAppSettings: Codable, Equatable {
    var branding: GSBrandingConfig
    var profiles: [GSStyleProfile]
    var active_profile_id: String
    var ai: GSAiConfig
    var default_crop_mode: GSCropMode
    var capture_shortcuts: Bool
    var dark_mode: Bool
    var mp4_quality: String
    var video_pace: String
    var auto_check_updates: Bool
    var language: String
}

struct GSLibraryEntry: Codable, Identifiable, Equatable {
    var id: String { dir_name }
    var project_id: String?
    var dir_name: String
    var title: String
    var step_count: Int
    var updated_at: String
    var has_cover: Bool

    enum CodingKeys: String, CodingKey {
        case project_id = "id"
        case dir_name
        case title
        case step_count
        case updated_at
        case has_cover
    }
}

// MARK: - Updates & OCR (1:1 parity with Rust `ScreenshotAnalysis`)

struct GSUpdateAsset: Codable {
    var name: String
    var url: String
    var sha256: String
    var size: UInt64
}

struct GSUpdateCheckResult: Codable {
    var current_version: String
    var latest_version: String
    var update_available: Bool
    var install_mode: String
    var install_mode_label: String
    var notes: String
    var published_at: String
    var release_url: String
    var download_asset: GSUpdateAsset?
    var uses_installer: Bool
}

struct GSMp4Spec: Decodable {
    var ok: Bool
    var width: UInt32
    var height: UInt32
    var fps: UInt32
    var bitrate: UInt32
}

/// 1:1 mirror of Rust `local_ocr::ScreenshotAnalysis` so ALL Apple Vision results,
/// privacy hints, blank/duplicate checks, and warnings serialize cleanly into Rust.
struct GSScreenshotAnalysis: Codable {
    var clicked_label: String?
    var clicked_label_exact: Bool = false
    var input_field_label: String?
    var screen_headings: [String] = []
    var context_snippets: [String] = []
    var same_as_previous_screen: Bool = false
    var looks_blank_screen: Bool = false
    var click_on_empty_space: Bool = false
    var typed_text_visible: Bool?
    var sensitive_hits: [String] = []
    var check_warning: String = ""
    var should_flag: Bool = false
    var photo_checked: Bool = false
    var ocr_available: Bool = false
}

// MARK: - Shared Crop Calculation (Bit-for-bit parity with Rust `src/render.rs:197-268`)

enum GSCropMath {
    static func computeNormalizedCrop(
        cropMode: GSCropMode,
        zoomLevel: Double,
        clickPos: CGPoint?,
        elementRect: GSNormRect?,
        windowRect: GSNormRect?,
        stepKind: String,
        isPanning: Bool = false
    ) -> CGRect {
        switch cropMode {
        case .fullScreen:
            return CGRect(x: 0, y: 0, width: 1, height: 1)

        case .activeWindow:
            if let wr = windowRect {
                let x0 = Swift.min(Swift.max(CGFloat(wr.x), 0.0), 1.0)
                let y0 = Swift.min(Swift.max(CGFloat(wr.y), 0.0), 1.0)
                let x1 = Swift.min(Swift.max(CGFloat(wr.x + wr.w), x0), 1.0)
                let y1 = Swift.min(Swift.max(CGFloat(wr.y + wr.h), y0), 1.0)
                let cw = x1 - x0
                let ch = y1 - y0
                if cw > 0.1 && ch > 0.1 {
                    return CGRect(x: x0, y: y0, width: cw, height: ch)
                }
            }
            return CGRect(x: 0, y: 0, width: 1, height: 1)

        case .smartZoom:
            let z = Swift.min(Swift.max(zoomLevel, 1.0), 5.0)
            guard z > 1.02 else { return CGRect(x: 0, y: 0, width: 1, height: 1) }
            let cw = 1.0 / z
            let ch = 1.0 / z

            let center: CGPoint
            if let cp = clickPos {
                center = cp
            } else if let er = elementRect {
                let cx: CGFloat
                if stepKind == "TypeText" {
                    cx = Swift.min(Swift.max(CGFloat(er.x) + Swift.min(CGFloat(er.w) * 0.5, 0.14), 0.0), 1.0)
                } else {
                    cx = CGFloat(er.x + er.w * 0.5)
                }
                center = CGPoint(x: cx, y: CGFloat(er.y + er.h * 0.5))
            } else {
                center = CGPoint(x: 0.5, y: 0.5)
            }

            var x = Swift.min(Swift.max(center.x - cw * 0.5, 0.0), 1.0 - cw)
            let y = Swift.min(Swift.max(center.y - ch * 0.5, 0.0), 1.0 - ch)

            if stepKind == "TypeText", let er = elementRect, !isPanning {
                let focusNear: Bool = clickPos.map { p in
                    p.x >= CGFloat(er.x) - 0.05 && p.x <= CGFloat(er.x + er.w) + 0.05 &&
                    p.y >= CGFloat(er.y) - 0.08 && p.y <= CGFloat(er.y + er.h) + 0.08
                } ?? true
                if focusNear {
                    let desiredLeft = Swift.max(0.0, CGFloat(er.x) - 0.04)
                    if x > desiredLeft {
                        x = Swift.min(1.0 - cw, desiredLeft)
                    }
                }
            }
            return CGRect(x: x, y: y, width: cw, height: ch)
        }
    }
}
