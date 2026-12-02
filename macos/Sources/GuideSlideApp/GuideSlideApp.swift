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
                .frame(minWidth: 1080, minHeight: 680)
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
        .defaultSize(width: 1320, height: 840)
        .windowToolbarStyle(.unified(showsTitle: false))
        .commands {
            CommandGroup(replacing: .newItem) {
                Button {
                    store.startRecording(freshManual: true)
                } label: {
                    Label(store.l10n.t("new_recording", fallback: "Nieuwe opname"), systemImage: "record.circle")
                }
                .keyboardShortcut("r", modifiers: [.command, .shift])

                Button {
                    store.pickManualImport()
                } label: {
                    Label(store.l10n.t("import_manual", fallback: "Handleiding importeren…"), systemImage: "square.and.arrow.down")
                }
                .keyboardShortcut("o", modifiers: .command)

                Button {
                    store.flushPendingTextEdits()
                    store.lastExportResult = nil
                    store.showExportSheet = true
                } label: {
                    Label(store.l10n.t("export", fallback: "Exporteren") + "…", systemImage: "square.and.arrow.up")
                }
                .keyboardShortcut("e", modifiers: .command)
            }

            CommandGroup(replacing: .saveItem) {
                Button {
                    store.flushPendingTextEdits()
                    store.dispatch("save_now", showMessageToast: true)
                } label: {
                    Label(store.l10n.t("saved", fallback: "Opslaan"), systemImage: "square.and.arrow.down.on.square")
                }
                .keyboardShortcut("s", modifiers: .command)
            }

            // Respect native NSTextView undo/redo when typing inside a text field!
            CommandGroup(replacing: .undoRedo) {
                Button {
                    if isEditingTextField {
                        NSApp.sendAction(Selector(("undo:")), to: nil, from: nil)
                    } else {
                        store.flushPendingTextEdits()
                        store.dispatch("undo", invalidateAllImages: true)
                    }
                } label: {
                    Label("Ongedaan maken", systemImage: "arrow.uturn.backward")
                }
                .keyboardShortcut("z", modifiers: .command)

                Button {
                    if isEditingTextField {
                        NSApp.sendAction(Selector(("redo:")), to: nil, from: nil)
                    } else {
                        store.flushPendingTextEdits()
                        store.dispatch("redo", invalidateAllImages: true)
                    }
                } label: {
                    Label("Opnieuw uitvoeren", systemImage: "arrow.uturn.forward")
                }
                .keyboardShortcut("z", modifiers: [.command, .shift])
            }

            CommandGroup(replacing: .pasteboard) {
                Button {
                    NSApp.sendAction(#selector(NSText.cut(_:)), to: nil, from: nil)
                } label: {
                    Label("Knippen", systemImage: "scissors")
                }
                .keyboardShortcut("x", modifiers: .command)

                Button {
                    NSApp.sendAction(#selector(NSText.copy(_:)), to: nil, from: nil)
                } label: {
                    Label("Kopiëren", systemImage: "doc.on.doc")
                }
                .keyboardShortcut("c", modifiers: .command)

                Button {
                    if isEditingTextField {
                        NSApp.sendAction(#selector(NSText.paste(_:)), to: nil, from: nil)
                    } else if !store.pasteImageFromClipboard() {
                        NSApp.sendAction(#selector(NSText.paste(_:)), to: nil, from: nil)
                    }
                } label: {
                    Label("Plakken", systemImage: "doc.on.clipboard")
                }
                .keyboardShortcut("v", modifiers: .command)

                Button {
                    _ = store.pasteImageFromClipboard()
                } label: {
                    Label("Afbeelding op dia plakken", systemImage: "photo.on.rectangle")
                }
                .keyboardShortcut("v", modifiers: [.command, .shift])
            }

            // Safe slide navigation shortcuts that NEVER hijack macOS Option+Arrow word navigation!
            CommandMenu("Navigatie") {
                Button {
                    store.selectStepRelative(-1)
                } label: {
                    Label(store.l10n.t("prev", fallback: "Vorige dia"), systemImage: "chevron.left")
                }
                .keyboardShortcut("[", modifiers: .command)

                Button {
                    store.selectStepRelative(1)
                } label: {
                    Label(store.l10n.t("next", fallback: "Volgende dia"), systemImage: "chevron.right")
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
