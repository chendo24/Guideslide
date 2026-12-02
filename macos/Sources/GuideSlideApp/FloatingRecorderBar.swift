import AppKit
import SwiftUI

/// Non-captured (`sharingType = .none`) QuickTime-style floating dark recording pill.
/// Main pill width is 100% invariant so Foto / Pause / Stop buttons NEVER jump sideways when clicking;
/// step-captured feedback appears in a calm centered secondary pill below the main HUD.
@MainActor
final class FloatingRecorderPanelController {
    private var panel: NSPanel?

    func show(store: GuideSlideStore) {
        if let existing = panel {
            existing.orderFrontRegardless()
            return
        }

        let p = NSPanel(
            contentRect: NSRect(x: 0, y: 0, width: 480, height: 92),
            styleMask: [.nonactivatingPanel, .borderless, .fullSizeContentView],
            backing: .buffered,
            defer: false
        )
        p.isFloatingPanel = true
        p.level = .floating
        p.collectionBehavior = [.canJoinAllSpaces, .fullScreenAuxiliary, .transient]
        p.backgroundColor = .clear
        p.isOpaque = false
        p.hasShadow = false
        p.isMovableByWindowBackground = false
        // Never captured by macOS screen recording!
        p.sharingType = .none

        let contentView = FloatingRecorderHUDView(store: store) { [weak p] dx, dy in
            guard let win = p else { return }
            var origin = win.frame.origin
            origin.x += dx
            origin.y -= dy
            win.setFrameOrigin(origin)
        }
        .environment(\.layoutDirection, store.l10n.layoutDirection)
        .preferredColorScheme(.dark)
        .tint(store.appTint)

        let hosting = NSHostingView(rootView: contentView)
        hosting.sizingOptions = .intrinsicContentSize
        p.contentView = hosting

        let fit = hosting.fittingSize
        p.setContentSize(NSSize(width: Swift.max(460, fit.width), height: Swift.max(88, fit.height)))

        if let screen = NSScreen.main ?? NSScreen.screens.first {
            let x = screen.visibleFrame.midX - p.frame.width / 2
            let y = screen.visibleFrame.maxY - p.frame.height - 10
            p.setFrameOrigin(NSPoint(x: x, y: y))
        }
        p.orderFrontRegardless()
        self.panel = p
    }

    func hide() {
        panel?.close()
        panel = nil
    }
}

private struct FloatingRecorderHUDView: View {
    @Bindable var store: GuideSlideStore
    let onDragDelta: (CGFloat, CGFloat) -> Void
    @State private var pulse: Bool = false

    var body: some View {
        let recText = store.l10n.t("rec_label", fallback: "Opname")
        let pauseText = store.l10n.t("rec_paused", fallback: "Pauze")

        return VStack(spacing: 6) {
            // Main invariant-width HUD capsule (buttons stay 100% frozen in place!)
            HStack(spacing: 12) {
                Image(systemName: "line.3.horizontal")
                    .font(.callout)
                    .foregroundStyle(.secondary)
                    .padding(.vertical, 6)
                    .padding(.horizontal, 2)
                    .contentShape(Rectangle())
                    .gesture(
                        DragGesture(minimumDistance: 2)
                            .onChanged { value in
                                onDragDelta(value.translation.width, value.translation.height)
                            }
                    )
                    .help("Sleep om de opnamebalk te verplaatsen")

                Circle()
                    .fill(store.isRecordingPaused ? Color.orange : Color.red)
                    .frame(width: 11, height: 11)
                    .opacity(!store.isRecordingPaused && pulse ? 0.35 : 1.0)
                    .onAppear {
                        withAnimation(.easeInOut(duration: 0.85).repeatForever(autoreverses: true)) {
                            pulse = true
                        }
                    }

                // Width-locked status label so toggling Pause NEVER shifts buttons!
                ZStack(alignment: .leading) {
                    Text(recText).opacity(0)
                    Text(pauseText).opacity(0)
                    Text(store.isRecordingPaused ? pauseText : recText)
                }
                .font(.body.weight(.semibold))
                .foregroundStyle(.white)
                .lineLimit(1)
                .fixedSize(horizontal: true, vertical: false)

                Text("\(store.snapshot.project.steps.count) \(store.snapshot.project.steps.count == 1 ? store.l10n.t("dia_one", fallback: "dia") : store.l10n.t("dia_many", fallback: "dia's"))")
                    .font(.callout.weight(.semibold).monospacedDigit())
                    .foregroundStyle(.white)
                    .lineLimit(1)
                    .frame(minWidth: 74)
                    .padding(.horizontal, 9)
                    .padding(.vertical, 4)
                    .background(.white.opacity(0.16), in: Capsule())
                    .fixedSize(horizontal: true, vertical: false)

                Divider().frame(height: 20)

                Button {
                    store.captureManualRecordingShot()
                } label: {
                    Label("Foto", systemImage: "camera.fill")
                        .lineLimit(1)
                        .fixedSize(horizontal: true, vertical: false)
                }
                .buttonStyle(.bordered)
                .controlSize(.regular)
                .help("Maak nu een handmatige foto")

                Button {
                    store.togglePauseRecording()
                } label: {
                    Image(systemName: store.isRecordingPaused ? "play.fill" : "pause.fill")
                        .frame(width: 16)
                }
                .buttonStyle(.bordered)
                .controlSize(.regular)
                .help(store.isRecordingPaused ? "Opname hervatten" : "Opname pauzeren")

                Button {
                    store.stopRecording()
                } label: {
                    Label(store.l10n.t("rec_stop", fallback: "Stop"), systemImage: "stop.fill")
                        .lineLimit(1)
                        .fixedSize(horizontal: true, vertical: false)
                }
                .buttonStyle(.borderedProminent)
                .tint(.red)
                .controlSize(.regular)
                .help("Opname stoppen en handleiding openen")
            }
            .padding(.horizontal, 16)
            .padding(.vertical, 10)
            .background(.ultraThinMaterial, in: Capsule())
            .overlay(Capsule().strokeBorder(.white.opacity(0.18), lineWidth: 1))
            .shadow(color: .black.opacity(0.35), radius: 14, y: 6)

            // Reserved fixed-height secondary toast slot below the HUD (ZERO panel resize or jump!)
            Group {
                if let chip = store.lastRecordedToastText {
                    Label(chip, systemImage: "checkmark.circle.fill")
                        .font(.callout.weight(.medium))
                        .foregroundStyle(.green)
                        .lineLimit(1)
                        .truncationMode(.tail)
                        .padding(.horizontal, 12)
                        .padding(.vertical, 4)
                        .background(.ultraThinMaterial, in: Capsule())
                        .overlay(Capsule().strokeBorder(.white.opacity(0.14), lineWidth: 1))
                        .frame(maxWidth: 340)
                        .transition(.opacity)
                } else {
                    Color.clear
                }
            }
            .frame(height: 28)
        }
        .padding(.horizontal, 8)
        .padding(.vertical, 4)
    }
}
