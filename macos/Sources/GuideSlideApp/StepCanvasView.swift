import AppKit
import SwiftUI

enum GSCanvasTool: String, CaseIterable {
    case focus
    case fieldBox
    case blur
}

/// 60fps Apple-native interactive screenshot canvas + single unified Craft/Windows-parity Media Dock:
/// - True live GPU-accelerated SmartZoom (1.0x–5.0x), ActiveWindow, and FullScreen cropping
///   matching Rust `src/render.rs:197-268` pixel-for-pixel
/// - Exact forward & inverse coordinate transforms for Click Point, Kader (`element_rect`), and Privacy Blur
/// - Drag-to-pan when zoomed, click/drag to move Click Point (committed ONCE on `onEnded`)
/// - Pinch-to-zoom (`MagnifyGesture`) + debounced live Zoom slider (never misses track clicks!)
/// - Blur delete buttons rendered in a dedicated top overlay layer (never stolen by canvas `DragGesture`)
/// - Forced `.leftToRight` coordinate space on the image stage so Arabic RTL never mirrors annotations
struct StepCanvasView: View {
    @Bindable var store: GuideSlideStore
    let step: GSStep
    let stepNumber: Int

    @State private var loadedImage: NSImage?
    @State private var activeTool: GSCanvasTool = .focus

    // Live 60fps local interaction state (zero FFI round-trips while dragging!)
    @State private var liveZoom: Double
    @State private var liveClickPos: CGPoint?
    @State private var dragStartStage: CGPoint?
    @State private var dragCurrentStage: CGPoint?
    @State private var frozenCropAtDragStart: CGRect?
    @State private var panStartClickPos: CGPoint?
    @State private var isPanning: Bool = false
    @State private var pinchBaseZoom: Double?
    @State private var zoomSaveTask: Task<Void, Never>?

    init(store: GuideSlideStore, step: GSStep, stepNumber: Int) {
        self.store = store
        self.step = step
        self.stepNumber = stepNumber
        let initialImg = step.hasScreenshot
            ? store.cachedStepImage(stepId: step.id, thumb: false, includeBlur: true)
            : nil
        _loadedImage = State(initialValue: initialImg)
        _liveZoom = State(initialValue: Swift.min(Swift.max(Double(step.zoom_level), 1.0), 5.0))
    }

    private var effectiveClickPos: CGPoint? {
        if let live = liveClickPos { return live }
        if let cp = step.click_pos, cp.count == 2 {
            return CGPoint(x: CGFloat(cp[0]), y: CGFloat(cp[1]))
        }
        return nil
    }

    private var currentCrop: CGRect {
        GSCropMath.computeNormalizedCrop(
            cropMode: step.crop_mode,
            zoomLevel: liveZoom,
            clickPos: effectiveClickPos,
            elementRect: step.effectiveFieldRect,
            windowRect: step.ui_info.window_rect,
            stepKind: step.kind,
            isPanning: isPanning
        )
    }

    var body: some View {
        VStack(spacing: 8) {
            if step.hasScreenshot {
                heroStage
                    .frame(maxWidth: .infinity, maxHeight: .infinity)
                    .layoutPriority(1)

                unifiedMediaDock
            } else {
                emptyPhotoCard
                    .frame(maxWidth: .infinity, maxHeight: .infinity)
                    .layoutPriority(1)
            }
        }
        .onAppear { syncFromStep() }
        .onChange(of: step.id) { _, _ in
            resetTransientGestures()
            syncFromStep()
        }
        .onChange(of: step.zoom_level) { _, z in
            if abs(liveZoom - Double(z)) > 0.02 {
                liveZoom = Double(z)
            }
        }
        .onChange(of: activeTool) { _, _ in
            dragStartStage = nil
            dragCurrentStage = nil
        }
        .task(id: "\(step.id)_\(store.stepRevision(for: step.id))_\(step.blur_rects.count)") {
            if step.hasScreenshot {
                loadedImage = await store.loadStepImageAsync(stepId: step.id, thumb: false, includeBlur: true)
            } else {
                loadedImage = nil
            }
        }
    }

    private func syncFromStep() {
        liveZoom = Swift.min(Swift.max(Double(step.zoom_level), 1.0), 5.0)
        liveClickPos = nil
        if let cached = store.cachedStepImage(stepId: step.id, thumb: false, includeBlur: true) {
            loadedImage = cached
        }
    }

    private func resetTransientGestures() {
        zoomSaveTask?.cancel()
        liveClickPos = nil
        dragStartStage = nil
        dragCurrentStage = nil
        frozenCropAtDragStart = nil
        panStartClickPos = nil
        isPanning = false
        pinchBaseZoom = nil
    }

    // MARK: - Flexible Hero Screenshot Stage (Fits 100% Inside Available Height, Zero Scroll)

    private var heroStage: some View {
        GeometryReader { geo in
            if let image = loadedImage {
                let crop = currentCrop
                let natW = Swift.max(1.0, image.size.width)
                let natH = Swift.max(1.0, image.size.height)
                let cropAspect = (crop.width * natW) / Swift.max(1.0, crop.height * natH)
                let availW = Swift.max(120.0, geo.size.width)
                let availH = Swift.max(120.0, geo.size.height)
                let stageW = Swift.min(availW, availH * cropAspect)
                let stageH = stageW / cropAspect
                let fullW = stageW / Swift.max(0.01, crop.width)
                let fullH = stageH / Swift.max(0.01, crop.height)
                let accent = store.snapshot.settings.branding.swiftUIColor
                let showNums = store.snapshot.settings.branding.show_step_numbers

                ZStack(alignment: .topLeading) {
                    // 1. Live GPU-cropped screenshot (zero FFI round-trip during zoom/pan!)
                    Image(nsImage: image)
                        .resizable()
                        .interpolation(.high)
                        .frame(width: fullW, height: fullH)
                        .offset(x: -crop.minX * fullW, y: -crop.minY * fullH)
                        .allowsHitTesting(false)

                    // 2. Privacy blur dashed outlines (visual only; delete buttons sit ABOVE gesture layer)
                    if activeTool == .blur {
                        ForEach(Array(step.blur_rects.enumerated()), id: \.offset) { _, rect in
                            if let sr = projectRect(rect, crop: crop, stageW: stageW, stageH: stageH) {
                                RoundedRectangle(cornerRadius: 4)
                                    .strokeBorder(Color.orange, style: StrokeStyle(lineWidth: 1.8, dash: [5, 3]))
                                    .background(RoundedRectangle(cornerRadius: 4).fill(Color.orange.opacity(0.08)))
                                    .frame(width: sr.width, height: sr.height)
                                    .offset(x: sr.minX, y: sr.minY)
                                    .allowsHitTesting(false)
                            }
                        }
                    }

                    // 3. Rounded `Kader` field highlight (exact parity with Rust render.rs!)
                    if step.effectiveFieldHighlight, let er = step.effectiveFieldRect,
                       let sr = projectRect(er, crop: crop, stageW: stageW, stageH: stageH) {
                        ZStack(alignment: .topTrailing) {
                            RoundedRectangle(cornerRadius: 8, style: .continuous)
                                .strokeBorder(.white, lineWidth: 5)
                                .frame(width: sr.width, height: sr.height)
                            RoundedRectangle(cornerRadius: 8, style: .continuous)
                                .strokeBorder(accent, lineWidth: 3)
                                .background(RoundedRectangle(cornerRadius: 8, style: .continuous).fill(accent.opacity(0.08)))
                                .frame(width: sr.width, height: sr.height)
                            if showNums && !step.show_click_indicator {
                                stepBadge(number: stepNumber, accent: accent)
                                    .offset(x: 9, y: -9)
                            }
                        }
                        .offset(x: sr.minX, y: sr.minY)
                        .allowsHitTesting(false)
                    }

                    // 4. Numbered click marker overlay projected through active crop
                    if step.show_click_indicator, let cp = effectiveClickPos {
                        let pt = projectPoint(cp, crop: crop, stageW: stageW, stageH: stageH)
                        if pt.x >= -24 && pt.x <= stageW + 24 && pt.y >= -24 && pt.y <= stageH + 24 {
                            ZStack {
                                Circle()
                                    .strokeBorder(.white, lineWidth: 3.5)
                                    .background(Circle().fill(accent.opacity(0.24)))
                                    .frame(width: 36, height: 36)
                                Circle()
                                    .strokeBorder(accent, lineWidth: 2.5)
                                    .frame(width: 31, height: 31)
                                Circle()
                                    .fill(accent)
                                    .frame(width: 6, height: 6)
                                if showNums {
                                    stepBadge(number: stepNumber, accent: accent)
                                        .offset(x: 16, y: 15)
                                }
                            }
                            .position(x: pt.x, y: pt.y)
                            .allowsHitTesting(false)
                        }
                    }

                    // 5. Rubber-band draw box for Kader / Blur (clamped inside stage)
                    if let s = dragStartStage, let c = dragCurrentStage, activeTool != .focus {
                        let rx = Swift.min(s.x, c.x)
                        let ry = Swift.min(s.y, c.y)
                        let rw = abs(c.x - s.x)
                        let rh = abs(c.y - s.y)
                        let boxColor = activeTool == .blur ? Color.orange : accent
                        RoundedRectangle(cornerRadius: 6)
                            .strokeBorder(boxColor, style: StrokeStyle(lineWidth: 2.2, dash: [6, 4]))
                            .background(RoundedRectangle(cornerRadius: 6).fill(boxColor.opacity(0.14)))
                            .frame(width: rw, height: rh)
                            .offset(x: rx, y: ry)
                            .allowsHitTesting(false)
                    }

                    // 6. Dedicated Gesture Capture Surface
                    Color.clear
                        .contentShape(Rectangle())
                        .gesture(
                            DragGesture(minimumDistance: 0)
                                .onChanged { value in
                                    handleStageDragChanged(value: value, crop: crop, stageW: stageW, stageH: stageH, fullW: fullW, fullH: fullH)
                                }
                                .onEnded { value in
                                    handleStageDragEnded(value: value, crop: crop, stageW: stageW, stageH: stageH)
                                }
                        )
                        .simultaneousGesture(
                            MagnifyGesture()
                                .onChanged { value in
                                    if pinchBaseZoom == nil { pinchBaseZoom = liveZoom }
                                    let next = Swift.min(Swift.max((pinchBaseZoom ?? liveZoom) * value.magnification, 1.0), 5.0)
                                    liveZoom = next
                                    if next > 1.05 && step.crop_mode != .smartZoom {
                                        store.dispatch("update_step", payload: ["step_id": step.id, "crop_mode": "SmartZoom"])
                                    }
                                }
                                .onEnded { _ in
                                    pinchBaseZoom = nil
                                    commitZoom(liveZoom)
                                }
                        )

                    // 7. Blur delete buttons ABOVE gesture layer (guaranteed clickable, bounds-checked!)
                    if activeTool == .blur {
                        ForEach(Array(step.blur_rects.enumerated()), id: \.offset) { idx, rect in
                            if let sr = projectRect(rect, crop: crop, stageW: stageW, stageH: stageH) {
                                Button {
                                    removeBlur(at: idx)
                                } label: {
                                    Image(systemName: "xmark.circle.fill")
                                        .font(.system(size: 17))
                                        .foregroundStyle(.white, .red)
                                        .shadow(radius: 2)
                                        .padding(4)
                                        .contentShape(Circle())
                                }
                                .buttonStyle(.plain)
                                .help("Vervaging verwijderen")
                                .position(
                                    x: Swift.min(stageW - 10, Swift.max(10, sr.maxX)),
                                    y: Swift.min(stageH - 10, Swift.max(10, sr.minY))
                                )
                            }
                        }
                    }
                }
                .frame(width: stageW, height: stageH, alignment: .topLeading)
                .clipShape(RoundedRectangle(cornerRadius: 12, style: .continuous))
                .overlay(
                    RoundedRectangle(cornerRadius: 12, style: .continuous)
                        .strokeBorder(.primary.opacity(0.12), lineWidth: 1)
                )
                .shadow(color: .black.opacity(0.08), radius: 10, y: 4)
                .environment(\.layoutDirection, .leftToRight)
                .frame(width: geo.size.width, height: geo.size.height, alignment: .center)
            } else {
                ProgressView()
                    .frame(width: geo.size.width, height: geo.size.height)
            }
        }
    }

    private func stepBadge(number: Int, accent: Color) -> some View {
        Text("\(number)")
            .font(.system(size: 12, weight: .bold).monospacedDigit())
            .foregroundStyle(.white)
            .padding(.horizontal, 7)
            .padding(.vertical, 2.5)
            .background(accent, in: Capsule())
            .overlay(Capsule().strokeBorder(.white, lineWidth: 1.5))
            .shadow(color: .black.opacity(0.22), radius: 2, y: 1)
    }

    // MARK: - ONE Unified Zero-Shift, Icon-Rich Craft / Windows-Parity Media Dock Bar

    private var unifiedMediaDock: some View {
        let isTyping = (step.kind == "TypeText")
        let indicatorOn = isTyping ? step.effectiveFieldHighlight : step.show_click_indicator
        let isZoomMode = (step.crop_mode == .smartZoom)
        let hasBlurs = !step.blur_rects.isEmpty
        let hasClearableBox = (!isTyping && step.effectiveFieldHighlight && step.ui_info.element_rect != nil)
        let hasClearable = (hasBlurs || hasClearableBox)

        return HStack(spacing: 8) {
            // 1. Custom Icon + Label Tool Segmented Capsule (zero truncation on macOS Tahoe, zero shift!)
            HStack(spacing: 2) {
                dockToolPill(
                    tool: .focus,
                    icon: "scope",
                    label: store.l10n.t("tool_clickpoint", fallback: "Klikpunt")
                )
                dockToolPill(
                    tool: .fieldBox,
                    icon: "rectangle.dashed",
                    label: store.l10n.t("tool_box", fallback: "Kader")
                )
                dockToolPill(
                    tool: .blur,
                    icon: "eye.slash",
                    label: store.l10n.t("tool_blur", fallback: "Vervaag")
                )
            }
            .padding(3)
            .background(.primary.opacity(0.06), in: RoundedRectangle(cornerRadius: 9, style: .continuous))
            .fixedSize()

            // 2. Width-locked Indicator Toggle (Cirkel or Kader — invariant width, zero shift on click!)
            Button {
                if isTyping {
                    toggleFieldHighlight()
                } else {
                    toggleClickIndicator()
                }
            } label: {
                HStack(spacing: 5) {
                    Image(systemName: isTyping
                          ? (indicatorOn ? "rectangle.inset.filled" : "rectangle.dashed")
                          : (indicatorOn ? "circle.circle.fill" : "circle.dashed"))
                        .font(.callout)
                    Text(isTyping
                         ? store.l10n.t("tool_box", fallback: "Kader")
                         : "Cirkel")
                        .font(.callout.weight(.medium))
                        .lineLimit(1)
                }
                .frame(minWidth: 74)
                .fixedSize(horizontal: true, vertical: false)
            }
            .buttonStyle(.bordered)
            .tint(indicatorOn ? store.appTint : .secondary)
            .controlSize(.regular)
            .help(isTyping
                  ? (indicatorOn ? "Kader uitschakelen" : "Kader inschakelen")
                  : (indicatorOn ? "Klikcirkel verbergen" : "Klikcirkel tonen"))

            Divider().frame(height: 20)

            // 3. Icon-rich 3-way Framing Capsule (Volledig | Venster | Zoom — invariant width, crisp icons!)
            HStack(spacing: 2) {
                dockCropIconPill(
                    mode: .fullScreen,
                    icon: "arrow.up.left.and.arrow.down.right",
                    tooltip: store.l10n.t("crop_full_opt", fallback: "Volledig scherm")
                )
                dockCropIconPill(
                    mode: .activeWindow,
                    icon: "macwindow",
                    tooltip: store.l10n.t("crop_window_opt", fallback: "Actief venster")
                )
                dockCropIconPill(
                    mode: .smartZoom,
                    icon: "plus.magnifyingglass",
                    tooltip: store.l10n.t("crop_smart_opt", fallback: "Zoom op klik")
                )
            }
            .padding(3)
            .background(.primary.opacity(0.06), in: RoundedRectangle(cornerRadius: 9, style: .continuous))
            .fixedSize()

            // 4. Always-Mounted Live 60fps Zoom Slider (ZERO 140pt jump when switching framing modes!)
            HStack(spacing: 6) {
                Slider(value: $liveZoom, in: 1.0...5.0, step: 0.05)
                    .controlSize(.regular)
                    .frame(width: 96)
                    .onChange(of: liveZoom) { _, newVal in
                        if abs(Double(step.zoom_level) - newVal) > 0.01 {
                            if step.crop_mode != .smartZoom {
                                store.dispatch("update_step", payload: [
                                    "step_id": step.id,
                                    "crop_mode": "SmartZoom"
                                ])
                            }
                            scheduleZoomCommit(newVal)
                        }
                    }

                Text(String(format: "%.2f×", liveZoom))
                    .font(.callout.weight(.medium).monospacedDigit())
                    .foregroundStyle(.secondary)
                    .lineLimit(1)
                    .frame(width: 46, alignment: .trailing)
                    .fixedSize(horizontal: true, vertical: false)
                    .onTapGesture(count: 2) {
                        liveZoom = 1.55
                        commitZoom(1.55)
                    }
                    .help("Dubbelklik om zoom terug te zetten naar 1,55×")
            }
            .opacity(isZoomMode ? 1.0 : 0.42)
            .fixedSize()

            Spacer(minLength: 4)

            // 5. Fixed-slot Clear Blurs / Clear Box Menu (ZERO horizontal jump when drawing or clearing!)
            Menu {
                if hasBlurs {
                    Button(role: .destructive) {
                        store.dispatch("update_step", payload: [
                            "step_id": step.id,
                            "blur_rects": []
                        ], invalidateStepId: step.id)
                    } label: {
                        Label("Alle vervagingen wissen (\(step.blur_rects.count))", systemImage: "eye")
                    }
                }
                if hasClearableBox {
                    Button(role: .destructive) {
                        store.dispatch("update_step", payload: [
                            "step_id": step.id,
                            "show_field_highlight": false
                        ])
                    } label: {
                        Label(store.l10n.t("clear_box", fallback: "Kader wissen"), systemImage: "rectangle.dashed")
                    }
                }
            } label: {
                ZStack(alignment: .topTrailing) {
                    Image(systemName: "eraser.fill")
                        .font(.callout)
                        .foregroundStyle(.red)
                        .frame(width: 28, height: 24)
                    if step.blur_rects.count > 0 {
                        Text("\(step.blur_rects.count)")
                            .font(.system(size: 9, weight: .bold).monospacedDigit())
                            .foregroundStyle(.white)
                            .padding(.horizontal, 4)
                            .background(.red, in: Capsule())
                            .offset(x: 4, y: -3)
                    }
                }
            }
            .menuStyle(.borderlessButton)
            .menuIndicator(.hidden)
            .frame(width: 34, height: 28)
            .background(.red.opacity(0.10), in: RoundedRectangle(cornerRadius: 7, style: .continuous))
            .opacity(hasClearable ? 1.0 : 0.0)
            .disabled(!hasClearable)
            .help("Vervaging of kader wissen")

            // 6. Replace Photo button
            Button {
                store.pickReplacementPhoto(for: step.id)
            } label: {
                Label("Foto", systemImage: "photo.badge.arrow.down")
                    .lineLimit(1)
                    .fixedSize(horizontal: true, vertical: false)
            }
            .buttonStyle(.bordered)
            .controlSize(.regular)
            .help("Kies een andere afbeelding of plak met ⌘V")
        }
        .padding(.horizontal, 12)
        .padding(.vertical, 6)
        .background(Color(nsColor: .controlBackgroundColor), in: RoundedRectangle(cornerRadius: 12, style: .continuous))
        .overlay(
            RoundedRectangle(cornerRadius: 12, style: .continuous)
                .strokeBorder(.primary.opacity(0.09), lineWidth: 1)
        )
    }

    private func dockToolPill(tool: GSCanvasTool, icon: String, label: String) -> some View {
        let active = (activeTool == tool)
        return Button {
            activeTool = tool
        } label: {
            HStack(spacing: 5) {
                Image(systemName: icon)
                    .font(.callout)
                Text(label)
                    .font(.callout.weight(active ? .semibold : .medium))
                    .lineLimit(1)
            }
            .foregroundStyle(active ? (tool == .blur ? Color.red : store.appTint) : Color.primary.opacity(0.82))
            .padding(.horizontal, 9)
            .padding(.vertical, 5)
            .background(
                active ? Color(nsColor: .controlBackgroundColor) : Color.clear,
                in: RoundedRectangle(cornerRadius: 7, style: .continuous)
            )
            .shadow(color: active ? .black.opacity(0.09) : .clear, radius: 1.5, y: 1)
            .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
        .fixedSize(horizontal: true, vertical: false)
    }

    private func dockCropIconPill(mode: GSCropMode, icon: String, tooltip: String) -> some View {
        let active = (step.crop_mode == mode)
        return Button {
            store.dispatch("update_step", payload: [
                "step_id": step.id,
                "crop_mode": mode.jsonValue
            ])
        } label: {
            Image(systemName: icon)
                .font(.callout.weight(active ? .semibold : .regular))
                .foregroundStyle(active ? store.appTint : Color.primary.opacity(0.78))
                .frame(width: 32, height: 24)
                .background(
                    active ? Color(nsColor: .controlBackgroundColor) : Color.clear,
                    in: RoundedRectangle(cornerRadius: 7, style: .continuous)
                )
                .shadow(color: active ? .black.opacity(0.09) : .clear, radius: 1.5, y: 1)
                .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
        .help(tooltip)
    }

    // MARK: - Empty Photo Card (for Note steps)

    private var emptyPhotoCard: some View {
        VStack(spacing: 14) {
            Image(systemName: "photo.badge.plus")
                .font(.system(size: 40))
                .foregroundStyle(.secondary)
            Text(store.l10n.t("add_photo", fallback: "Foto toevoegen of plakken (⌘V)"))
                .font(.headline)
            HStack(spacing: 12) {
                Button {
                    store.pickReplacementPhoto(for: step.id)
                } label: {
                    Label(store.l10n.t("replace_photo", fallback: "Kies foto…"), systemImage: "folder")
                        .lineLimit(1)
                        .fixedSize(horizontal: true, vertical: false)
                }
                .buttonStyle(.borderedProminent)
                .tint(store.appTint)
                .controlSize(.large)

                Button {
                    if !store.pasteImageFromClipboard() {
                        store.showToast(
                            kind: "info",
                            title: "Klembord",
                            message: "Geen afbeelding gevonden op het klembord. Maak eerst een schermafbeelding (⌘⌃⇧4) of kopieer een foto."
                        )
                    }
                } label: {
                    Label("Plakken (⌘V)", systemImage: "doc.on.clipboard")
                        .lineLimit(1)
                        .fixedSize(horizontal: true, vertical: false)
                }
                .buttonStyle(.bordered)
                .controlSize(.large)
            }
        }
        .frame(maxWidth: .infinity, maxHeight: .infinity)
        .background(.quaternary.opacity(0.35), in: RoundedRectangle(cornerRadius: 12, style: .continuous))
        .overlay(
            RoundedRectangle(cornerRadius: 12, style: .continuous)
                .strokeBorder(.secondary.opacity(0.24), style: StrokeStyle(lineWidth: 1.2, dash: [6, 4]))
        )
    }

    // MARK: - Gesture Handlers & Coordinate Projection

    private func projectPoint(_ norm: CGPoint, crop: CGRect, stageW: CGFloat, stageH: CGFloat) -> CGPoint {
        CGPoint(
            x: ((norm.x - crop.minX) / Swift.max(0.001, crop.width)) * stageW,
            y: ((norm.y - crop.minY) / Swift.max(0.001, crop.height)) * stageH
        )
    }

    private func projectRect(_ r: GSNormRect, crop: CGRect, stageW: CGFloat, stageH: CGFloat) -> CGRect? {
        let x0 = Swift.min(Swift.max((CGFloat(r.x) - crop.minX) / Swift.max(0.001, crop.width), 0.0), 1.0)
        let y0 = Swift.min(Swift.max((CGFloat(r.y) - crop.minY) / Swift.max(0.001, crop.height), 0.0), 1.0)
        let x1 = Swift.min(Swift.max((CGFloat(r.x + r.w) - crop.minX) / Swift.max(0.001, crop.width), 0.0), 1.0)
        let y1 = Swift.min(Swift.max((CGFloat(r.y + r.h) - crop.minY) / Swift.max(0.001, crop.height), 0.0), 1.0)
        let w = x1 - x0
        let h = y1 - y0
        guard w > 0.004, h > 0.004 else { return nil }
        return CGRect(x: x0 * stageW, y: y0 * stageH, width: w * stageW, height: h * stageH)
    }

    private func inversePoint(_ stagePt: CGPoint, crop: CGRect, stageW: CGFloat, stageH: CGFloat) -> CGPoint {
        let sx = Swift.min(Swift.max(stagePt.x, 0.0), stageW)
        let sy = Swift.min(Swift.max(stagePt.y, 0.0), stageH)
        return CGPoint(
            x: Swift.min(Swift.max(crop.minX + (sx / Swift.max(1.0, stageW)) * crop.width, 0.0), 1.0),
            y: Swift.min(Swift.max(crop.minY + (sy / Swift.max(1.0, stageH)) * crop.height, 0.0), 1.0)
        )
    }

    private func handleStageDragChanged(
        value: DragGesture.Value,
        crop: CGRect,
        stageW: CGFloat,
        stageH: CGFloat,
        fullW: CGFloat,
        fullH: CGFloat
    ) {
        if activeTool == .focus {
            if frozenCropAtDragStart == nil {
                frozenCropAtDragStart = crop
                panStartClickPos = effectiveClickPos ?? CGPoint(x: crop.midX, y: crop.midY)
            }
            let dist = hypot(value.translation.width, value.translation.height)
            // Dragging without click circle while zoomed -> natural 1:1 viewport pan
            if !step.show_click_indicator && step.crop_mode == .smartZoom && liveZoom > 1.05 && dist > 4 {
                isPanning = true
                if let startCP = panStartClickPos {
                    let nx = Swift.min(Swift.max(startCP.x - value.translation.width / Swift.max(1.0, fullW), 0.0), 1.0)
                    let ny = Swift.min(Swift.max(startCP.y - value.translation.height / Swift.max(1.0, fullH), 0.0), 1.0)
                    liveClickPos = CGPoint(x: nx, y: ny)
                }
            } else {
                // Click or drag to position click point / zoom focus using crop frozen at gesture start!
                let baseCrop = frozenCropAtDragStart ?? crop
                liveClickPos = inversePoint(value.location, crop: baseCrop, stageW: stageW, stageH: stageH)
            }
        } else {
            if dragStartStage == nil {
                dragStartStage = CGPoint(
                    x: Swift.min(Swift.max(value.startLocation.x, 0), stageW),
                    y: Swift.min(Swift.max(value.startLocation.y, 0), stageH)
                )
                frozenCropAtDragStart = crop
            }
            dragCurrentStage = CGPoint(
                x: Swift.min(Swift.max(value.location.x, 0), stageW),
                y: Swift.min(Swift.max(value.location.y, 0), stageH)
            )
        }
    }

    private func handleStageDragEnded(value: DragGesture.Value, crop: CGRect, stageW: CGFloat, stageH: CGFloat) {
        let baseCrop = frozenCropAtDragStart ?? crop
        defer {
            dragStartStage = nil
            dragCurrentStage = nil
            frozenCropAtDragStart = nil
            panStartClickPos = nil
            isPanning = false
        }

        if activeTool == .focus {
            let finalPt = liveClickPos ?? inversePoint(value.location, crop: baseCrop, stageW: stageW, stageH: stageH)
            liveClickPos = nil
            var payload: [String: Any] = [
                "step_id": step.id,
                "click_pos": [Float(finalPt.x), Float(finalPt.y)]
            ]
            if step.show_click_indicator {
                payload["show_click_indicator"] = true
            }
            store.dispatch("update_step", payload: payload)
        } else if let s = dragStartStage, let c = dragCurrentStage {
            let rw = abs(c.x - s.x)
            let rh = abs(c.y - s.y)
            guard rw > 6 && rh > 6 else { return }

            let tl = inversePoint(CGPoint(x: Swift.min(s.x, c.x), y: Swift.min(s.y, c.y)), crop: baseCrop, stageW: stageW, stageH: stageH)
            let br = inversePoint(CGPoint(x: Swift.max(s.x, c.x), y: Swift.max(s.y, c.y)), crop: baseCrop, stageW: stageW, stageH: stageH)
            let norm = GSNormRect(
                x: Float(tl.x),
                y: Float(tl.y),
                w: Float(Swift.max(0.01, br.x - tl.x)),
                h: Float(Swift.max(0.01, br.y - tl.y))
            )

            if activeTool == .fieldBox {
                store.dispatch("update_step", payload: [
                    "step_id": step.id,
                    "element_rect": ["x": norm.x, "y": norm.y, "w": norm.w, "h": norm.h],
                    "show_field_highlight": true
                ])
            } else if activeTool == .blur {
                var nextBlurs = step.blur_rects
                nextBlurs.append(norm)
                let encoded = nextBlurs.map { ["x": $0.x, "y": $0.y, "w": $0.w, "h": $0.h] }
                store.dispatch("update_step", payload: [
                    "step_id": step.id,
                    "blur_rects": encoded
                ], invalidateStepId: step.id)
            }
        }
    }

    private func removeBlur(at idx: Int) {
        var copy = step.blur_rects
        guard idx >= 0 && idx < copy.count else { return }
        copy.remove(at: idx)
        let encoded = copy.map { ["x": $0.x, "y": $0.y, "w": $0.w, "h": $0.h] }
        store.dispatch("update_step", payload: [
            "step_id": step.id,
            "blur_rects": encoded
        ], invalidateStepId: step.id)
    }

    private func toggleClickIndicator() {
        let next = !step.show_click_indicator
        var payload: [String: Any] = [
            "step_id": step.id,
            "show_click_indicator": next
        ]
        // Seed visible center point if step didn't have a click_pos yet (e.g. Note/Shortcut with pasted photo)
        if next && step.click_pos == nil {
            payload["click_pos"] = [Float(0.5), Float(0.5)]
            activeTool = .focus
        }
        store.dispatch("update_step", payload: payload)
    }

    private func toggleFieldHighlight() {
        let next = !step.effectiveFieldHighlight
        var payload: [String: Any] = [
            "step_id": step.id,
            "show_field_highlight": next
        ]
        if next && step.ui_info.element_rect == nil {
            let cx = step.click_pos?.first ?? 0.5
            let cy = (step.click_pos?.count == 2 ? step.click_pos?[1] : nil) ?? 0.5
            let w: Float = 0.26
            let h: Float = 0.062
            let x = Swift.min(Swift.max(cx - w * 0.5, 0.02), 0.98 - w)
            let y = Swift.min(Swift.max(cy - h * 0.5, 0.02), 0.98 - h)
            payload["element_rect"] = ["x": x, "y": y, "w": w, "h": h]
            activeTool = .fieldBox
        }
        store.dispatch("update_step", payload: payload)
    }

    private func scheduleZoomCommit(_ val: Double) {
        zoomSaveTask?.cancel()
        zoomSaveTask = Task {
            try? await Task.sleep(nanoseconds: 140_000_000)
            guard !Task.isCancelled else { return }
            commitZoom(val)
        }
    }

    private func commitZoom(_ val: Double) {
        zoomSaveTask?.cancel()
        store.dispatch("update_step", payload: [
            "step_id": step.id,
            "zoom_level": Float(Swift.min(Swift.max(val, 1.0), 5.0))
        ])
    }
}

/// Read-only WYSIWYG cropped + annotated step preview used in Document Overview Mode!
struct StepReadOnlyPreviewView: View {
    let store: GuideSlideStore
    let step: GSStep
    let stepNumber: Int
    @State private var loadedImage: NSImage?

    var body: some View {
        Group {
            if let image = loadedImage ?? store.cachedStepImage(stepId: step.id, thumb: false, includeBlur: true) {
                let cp: CGPoint? = (step.click_pos?.count == 2) ? CGPoint(x: CGFloat(step.click_pos![0]), y: CGFloat(step.click_pos![1])) : nil
                let crop = GSCropMath.computeNormalizedCrop(
                    cropMode: step.crop_mode,
                    zoomLevel: Double(step.zoom_level),
                    clickPos: cp,
                    elementRect: step.effectiveFieldRect,
                    windowRect: step.ui_info.window_rect,
                    stepKind: step.kind
                )
                let natW = Swift.max(1.0, image.size.width)
                let natH = Swift.max(1.0, image.size.height)
                let aspect = (crop.width * natW) / Swift.max(1.0, crop.height * natH)
                let accent = store.snapshot.settings.branding.swiftUIColor
                let showNums = store.snapshot.settings.branding.show_step_numbers

                GeometryReader { geo in
                    let stageW = geo.size.width
                    let stageH = geo.size.height
                    let fullW = stageW / Swift.max(0.01, crop.width)
                    let fullH = stageH / Swift.max(0.01, crop.height)

                    ZStack(alignment: .topLeading) {
                        Image(nsImage: image)
                            .resizable()
                            .interpolation(.high)
                            .frame(width: fullW, height: fullH)
                            .offset(x: -crop.minX * fullW, y: -crop.minY * fullH)

                        if step.effectiveFieldHighlight, let er = step.effectiveFieldRect {
                            let x0 = Swift.min(Swift.max((CGFloat(er.x) - crop.minX) / crop.width, 0), 1)
                            let y0 = Swift.min(Swift.max((CGFloat(er.y) - crop.minY) / crop.height, 0), 1)
                            let x1 = Swift.min(Swift.max((CGFloat(er.x + er.w) - crop.minX) / crop.width, 0), 1)
                            let y1 = Swift.min(Swift.max((CGFloat(er.y + er.h) - crop.minY) / crop.height, 0), 1)
                            if x1 - x0 > 0.004 && y1 - y0 > 0.004 {
                                RoundedRectangle(cornerRadius: 7)
                                    .strokeBorder(accent, lineWidth: 2.8)
                                    .background(RoundedRectangle(cornerRadius: 7).fill(accent.opacity(0.08)))
                                    .frame(width: (x1 - x0) * stageW, height: (y1 - y0) * stageH)
                                    .offset(x: x0 * stageW, y: y0 * stageH)
                            }
                        }

                        if step.show_click_indicator, let cp {
                            let px = ((cp.x - crop.minX) / crop.width) * stageW
                            let py = ((cp.y - crop.minY) / crop.height) * stageH
                            ZStack {
                                Circle()
                                    .strokeBorder(.white, lineWidth: 3)
                                    .background(Circle().fill(accent.opacity(0.24)))
                                    .frame(width: 30, height: 30)
                                Circle()
                                    .strokeBorder(accent, lineWidth: 2.2)
                                    .frame(width: 26, height: 26)
                                if showNums {
                                    Text("\(stepNumber)")
                                        .font(.system(size: 10, weight: .bold))
                                        .foregroundStyle(.white)
                                        .padding(.horizontal, 5)
                                        .padding(.vertical, 1.5)
                                        .background(accent, in: Capsule())
                                        .overlay(Capsule().strokeBorder(.white, lineWidth: 1.2))
                                        .offset(x: 13, y: 12)
                                }
                            }
                            .position(x: px, y: py)
                        }
                    }
                }
                .aspectRatio(aspect, contentMode: .fit)
                .frame(maxHeight: 380)
                .clipShape(RoundedRectangle(cornerRadius: 10, style: .continuous))
                .overlay(RoundedRectangle(cornerRadius: 10, style: .continuous).strokeBorder(.primary.opacity(0.1)))
                .environment(\.layoutDirection, .leftToRight)
            } else {
                RoundedRectangle(cornerRadius: 10)
                    .fill(Color.secondary.opacity(0.08))
                    .frame(height: 180)
                    .overlay { ProgressView().controlSize(.small) }
            }
        }
        .task(id: "\(step.id)_doc_\(store.stepRevision(for: step.id))") {
            loadedImage = await store.loadStepImageAsync(stepId: step.id, thumb: false, includeBlur: true)
        }
    }
}
