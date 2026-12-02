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
    let typedText: String?
    let clipboardText: String?
    let isPassword: Bool
}

/// Native macOS step recorder using:
/// - `ScreenCaptureKit` (`SCScreenshotManager` macOS 14+) for zero-latency Retina screenshots
/// - `CGEventTap` for global clicks, double-clicks, typing & Cmd+C/X/V shortcuts
/// - `AXUIElement` Accessibility API for clicked button/field titles, bounding rects & password detection
final class MacRecorderService {
    var onNewStep: ((MacRecordedStepEvent) -> Void)?
    var onUpgradeDoubleClick: (() -> Void)?
    var onUpgradeTypedText: ((String, Bool, Data?) -> Void)?
    var captureShortcuts: Bool = true
    var isPaused: Bool = false

    private(set) var isRecording: Bool = false
    private var eventTap: CFMachPort?
    private var runLoopSource: CFRunLoopSource?

    private var typingBuffer: String = ""
    private var typingIsPassword: Bool = false
    private var typingTimer: DispatchSourceTimer?
    private var lastClickTime: TimeInterval = 0
    private var lastClickPoint: CGPoint = .zero
    private let ownPID = ProcessInfo.processInfo.processIdentifier
    private let workQueue = DispatchQueue(label: "nl.guideslide.recorder", qos: .userInitiated)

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

    static func requestAccessibilityPermission() {
        let opts = [kAXTrustedCheckOptionPrompt.takeUnretainedValue() as String: true] as CFDictionary
        _ = AXIsProcessTrustedWithOptions(opts)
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
                recorder.handleCGEvent(type: type, event: event)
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
        self.typingBuffer = ""
        return true
    }

    func stop() {
        guard isRecording else { return }
        flushTypingBufferSync()
        isRecording = false
        if let tap = eventTap {
            CGEvent.tapEnable(tap: tap, enable: false)
        }
        if let src = runLoopSource {
            CFRunLoopRemoveSource(CFRunLoopGetMain(), src, .commonModes)
        }
        eventTap = nil
        runLoopSource = nil
    }

    func captureManualShot() {
        guard isRecording else { return }
        flushTypingBufferSync()
        let mouseLoc = NSEvent.mouseLocation
        let screenH = NSScreen.screens.first?.frame.height ?? 1080
        let cgPt = CGPoint(x: mouseLoc.x, y: screenH - mouseLoc.y)
        workQueue.async { [weak self] in
            self?.captureAndEmit(kind: "ManualNote", cgPoint: cgPt, typedText: nil, clipboardText: nil, isPassword: false, includeClickPos: false)
        }
    }

    // MARK: - Event Handling

    private func handleCGEvent(type: CGEventType, event: CGEvent) {
        if type == .tapDisabledByTimeout || type == .tapDisabledByUserInput {
            if let tap = eventTap, isRecording {
                CGEvent.tapEnable(tap: tap, enable: true)
            }
            return
        }
        guard isRecording && !isPaused else { return }

        if type == .leftMouseDown || type == .rightMouseDown {
            let pt = event.location
            // Ignore clicks on GuideSlide's own windows (including the floating recording bar!)
            if isPointInsideOwnApp(pt) {
                return
            }

            flushTypingBufferSync()

            let now = Date().timeIntervalSince1970
            let clickState = event.getIntegerValueField(.mouseEventClickState)
            let dist = hypot(pt.x - lastClickPoint.x, pt.y - lastClickPoint.y)

            if type == .leftMouseDown && (clickState >= 2 || (now - lastClickTime < 0.42 && dist < 8)) {
                lastClickTime = 0
                DispatchQueue.main.async { [weak self] in
                    self?.onUpgradeDoubleClick?()
                }
                return
            }

            lastClickTime = now
            lastClickPoint = pt
            let kind = (type == .rightMouseDown) ? "RightClick" : "LeftClick"

            workQueue.async { [weak self] in
                self?.captureAndEmit(kind: kind, cgPoint: pt, typedText: nil, clipboardText: nil, isPassword: false, includeClickPos: true)
            }
        } else if type == .keyDown {
            if isFrontmostAppOwn() { return }
            let flags = event.flags
            let keyCode = event.getIntegerValueField(.keyboardEventKeycode)

            // Shortcuts: Cmd + C / X / V / S / Z / A / etc.
            if flags.contains(.maskCommand) && captureShortcuts {
                if let combo = shortcutName(keyCode: keyCode, flags: flags) {
                    flushTypingBufferSync()
                    let clipText: String? = (combo == "Cmd + C" || combo == "Cmd + X" || combo == "Cmd + V")
                        ? NSPasteboard.general.string(forType: .string)?.trimmingCharacters(in: .whitespacesAndNewlines)
                        : nil
                    let pt = event.location
                    workQueue.asyncAfter(deadline: .now() + 0.08) { [weak self] in
                        let finalClip = (combo == "Cmd + C" || combo == "Cmd + X")
                            ? NSPasteboard.general.string(forType: .string)?.trimmingCharacters(in: .whitespacesAndNewlines)
                            : clipText
                        self?.captureAndEmit(
                            kind: "Shortcut",
                            cgPoint: pt,
                            typedText: combo,
                            clipboardText: finalClip,
                            isPassword: false,
                            includeClickPos: false
                        )
                    }
                }
                return
            }

            // Enter / Tab flushes current typing buffer
            if keyCode == 36 || keyCode == 76 || keyCode == 48 {
                flushTypingBufferSync()
                return
            }
            // Backspace removes last character
            if keyCode == 51 {
                if !typingBuffer.isEmpty { typingBuffer.removeLast() }
                scheduleTypingFlush()
                return
            }
            // Regular printable text
            var length: Int = 0
            var chars = [UniChar](repeating: 0, count: 8)
            event.keyboardGetUnicodeString(maxStringLength: 8, actualStringLength: &length, unicodeString: &chars)
            if length > 0 {
                let s = String(utf16CodeUnits: chars, count: length)
                let printable = s.filter { !$0.isNewline && $0 != "\t" && $0.asciiValue.map({ $0 >= 32 }) ?? true }
                if !printable.isEmpty {
                    if typingBuffer.isEmpty {
                        typingIsPassword = isFocusedElementSecureField()
                    }
                    typingBuffer.append(printable)
                    scheduleTypingFlush()
                }
            }
        }
    }

    private func scheduleTypingFlush() {
        typingTimer?.cancel()
        let timer = DispatchSource.makeTimerSource(queue: workQueue)
        timer.schedule(deadline: .now() + 1.35)
        timer.setEventHandler { [weak self] in
            self?.flushTypingBufferSync()
        }
        typingTimer = timer
        timer.resume()
    }

    private func flushTypingBufferSync() {
        typingTimer?.cancel()
        typingTimer = nil
        let text = typingBuffer.trimmingCharacters(in: .whitespacesAndNewlines)
        let isPwd = typingIsPassword
        typingBuffer = ""
        typingIsPassword = false
        guard !text.isEmpty else { return }

        // Capture refreshed screenshot showing the typed text
        let pt = lastClickPoint
        let (png, _, _, _) = captureScreenSync(near: pt)
        DispatchQueue.main.async { [weak self] in
            self?.onUpgradeTypedText?(text, isPwd, png)
        }
    }

    // MARK: - ScreenCaptureKit & Accessibility

    private func captureAndEmit(
        kind: String,
        cgPoint: CGPoint,
        typedText: String?,
        clipboardText: String?,
        isPassword: Bool,
        includeClickPos: Bool
    ) {
        let ax = inspectAccessibilityElement(at: cgPoint)
        let (pngData, imgW, imgH, displayFrame) = captureScreenSync(near: cgPoint)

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
            typedText: typedText,
            clipboardText: clipboardText,
            isPassword: isPassword || ax.isPassword
        )

        DispatchQueue.main.async { [weak self] in
            self?.onNewStep?(evt)
        }
    }

    private func captureScreenSync(near cgPoint: CGPoint) -> (Data?, Int, Int, CGRect) {
        let sema = DispatchSemaphore(value: 0)
        var outData: Data?
        var outW = 0
        var outH = 0
        var outFrame = CGRect(x: 0, y: 0, width: 1920, height: 1080)

        Task {
            defer { sema.signal() }
            do {
                let content = try await SCShareableContent.excludingDesktopWindows(false, onScreenWindowsOnly: true)
                let chosenDisplay = content.displays.first(where: { $0.frame.contains(cgPoint) }) ?? content.displays.first
                guard let display = chosenDisplay else { return }
                outFrame = display.frame

                let ownWindows = content.windows.filter { $0.owningApplication?.processID == self.ownPID }
                let filter = SCContentFilter(display: display, excludingWindows: ownWindows)

                let cfg = SCStreamConfiguration()
                let scale = display.width <= 1920 ? 2 : 1
                cfg.width = min(display.width * scale, 2560)
                cfg.height = Int(Double(cfg.width) * (Double(display.height) / Double(max(1, display.width))))
                cfg.showsCursor = false
                cfg.capturesAudio = false

                let cgImg = try await SCScreenshotManager.captureImage(contentFilter: filter, configuration: cfg)
                outW = cgImg.width
                outH = cgImg.height
                outData = encodeCGImagePNG(cgImg)
            } catch {
                outData = nil
            }
        }
        _ = sema.wait(timeout: .now() + 2.5)
        return (outData, outW, outH, outFrame)
    }

    private func encodeCGImagePNG(_ image: CGImage) -> Data? {
        let data = NSMutableData()
        guard let dest = CGImageDestinationCreateWithData(data as CFMutableData, UTType.png.identifier as CFString, 1, nil) else {
            return nil
        }
        CGImageDestinationAddImage(dest, image, nil)
        guard CGImageDestinationFinalize(dest) else { return nil }
        return data as Data
    }

    private struct AXInfo {
        var appName: String = ""
        var windowTitle: String = ""
        var elementName: String = ""
        var controlType: String = ""
        var frame: CGRect?
        var isPassword: Bool = false
    }

    private func inspectAccessibilityElement(at pt: CGPoint) -> AXInfo {
        var info = AXInfo()
        let front = NSWorkspace.shared.frontmostApplication
        info.appName = front?.localizedName ?? ""

        let sysWide = AXUIElementCreateSystemWide()
        var elRef: AXUIElement?
        let err = AXUIElementCopyElementAtPosition(sysWide, Float(pt.x), Float(pt.y), &elRef)
        guard err == .success, let el = elRef else { return info }

        var pid: pid_t = 0
        if AXUIElementGetPid(el, &pid) == .success,
           let app = NSRunningApplication(processIdentifier: pid),
           let name = app.localizedName {
            info.appName = name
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

        // Bounding rect
        if let pos = axPoint(el, kAXPositionAttribute), let sz = axSize(el, kAXSizeAttribute), sz.width > 4, sz.height > 4 {
            info.frame = CGRect(origin: pos, size: sz)
        }

        // Window title
        var winRef: CFTypeRef?
        if AXUIElementCopyAttributeValue(el, kAXWindowAttribute as CFString, &winRef) == .success,
           let wRef = winRef,
           CFGetTypeID(wRef) == AXUIElementGetTypeID() {
            let winEl = wRef as! AXUIElement
            info.windowTitle = axString(winEl, kAXTitleAttribute) ?? ""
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

    private func isFrontmostAppOwn() -> Bool {
        NSWorkspace.shared.frontmostApplication?.processIdentifier == ownPID
    }

    private func isPointInsideOwnApp(_ cgPt: CGPoint) -> Bool {
        let primaryH = NSScreen.screens.first?.frame.height ?? 1080
        let nsPt = NSPoint(x: cgPt.x, y: primaryH - cgPt.y)
        for win in NSApp.windows where win.isVisible {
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
