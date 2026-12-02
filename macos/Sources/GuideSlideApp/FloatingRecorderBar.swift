import AppKit
import SwiftUI

/// Floating non-captured (`sharingType = .none`) recording HUD displayed at top-center
/// of the primary macOS screen while recording a manual.
@MainActor
final class FloatingRecorderPanelController {
    private var panel: NSPanel?

    func show(store: GuideSlideStore) {
        if let existing = panel {
            existing.orderFrontRegardless()
            return
        }

        let contentView = FloatingRecorderHUDView(store: store)
        let hosting = NSHostingView(rootView: contentView)
        hosting.frame = NSRect(x: 0, y: 0, width: 470, height: 52)

        let p = NSPanel(
            contentRect: NSRect(x: 0, y: 0, width: 470, height: 52),
            styleMask: [.nonactivatingPanel, .borderless, .fullSizeContentView],
            backing: .buffered,
            defer: false
        )
        p.isFloatingPanel = true
        p.level = .floating
        p.collectionBehavior = [.canJoinAllSpaces, .fullScreenAuxiliary, .transient]
        p.backgroundColor = .clear
        p.isOpaque = false
        p.hasShadow = true
        p.isMovableByWindowBackground = true
        // Never captured by ScreenCaptureKit screenshots!
        p.sharingType = .none
        p.contentView = hosting

        if let screen = NSScreen.main {
            let x = screen.visibleFrame.midX - 235
            let y = screen.visibleFrame.maxY - 68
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

    var body: some View {
        HStack(spacing: 12) {
            Circle()
                .fill(store.isRecordingPaused ? Color.orange : Color.red)
                .frame(width: 10, height: 10)

            Text(store.isRecordingPaused
                 ? store.l10n.t("rec_paused", fallback: "Pauze")
                 : store.l10n.t("rec_label", fallback: "Opname"))
                .font(.system(size: 13, weight: .semibold))

            Text("\(store.snapshot.project.steps.count) \(store.snapshot.project.steps.count == 1 ? store.l10n.t("dia_one", fallback: "dia") : store.l10n.t("dia_many", fallback: "dia's"))")
                .font(.system(size: 12, weight: .medium, design: .monospaced))
                .padding(.horizontal, 8)
                .padding(.vertical, 3)
                .background(.white.opacity(0.14), in: Capsule())

            Spacer(minLength: 4)

            Button {
                store.captureManualRecordingShot()
            } label: {
                Label("Foto", systemImage: "camera")
                    .font(.system(size: 12, weight: .medium))
            }
            .buttonStyle(.bordered)
            .controlSize(.small)

            Button {
                store.togglePauseRecording()
            } label: {
                Image(systemName: store.isRecordingPaused ? "play.fill" : "pause.fill")
                    .font(.system(size: 12))
            }
            .buttonStyle(.bordered)
            .controlSize(.small)

            Button {
                store.stopRecording()
            } label: {
                Text(store.l10n.t("rec_stop", fallback: "Stop"))
                    .font(.system(size: 12, weight: .semibold))
            }
            .buttonStyle(.borderedProminent)
            .tint(.red)
            .controlSize(.small)
        }
        .padding(.horizontal, 16)
        .padding(.vertical, 10)
        .frame(width: 470, height: 52)
        .background(.ultraThinMaterial, in: RoundedRectangle(cornerRadius: 16, style: .continuous))
        .overlay(
            RoundedRectangle(cornerRadius: 16, style: .continuous)
                .strokeBorder(.primary.opacity(0.14), lineWidth: 1)
        )
    }
}
