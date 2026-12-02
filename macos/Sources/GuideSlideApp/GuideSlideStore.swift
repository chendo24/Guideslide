import AppKit
import Foundation
import Observation
import SwiftUI
import UniformTypeIdentifiers

enum GSStudioScreen {
    case library
    case editor
}

enum GSEditorMode {
    case slide
    case document
}

struct GSToast: Identifiable, Equatable {
    let id = UUID()
    let kind: String // "success" | "info" | "error"
    let title: String
    let message: String
}

struct GSProgressBanner: Equatable {
    let task: String
    var progress: Double
    var message: String
    var canCancel: Bool
}

@Observable
@MainActor
final class GuideSlideStore {
    let bridge: RustBridge
    let l10n = L10n()
    let recorder = MacRecorderService()
    private let floatingBar = FloatingRecorderPanelController()

    var snapshot: GSCoreSnapshot
    var screen: GSStudioScreen = .editor
    var editorMode: GSEditorMode = .slide
    var showCoverEditor: Bool = false

    var showExportSheet: Bool = false
    var showSettingsSheet: Bool = false
    var settingsTab: Int = 0
    var showPermissionAlert: Bool = false

    var isRecording: Bool = false
    var isRecordingPaused: Bool = false

    var progressBanner: GSProgressBanner?
    var toast: GSToast?
    var updateInfo: GSUpdateCheckResult?
    var imageRevision: Int = 0

    // Bounded in-memory image caches
    private var stepImageCache: [String: NSImage] = [:]
    private var coverImageCache: [String: NSImage] = [:]

    init() {
        let locale = L10n.preferredOSLocale
        let b = RustBridge(osLocale: locale)
        self.bridge = b
        self.snapshot = (try? b.snapshot()) ?? Self.fallbackSnapshot()
        syncLocalization()
        if snapshot.project.steps.isEmpty && !snapshot.library.isEmpty {
            screen = .library
        }
        wireRecorderCallbacks()

        if snapshot.settings.auto_check_updates {
            Task { [weak self] in
                try? await Task.sleep(nanoseconds: 2_000_000_000)
                await self?.checkForUpdates(manual: false)
            }
        }
    }

    private func syncLocalization() {
        l10n.activeCode = snapshot.effective_language
        l10n.detectedSystemCode = snapshot.detected_system_language
    }

    private func wireRecorderCallbacks() {
        recorder.onNewStep = { [weak self] evt in
            guard let self else { return }
            var payload: [String: Any] = [
                "kind": evt.kind,
                "app_name": evt.appName,
                "window_title": evt.windowTitle,
                "element_name": evt.elementName,
                "control_type": evt.controlType,
                "is_password": evt.isPassword
            ]
            if let cp = evt.clickPos {
                payload["click_pos"] = [cp.0, cp.1]
            }
            if let er = evt.elementRect {
                payload["element_rect"] = ["x": er.x, "y": er.y, "w": er.w, "h": er.h]
            }
            if let t = evt.typedText { payload["typed_text"] = t }
            if let c = evt.clipboardText { payload["clipboard_text"] = c }
            if let png = evt.imagePNG {
                payload["image_png_base64"] = png.base64EncodedString()
                payload["image_width"] = evt.imageWidth
                payload["image_height"] = evt.imageHeight
            }
            self.dispatch("append_recorded_step", payload: payload, refreshImages: true)
        }

        recorder.onUpgradeDoubleClick = { [weak self] in
            self?.dispatch("upgrade_last_double_click", payload: [:])
        }

        recorder.onUpgradeTypedText = { [weak self] text, isPwd, png in
            guard let self else { return }
            var payload: [String: Any] = [
                "typed_text": text,
                "is_password": isPwd
            ]
            if let png {
                payload["image_png_base64"] = png.base64EncodedString()
            }
            self.dispatch("upgrade_last_typed_text", payload: payload, refreshImages: true)
        }
    }

    // MARK: - Dispatch helper

    @discardableResult
    func dispatch(
        _ cmd: String,
        payload: [String: Any] = [:],
        refreshImages: Bool = false,
        showMessageToast: Bool = false
    ) -> GSResponseEnvelope? {
        do {
            let env = try bridge.dispatch(cmd: cmd, payload: payload)
            if let snap = env.snapshot {
                self.snapshot = snap
                syncLocalization()
            }
            if refreshImages {
                stepImageCache.removeAll()
                coverImageCache.removeAll()
                imageRevision += 1
            }
            if showMessageToast, let msg = env.message, !msg.isEmpty {
                showToast(kind: "success", title: "GuideSlide", message: msg)
            }
            return env
        } catch {
            showToast(kind: "error", title: l10n.t("error_title", fallback: "Fout"), message: error.localizedDescription)
            return nil
        }
    }

    func showToast(kind: String, title: String, message: String) {
        let item = GSToast(kind: kind, title: title, message: message)
        toast = item
        Task { [weak self] in
            try? await Task.sleep(nanoseconds: 4_500_000_000)
            if self?.toast?.id == item.id {
                self?.toast = nil
            }
        }
    }

    // MARK: - Selection & Navigation

    var selectedStep: GSStep? {
        if let sid = snapshot.selected_step_id,
           let s = snapshot.project.steps.first(where: { $0.id == sid }) {
            return s
        }
        return snapshot.project.steps.first
    }

    var selectedStepIndex: Int? {
        guard let sid = selectedStep?.id else { return nil }
        return snapshot.project.steps.firstIndex(where: { $0.id == sid })
    }

    func selectStep(_ id: String) {
        showCoverEditor = false
        dispatch("select_step", payload: ["step_id": id])
    }

    func selectStepRelative(_ delta: Int) {
        let steps = snapshot.project.steps
        guard !steps.isEmpty else { return }
        let cur = selectedStepIndex ?? 0
        let next = min(max(cur + delta, 0), steps.count - 1)
        selectStep(steps[next].id)
    }

    // MARK: - Native Image Loading

    func stepImage(stepId: String, thumb: Bool, includeBlur: Bool = true) -> NSImage? {
        let key = "\(stepId)_\(thumb ? "t" : "f")_\(includeBlur ? "b" : "r")_\(imageRevision)"
        if let cached = stepImageCache[key] {
            return cached
        }
        guard let data = bridge.renderStepPNG(stepId: stepId, thumb: thumb, includeBlur: includeBlur),
              let img = NSImage(data: data) else {
            return nil
        }
        if stepImageCache.count > 48 {
            stepImageCache.removeAll()
        }
        stepImageCache[key] = img
        return img
    }

    func coverImage(dirName: String) -> NSImage? {
        let key = "\(dirName)_\(imageRevision)"
        if let cached = coverImageCache[key] {
            return cached
        }
        guard let data = bridge.renderCoverJPEG(dirName: dirName),
              let img = NSImage(data: data) else {
            return nil
        }
        if coverImageCache.count > 40 {
            coverImageCache.removeAll()
        }
        coverImageCache[key] = img
        return img
    }

    // MARK: - Recording Flow

    func startRecording(freshManual: Bool) {
        if !MacRecorderService.hasScreenRecordingPermission() || !MacRecorderService.hasAccessibilityPermission() {
            showPermissionAlert = true
            return
        }
        if freshManual {
            dispatch("create_new_guide", payload: ["title": l10n.t("untitled_manual", fallback: "Nieuwe handleiding")], refreshImages: true)
            screen = .editor
            showCoverEditor = false
        }
        recorder.captureShortcuts = snapshot.settings.capture_shortcuts
        guard recorder.start() else {
            showPermissionAlert = true
            return
        }
        isRecording = true
        isRecordingPaused = false
        floatingBar.show(store: self)
        NSApp.windows.first(where: { !($0 is NSPanel) })?.miniaturize(nil)
    }

    func togglePauseRecording() {
        isRecordingPaused.toggle()
        recorder.isPaused = isRecordingPaused
    }

    func captureManualRecordingShot() {
        recorder.captureManualShot()
    }

    func stopRecording() {
        recorder.stop()
        isRecording = false
        isRecordingPaused = false
        floatingBar.hide()
        NSApp.activate(ignoringOtherApps: true)
        NSApp.windows.first(where: { !($0 is NSPanel) })?.deminiaturize(nil)
        screen = .editor
        showCoverEditor = false
        showToast(
            kind: "success",
            title: l10n.t("rec_label", fallback: "Opname"),
            message: "\(snapshot.project.steps.count) \(snapshot.project.steps.count == 1 ? l10n.t("dia_one", fallback: "dia") : l10n.t("dia_many", fallback: "dia's")) vastgelegd."
        )
    }

    // MARK: - Files, Drag & Drop, Clipboard Image Paste

    func openExternalURLs(_ urls: [URL]) {
        for url in urls {
            let ext = url.pathExtension.lowercased()
            if ext == "guideslide" {
                dispatch("import_manual_bundle", payload: ["input_path": url.path], refreshImages: true, showMessageToast: true)
                screen = .editor
                showCoverEditor = false
            } else if ext == "gsconfig" {
                dispatch("import_settings_bundle", payload: ["input_path": url.path], refreshImages: true, showMessageToast: true)
            } else if ["png", "jpg", "jpeg", "webp", "bmp"].contains(ext) {
                dispatch("open_external_file", payload: ["path": url.path], refreshImages: true, showMessageToast: true)
                screen = .editor
            }
        }
    }

    func pasteImageFromClipboard() -> Bool {
        let pb = NSPasteboard.general
        guard let img = NSImage(pasteboard: pb),
              let tiff = img.tiffRepresentation,
              let rep = NSBitmapImageRep(data: tiff),
              let png = rep.representation(using: .png, properties: [:]) else {
            return false
        }
        guard let sid = selectedStep?.id else {
            // No step yet -> add a note step first then paste photo onto it!
            let env = dispatch("add_note_step", payload: ["title": l10n.t("kind_note", fallback: "Notitie")])
            if let newId = env?.extra?.step_id {
                dispatch(
                    "replace_step_image_base64",
                    payload: ["step_id": newId, "png_base64": png.base64EncodedString()],
                    refreshImages: true,
                    showMessageToast: true
                )
                return true
            }
            return false
        }
        dispatch(
            "replace_step_image_base64",
            payload: ["step_id": sid, "png_base64": png.base64EncodedString()],
            refreshImages: true,
            showMessageToast: true
        )
        return true
    }

    func pickReplacementPhoto(for stepId: String) {
        let panel = NSOpenPanel()
        panel.allowedContentTypes = [.png, .jpeg, .webP, .bmp]
        panel.allowsMultipleSelection = false
        if panel.runModal() == .OK, let url = panel.url {
            dispatch("replace_step_image_path", payload: ["step_id": stepId, "path": url.path], refreshImages: true, showMessageToast: true)
        }
    }

    func pickManualImport() {
        let panel = NSOpenPanel()
        panel.allowedContentTypes = [UTType(filenameExtension: "guideslide") ?? .zip]
        panel.allowsMultipleSelection = false
        if panel.runModal() == .OK, let url = panel.url {
            openExternalURLs([url])
        }
    }

    func pickSettingsBundleImport() {
        let panel = NSOpenPanel()
        panel.allowedContentTypes = [UTType(filenameExtension: "gsconfig") ?? .zip]
        panel.allowsMultipleSelection = false
        if panel.runModal() == .OK, let url = panel.url {
            openExternalURLs([url])
        }
    }

    func exportSettingsBundleWithPanel() {
        let panel = NSSavePanel()
        panel.nameFieldStringValue = "GuideSlide-Sjablonen.gsconfig"
        panel.allowedContentTypes = [UTType(filenameExtension: "gsconfig") ?? .data]
        if panel.runModal() == .OK, let url = panel.url {
            dispatch("export_settings_bundle", payload: ["output_path": url.path], showMessageToast: true)
        }
    }

    func importBrandFileWithPanel() {
        let panel = NSOpenPanel()
        panel.allowedContentTypes = [.png, .jpeg, .webP, UTType(filenameExtension: "docx") ?? .data, UTType(filenameExtension: "pptx") ?? .data, UTType(filenameExtension: "potx") ?? .data]
        panel.allowsMultipleSelection = false
        if panel.runModal() == .OK, let url = panel.url {
            dispatch("import_brand_file", payload: ["path": url.path], refreshImages: true, showMessageToast: true)
        }
    }

    // MARK: - Exports (6 formats including Apple Silicon hardware H.264 MP4)

    func runExport(format: String, profileId: String?, mp4Quality: String, videoPace: String) {
        let slug = snapshot.project.title
            .replacingOccurrences(of: "/", with: "-")
            .replacingOccurrences(of: ":", with: "-")
            .trimmingCharacters(in: .whitespacesAndNewlines)
        let baseName = slug.isEmpty ? "Handleiding" : slug

        let ext = format == "guideslide" ? "guideslide" : format
        let panel = NSSavePanel()
        panel.nameFieldStringValue = "\(baseName).\(ext)"
        if let ut = UTType(filenameExtension: ext) {
            panel.allowedContentTypes = [ut]
        }
        guard panel.runModal() == .OK, let url = panel.url else { return }

        showExportSheet = false
        progressBanner = GSProgressBanner(
            task: "export",
            progress: 0.05,
            message: "\(format.uppercased()) genereren…",
            canCancel: false
        )

        let bridge = self.bridge
        let outPath = url.path
        let paceSecs: Float = switch videoPace {
        case "Fast": 2.8
        case "Calm": 5.5
        default: 4.0
        }

        Task.detached(priority: .userInitiated) {
            do {
                if format == "mp4" {
                    try MacMp4Encoder.exportMP4(
                        bridge: bridge,
                        outputPath: outPath,
                        quality: mp4Quality,
                        paceSecs: paceSecs,
                        profileId: profileId
                    ) { frac, msg in
                        Task { @MainActor [weak self] in
                            self?.progressBanner = GSProgressBanner(
                                task: "export",
                                progress: Double(frac),
                                message: msg,
                                canCancel: false
                            )
                        }
                    }
                } else {
                    try bridge.exportDocument(format: format, outputPath: outPath, profileId: profileId)
                }

                await MainActor.run { [weak self] in
                    self?.progressBanner = nil
                    self?.showToast(
                        kind: "success",
                        title: self?.l10n.t("export", fallback: "Exporteren") ?? "Exporteren",
                        message: "Opgeslagen als \(url.lastPathComponent)"
                    )
                    NSWorkspace.shared.activateFileViewerSelecting([url])
                }
            } catch {
                await MainActor.run { [weak self] in
                    self?.progressBanner = nil
                    self?.showToast(kind: "error", title: "Export mislukt", message: error.localizedDescription)
                }
            }
        }
    }

    // MARK: - Local AI (Apple Silicon Metal GPU + Apple Vision OCR)

    func installAIModel(preset: String) {
        progressBanner = GSProgressBanner(task: "ai_install", progress: 0.02, message: "Schrijfhulp downloaden…", canCancel: true)
        let bridge = self.bridge
        Task.detached(priority: .userInitiated) {
            do {
                let msg = try bridge.installAI(preset: preset) { frac, txt in
                    Task { @MainActor [weak self] in
                        self?.progressBanner = GSProgressBanner(task: "ai_install", progress: Double(frac), message: txt, canCancel: true)
                    }
                }
                let snap = try bridge.snapshot()
                await MainActor.run { [weak self] in
                    self?.snapshot = snap
                    self?.progressBanner = nil
                    self?.showToast(kind: "success", title: "Schrijfhulp klaar", message: msg)
                }
            } catch {
                await MainActor.run { [weak self] in
                    self?.progressBanner = nil
                    self?.showToast(kind: "error", title: "Download", message: error.localizedDescription)
                }
            }
        }
    }

    func runAIPolish(singleStepId: String?, offlineOnly: Bool) {
        let preset = snapshot.settings.ai.builtin_preset
        if !offlineOnly && !(snapshot.ai_installed[preset] ?? false) {
            installAIModel(preset: preset)
            return
        }

        let stepsEnv = dispatch("list_project_screenshot_paths")
        let stepInfos = stepsEnv?.extra?.steps ?? []
        let bridge = self.bridge

        progressBanner = GSProgressBanner(
            task: "ai_polish",
            progress: 0.04,
            message: offlineOnly ? "Foto's controleren met Apple Vision…" : "Schrijfhulp starten (\(snapshot.ai_backend))…",
            canCancel: true
        )

        Task.detached(priority: .userInitiated) {
            do {
                let analyses = MacVisionOCR.analyzeSteps(stepInfos, onlyStepId: singleStepId) { frac, msg in
                    Task { @MainActor [weak self] in
                        self?.progressBanner = GSProgressBanner(task: "ai_polish", progress: Double(frac), message: msg, canCancel: true)
                    }
                }
                let res = try bridge.polishAI(
                    singleStepId: singleStepId,
                    analyses: analyses,
                    offlineOnly: offlineOnly
                ) { frac, msg in
                    Task { @MainActor [weak self] in
                        self?.progressBanner = GSProgressBanner(task: "ai_polish", progress: Double(frac), message: msg, canCancel: true)
                    }
                }

                await MainActor.run { [weak self] in
                    guard let self else { return }
                    if let snap = res.snapshot {
                        self.snapshot = snap
                        self.syncLocalization()
                    }
                    self.progressBanner = nil
                    let changed = res.steps_changed ?? 0
                    self.showToast(
                        kind: "success",
                        title: self.l10n.t("ai_assistant", fallback: "Schrijfhulp"),
                        message: changed > 0
                            ? "\(changed) dia('s) bijgewerkt met \(self.snapshot.ai_backend)."
                            : "Alle teksten stonden al netjes."
                    )
                }
            } catch {
                await MainActor.run { [weak self] in
                    self?.progressBanner = nil
                    let msg = error.localizedDescription
                    if !msg.contains("__GUIDESLIDE_CANCELLED__") {
                        self?.showToast(kind: "error", title: "Schrijfhulp", message: msg)
                    }
                }
            }
        }
    }

    func cancelActiveTask() {
        bridge.cancelAI()
        bridge.cancelUpdate()
        progressBanner = nil
    }

    // MARK: - Open-Source OTA Updates

    func checkForUpdates(manual: Bool) async {
        let bridge = self.bridge
        let result = await Task.detached(priority: .utility) { () -> Result<GSUpdateCheckResult, Error> in
            Result { try bridge.checkForUpdates() }
        }.value

        switch result {
        case .success(let info):
            self.updateInfo = info
            if manual {
                showToast(
                    kind: "info",
                    title: "Updates",
                    message: info.update_available
                        ? "Nieuwe versie v\(info.latest_version) beschikbaar!"
                        : "Je gebruikt al de nieuwste versie (v\(info.current_version))."
                )
            }
        case .failure(let err):
            if manual {
                showToast(kind: "error", title: "Updates", message: err.localizedDescription)
            }
        }
    }

    func downloadAndInstallUpdate() {
        guard let info = updateInfo else { return }
        progressBanner = GSProgressBanner(task: "update", progress: 0.05, message: "Update downloaden vanaf GitHub…", canCancel: true)
        let bridge = self.bridge
        Task.detached(priority: .userInitiated) {
            do {
                try bridge.downloadAndOpenUpdate(info: info) { frac, msg in
                    Task { @MainActor [weak self] in
                        self?.progressBanner = GSProgressBanner(task: "update", progress: Double(frac), message: msg, canCancel: true)
                    }
                }
                await MainActor.run { [weak self] in
                    self?.progressBanner = nil
                    self?.showToast(kind: "success", title: "Update geopend", message: "Sleep GuideSlide naar Programma's om bij te werken.")
                }
            } catch {
                await MainActor.run { [weak self] in
                    self?.progressBanner = nil
                    self?.showToast(kind: "error", title: "Update", message: error.localizedDescription)
                }
            }
        }
    }

    private static func fallbackSnapshot() -> GSCoreSnapshot {
        let brand = GSBrandingConfig(accent_color: [37, 99, 235], company_name: "", show_step_numbers: true, font_name: "SF Pro")
        let prof = GSStyleProfile(id: "default", name: "Standaard", branding: brand)
        let settings = GSAppSettings(
            branding: brand,
            profiles: [prof],
            active_profile_id: "default",
            ai: GSAiConfig(builtin_preset: "Qwen15B", tone: "Vriendelijk (je/jij)", custom_instructions: ""),
            default_crop_mode: .smartZoom,
            capture_shortcuts: true,
            dark_mode: false,
            mp4_quality: "FullHd1080p",
            video_pace: "Normal",
            auto_check_updates: true,
            language: "auto"
        )
        let proj = GSProject(
            id: UUID().uuidString,
            title: "Nieuwe handleiding",
            subtitle: "",
            introduction: "",
            ai_context: "",
            created_at: "",
            updated_at: "",
            steps: [],
            branding: brand
        )
        return GSCoreSnapshot(
            project: proj,
            project_dir_name: "default",
            project_dir_path: "",
            selected_step_id: nil,
            settings: settings,
            library: [],
            can_undo: false,
            can_redo: false,
            effective_language: "nl",
            detected_system_language: "nl",
            ai_backend: RustBridge.aiBackendLabel(),
            ai_installed: [:],
            app_version: RustBridge.appVersion()
        )
    }
}
