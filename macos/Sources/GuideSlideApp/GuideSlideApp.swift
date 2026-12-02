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

    var body: some Scene {
        WindowGroup("GuideSlide") {
            MainStudioView(store: store)
                .frame(minWidth: 980, minHeight: 660)
                .environment(\.layoutDirection, store.l10n.layoutDirection)
                .preferredColorScheme(store.snapshot.settings.dark_mode ? .dark : .light)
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
        .commands {
            CommandGroup(replacing: .newItem) {
                Button("Nieuwe opname") {
                    store.startRecording(freshManual: true)
                }
                .keyboardShortcut("r", modifiers: [.command, .shift])

                Button("Handleiding importeren (.guideslide)…") {
                    store.pickManualImport()
                }
                .keyboardShortcut("o", modifiers: .command)

                Button("Exporteren…") {
                    store.showExportSheet = true
                }
                .keyboardShortcut("e", modifiers: .command)
            }

            CommandGroup(replacing: .saveItem) {
                Button("Opslaan") {
                    store.dispatch("save_now", showMessageToast: true)
                }
                .keyboardShortcut("s", modifiers: .command)
            }

            CommandGroup(replacing: .undoRedo) {
                Button("Ongedaan maken") {
                    store.dispatch("undo", refreshImages: true)
                }
                .keyboardShortcut("z", modifiers: .command)
                .disabled(!store.snapshot.can_undo)

                Button("Opnieuw uitvoeren") {
                    store.dispatch("redo", refreshImages: true)
                }
                .keyboardShortcut("z", modifiers: [.command, .shift])
                .disabled(!store.snapshot.can_redo)
            }

            CommandGroup(after: .pasteboard) {
                Button("Afbeelding op dia plakken") {
                    _ = store.pasteImageFromClipboard()
                }
                .keyboardShortcut("v", modifiers: [.command, .shift])
            }

            CommandGroup(replacing: .appSettings) {
                Button("Instellingen…") {
                    store.showSettingsSheet = true
                }
                .keyboardShortcut(",", modifiers: .command)
            }

            CommandMenu("Navigatie") {
                Button("Vorige dia") {
                    store.selectStepRelative(-1)
                }
                .keyboardShortcut(.leftArrow, modifiers: .option)

                Button("Volgende dia") {
                    store.selectStepRelative(1)
                }
                .keyboardShortcut(.rightArrow, modifiers: .option)
            }
        }
    }
}
