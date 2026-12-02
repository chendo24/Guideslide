import AppKit
import ApplicationServices
import CoreGraphics
import Foundation
import ImageIO
import ScreenCaptureKit
import UniformTypeIdentifiers

struct MacRecordedStepEvent {
    let kind: String
    let imagePNG: Data?
    let imageWidth: Int
    let imageHeight: Int
    let clickPos: (Float, Float)?
    let appName: String
    let windowTitle: String
    let elementName: String
    let controlType: String
    let elementRect: GSNormRect?
    let windowRect: GSNormRect?
    let typedText: String?
    let clipboardText: String?
    let isPassword: Bool
}

/// Thread-safe, non-blocking macOS step recorder:
/// - `handleCGEvent` NEVER blocks the Main Thread (zero `DispatchSemaphore` on Main RunLoop!)
/// - All clicks, double-clicks, typing flushes, shortcuts, and manual shots execute strictly FIFO
///   on a single serial `workQueue` so upgrades are guaranteed ordered after Click 1.
/// - Filters macOS system permission/auth prompts (`universalAccessAuthWarn`, `SecurityAgent`, etc.)
///   from BOTH events AND screenshots.
/// - Captures `windowRect` for native `ActiveWindow` (`Venster`) cropping + exact per-display Retina scaling.
final class MacRecorderService {
    var onNewStep: ((MacRecordedStepEvent) -> Void)?
    var onUpgradeDoubleClick: (() -> Void)?
    var onUpgradeTypedText: ((String, Bool, String, Data?) -> Void)?
    var captureShortcuts: Bool = true
    var isPaused: Bool = false

    private(set) var isRecording: Bool = false
    private var eventTap: CFMachPort?
    private var runLoopSource: CFRunLoopSource?
    private var recordingArmedAt: TimeInterval = 0

    // All mutable typing & click-tracking state is confined strictly to `workQueue`!
    private let workQueue = DispatchQueue(label: "nl.guideslide.recorder.serial", qos: .userInitiated)
    private var typingBuffer: String = ""
    private var typingIsPassword: Bool = false
    private var typingAppName: String = ""
    private var typingTimer: DispatchSourceTimer?
    private var lastClickTime: TimeInterval = 0
    private var lastClickPoint: CGPoint = .zero
    private let ownPID = ProcessInfo.processInfo.processIdentifier

    private static let ignoredBundleIDs: Set<String> = [
        "com.apple.universalaccessAuthWarn",
        "com.apple.UserNotificationCenter",
        "com.apple.SecurityAgent",
        "com.apple.coreservices.uiagent",
        "com.apple.LocalAuthentication.UIAgent",
        "com.apple.OSDUIHelper",
        "com.apple.screencaptureui",
        "com.apple.ScreenCaptureKit.ui",
        "com.apple.controlcenter",
        "com.apple.notificationcenterui"
    ]

    private static let ignoredProcessNames: Set<String> = [
        "universalAccessAuthWarn",
        "SecurityAgent",
        "UserNotificationCenter",
        "CoreServicesUIAgent",
        "LocalAuthenticationUIAgent",
        "OSDUIHelper",
        "screencaptureui"
    ]

    deinit {
        stop()
    }

    // MARK: - Permissions

    static func hasScreenRecordingPermission() -> Bool {
        CGPreflightScreenCaptureAccess()
    }

    static func requestScreenRecordingPermission() {
        _ = CGRequestScreenCaptureAccess()
    }

    static func hasAccessibilityPermission() -> Bool {
        AXIsProcessTrusted()
    }

    // MARK: - Start / Stop

    func start() -> Bool {
        guard !isRecording else { return true }
        let mask: CGEventMask =
            (1 << CGEventType.leftMouseDown.rawValue) |
            (1 << CGEventType.rightMouseDown.rawValue) |
            (1 << CGEventType.keyDown.rawValue)

        let userInfo = Unmanaged.passUnretained(self).toOpaque()
        guard let tap = CGEvent.tapCreate(
            tap: .cgSessionEventTap,
            place: .headInsertEventTap,
            options: .listenOnly,
            eventsOfInterest: mask,
            callback: { _, type, event, refcon in
                guard let refcon else { return Unmanaged.passUnretained(event) }
                let recorder = Unmanaged<MacRecorderService>.fromOpaque(refcon).takeUnretainedValue()
                recorder.handleCGEventOnMain(type: type, event: event)
                return Unmanaged.passUnretained(event)
            },
            userInfo: userInfo
        ) else {
            return false
        }

        let source = CFMachPortCreateRunLoopSource(kCFAllocatorDefault, tap, 0)
        CFRunLoopAddSource(CFRunLoopGetMain(), source, .commonModes)
        CGEvent.tapEnable(tap: tap, enable: true)

        self.eventTap = tap
        self.runLoopSource = source
        self.isRecording = true
        self.isPaused = false
        // 350ms arming grace period so clicking "Start opname" / window hide never leaks into Dia 1!
        self.recordingArmedAt = Date().timeIntervalSince1970 + 0.35

        workQueue.async { [weak self] in
            self?.typingBuffer = ""
            self?.typingIsPassword = false
            self?.typingAppName = ""
            self?.lastClickTime = 0
        }
        return true
    }

    func stop() {
        guard isRecording else { return }
        isRecording = false
        if let tap = eventTap {
            CGEvent.tapEnable(tap: tap, enable: false)
        }
        if let src = runLoopSource {
            CFRunLoopRemoveSource(CFRunLoopGetMain(), src, .commonModes)
        }
        eventTap = nil
        runLoopSource = nil

        // Flush any remaining typing cleanly on `workQueue` without ever blocking Main Thread!
        workQueue.async { [weak self] in
            self?.flushTypingBufferOnWorkQueue()
        }
    }

    func captureManualShot() {
        guard isRecording else { return }
        let mouseLoc = NSEvent.mouseLocation
        let screenH = NSScreen.screens.first?.frame.height ?? 1080
        let cgPt = CGPoint(x: mouseLoc.x, y: screenH - mouseLoc.y)
        workQueue.async { [weak self] in
            guard let self else { return }
            self.flushTypingBufferOnWorkQueue()
            self.captureAndEmitOnWorkQueue(
                kind: "ManualNote",
                cgPoint: cgPt,
                typedText: nil,
                clipboardText: nil,
                isPassword: false,
                includeClickPos: false
            )
        }
    }

    // MARK: - Main-Thread Non-Blocking Event Ingestion

    private func handleCGEventOnMain(type: CGEventType, event: CGEvent) {
        if type == .tapDisabledByTimeout || type == .tapDisabledByUserInput {
            if let tap = eventTap, isRecording {
                CGEvent.tapEnable(tap: tap, enable: true)
            }
            return
        }
        guard isRecording && !isPaused else { return }
        let now = Date().timeIntervalSince1970
        guard now >= recordingArmedAt else { return }

        if type == .leftMouseDown || type == .rightMouseDown {
            let pt = event.location
            if isPointInsideOwnApp(pt) { return }
            let clickState = event.getIntegerValueField(.mouseEventClickState)
            let isRight = (type == .rightMouseDown)

            workQueue.async { [weak self] in
                self?.processClickOnWorkQueue(point: pt, isRight: isRight, clickState: clickState, timestamp: now)
            }
        } else if type == .keyDown {
            if isFrontmostAppOwnOrIgnored() { return }
            let flags = event.flags
            let keyCode = event.getIntegerValueField(.keyboardEventKeycode)

            // Always intercept Cmd / Ctrl combos BEFORE printable text (so disabled shortcuts never append letters!)
            if flags.contains(.maskCommand) || flags.contains(.maskControl) {
                if flags.contains(.maskCommand) && captureShortcuts,
                   let combo = shortcutName(keyCode: keyCode, flags: flags) {
                    let pt = event.location
                    let preClip = NSPasteboard.general.string(forType: .string)?.trimmingCharacters(in: .whitespacesAndNewlines)
                    workQueue.asyncAfter(deadline: .now() + 0.09) { [weak self] in
                        guard let self else { return }
                        self.flushTypingBufferOnWorkQueue()
                        var finalClip = preClip
                        if combo == "Cmd + C" || combo == "Cmd + X" {
                            let postClip = DispatchQueue.main.sync {
                                NSPasteboard.general.string(forType: .string)?.trimmingCharacters(in: .whitespacesAndNewlines)
                            }
                            if let p = postClip, !p.isEmpty { finalClip = p }
                        }
                        self.captureAndEmitOnWorkQueue(
                            kind: "Shortcut",
                            cgPoint: pt,
                            typedText: combo,
                            clipboardText: (combo == "Cmd + C" || combo == "Cmd + X" || combo == "Cmd + V") ? finalClip : nil,
                            isPassword: false,
                            includeClickPos: false
                        )
                    }
                }
                return
            }

            // Enter / Return / Tab / Escape -> flush current typing buffer cleanly
            if keyCode == 36 || keyCode == 76 || keyCode == 48 || keyCode == 53 {
                workQueue.async { [weak self] in
                    self?.flushTypingBufferOnWorkQueue()
                }
                return
            }
            // Backspace
            if keyCode == 51 {
                workQueue.async { [weak self] in
                    guard let self else { return }
                    if !self.typingBuffer.isEmpty { self.typingBuffer.removeLast() }
                    self.scheduleTypingFlushOnWorkQueue()
                }
                return
            }
            // Forward Delete
            if keyCode == 117 { return }

            // Printable Unicode text only (strictly filter DEL 0x7F & macOS PUA arrow/F-keys 0xE000...0xF8FF!)
            var length: Int = 0
            var chars = [UniChar](repeating: 0, count: 8)
            event.keyboardGetUnicodeString(maxStringLength: 8, actualStringLength: &length, unicodeString: &chars)
            if length > 0 {
                let raw = String(utf16CodeUnits: chars, count: length)
                let cleanScalars = raw.unicodeScalars.filter { s in
                    let v = s.value
                    return v >= 0x20 && v != 0x7F && !(v >= 0xE000 && v <= 0xF8FF)
                }
                let printable = String(String.UnicodeScalarView(cleanScalars))
                if !printable.isEmpty {
                    let frontApp = NSWorkspace.shared.frontmostApplication?.localizedName ?? ""
                    workQueue.async { [weak self] in
                        guard let self else { return }
                        if self.typingBuffer.isEmpty {
                            self.typingIsPassword = self.isFocusedElementSecureField()
                            self.typingAppName = frontApp
                        }
                        self.typingBuffer.append(printable)
                        self.scheduleTypingFlushOnWorkQueue()
                    }
                }
            }
        }
    }

    // MARK: - Serial Work-Queue Processing (Strict FIFO Ordering)

    private func processClickOnWorkQueue(point pt: CGPoint, isRight: Bool, clickState: Int64, timestamp now: TimeInterval) {
        flushTypingBufferOnWorkQueue()

        let dist = hypot(pt.x - lastClickPoint.x, pt.y - lastClickPoint.y)
        if !isRight && (clickState >= 2 || (now - lastClickTime < 0.42 && dist < 8)) {
            lastClickTime = 0
            DispatchQueue.main.async { [weak self] in
                self?.onUpgradeDoubleClick?()
            }
            return
        }

        lastClickTime = now
        lastClickPoint = pt
        let kind = isRight ? "RightClick" : "LeftClick"
        captureAndEmitOnWorkQueue(
            kind: kind,
            cgPoint: pt,
            typedText: nil,
            clipboardText: nil,
            isPassword: false,
            includeClickPos: true
        )
    }

    private func scheduleTypingFlushOnWorkQueue() {
        typingTimer?.cancel()
        let timer = DispatchSource.makeTimerSource(queue: workQueue)
        timer.schedule(deadline: .now() + 1.35)
        timer.setEventHandler { [weak self] in
            self?.flushTypingBufferOnWorkQueue()
        }
        typingTimer = timer
        timer.resume()
    }

    private func flushTypingBufferOnWorkQueue() {
        typingTimer?.cancel()
        typingTimer = nil
        let text = typingBuffer.trimmingCharacters(in: .whitespacesAndNewlines)
        let isPwd = typingIsPassword
        let appName = typingAppName
        typingBuffer = ""
        typingIsPassword = false
        typingAppName = ""
        guard !text.isEmpty else { return }

        let pt = lastClickPoint
        let (png, _, _, _) = captureScreenOnWorkQueue(near: pt)
        DispatchQueue.main.async { [weak self] in
            self?.onUpgradeTypedText?(text, isPwd, appName, png)
        }
    }

    // MARK: - ScreenCaptureKit & Accessibility (Serial Background Execution)

    private func captureAndEmitOnWorkQueue(
        kind: String,
        cgPoint: CGPoint,
        typedText: String?,
        clipboardText: String?,
        isPassword: Bool,
        includeClickPos: Bool
    ) {
        let ax = inspectAccessibilityElement(at: cgPoint)
        // Drop clicks on GuideSlide itself or macOS privacy/auth system dialogs!
        if ax.pid == ownPID
            || Self.ignoredBundleIDs.contains(ax.bundleIdentifier)
            || Self.ignoredProcessNames.contains(ax.processName)
            || Self.ignoredProcessNames.contains(ax.appName) {
            return
        }

        let (pngData, imgW, imgH, displayFrame) = captureScreenOnWorkQueue(near: cgPoint)

        let normClick: (Float, Float)?
        if includeClickPos && displayFrame.width > 0 && displayFrame.height > 0 {
            let nx = Float((cgPoint.x - displayFrame.minX) / displayFrame.width).clamped(to: 0...1)
            let ny = Float((cgPoint.y - displayFrame.minY) / displayFrame.height).clamped(to: 0...1)
            normClick = (nx, ny)
        } else {
            normClick = nil
        }

        var normRect: GSNormRect?
        if let rawRect = ax.frame, displayFrame.width > 0 && displayFrame.height > 0 {
            let rx = Float((rawRect.minX - displayFrame.minX) / displayFrame.width).clamped(to: 0...1)
            let ry = Float((rawRect.minY - displayFrame.minY) / displayFrame.height).clamped(to: 0...1)
            let rw = Float(rawRect.width / displayFrame.width).clamped(to: 0.01...1)
            let rh = Float(rawRect.height / displayFrame.height).clamped(to: 0.01...1)
            if rw < 0.85 && rh < 0.65 {
                normRect = GSNormRect(x: rx, y: ry, w: rw, h: rh)
            }
        }

        var normWinRect: GSNormRect?
        if let rawWin = ax.windowFrame, displayFrame.width > 0 && displayFrame.height > 0 {
            let wx = Float((rawWin.minX - displayFrame.minX) / displayFrame.width).clamped(to: 0...1)
            let wy = Float((rawWin.minY - displayFrame.minY) / displayFrame.height).clamped(to: 0...1)
            let ww = Float(rawWin.width / displayFrame.width).clamped(to: 0.08...1)
            let wh = Float(rawWin.height / displayFrame.height).clamped(to: 0.08...1)
            normWinRect = GSNormRect(x: wx, y: wy, w: Swift.min(ww, 1.0 - wx), h: Swift.min(wh, 1.0 - wy))
        }

        let evt = MacRecordedStepEvent(
            kind: kind,
            imagePNG: pngData,
            imageWidth: imgW,
            imageHeight: imgH,
            clickPos: normClick,
            appName: ax.appName,
            windowTitle: ax.windowTitle,
            elementName: ax.elementName,
            controlType: ax.controlType,
            elementRect: normRect,
            windowRect: normWinRect,
            typedText: typedText,
            clipboardText: clipboardText,
            isPassword: isPassword || ax.isPassword
        )

        DispatchQueue.main.async { [weak self] in
            self?.onNewStep?(evt)
        }
    }

    private final class CaptureResultBox: @unchecked Sendable {
        let lock = NSLock()
        var data: Data?
        var width: Int = 0
        var height: Int = 0
        var frame: CGRect = CGRect(x: 0, y: 0, width: 1920, height: 1080)
    }

    private func captureScreenOnWorkQueue(near cgPoint: CGPoint) -> (Data?, Int, Int, CGRect) {
        let sema = DispatchSemaphore(value: 0)
        let box = CaptureResultBox()
        let pid = self.ownPID

        Task.detached(priority: .userInitiated) {
            defer { sema.signal() }
            do {
                let content = try await SCShareableContent.excludingDesktopWindows(false, onScreenWindowsOnly: true)
                guard !content.displays.isEmpty else { return }

                // Exact contains check + nearest-display fallback (fixes right/bottom edge clicks on multi-monitor!)
                let display = content.displays.first(where: { $0.frame.contains(cgPoint) })
                    ?? content.displays.min(by: { d1, d2 in
                        let c1 = CGPoint(x: d1.frame.midX, y: d1.frame.midY)
                        let c2 = CGPoint(x: d2.frame.midX, y: d2.frame.midY)
                        return hypot(c1.x - cgPoint.x, c1.y - cgPoint.y) < hypot(c2.x - cgPoint.x, c2.y - cgPoint.y)
                    })
                    ?? content.displays[0]

                // Exclude GuideSlide's own windows AND macOS system auth dialogs!
                let excluded = content.windows.filter { w in
                    if w.owningApplication?.processID == pid { return true }
                    if let bid = w.owningApplication?.bundleIdentifier, Self.ignoredBundleIDs.contains(bid) { return true }
                    return false
                }
                let filter = SCContentFilter(display: display, excludingWindows: excluded)

                // Exact backingScaleFactor for this physical display (no blurry upscaling on 1x external monitors!)
                let scaleFactor = Self.backingScaleFactor(for: display.displayID)
                let pixelW = Int((Double(display.width) * scaleFactor).rounded())
                let pixelH = Int((Double(display.height) * scaleFactor).rounded())
                let maxDim = 2560.0
                let downscale = Swift.min(1.0, maxDim / Double(Swift.max(1, pixelW)))

                let cfg = SCStreamConfiguration()
                cfg.width = Swift.max(1, Int((Double(pixelW) * downscale).rounded()))
                cfg.height = Swift.max(1, Int((Double(pixelH) * downscale).rounded()))
                cfg.scalesToFit = true
                cfg.showsCursor = false
                cfg.capturesAudio = false

                let cgImg = try await SCScreenshotManager.captureImage(contentFilter: filter, configuration: cfg)
                let png = Self.encodeCGImagePNG(cgImg)

                box.lock.withLock {
                    box.data = png
                    box.width = cgImg.width
                    box.height = cgImg.height
                    box.frame = display.frame
                }
            } catch {
                // Keep defaults cleanly
            }
        }

        _ = sema.wait(timeout: .now() + 2.5)
        box.lock.lock()
        let out = (box.data, box.width, box.height, box.frame)
        box.lock.unlock()
        return out
    }

    private static func backingScaleFactor(for displayID: CGDirectDisplayID) -> Double {
        for screen in NSScreen.screens {
            if let num = screen.deviceDescription[NSDeviceDescriptionKey("NSScreenNumber")] as? NSNumber,
               CGDirectDisplayID(num.uint32Value) == displayID {
                return Double(screen.backingScaleFactor)
            }
        }
        return 2.0
    }

    private static func encodeCGImagePNG(_ image: CGImage) -> Data? {
        let data = NSMutableData()
        guard let dest = CGImageDestinationCreateWithData(data as CFMutableData, UTType.png.identifier as CFString, 1, nil) else {
            return nil
        }
        CGImageDestinationAddImage(dest, image, nil)
        guard CGImageDestinationFinalize(dest) else { return nil }
        return data as Data
    }

    // MARK: - Accessibility Inspection

    private struct AXInfo {
        var pid: pid_t = 0
        var bundleIdentifier: String = ""
        var processName: String = ""
        var appName: String = ""
        var windowTitle: String = ""
        var elementName: String = ""
        var controlType: String = ""
        var frame: CGRect?
        var windowFrame: CGRect?
        var isPassword: Bool = false
    }

    private func inspectAccessibilityElement(at pt: CGPoint) -> AXInfo {
        var info = AXInfo()
        if let front = NSWorkspace.shared.frontmostApplication {
            info.pid = front.processIdentifier
            info.bundleIdentifier = front.bundleIdentifier ?? ""
            info.appName = front.localizedName ?? ""
            info.processName = front.executableURL?.lastPathComponent ?? info.appName
        }

        let sysWide = AXUIElementCreateSystemWide()
        var elRef: AXUIElement?
        let err = AXUIElementCopyElementAtPosition(sysWide, Float(pt.x), Float(pt.y), &elRef)
        guard err == .success, let el = elRef else { return info }

        var pid: pid_t = 0
        if AXUIElementGetPid(el, &pid) == .success {
            info.pid = pid
            if let app = NSRunningApplication(processIdentifier: pid) {
                info.bundleIdentifier = app.bundleIdentifier ?? ""
                info.appName = app.localizedName ?? ""
                info.processName = app.executableURL?.lastPathComponent ?? info.appName
            }
        }

        let role = axString(el, kAXRoleAttribute) ?? ""
        let subrole = axString(el, kAXSubroleAttribute) ?? ""
        info.controlType = mapAXRole(role)
        info.isPassword = (subrole == kAXSecureTextFieldSubrole as String)

        let title = axString(el, kAXTitleAttribute)
        let desc = axString(el, kAXDescriptionAttribute)
        let label = axString(el, "AXPlaceholderValue")
        let valStr = info.isPassword ? nil : axString(el, kAXValueAttribute)
        info.elementName = [title, desc, label, valStr]
            .compactMap { $0?.trimmingCharacters(in: .whitespacesAndNewlines) }
            .first(where: { !$0.isEmpty && $0.count <= 80 }) ?? ""

        if let pos = axPoint(el, kAXPositionAttribute),
           let sz = axSize(el, kAXSizeAttribute),
           sz.width > 4, sz.height > 4 {
            info.frame = CGRect(origin: pos, size: sz)
        }

        var winRef: CFTypeRef?
        if AXUIElementCopyAttributeValue(el, kAXWindowAttribute as CFString, &winRef) == .success,
           let wRef = winRef,
           CFGetTypeID(wRef) == AXUIElementGetTypeID() {
            let winEl = wRef as! AXUIElement
            info.windowTitle = axString(winEl, kAXTitleAttribute) ?? ""
            if let wPos = axPoint(winEl, kAXPositionAttribute),
               let wSz = axSize(winEl, kAXSizeAttribute),
               wSz.width > 80, wSz.height > 60 {
                info.windowFrame = CGRect(origin: wPos, size: wSz)
            }
        }

        return info
    }

    private func isFocusedElementSecureField() -> Bool {
        let sysWide = AXUIElementCreateSystemWide()
        var focusedRef: CFTypeRef?
        guard AXUIElementCopyAttributeValue(sysWide, kAXFocusedUIElementAttribute as CFString, &focusedRef) == .success,
              let fRef = focusedRef,
              CFGetTypeID(fRef) == AXUIElementGetTypeID() else {
            return false
        }
        let el = fRef as! AXUIElement
        let subrole = axString(el, kAXSubroleAttribute) ?? ""
        return subrole == kAXSecureTextFieldSubrole as String
    }

    private func axString(_ el: AXUIElement, _ attr: String) -> String? {
        var val: CFTypeRef?
        guard AXUIElementCopyAttributeValue(el, attr as CFString, &val) == .success,
              let str = val as? String else { return nil }
        return str
    }

    private func axPoint(_ el: AXUIElement, _ attr: String) -> CGPoint? {
        var val: CFTypeRef?
        guard AXUIElementCopyAttributeValue(el, attr as CFString, &val) == .success,
              let v = val,
              CFGetTypeID(v) == AXValueGetTypeID() else { return nil }
        var pt = CGPoint.zero
        return AXValueGetValue(v as! AXValue, .cgPoint, &pt) ? pt : nil
    }

    private func axSize(_ el: AXUIElement, _ attr: String) -> CGSize? {
        var val: CFTypeRef?
        guard AXUIElementCopyAttributeValue(el, attr as CFString, &val) == .success,
              let v = val,
              CFGetTypeID(v) == AXValueGetTypeID() else { return nil }
        var sz = CGSize.zero
        return AXValueGetValue(v as! AXValue, .cgSize, &sz) ? sz : nil
    }

    private func mapAXRole(_ role: String) -> String {
        switch role {
        case "AXButton": return "Button"
        case "AXTextField", "AXTextArea", "AXSearchField": return "Edit"
        case "AXLink": return "Hyperlink"
        case "AXMenuItem", "AXMenuBarItem": return "MenuItem"
        case "AXCheckBox": return "CheckBox"
        case "AXRadioButton": return "RadioButton"
        case "AXPopUpButton", "AXComboBox": return "ComboBox"
        case "AXTab", "AXRadioGroup": return "TabItem"
        default: return ""
        }
    }

    private func isFrontmostAppOwnOrIgnored() -> Bool {
        guard let front = NSWorkspace.shared.frontmostApplication else { return false }
        if front.processIdentifier == ownPID { return true }
        if let bid = front.bundleIdentifier, Self.ignoredBundleIDs.contains(bid) { return true }
        return false
    }

    private func isPointInsideOwnApp(_ cgPt: CGPoint) -> Bool {
        let primaryH = NSScreen.screens.first?.frame.height ?? 1080
        let nsPt = NSPoint(x: cgPt.x, y: primaryH - cgPt.y)
        for win in NSApp.windows where win.isVisible && !win.isMiniaturized {
            if win.frame.contains(nsPt) {
                return true
            }
        }
        return false
    }

    private func shortcutName(keyCode: Int64, flags: CGEventFlags) -> String? {
        let map: [Int64: String] = [
            8: "C", 7: "X", 9: "V", 1: "S", 6: "Z", 0: "A", 3: "F",
            35: "P", 17: "T", 13: "W", 45: "N", 31: "O", 15: "R", 37: "L"
        ]
        guard let key = map[keyCode] else { return nil }
        var parts: [String] = ["Cmd"]
        if flags.contains(.maskShift) { parts.append("Shift") }
        if flags.contains(.maskAlternate) { parts.append("Option") }
        parts.append(key)
        return parts.joined(separator: " + ")
    }
}

private extension Float {
    func clamped(to range: ClosedRange<Float>) -> Float {
        Swift.min(Swift.max(self, range.lowerBound), range.upperBound)
    }
}
