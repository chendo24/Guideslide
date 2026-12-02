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
    let steps: [GSStepPathInfo]?
}

struct GSStepPathInfo: Decodable {
    let index: Int
    let step_id: String
    let path: String?
    let kind: String?
    let click_pos: [Float]?
    let element_rect: GSNormRect?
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
    var element_rect: GSNormRect?
}

enum GSCropMode: Codable, Equatable {
    case fullScreen
    case smartZoom
    case custom(GSNormRect)

    enum CodingKeys: String, CodingKey {
        case Custom
    }

    init(from decoder: Decoder) throws {
        if let single = try? decoder.singleValueContainer(),
           let str = try? single.decode(String.self) {
            if str == "FullScreen" {
                self = .fullScreen
                return
            }
            if str == "SmartZoom" {
                self = .smartZoom
                return
            }
        }
        let container = try decoder.container(keyedBy: CodingKeys.self)
        if let rect = try container.decodeIfPresent(GSNormRect.self, forKey: .Custom) {
            self = .custom(rect)
            return
        }
        self = .smartZoom
    }

    func encode(to encoder: Encoder) throws {
        switch self {
        case .fullScreen:
            var c = encoder.singleValueContainer()
            try c.encode("FullScreen")
        case .smartZoom:
            var c = encoder.singleValueContainer()
            try c.encode("SmartZoom")
        case .custom(let rect):
            var c = encoder.container(keyedBy: CodingKeys.self)
            try c.encode(rect, forKey: .Custom)
        }
    }

    var modeTag: String {
        switch self {
        case .fullScreen: return "FullScreen"
        case .smartZoom: return "SmartZoom"
        case .custom: return "Custom"
        }
    }

    var jsonValue: Any {
        switch self {
        case .fullScreen: return "FullScreen"
        case .smartZoom: return "SmartZoom"
        case .custom(let r):
            return ["Custom": ["x": r.x, "y": r.y, "w": r.w, "h": r.h]]
        }
    }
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
        guard accent_color.count == 3 else { return Color.accentColor }
        return Color(
            red: Double(accent_color[0]) / 255.0,
            green: Double(accent_color[1]) / 255.0,
            blue: Double(accent_color[2]) / 255.0
        )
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
    var id: String
    var dir_name: String
    var title: String
    var step_count: Int
    var updated_at: String
    var has_cover: Bool
}

// MARK: - Updates & OCR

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

struct GSScreenshotAnalysis: Codable {
    var clicked_label: String?
    var clicked_label_exact: Bool = false
    var context_snippets: [String] = []
    var screen_headings: [String] = []
    var typed_text_visible: Bool?
    var likely_duplicate: Bool = false
    var likely_empty_click: Bool = false
    var privacy_hint: String?
    var warning_note: String = ""
}
