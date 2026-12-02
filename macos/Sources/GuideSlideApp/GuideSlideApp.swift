import AppKit
import SwiftUI

final class GuideSlideAppDelegate: NSObject, NSApplicationDelegate {
    var pendingURLs: [URL] = []
    var onOpenURLs: (([URL]) -> Void)?

    func application(_ application: NSApplication, open urls: [URL]) {
        if let handler = onOpenURLs {
            handler(urls)
        } else {
            pendingURLs.append(contentsOf: urls)
        }
    }

    func applicationShouldTerminateAfterLastWindowClosed(_ sender: NSApplication) -> Bool {
        true
    }
}

@main
struct GuideSlideApp: App {
    @NSApplicationDelegateAdaptor(GuideSlideAppDelegate.self) var appDelegate
    @State private var store = GuideSlideStore()

    private var isEditingTextField: Bool {
        NSApp.keyWindow?.firstResponder is NSTextView
    }

    var body: some Scene {
        WindowGroup {
            MainStudioView(store: store)
                .frame(minWidth: 1020, minHeight: 660)
                .environment(\.layoutDirection, store.l10n.layoutDirection)
                .preferredColorScheme(store.snapshot.settings.dark_mode ? .dark : .light)
                .tint(store.appTint)
                .onAppear {
                    appDelegate.onOpenURLs = { urls in
                        Task { @MainActor in
                            store.openExternalURLs(urls)
                        }
                    }
                    if !appDelegate.pendingURLs.isEmpty {
                        let urls = appDelegate.pendingURLs
                        appDelegate.pendingURLs.removeAll()
                        store.openExternalURLs(urls)
                    }
                }
        }
        .defaultSize(width: 1280, height: 820)
        .windowToolbarStyle(.unified(showsTitle: false))
        .commands {
            CommandGroup(replacing: .newItem) {
                Button(store.l10n.t("new_recording", fallback: "Nieuwe opname")) {
                    store.startRecording(freshManual: true)
                }
                .keyboardShortcut("r", modifiers: [.command, .shift])

                Button(store.l10n.t("import_manual", fallback: "Handleiding importeren…")) {
                    store.pickManualImport()
                }
                .keyboardShortcut("o", modifiers: .command)

                Button(store.l10n.t("export", fallback: "Exporteren") + "…") {
                    store.flushPendingTextEdits()
                    store.lastExportResult = nil
                    store.showExportSheet = true
                }
                .keyboardShortcut("e", modifiers: .command)
            }

            CommandGroup(replacing: .saveItem) {
                Button(store.l10n.t("saved", fallback: "Opslaan")) {
                    store.flushPendingTextEdits()
                    store.dispatch("save_now", showMessageToast: true)
                }
                .keyboardShortcut("s", modifiers: .command)
            }

            // Respect native NSTextView undo/redo when typing inside a text field!
            CommandGroup(replacing: .undoRedo) {
                Button("Ongedaan maken") {
                    if isEditingTextField {
                        NSApp.sendAction(Selector(("undo:")), to: nil, from: nil)
                    } else {
                        store.flushPendingTextEdits()
                        store.dispatch("undo", invalidateAllImages: true)
                    }
                }
                .keyboardShortcut("z", modifiers: .command)

                Button("Opnieuw uitvoeren") {
                    if isEditingTextField {
                        NSApp.sendAction(Selector(("redo:")), to: nil, from: nil)
                    } else {
                        store.flushPendingTextEdits()
                        store.dispatch("redo", invalidateAllImages: true)
                    }
                }
                .keyboardShortcut("z", modifiers: [.command, .shift])
            }

            CommandGroup(replacing: .pasteboard) {
                Button("Knippen") {
                    NSApp.sendAction(#selector(NSText.cut(_:)), to: nil, from: nil)
                }
                .keyboardShortcut("x", modifiers: .command)

                Button("Kopiëren") {
                    NSApp.sendAction(#selector(NSText.copy(_:)), to: nil, from: nil)
                }
                .keyboardShortcut("c", modifiers: .command)

                Button("Plakken") {
                    if isEditingTextField {
                        NSApp.sendAction(#selector(NSText.paste(_:)), to: nil, from: nil)
                    } else if !store.pasteImageFromClipboard() {
                        NSApp.sendAction(#selector(NSText.paste(_:)), to: nil, from: nil)
                    }
                }
                .keyboardShortcut("v", modifiers: .command)

                Button("Afbeelding op dia plakken") {
                    _ = store.pasteImageFromClipboard()
                }
                .keyboardShortcut("v", modifiers: [.command, .shift])
            }

            // Safe slide navigation shortcuts that NEVER hijack macOS Option+Arrow word navigation!
            CommandMenu("Navigatie") {
                Button(store.l10n.t("prev", fallback: "Vorige dia")) {
                    store.selectStepRelative(-1)
                }
                .keyboardShortcut("[", modifiers: .command)

                Button(store.l10n.t("next", fallback: "Volgende dia")) {
                    store.selectStepRelative(1)
                }
                .keyboardShortcut("]", modifiers: .command)
            }
        }

        // True native non-modal Apple HIG Settings window (Cmd+, or Sidebar -> Instellingen)
        Settings {
            SettingsView(store: store)
                .environment(\.layoutDirection, store.l10n.layoutDirection)
                .preferredColorScheme(store.snapshot.settings.dark_mode ? .dark : .light)
                .tint(store.appTint)
        }
    }
}
