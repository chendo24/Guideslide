import AppKit
import SwiftUI

enum GSCanvasTool: String, CaseIterable {
    case focus
    case clickPoint
    case fieldBox
    case blur
}

/// Interactive macOS SwiftUI screenshot canvas supporting:
/// - Click-point placement & drag
/// - Rounded `Kader` field highlight drawing & toggle
/// - Privacy blur box drawing & click-to-remove
/// - SmartZoom / FullScreen / Zoom slider
/// - Photo replacement & Cmd+V paste on any dia (including Note dias)
struct StepCanvasView: View {
    @Bindable var store: GuideSlideStore
    let step: GSStep
    let stepNumber: Int

    @State private var activeTool: GSCanvasTool = .focus
    @State private var dragStart: CGPoint?
    @State private var dragCurrent: CGPoint?
    @State private var zoomDraft: Double = 1.55

    var body: some View {
        VStack(alignment: .leading, spacing: 10) {
            if step.hasScreenshot, let img = store.stepImage(stepId: step.id, thumb: false, includeBlur: true) {
                canvasToolbar
                interactiveStage(image: img)
            } else {
                emptyPhotoCard
            }
        }
        .onAppear { zoomDraft = Double(step.zoom_level) }
        .onChange(of: step.id) { _, _ in zoomDraft = Double(step.zoom_level) }
    }

    private var canvasToolbar: some View {
        HStack(spacing: 8) {
            Picker("", selection: $activeTool) {
                Label(store.l10n.t("tool_focus", fallback: "Focus"), systemImage: "viewfinder").tag(GSCanvasTool.focus)
                Label(store.l10n.t("tool_clickpoint", fallback: "Klikpunt"), systemImage: "target").tag(GSCanvasTool.clickPoint)
                Label(store.l10n.t("tool_box", fallback: "Kader"), systemImage: "rectangle.dashed").tag(GSCanvasTool.fieldBox)
                Label(store.l10n.t("tool_blur", fallback: "Vervaag"), systemImage: "eye.slash").tag(GSCanvasTool.blur)
            }
            .pickerStyle(.segmented)
            .labelsHidden()
            .frame(maxWidth: 370)

            Spacer()

            Button {
                store.dispatch("update_step", payload: [
                    "step_id": step.id,
                    "show_click_indicator": !step.show_click_indicator
                ], refreshImages: true)
            } label: {
                Label(
                    step.show_click_indicator
                        ? store.l10n.t("circle_on", fallback: "Cirkel aan")
                        : store.l10n.t("circle_off", fallback: "Cirkel uit"),
                    systemImage: step.show_click_indicator ? "circle.circle.fill" : "circle.dashed"
                )
            }
            .buttonStyle(.bordered)
            .controlSize(.small)

            Button {
                let nextVal = !step.effectiveFieldHighlight
                store.dispatch("update_step", payload: [
                    "step_id": step.id,
                    "show_field_highlight": nextVal
                ], refreshImages: true)
            } label: {
                Label(
                    step.effectiveFieldHighlight
                        ? store.l10n.t("box_on", fallback: "Kader aan")
                        : store.l10n.t("box_off", fallback: "Kader uit"),
                    systemImage: "rectangle.roundedtop"
                )
            }
            .buttonStyle(.bordered)
            .controlSize(.small)

            Button {
                store.pickReplacementPhoto(for: step.id)
            } label: {
                Label(store.l10n.t("replace_photo", fallback: "Andere foto"), systemImage: "photo")
            }
            .buttonStyle(.bordered)
            .controlSize(.small)
        }
        .padding(.bottom, 2)
    }

    private func interactiveStage(image: NSImage) -> some View {
        let aspect = max(0.5, image.size.width / max(1.0, image.size.height))
        let accent = store.snapshot.settings.branding.swiftUIColor

        return VStack(spacing: 8) {
            GeometryReader { geo in
                ZStack(alignment: .topLeading) {
                    Image(nsImage: image)
                        .resizable()
                        .aspectRatio(contentMode: .fit)
                        .frame(width: geo.size.width, height: geo.size.height)
                        .clipShape(RoundedRectangle(cornerRadius: 12, style: .continuous))

                    // Existing privacy blur indicators (removable in Blur mode)
                    ForEach(Array(step.blur_rects.enumerated()), id: \.offset) { idx, rect in
                        let rx = CGFloat(rect.x) * geo.size.width
                        let ry = CGFloat(rect.y) * geo.size.height
                        let rw = CGFloat(rect.w) * geo.size.width
                        let rh = CGFloat(rect.h) * geo.size.height

                        ZStack(alignment: .topTrailing) {
                            RoundedRectangle(cornerRadius: 4)
                                .strokeBorder(activeTool == .blur ? Color.orange : Color.clear, style: StrokeStyle(lineWidth: 1.5, dash: [4, 3]))
                                .frame(width: rw, height: rh)
                            if activeTool == .blur {
                                Button {
                                    var copy = step.blur_rects
                                    copy.remove(at: idx)
                                    let encoded = copy.map { ["x": $0.x, "y": $0.y, "w": $0.w, "h": $0.h] }
                                    store.dispatch("update_step", payload: ["step_id": step.id, "blur_rects": encoded], refreshImages: true)
                                } label: {
                                    Image(systemName: "xmark.circle.fill")
                                        .foregroundStyle(.white, .red)
                                        .font(.system(size: 14))
                                }
                                .buttonStyle(.plain)
                                .offset(x: 6, y: -6)
                            }
                        }
                        .offset(x: rx, y: ry)
                    }

                    // Rounded `Kader` field highlight overlay
                    if step.effectiveFieldHighlight, let er = step.ui_info.element_rect {
                        let rx = CGFloat(er.x) * geo.size.width
                        let ry = CGFloat(er.y) * geo.size.height
                        let rw = CGFloat(er.w) * geo.size.width
                        let rh = CGFloat(er.h) * geo.size.height
                        RoundedRectangle(cornerRadius: 8)
                            .strokeBorder(accent, lineWidth: 3)
                            .background(RoundedRectangle(cornerRadius: 8).fill(accent.opacity(0.08)))
                            .frame(width: rw, height: rh)
                            .offset(x: rx, y: ry)
                            .allowsHitTesting(false)
                    }

                    // Numbered click marker overlay
                    if step.show_click_indicator, let cp = step.click_pos, cp.count == 2 {
                        let cx = CGFloat(cp[0]) * geo.size.width
                        let cy = CGFloat(cp[1]) * geo.size.height
                        ZStack {
                            Circle()
                                .strokeBorder(.white, lineWidth: 3)
                                .background(Circle().fill(accent.opacity(0.28)))
                                .frame(width: 34, height: 34)
                            Circle()
                                .strokeBorder(accent, lineWidth: 2.5)
                                .frame(width: 30, height: 30)
                            Text("\(stepNumber)")
                                .font(.system(size: 11, weight: .bold))
                                .foregroundStyle(.white)
                                .padding(.horizontal, 6)
                                .padding(.vertical, 2)
                                .background(accent, in: Capsule())
                                .overlay(Capsule().strokeBorder(.white, lineWidth: 1.5))
                                .offset(x: 16, y: 14)
                        }
                        .position(x: cx, y: cy)
                        .allowsHitTesting(false)
                    }

                    // Live drag rubber-band box for Kader / Blur
                    if let s = dragStart, let c = dragCurrent, (activeTool == .fieldBox || activeTool == .blur) {
                        let rect = CGRect(
                            x: min(s.x, c.x),
                            y: min(s.y, c.y),
                            width: abs(c.x - s.x),
                            height: abs(c.y - s.y)
                        )
                        RoundedRectangle(cornerRadius: 6)
                            .strokeBorder(activeTool == .blur ? Color.orange : accent, style: StrokeStyle(lineWidth: 2.5, dash: [6, 4]))
                            .background(RoundedRectangle(cornerRadius: 6).fill((activeTool == .blur ? Color.orange : accent).opacity(0.14)))
                            .frame(width: rect.width, height: rect.height)
                            .offset(x: rect.minX, y: rect.minY)
                    }
                }
                .contentShape(Rectangle())
                .gesture(
                    DragGesture(minimumDistance: 0)
                        .onChanged { value in
                            if activeTool == .clickPoint {
                                let nx = Float((value.location.x / max(1, geo.size.width)).clamped(to: 0...1))
                                let ny = Float((value.location.y / max(1, geo.size.height)).clamped(to: 0...1))
                                store.dispatch("update_step", payload: [
                                    "step_id": step.id,
                                    "click_pos": [nx, ny],
                                    "show_click_indicator": true
                                ])
                            } else if activeTool == .fieldBox || activeTool == .blur {
                                if dragStart == nil { dragStart = value.startLocation }
                                dragCurrent = value.location
                            }
                        }
                        .onEnded { value in
                            defer {
                                dragStart = nil
                                dragCurrent = nil
                            }
                            guard activeTool == .fieldBox || activeTool == .blur else { return }
                            let w = max(1, geo.size.width)
                            let h = max(1, geo.size.height)
                            let x0 = min(value.startLocation.x, value.location.x)
                            let y0 = min(value.startLocation.y, value.location.y)
                            let rw = abs(value.location.x - value.startLocation.x)
                            let rh = abs(value.location.y - value.startLocation.y)
                            guard rw > 8 && rh > 8 else { return }

                            let norm = GSNormRect(
                                x: Float((x0 / w).clamped(to: 0...1)),
                                y: Float((y0 / h).clamped(to: 0...1)),
                                w: Float((rw / w).clamped(to: 0.01...1)),
                                h: Float((rh / h).clamped(to: 0.01...1))
                            )
                            if activeTool == .fieldBox {
                                store.dispatch("update_step", payload: [
                                    "step_id": step.id,
                                    "element_rect": ["x": norm.x, "y": norm.y, "w": norm.w, "h": norm.h],
                                    "show_field_highlight": true
                                ], refreshImages: true)
                            } else {
                                var nextBlurs = step.blur_rects
                                nextBlurs.append(norm)
                                let encoded = nextBlurs.map { ["x": $0.x, "y": $0.y, "w": $0.w, "h": $0.h] }
                                store.dispatch("update_step", payload: [
                                    "step_id": step.id,
                                    "blur_rects": encoded
                                ], refreshImages: true)
                            }
                        }
                )
            }
            .aspectRatio(aspect, contentMode: .fit)
            .shadow(color: .black.opacity(0.08), radius: 10, y: 4)

            // Focus / Zoom controls row
            HStack(spacing: 12) {
                Button {
                    let next: GSCropMode = (step.crop_mode.modeTag == "SmartZoom") ? .fullScreen : .smartZoom
                    store.dispatch("update_step", payload: [
                        "step_id": step.id,
                        "crop_mode": next.jsonValue
                    ], refreshImages: true)
                } label: {
                    Label(
                        step.crop_mode.modeTag == "SmartZoom" ? "Smart Zoom" : "Volledig scherm",
                        systemImage: step.crop_mode.modeTag == "SmartZoom" ? "plus.magnifyingglass" : "arrow.up.left.and.arrow.down.right"
                    )
                }
                .buttonStyle(.bordered)
                .controlSize(.small)

                if step.crop_mode.modeTag == "SmartZoom" {
                    HStack(spacing: 6) {
                        Text("Zoom \(String(format: "%.1f×", zoomDraft))")
                            .font(.caption)
                            .foregroundStyle(.secondary)
                            .frame(width: 64, alignment: .leading)
                        Slider(value: $zoomDraft, in: 1.0...2.8, step: 0.05) { editing in
                            if !editing {
                                store.dispatch("update_step", payload: [
                                    "step_id": step.id,
                                    "zoom_level": Float(zoomDraft)
                                ], refreshImages: true)
                            }
                        }
                        .frame(width: 140)
                    }
                }

                Spacer()

                if !step.blur_rects.isEmpty {
                    Text("\(step.blur_rects.count) blur")
                        .font(.caption)
                        .foregroundStyle(.secondary)
                }
            }
        }
    }

    private var emptyPhotoCard: some View {
        VStack(spacing: 10) {
            Image(systemName: "photo.badge.plus")
                .font(.system(size: 28))
                .foregroundStyle(.secondary)
            Text(store.l10n.t("add_photo", fallback: "Foto toevoegen of plakken (Cmd+V)"))
                .font(.subheadline.weight(.medium))
            HStack(spacing: 10) {
                Button {
                    store.pickReplacementPhoto(for: step.id)
                } label: {
                    Label(store.l10n.t("replace_photo", fallback: "Kies foto…"), systemImage: "folder")
                }
                .buttonStyle(.borderedProminent)
                .controlSize(.small)

                Button {
                    if !store.pasteImageFromClipboard() {
                        store.showToast(kind: "info", title: "Klembord", message: "Geen afbeelding gevonden op het klembord (maak eerst een schermafbeelding met Cmd+Shift+4).")
                    }
                } label: {
                    Label("Plakken (Cmd+V)", systemImage: "doc.on.clipboard")
                }
                .buttonStyle(.bordered)
                .controlSize(.small)
            }
        }
        .frame(maxWidth: .infinity)
        .padding(.vertical, 36)
        .background(.quaternary.opacity(0.45), in: RoundedRectangle(cornerRadius: 12, style: .continuous))
        .overlay(
            RoundedRectangle(cornerRadius: 12, style: .continuous)
                .strokeBorder(.secondary.opacity(0.25), style: StrokeStyle(lineWidth: 1.2, dash: [6, 4]))
        )
    }
}

private extension CGFloat {
    func clamped(to range: ClosedRange<CGFloat>) -> CGFloat {
        Swift.min(Swift.max(self, range.lowerBound), range.upperBound)
    }
}
