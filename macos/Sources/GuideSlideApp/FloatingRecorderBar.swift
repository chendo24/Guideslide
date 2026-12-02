import AppKit
import SwiftUI

/// Non-captured (`sharingType = .none`) QuickTime-style floating dark recording pill.
/// Uses dynamic intrinsic sizing (works across all 20 languages), explicit drag handle
/// so buttons never lose clicks to window drag, and live pulsing recording dot.
@MainActor
final class FloatingRecorderPanelController {
    private var panel: NSPanel?

    func show(store: GuideSlideStore) {
        if let existing = panel {
            existing.orderFrontRegardless()
            return
        }

        let contentView = FloatingRecorderHUDView(store: store)
            .environment(\.layoutDirection, store.l10n.layoutDirection)
            .preferredColorScheme(.dark)
            .tint(store.appTint)

        let hosting = NSHostingView(rootView: contentView)
        hosting.sizingOptions = .intrinsicContentSize
        let size = hosting.fittingSize

        let p = NSPanel(
            contentRect: NSRect(x: 0, y: 0, width: Swift.max(420, size.width), height: Swift.max(48, size.height)),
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
        // Keep false so Stop / Pause / Foto buttons receive 100% reliable first-click events!
        p.isMovableByWindowBackground = false
        // Never captured by macOS screen recording!
        p.sharingType = .none
        p.contentView = hosting

        if let screen = NSScreen.main ?? NSScreen.screens.first {
            let x = screen.visibleFrame.midX - p.frame.width / 2
            let y = screen.visibleFrame.maxY - p.frame.height - 14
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
    @State private var pulse: Bool = false

    var body: some View {
        HStack(spacing: 11) {
            // Dedicated drag grip so dragging never steals button taps
            Image(systemName: "line.3.horizontal")
                .font(.caption)
                .foregroundStyle(.secondary)
                .padding(.trailing, 2)
                .gesture(
                    DragGesture(minimumDistance: 2)
                        .onChanged { value in
                            if let win = NSApp.windows.first(where: { $0 is NSPanel && $0.isVisible }) {
                                var origin = win.frame.origin
                                origin.x += value.translation.width
                                origin.y -= value.translation.height
                                win.setFrameOrigin(origin)
                            }
                        }
                )
                .help("Sleep om de opnamebalk te verplaatsen")

            Circle()
                .fill(store.isRecordingPaused ? Color.orange : Color.red)
                .frame(width: 10, height: 10)
                .opacity(!store.isRecordingPaused && pulse ? 0.35 : 1.0)
                .onAppear {
                    withAnimation(.easeInOut(duration: 0.85).repeatForever(autoreverses: true)) {
                        pulse = true
                    }
                }

            Text(store.isRecordingPaused
                 ? store.l10n.t("rec_paused", fallback: "Pauze")
                 : store.l10n.t("rec_label", fallback: "Opname"))
                .font(.system(size: 13, weight: .semibold))
                .foregroundStyle(.white)

            Text("\(store.snapshot.project.steps.count) \(store.snapshot.project.steps.count == 1 ? store.l10n.t("dia_one", fallback: "dia") : store.l10n.t("dia_many", fallback: "dia's"))")
                .font(.system(size: 12, weight: .medium, design: .monospaced))
                .foregroundStyle(.white)
                .padding(.horizontal, 8)
                .padding(.vertical, 3)
                .background(.white.opacity(0.16), in: Capsule())

            if let chip = store.lastRecordedToastText {
                Text("✓ \(chip)")
                    .font(.caption)
                    .foregroundStyle(.green)
                    .lineLimit(1)
                    .frame(maxWidth: 160)
                    .transition(.opacity)
            }

            Divider().frame(height: 18)

            Button {
                store.captureManualRecordingShot()
            } label: {
                Label("Foto", systemImage: "camera")
                    .font(.system(size: 12, weight: .medium))
            }
            .buttonStyle(.bordered)
            .controlSize(.small)
            .help("Maak nu een handmatige foto")

            Button {
                store.togglePauseRecording()
            } label: {
                Image(systemName: store.isRecordingPaused ? "play.fill" : "pause.fill")
                    .font(.system(size: 12))
            }
            .buttonStyle(.bordered)
            .controlSize(.small)
            .help(store.isRecordingPaused ? "Opname hervatten" : "Opname pauzeren")

            Button {
                store.stopRecording()
            } label: {
                Text(store.l10n.t("rec_stop", fallback: "Stop"))
                    .font(.system(size: 12, weight: .semibold))
            }
            .buttonStyle(.borderedProminent)
            .tint(.red)
            .controlSize(.small)
            .help("Opname stoppen en handleiding openen")
        }
        .padding(.horizontal, 14)
        .padding(.vertical, 9)
        .fixedSize()
        .background(.ultraThinMaterial, in: Capsule())
        .overlay(Capsule().strokeBorder(.white.opacity(0.16), lineWidth: 1))
        .shadow(color: .black.opacity(0.35), radius: 14, y: 6)
    }
}
