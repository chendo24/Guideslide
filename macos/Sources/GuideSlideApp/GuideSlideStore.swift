import AppKit
import Foundation
import Observation
import SwiftUI
import UniformTypeIdentifiers

enum GSStudioScreen: Equatable {
    case library
    case editor
}

enum GSEditorMode: String, CaseIterable, Equatable {
    case slide
    case document
}

enum GSSettingsSection: String, CaseIterable, Identifiable {
    case templates
    case ai
    case general
    case updates

    var id: String { rawValue }
}

enum GSActiveTask: Equatable {
    case aiInstall(id: UUID, preset: String, progress: Double, message: String)
    case aiPolish(id: UUID, singleStepId: String?, progress: Double, message: String)
    case export(id: UUID, format: String, progress: Double, message: String)
    case updateDownload(id: UUID, version: String, progress: Double, message: String)

    var taskId: UUID {
        switch self {
        case .aiInstall(let id, _, _, _): return id
        case .aiPolish(let id, _, _, _): return id
        case .export(let id, _, _, _): return id
        case .updateDownload(let id, _, _, _): return id
        }
    }

    var progress: Double {
        switch self {
        case .aiInstall(_, _, let p, _): return p
        case .aiPolish(_, _, let p, _): return p
        case .export(_, _, let p, _): return p
        case .updateDownload(_, _, let p, _): return p
        }
    }

    var message: String {
        switch self {
        case .aiInstall(_, _, _, let m): return m
        case .aiPolish(_, _, _, let m): return m
        case .export(_, _, _, let m): return m
        case .updateDownload(_, _, _, let m): return m
        }
    }

    var canCancel: Bool {
        switch self {
        case .aiInstall, .aiPolish, .updateDownload: return true
        case .export(_, let fmt, _, _): return fmt == "mp4"
        }
    }
}

struct GSExportResult: Equatable {
    let format: String
    let fileURL: URL
}

struct GSToast: Identifiable, Equatable {
    let id = UUID()
    let kind: String // "success" | "info" | "error"
    let title: String
    let message: String
}

/// Thread-safe, `@ObservationIgnored` image cache so reading/writing images NEVER mutates
/// SwiftUI `@Observable` state inside `View.body`!
final class GSImageCache: @unchecked Sendable {
    private let stepCache = NSCache<NSString, NSImage>()
    private let coverCache = NSCache<NSString, NSImage>()

    init() {
        stepCache.countLimit = 48
        coverCache.countLimit = 40
    }

    func getStep(_ key: String) -> NSImage? {
        stepCache.object(forKey: key as NSString)
    }

    func setStep(_ key: String, image: NSImage) {
        stepCache.setObject(image, forKey: key as NSString)
    }

    func getCover(_ key: String) -> NSImage? {
        coverCache.object(forKey: key as NSString)
    }

    func setCover(_ key: String, image: NSImage) {
        coverCache.setObject(image, forKey: key as NSString)
    }

    func clearAllSteps() {
        stepCache.removeAllObjects()
    }

    func clearAllCovers() {
        coverCache.removeAllObjects()
    }
}

private final class GSAtomicCancelFlag: @unchecked Sendable {
    private let lock = NSLock()
    private var cancelled = false

    func set(_ value: Bool) {
        lock.withLock { cancelled = value }
    }

    func isSet() -> Bool {
        lock.withLock { cancelled }
    }
}

@Observable
@MainActor
final class GuideSlideStore {
    let bridge: RustBridge
    let l10n = L10n()
    let recorder = MacRecorderService()
    @ObservationIgnored private let floatingBar = FloatingRecorderPanelController()
    @ObservationIgnored private let imageCache = GSImageCache()
    @ObservationIgnored private weak var studioWindow: NSWindow?

    // Pending text save flush callback registered by active editor view
    @ObservationIgnored var pendingTextFlush: (() -> Void)?

    // Active task cancellation flag for MP4 export (thread-safe & Swift 6 Sendable)
    @ObservationIgnored private let mp4CancelFlag = GSAtomicCancelFlag()

    var snapshot: GSCoreSnapshot
    var screen: GSStudioScreen = .editor
    var editorMode: GSEditorMode = .slide
    var showCoverEditor: Bool = false

    var showExportSheet: Bool = false
    var showPermissionsSheet: Bool = false
    var settingsSection: GSSettingsSection = .templates
    var pendingRecordFreshManual: Bool = false

    var isRecording: Bool = false
    var isRecordingPaused: Bool = false
    var lastRecordedToastText: String?

    var activeTask: GSActiveTask?
    var lastExportResult: GSExportResult?
    var isCheckingUpdates: Bool = false
    var toast: GSToast?
    var updateInfo: GSUpdateCheckResult?

    /// Per-step cache version token so editing Dia 3 only re-renders Dia 3 (never nukes all 30 steps).
    var stepImageRevisions: [String: Int] = [:]
    var coverRevision: Int = 0

    var appTint: Color {
        snapshot.settings.branding.readableControlColor(darkMode: snapshot.settings.dark_mode)
    }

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
                try? await Task.sleep(nanoseconds: 2_200_000_000)
                await self?.checkForUpdates(manual: false)
            }
        }
    }

    func registerStudioWindow(_ window: NSWindow?) {
        if let w = window, !(w is NSPanel) {
            studioWindow = w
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
            if let wr = evt.windowRect {
                payload["window_rect"] = ["x": wr.x, "y": wr.y, "w": wr.w, "h": wr.h]
            }
            if let t = evt.typedText { payload["typed_text"] = t }
            if let c = evt.clipboardText { payload["clipboard_text"] = c }
            if let png = evt.imagePNG {
                payload["image_png_base64"] = png.base64EncodedString()
                payload["image_width"] = evt.imageWidth
                payload["image_height"] = evt.imageHeight
            }
            let env = self.dispatch("append_recorded_step", payload: payload, invalidateStepId: nil, invalidateAllImages: false)
            if let sid = env?.extra?.step_id {
                self.invalidateStepImage(sid)
            }
            if let title = env?.extra?.title, !title.isEmpty {
                self.flashRecordedHudChip(title)
            }
        }

        recorder.onUpgradeDoubleClick = { [weak self] in
            self?.dispatch("upgrade_last_double_click", payload: [:])
        }

        recorder.onUpgradeTypedText = { [weak self] text, isPwd, appName, png in
            guard let self else { return }
            var payload: [String: Any] = [
                "typed_text": text,
                "is_password": isPwd,
                "app_name": appName
            ]
            if let png {
                payload["image_png_base64"] = png.base64EncodedString()
            }
            self.dispatch("upgrade_last_typed_text", payload: payload)
            if let lastId = self.snapshot.project.steps.last?.id {
                self.invalidateStepImage(lastId)
            }
        }
    }

    private func flashRecordedHudChip(_ text: String) {
        lastRecordedToastText = text
        Task { [weak self] in
            try? await Task.sleep(nanoseconds: 1_800_000_000)
            if self?.lastRecordedToastText == text {
                self?.lastRecordedToastText = nil
            }
        }
    }

    // MARK: - Dispatch & Cache Invalidation

    func invalidateStepImage(_ stepId: String) {
        stepImageRevisions[stepId, default: 0] += 1
        imageCache.clearAllSteps()
    }

    func invalidateAllImages() {
        imageCache.clearAllSteps()
        imageCache.clearAllCovers()
        for step in snapshot.project.steps {
            stepImageRevisions[step.id, default: 0] += 1
        }
        coverRevision += 1
    }

    func stepRevision(for stepId: String) -> Int {
        stepImageRevisions[stepId, default: 0]
    }

    @discardableResult
    func dispatch(
        _ cmd: String,
        payload: [String: Any] = [:],
        invalidateStepId: String? = nil,
        invalidateAllImages: Bool = false,
        showMessageToast: Bool = false
    ) -> GSResponseEnvelope? {
        do {
            let env = try bridge.dispatch(cmd: cmd, payload: payload)
            if let snap = env.snapshot {
                self.snapshot = snap
                syncLocalization()
            }
            if invalidateAllImages {
                self.invalidateAllImages()
            } else if let sid = invalidateStepId {
                self.invalidateStepImage(sid)
            }
            if showMessageToast, let msg = env.message, !msg.isEmpty {
                showToast(kind: "success", title: "GuideSlide", message: msg)
            }
            return env
        } catch {
            showToast(kind: "error", title: l10n.t("error_generic", fallback: "Melding"), message: error.localizedDescription)
            return nil
        }
    }

    func showToast(kind: String, title: String, message: String) {
        let item = GSToast(kind: kind, title: title, message: message)
        toast = item
        Task { [weak self] in
            try? await Task.sleep(nanoseconds: 4_000_000_000)
            if self?.toast?.id == item.id {
                self?.toast = nil
            }
        }
    }

    func flushPendingTextEdits() {
        pendingTextFlush?()
    }

    // MARK: - Selection & Navigation (Guaranteed Instant & Bulletproof)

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

    func openEditorForCurrentGuide() {
        flushPendingTextEdits()
        screen = .editor
        showCoverEditor = false
        editorMode = .slide
        if let sid = selectedStep?.id {
            prefetchAdjacentSteps(around: sid)
        }
    }

    func selectCover() {
        flushPendingTextEdits()
        NSApp.keyWindow?.makeFirstResponder(nil)
        screen = .editor
        showCoverEditor = true
    }

    func selectStep(_ id: String) {
        flushPendingTextEdits()
        NSApp.keyWindow?.makeFirstResponder(nil)
        screen = .editor
        showCoverEditor = false
        editorMode = .slide
        // Optimistic immediate UI switch (0ms lag!)
        snapshot.selected_step_id = id
        dispatch("select_step", payload: ["step_id": id])
        prefetchAdjacentSteps(around: id)
    }

    /// Warms adjacent steps in NSCache off-main-thread so switching Dia 1 -> Dia 2 has 0ms flash & 0px jump.
    func prefetchAdjacentSteps(around stepId: String) {
        let steps = snapshot.project.steps
        guard let idx = steps.firstIndex(where: { $0.id == stepId }) else { return }
        var neighborIds: [String] = []
        if idx > 0, steps[idx - 1].hasScreenshot { neighborIds.append(steps[idx - 1].id) }
        if idx + 1 < steps.count, steps[idx + 1].hasScreenshot { neighborIds.append(steps[idx + 1].id) }
        for nid in neighborIds {
            if cachedStepImage(stepId: nid, thumb: false, includeBlur: true) == nil {
                Task { [weak self] in
                    _ = await self?.loadStepImageAsync(stepId: nid, thumb: false, includeBlur: true)
                }
            }
        }
    }

    /// Cleanly relaunches GuideSlide so macOS picks up newly toggled Screen Recording permissions.
    func relaunchApp() {
        flushPendingTextEdits()
        dispatch("save_now")
        let bundlePath = Bundle.main.bundlePath
        let pid = ProcessInfo.processInfo.processIdentifier
        let script = """
        while kill -0 \(pid) 2>/dev/null; do sleep 0.1; done
        open -n "\(bundlePath.replacingOccurrences(of: "\"", with: "\\\""))"
        """
        let proc = Process()
        proc.executableURL = URL(fileURLWithPath: "/bin/sh")
        proc.arguments = ["-c", script]
        try? proc.run()
        NSApp.terminate(nil)
    }

    /// Clears stale ad-hoc macOS TCC permission entries (after an app update) for GuideSlide's own bundle ID
    /// and cleanly relaunches GuideSlide so macOS binds the fresh permission cleanly.
    func resetPermissionsAndRelaunch() {
        flushPendingTextEdits()
        dispatch("save_now")
        let bundleId = Bundle.main.bundleIdentifier ?? "com.guideslide.desktop"
        let bundlePath = Bundle.main.bundlePath
        let pid = ProcessInfo.processInfo.processIdentifier
        let safeBundlePath = bundlePath.replacingOccurrences(of: "\"", with: "\\\"")
        let safeBundleId = bundleId.replacingOccurrences(of: "\"", with: "\\\"")
        let script = """
        while kill -0 \(pid) 2>/dev/null; do sleep 0.1; done
        /usr/bin/tccutil reset ScreenCapture "\(safeBundleId)" 2>/dev/null || true
        /usr/bin/tccutil reset Accessibility "\(safeBundleId)" 2>/dev/null || true
        sleep 0.25
        open -n "\(safeBundlePath)"
        """
        let proc = Process()
        proc.executableURL = URL(fileURLWithPath: "/bin/sh")
        proc.arguments = ["-c", script]
        try? proc.run()
        NSApp.terminate(nil)
    }

    func selectStepRelative(_ delta: Int) {
        let steps = snapshot.project.steps
        guard !steps.isEmpty else { return }
        let cur = selectedStepIndex ?? 0
        let next = Swift.min(Swift.max(cur + delta, 0), steps.count - 1)
        guard next != cur || showCoverEditor || editorMode != .slide else { return }
        selectStep(steps[next].id)
    }

    // MARK: - Async Non-Blocking Image Pipeline (Never Mutates @Observable in View.body!)

    func cachedStepImage(stepId: String, thumb: Bool, includeBlur: Bool = true) -> NSImage? {
        let rev = stepRevision(for: stepId)
        let key = "\(stepId)_\(thumb ? "t" : "f")_\(includeBlur ? "b" : "r")_\(rev)"
        return imageCache.getStep(key)
    }

    func loadStepImageAsync(stepId: String, thumb: Bool, includeBlur: Bool = true) async -> NSImage? {
        let rev = stepRevision(for: stepId)
        let key = "\(stepId)_\(thumb ? "t" : "f")_\(includeBlur ? "b" : "r")_\(rev)"
        if let hit = imageCache.getStep(key) {
            return hit
        }
        let bridge = self.bridge
        let cache = self.imageCache
        return await Task.detached(priority: thumb ? .utility : .userInitiated) {
            guard let img = bridge.renderStepImage(stepId: stepId, thumb: thumb, includeBlur: includeBlur) else {
                return nil
            }
            cache.setStep(key, image: img)
            return img
        }.value
    }

    func cachedCoverImage(dirName: String) -> NSImage? {
        imageCache.getCover("\(dirName)_\(coverRevision)")
    }

    func loadCoverImageAsync(dirName: String) async -> NSImage? {
        let key = "\(dirName)_\(coverRevision)"
        if let hit = imageCache.getCover(key) {
            return hit
        }
        let bridge = self.bridge
        let cache = self.imageCache
        return await Task.detached(priority: .utility) {
            guard let img = bridge.renderCoverImage(dirName: dirName) else { return nil }
            cache.setCover(key, image: img)
            return img
        }.value
    }

    // MARK: - Recording Flow

    func startRecording(freshManual: Bool) {
        flushPendingTextEdits()
        if !MacRecorderService.hasScreenRecordingPermission() || !MacRecorderService.hasAccessibilityPermission() {
            pendingRecordFreshManual = freshManual
            showPermissionsSheet = true
            return
        }
        recorder.captureShortcuts = snapshot.settings.capture_shortcuts
        // Start recorder BEFORE creating a new guide so failed permissions never leave empty manuals
        guard recorder.start() else {
            pendingRecordFreshManual = freshManual
            showPermissionsSheet = true
            return
        }
        if freshManual {
            dispatch("create_new_guide", payload: ["title": l10n.t("untitled_manual", fallback: "Nieuwe handleiding")], invalidateAllImages: true)
            openEditorForCurrentGuide()
        }
        isRecording = true
        isRecordingPaused = false
        lastRecordedToastText = nil
        floatingBar.show(store: self)

        if let win = studioWindow ?? NSApp.windows.first(where: { $0.canBecomeMain && !($0 is NSPanel) }) {
            studioWindow = win
            win.orderOut(nil)
        }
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
        lastRecordedToastText = nil
        floatingBar.hide()
        NSApp.activate(ignoringOtherApps: true)
        if let win = studioWindow ?? NSApp.windows.first(where: { $0.canBecomeMain && !($0 is NSPanel) }) {
            win.makeKeyAndOrderFront(nil)
        }
        openEditorForCurrentGuide()
        let count = snapshot.project.steps.count
        showToast(
            kind: "success",
            title: l10n.t("rec_label", fallback: "Opname"),
            message: "\(count) \(count == 1 ? l10n.t("dia_one", fallback: "dia") : l10n.t("dia_many", fallback: "dia's")) vastgelegd."
        )
    }

    // MARK: - Files, Drag & Drop, Clipboard Image Paste

    func openExternalURLs(_ urls: [URL]) {
        flushPendingTextEdits()
        let imageExts: Set<String> = ["png", "jpg", "jpeg", "webp", "bmp"]
        let imageURLs = urls.filter { imageExts.contains($0.pathExtension.lowercased()) }
        var handledAny = false

        for url in urls {
            let ext = url.pathExtension.lowercased()
            if ext == "guideslide" {
                handledAny = true
                dispatch("import_manual_bundle", payload: ["input_path": url.path], invalidateAllImages: true, showMessageToast: true)
                openEditorForCurrentGuide()
            } else if ext == "gsconfig" {
                handledAny = true
                dispatch("import_settings_bundle", payload: ["input_path": url.path], invalidateAllImages: true, showMessageToast: true)
            } else if imageExts.contains(ext) {
                handledAny = true
                let appendNew = (screen != .editor || showCoverEditor || imageURLs.count > 1)
                dispatch(
                    "open_external_file",
                    payload: ["path": url.path, "append_as_new": appendNew],
                    invalidateAllImages: true,
                    showMessageToast: true
                )
                openEditorForCurrentGuide()
            }
        }

        if !handledAny && !urls.isEmpty {
            showToast(
                kind: "info",
                title: "Niet ondersteund",
                message: "Sleep een .guideslide-handleiding, .gsconfig-bestand of afbeelding (.png / .jpg) in het venster."
            )
        }
    }

    @discardableResult
    func pasteImageFromClipboard() -> Bool {
        let pb = NSPasteboard.general
        var rawImageData: Data?

        // 1. Check copied image file URLs from Finder first (avoids getting 32x32 Finder icon!)
        if let urls = pb.readObjects(forClasses: [NSURL.self], options: [.urlReadingFileURLsOnly: true]) as? [URL],
           let imgURL = urls.first(where: { ["png", "jpg", "jpeg", "webp", "bmp"].contains($0.pathExtension.lowercased()) }),
           let data = try? Data(contentsOf: imgURL) {
            rawImageData = data
        }
        // 2. Direct PNG bytes on pasteboard (macOS Screenshots Cmd+Ctrl+Shift+4)
        if rawImageData == nil, let png = pb.data(forType: .png) {
            rawImageData = png
        }
        // 3. Fallback to NSImage -> PNG
        if rawImageData == nil,
           let img = NSImage(pasteboard: pb),
           let tiff = img.tiffRepresentation,
           let rep = NSBitmapImageRep(data: tiff),
           let png = rep.representation(using: .png, properties: [:]) {
            rawImageData = png
        }

        guard let imageData = rawImageData else { return false }

        let targetStepId: String?
        if let sid = selectedStep?.id, screen == .editor, !showCoverEditor {
            targetStepId = sid
        } else {
            let env = dispatch("add_note_step", payload: ["title": l10n.t("kind_note", fallback: "Notitie")])
            openEditorForCurrentGuide()
            targetStepId = env?.extra?.step_id
        }
        guard let sid = targetStepId else { return false }

        do {
            let env = try bridge.replaceStepImageRaw(stepId: sid, imageData: imageData)
            if let snap = env.snapshot {
                snapshot = snap
                syncLocalization()
            }
            invalidateStepImage(sid)
            showToast(kind: "success", title: "GuideSlide", message: "Afbeelding op deze dia geplakt.")
            return true
        } catch {
            showToast(kind: "error", title: "Plakken mislukt", message: error.localizedDescription)
            return false
        }
    }

    func pickReplacementPhoto(for stepId: String) {
        let panel = NSOpenPanel()
        panel.allowedContentTypes = [.png, .jpeg, .webP, .bmp]
        panel.allowsMultipleSelection = false
        panel.begin { [weak self] resp in
            guard resp == .OK, let url = panel.url else { return }
            Task { @MainActor in
                self?.dispatch(
                    "replace_step_image_path",
                    payload: ["step_id": stepId, "path": url.path],
                    invalidateStepId: stepId,
                    showMessageToast: true
                )
            }
        }
    }

    func pickManualImport() {
        let panel = NSOpenPanel()
        panel.allowedContentTypes = [UTType(filenameExtension: "guideslide") ?? .zip]
        panel.allowsMultipleSelection = false
        panel.begin { [weak self] resp in
            guard resp == .OK, let url = panel.url else { return }
            Task { @MainActor in
                self?.openExternalURLs([url])
            }
        }
    }

    func pickSettingsBundleImport() {
        let panel = NSOpenPanel()
        panel.allowedContentTypes = [UTType(filenameExtension: "gsconfig") ?? .zip]
        panel.allowsMultipleSelection = false
        panel.begin { [weak self] resp in
            guard resp == .OK, let url = panel.url else { return }
            Task { @MainActor in
                self?.openExternalURLs([url])
            }
        }
    }

    func exportSettingsBundleWithPanel() {
        let panel = NSSavePanel()
        panel.nameFieldStringValue = "GuideSlide-Instellingen.gsconfig"
        panel.allowedContentTypes = [UTType(filenameExtension: "gsconfig") ?? .data]
        panel.begin { [weak self] resp in
            guard resp == .OK, let url = panel.url else { return }
            Task { @MainActor in
                self?.dispatch("export_settings_bundle", payload: ["output_path": url.path], showMessageToast: true)
            }
        }
    }

    func importBrandFileWithPanel(filter: String = "all") {
        let panel = NSOpenPanel()
        switch filter {
        case "logo":
            panel.allowedContentTypes = [.png, .jpeg]
        case "word":
            panel.allowedContentTypes = [
                UTType(filenameExtension: "dotx") ?? .data,
                UTType(filenameExtension: "dotm") ?? .data,
                UTType(filenameExtension: "docx") ?? .data,
                UTType(filenameExtension: "docm") ?? .data
            ]
        case "pptx":
            panel.allowedContentTypes = [
                UTType(filenameExtension: "potx") ?? .data,
                UTType(filenameExtension: "potm") ?? .data,
                UTType(filenameExtension: "pptx") ?? .data,
                UTType(filenameExtension: "pptm") ?? .data,
                UTType(filenameExtension: "thmx") ?? .data
            ]
        default:
            panel.allowedContentTypes = [
                .png, .jpeg, .pdf,
                UTType(filenameExtension: "dotx") ?? .data,
                UTType(filenameExtension: "docx") ?? .data,
                UTType(filenameExtension: "potx") ?? .data,
                UTType(filenameExtension: "pptx") ?? .data,
                UTType(filenameExtension: "thmx") ?? .data
            ]
        }
        panel.allowsMultipleSelection = false
        panel.begin { [weak self] resp in
            guard resp == .OK, let url = panel.url else { return }
            Task { @MainActor in
                self?.dispatch("import_brand_file", payload: ["path": url.path], invalidateAllImages: true, showMessageToast: true)
            }
        }
    }

    // MARK: - Exports (6 formats, matching Windows choices & order)

    func runExport(format: String, profileId: String?, mp4Quality: String, videoPace: String) {
        flushPendingTextEdits()
        guard !snapshot.project.steps.isEmpty else {
            showToast(kind: "info", title: l10n.t("export", fallback: "Exporteren"), message: "Voeg eerst minstens één dia toe voordat je exporteert.")
            return
        }
        guard activeTask == nil else {
            showToast(kind: "info", title: "Even geduld", message: "Er loopt op dit moment al een taak.")
            return
        }

        // Persist chosen video settings just like Windows
        dispatch("update_settings", payload: [
            "mp4_quality": mp4Quality,
            "video_pace": videoPace
        ])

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

        panel.begin { [weak self] resp in
            guard resp == .OK, let url = panel.url else { return }
            Task { @MainActor in
                self?.executeExport(format: format, url: url, profileId: profileId, mp4Quality: mp4Quality, videoPace: videoPace)
            }
        }
    }

    private func executeExport(format: String, url: URL, profileId: String?, mp4Quality: String, videoPace: String) {
        let taskId = UUID()
        lastExportResult = nil
        setMp4Cancelled(false)
        activeTask = .export(
            id: taskId,
            format: format,
            progress: 0.05,
            message: format == "mp4" ? "Video voorbereiden…" : "Bestand maken…"
        )

        let bridge = self.bridge
        let cancelFlag = self.mp4CancelFlag
        let outPath = url.path
        // Exact match with Rust `VideoPace::seconds_per_step`: Fast=3.0, Normal=4.0, Calm=6.0
        let paceSecs: Float = switch videoPace {
        case "Fast": 3.0
        case "Calm": 6.0
        default: 4.0
        }

        Task.detached(priority: .userInitiated) { [weak self] in
            do {
                if format == "mp4" {
                    try MacMp4Encoder.exportMP4(
                        bridge: bridge,
                        outputPath: outPath,
                        quality: mp4Quality,
                        paceSecs: paceSecs,
                        profileId: profileId,
                        isCancelled: { cancelFlag.isSet() }
                    ) { frac, msg in
                        Task { @MainActor [weak self] in
                            guard let self, self.activeTask?.taskId == taskId else { return }
                            self.activeTask = .export(id: taskId, format: format, progress: Double(frac), message: msg)
                        }
                    }
                } else {
                    try bridge.exportDocument(format: format, outputPath: outPath, profileId: profileId)
                }

                await MainActor.run { [weak self] in
                    guard let self, self.activeTask?.taskId == taskId else { return }
                    self.activeTask = nil
                    self.lastExportResult = GSExportResult(format: format, fileURL: url)
                    self.showToast(
                        kind: "success",
                        title: self.l10n.t("export", fallback: "Exporteren"),
                        message: "Opgeslagen als \(url.lastPathComponent)"
                    )
                    if !self.showExportSheet {
                        NSWorkspace.shared.activateFileViewerSelecting([url])
                    }
                }
            } catch {
                await MainActor.run { [weak self] in
                    guard let self, self.activeTask?.taskId == taskId else { return }
                    self.activeTask = nil
                    let msg = error.localizedDescription
                    if !msg.contains("__GUIDESLIDE_CANCELLED__") {
                        self.showToast(kind: "error", title: "Exporteren mislukt", message: msg)
                    }
                }
            }
        }
    }

    // MARK: - Built-In Local AI & Photo Check (Zero Jargon!)

    func installAIModel(preset: String, chainPolishAfter: Bool = false) {
        guard activeTask == nil else {
            showToast(kind: "info", title: "Even geduld", message: "De schrijfhulp is al bezig.")
            return
        }
        let taskId = UUID()
        activeTask = .aiInstall(id: taskId, preset: preset, progress: 0.02, message: "Schrijfhulp voorbereiden…")
        let bridge = self.bridge

        Task.detached(priority: .userInitiated) {
            do {
                let msg = try bridge.installAI(preset: preset) { frac, txt in
                    Task { @MainActor [weak self] in
                        guard let self, self.activeTask?.taskId == taskId else { return }
                        self.activeTask = .aiInstall(id: taskId, preset: preset, progress: Double(frac), message: txt)
                    }
                }
                let snap = try bridge.snapshot()
                await MainActor.run { [weak self] in
                    guard let self, self.activeTask?.taskId == taskId else { return }
                    self.snapshot = snap
                    self.syncLocalization()
                    self.activeTask = nil
                    self.showToast(kind: "success", title: self.l10n.t("ai_assistant", fallback: "Schrijfhulp"), message: msg)
                    if chainPolishAfter && !self.snapshot.project.steps.isEmpty {
                        self.runAIPolish(singleStepId: nil, offlineOnly: false)
                    }
                }
            } catch {
                await MainActor.run { [weak self] in
                    guard let self, self.activeTask?.taskId == taskId else { return }
                    self.activeTask = nil
                    let msg = error.localizedDescription
                    if !msg.contains("__GUIDESLIDE_CANCELLED__") {
                        self.showToast(kind: "error", title: self.l10n.t("ai_assistant", fallback: "Schrijfhulp"), message: msg)
                    }
                }
            }
        }
    }

    func runAIPolish(singleStepId: String?, offlineOnly: Bool) {
        flushPendingTextEdits()
        guard !snapshot.project.steps.isEmpty else {
            showToast(kind: "info", title: l10n.t("ai_assistant", fallback: "Schrijfhulp"), message: "Voeg eerst minstens één dia toe.")
            return
        }
        guard activeTask == nil else {
            showToast(kind: "info", title: "Even geduld", message: "De schrijfhulp is al bezig.")
            return
        }

        let preset = snapshot.settings.ai.builtin_preset
        if !offlineOnly && !(snapshot.ai_installed[preset] ?? false) {
            installAIModel(preset: preset, chainPolishAfter: true)
            return
        }

        let stepsEnv = dispatch("list_project_screenshot_paths")
        let stepInfos = stepsEnv?.extra?.steps ?? []
        let bridge = self.bridge
        let taskId = UUID()
        bridge.resetAICancel()

        activeTask = .aiPolish(
            id: taskId,
            singleStepId: singleStepId,
            progress: 0.04,
            message: offlineOnly ? "Foto's bekijken en controleren…" : "Schrijfhulp voorbereiden…"
        )

        Task.detached(priority: .userInitiated) {
            do {
                let analyses = MacVisionOCR.analyzeSteps(
                    stepInfos,
                    onlyStepId: singleStepId,
                    isCancelled: { bridge.isAICancelled() }
                ) { frac, msg in
                    Task { @MainActor [weak self] in
                        guard let self, self.activeTask?.taskId == taskId else { return }
                        self.activeTask = .aiPolish(id: taskId, singleStepId: singleStepId, progress: Double(frac), message: msg)
                    }
                }
                if bridge.isAICancelled() {
                    await MainActor.run { [weak self] in
                        if self?.activeTask?.taskId == taskId { self?.activeTask = nil }
                    }
                    return
                }

                let res = try bridge.polishAI(
                    singleStepId: singleStepId,
                    analyses: analyses,
                    offlineOnly: offlineOnly
                ) { frac, msg in
                    Task { @MainActor [weak self] in
                        guard let self, self.activeTask?.taskId == taskId else { return }
                        self.activeTask = .aiPolish(id: taskId, singleStepId: singleStepId, progress: Double(frac), message: msg)
                    }
                }

                await MainActor.run { [weak self] in
                    guard let self, self.activeTask?.taskId == taskId else { return }
                    if let snap = res.snapshot {
                        self.snapshot = snap
                        self.syncLocalization()
                    }
                    self.activeTask = nil
                    let changed = res.steps_changed ?? 0
                    let warnings = res.warnings_found ?? 0
                    let summary: String
                    if changed > 0 {
                        summary = warnings > 0
                            ? "\(changed) dia('s) bijgewerkt · \(warnings) aandachtspunt(en) gevonden."
                            : "\(changed) dia('s) netjes bijgewerkt."
                    } else if warnings > 0 {
                        summary = "Foto's gecontroleerd · \(warnings) aandachtspunt(en) gevonden."
                    } else {
                        summary = "Alle teksten stonden al netjes."
                    }
                    self.showToast(kind: "success", title: self.l10n.t("ai_assistant", fallback: "Schrijfhulp"), message: summary)
                }
            } catch {
                await MainActor.run { [weak self] in
                    guard let self, self.activeTask?.taskId == taskId else { return }
                    self.activeTask = nil
                    let msg = error.localizedDescription
                    if !msg.contains("__GUIDESLIDE_CANCELLED__") {
                        self.showToast(kind: "error", title: self.l10n.t("ai_assistant", fallback: "Schrijfhulp"), message: msg)
                    }
                }
            }
        }
    }

    func cancelActiveTask() {
        setMp4Cancelled(true)
        bridge.cancelAI()
        bridge.cancelUpdate()
        activeTask = nil
    }

    private func setMp4Cancelled(_ value: Bool) {
        mp4CancelFlag.set(value)
    }

    // MARK: - Automatic Updates

    func checkForUpdates(manual: Bool) async {
        guard !isCheckingUpdates else { return }
        isCheckingUpdates = true
        defer { isCheckingUpdates = false }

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
                    title: l10n.t("tab_updates", fallback: "Updates"),
                    message: info.update_available
                        ? "Nieuwe versie v\(info.latest_version) beschikbaar!"
                        : "Je gebruikt al de nieuwste versie (v\(info.current_version))."
                )
            }
        case .failure(let err):
            if manual {
                showToast(kind: "error", title: l10n.t("tab_updates", fallback: "Updates"), message: err.localizedDescription)
            }
        }
    }

    func downloadAndInstallUpdate() {
        guard let info = updateInfo, activeTask == nil else { return }
        let taskId = UUID()
        activeTask = .updateDownload(
            id: taskId,
            version: info.latest_version,
            progress: 0.04,
            message: "Update v\(info.latest_version) downloaden…"
        )
        let bridge = self.bridge
        Task.detached(priority: .userInitiated) {
            do {
                try bridge.downloadAndOpenUpdate(info: info) { frac, msg in
                    Task { @MainActor [weak self] in
                        guard let self, self.activeTask?.taskId == taskId else { return }
                        self.activeTask = .updateDownload(id: taskId, version: info.latest_version, progress: Double(frac), message: msg)
                    }
                }
                await MainActor.run { [weak self] in
                    guard let self, self.activeTask?.taskId == taskId else { return }
                    self.activeTask = nil
                    self.showToast(
                        kind: "success",
                        title: "Update klaar",
                        message: "Sleep GuideSlide naar Programma's om de nieuwe versie te gebruiken."
                    )
                }
            } catch {
                await MainActor.run { [weak self] in
                    guard let self, self.activeTask?.taskId == taskId else { return }
                    self.activeTask = nil
                    let msg = error.localizedDescription
                    if !msg.contains("__GUIDESLIDE_UPDATE_CANCELLED__") {
                        self.showToast(kind: "error", title: "Update mislukt", message: msg)
                    }
                }
            }
        }
    }

    private static func fallbackSnapshot() -> GSCoreSnapshot {
        let brand = GSBrandingConfig(accent_color: [43, 89, 240], company_name: "", show_step_numbers: true, font_name: "SF Pro")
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

// MARK: - Async Non-Blocking Image Views (Zero Main-Thread Stutter)

struct AsyncStepImageView: View {
    let store: GuideSlideStore
    let stepId: String
    let thumb: Bool
    let includeBlur: Bool
    let revision: Int
    @State private var loadedImage: NSImage?

    var body: some View {
        Group {
            if let img = loadedImage ?? store.cachedStepImage(stepId: stepId, thumb: thumb, includeBlur: includeBlur) {
                Image(nsImage: img)
                    .resizable()
                    .interpolation(.high)
                    .aspectRatio(contentMode: thumb ? .fill : .fit)
            } else {
                Color.secondary.opacity(0.08)
                    .overlay {
                        if !thumb {
                            ProgressView().controlSize(.small)
                        }
                    }
            }
        }
        .task(id: "\(stepId)_\(thumb)_\(includeBlur)_\(revision)") {
            loadedImage = await store.loadStepImageAsync(stepId: stepId, thumb: thumb, includeBlur: includeBlur)
        }
    }
}

struct AsyncCoverImageView: View {
    let store: GuideSlideStore
    let dirName: String
    let revision: Int
    @State private var loadedImage: NSImage?

    var body: some View {
        Group {
            if let img = loadedImage ?? store.cachedCoverImage(dirName: dirName) {
                Image(nsImage: img)
                    .resizable()
                    .interpolation(.high)
                    .aspectRatio(contentMode: .fill)
            } else {
                Color.secondary.opacity(0.08)
            }
        }
        .task(id: "\(dirName)_\(revision)") {
            loadedImage = await store.loadCoverImageAsync(dirName: dirName)
        }
    }
}
