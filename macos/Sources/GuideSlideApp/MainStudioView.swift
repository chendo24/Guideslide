import AppKit
import SwiftUI
import UniformTypeIdentifiers

enum GSSidebarItem: Hashable {
    case cover
    case step(String)
}

/// Captures a weak reference to the hosting `NSWindow` so `startRecording`/`stopRecording`
/// reliably hides and re-activates the exact main studio window.
private struct WindowAccessor: NSViewRepresentable {
    let onWindow: (NSWindow?) -> Void

    func makeNSView(context: Context) -> NSView {
        let v = NSView()
        DispatchQueue.main.async { onWindow(v.window) }
        return v
    }

    func updateNSView(_ nsView: NSView, context: Context) {
        DispatchQueue.main.async { onWindow(nsView.window) }
    }
}

struct MainStudioView: View {
    @Bindable var store: GuideSlideStore
    @Environment(\.openSettings) private var openSettings

    @State private var columnVisibility: NavigationSplitViewVisibility = .all
    @State private var showAIPopover: Bool = false
    @State private var showActivityPopover: Bool = false
    @State private var isDropTargeted: Bool = false
    @State private var titleDraft: String = ""
    @State private var aiContextDraft: String = ""
    @FocusState private var isTitleFocused: Bool

    private var sidebarSelection: Binding<GSSidebarItem?> {
        Binding(
            get: {
                guard store.screen == .editor else { return nil }
                if store.showCoverEditor { return .cover }
                if let sid = store.selectedStep?.id { return .step(sid) }
                return nil
            },
            set: { item in
                guard let item else { return }
                switch item {
                case .cover:
                    store.selectCover()
                case .step(let sid):
                    store.selectStep(sid)
                }
            }
        )
    }

    var body: some View {
        NavigationSplitView(columnVisibility: $columnVisibility) {
            sidebarView
                .navigationSplitViewColumnWidth(min: 256, ideal: 280, max: 330)
        } detail: {
            detailColumn
                .onDrop(of: [.fileURL], isTargeted: $isDropTargeted) { providers in
                    handleFileDrop(providers: providers)
                }
                .overlay {
                    if isDropTargeted {
                        dropOverlay
                    }
                }
        }
        .navigationSplitViewStyle(.balanced)
        .navigationTitle("")
        .background(WindowAccessor { win in store.registerStudioWindow(win) })
        .toolbar { studioToolbar }
        .overlay(alignment: .topTrailing) {
            if let toast = store.toast {
                toastPill(toast)
                    .padding(.top, 12)
                    .padding(.trailing, 16)
                    .transition(.move(edge: .top).combined(with: .opacity))
            }
        }
        .animation(.snappy(duration: 0.22), value: store.toast)
        .sheet(isPresented: $store.showExportSheet) {
            ExportSheetView(store: store) {
                store.showExportSheet = false
                store.settingsSection = .templates
                openSettings()
            }
            .environment(\.layoutDirection, store.l10n.layoutDirection)
            .preferredColorScheme(store.snapshot.settings.dark_mode ? .dark : .light)
            .tint(store.appTint)
        }
        .sheet(isPresented: $store.showPermissionsSheet) {
            PermissionsSheetView(store: store)
                .environment(\.layoutDirection, store.l10n.layoutDirection)
                .preferredColorScheme(store.snapshot.settings.dark_mode ? .dark : .light)
                .tint(store.appTint)
        }
        .onAppear {
            titleDraft = store.snapshot.project.title
            aiContextDraft = store.snapshot.project.ai_context
        }
        .onChange(of: store.snapshot.project.title) { _, next in
            if !isTitleFocused && titleDraft != next { titleDraft = next }
        }
        .onChange(of: store.snapshot.project.ai_context) { _, next in
            if aiContextDraft != next { aiContextDraft = next }
        }
        .onChange(of: isTitleFocused) { _, focused in
            if !focused { commitTitleIfChanged() }
        }
    }

    private func commitTitleIfChanged() {
        let trimmed = titleDraft.trimmingCharacters(in: .whitespacesAndNewlines)
        let target = trimmed.isEmpty ? store.l10n.t("untitled_manual", fallback: "Nieuwe handleiding") : trimmed
        if target != store.snapshot.project.title {
            store.dispatch("update_project_meta", payload: ["title": target])
        }
    }

    // MARK: - Detail Column

    @ViewBuilder
    private var detailColumn: some View {
        VStack(spacing: 0) {
            if store.screen == .library {
                LibraryView(store: store)
            } else if store.showCoverEditor {
                CoverEditorView(store: store)
            } else if store.editorMode == .document {
                DocumentOverviewView(store: store)
            } else if let step = store.selectedStep, let idx = store.selectedStepIndex {
                StepDetailView(store: store, step: step, index: idx)
                    .id(step.id)
            } else {
                emptyManualView
            }
        }
        .frame(maxWidth: .infinity, maxHeight: .infinity)
        .background(Color(nsColor: .windowBackgroundColor))
    }

    // MARK: - Craft / Windows-Parity Sidebar (Native `List(selection:)` + Async Mini Thumbnails!)

    private var sidebarView: some View {
        let stepIndices: [String: Int] = Dictionary(
            uniqueKeysWithValues: store.snapshot.project.steps.enumerated().map { ($0.element.id, $0.offset) }
        )
        let rawAddNote = store.l10n.t("add_note", fallback: "+ Notitie")
        let cleanAddNote = rawAddNote.hasPrefix("+ ") ? String(rawAddNote.dropFirst(2)) : rawAddNote

        return VStack(spacing: 0) {
            // Top Primary CTA + Bibliotheek (exact same order as Windows)
            VStack(spacing: 9) {
                Button {
                    store.startRecording(freshManual: true)
                } label: {
                    Label(store.l10n.t("new_recording", fallback: "Nieuwe opname"), systemImage: "record.circle.fill")
                        .font(.body.weight(.semibold))
                        .lineLimit(1)
                        .fixedSize(horizontal: true, vertical: false)
                        .frame(maxWidth: .infinity)
                        .padding(.vertical, 3)
                }
                .buttonStyle(.borderedProminent)
                .tint(store.appTint)
                .controlSize(.large)

                Button {
                    store.flushPendingTextEdits()
                    store.screen = .library
                } label: {
                    HStack(spacing: 9) {
                        Image(systemName: store.screen == .library ? "square.grid.2x2.fill" : "square.grid.2x2")
                            .font(.body)
                            .foregroundStyle(store.screen == .library ? store.appTint : Color.secondary)
                            .fixedSize()
                        Text(store.l10n.t("library", fallback: "Bibliotheek"))
                            .font(.body.weight(store.screen == .library ? .semibold : .medium))
                            .lineLimit(1)
                        Spacer(minLength: 6)
                        Text("\(store.snapshot.library.count)")
                            .font(.callout.monospacedDigit())
                            .foregroundStyle(.secondary)
                            .padding(.horizontal, 7)
                            .padding(.vertical, 1.5)
                            .background(.quaternary.opacity(0.65), in: Capsule())
                            .lineLimit(1)
                            .fixedSize(horizontal: true, vertical: false)
                    }
                    .padding(.horizontal, 9)
                    .padding(.vertical, 7)
                    .frame(maxWidth: .infinity, alignment: .leading)
                    .background(
                        store.screen == .library ? store.appTint.opacity(0.14) : Color.clear,
                        in: RoundedRectangle(cornerRadius: 8, style: .continuous)
                    )
                    .contentShape(Rectangle())
                }
                .buttonStyle(.plain)
            }
            .padding(12)

            Divider()

            // Section header: Deze handleiding + Notitie
            HStack(spacing: 6) {
                Text(store.l10n.t("this_manual", fallback: "DEZE HANDLEIDING").uppercased())
                    .font(.subheadline.weight(.semibold))
                    .foregroundStyle(.secondary)
                    .lineLimit(1)
                Spacer(minLength: 4)
                Button {
                    store.flushPendingTextEdits()
                    let afterId = store.selectedStep?.id ?? ""
                    store.dispatch("add_note_step", payload: ["after_step_id": afterId])
                    store.openEditorForCurrentGuide()
                } label: {
                    Label(cleanAddNote, systemImage: "note.text.badge.plus")
                        .font(.callout.weight(.semibold))
                        .foregroundStyle(store.appTint)
                        .lineLimit(1)
                        .fixedSize(horizontal: true, vertical: false)
                        .padding(.horizontal, 6)
                        .padding(.vertical, 2)
                        .contentShape(Rectangle())
                }
                .buttonStyle(.plain)
            }
            .padding(.horizontal, 12)
            .padding(.vertical, 8)

            // Native macOS selection List — full-row hit target, zero dropped clicks!
            List(selection: sidebarSelection) {
                HStack(spacing: 10) {
                    RoundedRectangle(cornerRadius: 6, style: .continuous)
                        .fill(store.appTint.opacity(0.14))
                        .frame(width: 58, height: 36)
                        .overlay {
                            Image(systemName: "doc.richtext.fill")
                                .font(.body)
                                .foregroundStyle(store.appTint)
                        }
                    VStack(alignment: .leading, spacing: 2) {
                        Text(store.snapshot.project.title.isEmpty
                             ? store.l10n.t("cover_page", fallback: "Voorblad")
                             : store.snapshot.project.title)
                            .font(.body.weight(.medium))
                            .lineLimit(1)
                        Text("\(store.l10n.t("cover_page", fallback: "Voorblad")) · \(store.snapshot.project.steps.count) \(store.snapshot.project.steps.count == 1 ? store.l10n.t("dia_one", fallback: "dia") : store.l10n.t("dia_many", fallback: "dia's"))")
                            .font(.subheadline)
                            .foregroundStyle(.secondary)
                            .lineLimit(1)
                    }
                    Spacer(minLength: 0)
                }
                .padding(.vertical, 3)
                .frame(maxWidth: .infinity, alignment: .leading)
                .contentShape(Rectangle())
                .tag(GSSidebarItem.cover)

                ForEach(store.snapshot.project.steps) { step in
                    let idx = stepIndices[step.id] ?? 0
                    sidebarStepRow(step: step, idx: idx)
                        .tag(GSSidebarItem.step(step.id))
                        .contextMenu {
                            Button {
                                store.dispatch("duplicate_step", payload: ["step_id": step.id], invalidateAllImages: true)
                            } label: {
                                Label(store.l10n.t("duplicate", fallback: "Dupliceren"), systemImage: "plus.square.on.square")
                            }
                            if idx > 0 {
                                Button {
                                    store.dispatch("reorder_steps", payload: ["from_index": idx, "to_index": idx - 1], invalidateAllImages: true)
                                } label: {
                                    Label("Omhoog", systemImage: "arrow.up")
                                }
                            }
                            if idx + 1 < store.snapshot.project.steps.count {
                                Button {
                                    store.dispatch("reorder_steps", payload: ["from_index": idx, "to_index": idx + 1], invalidateAllImages: true)
                                } label: {
                                    Label("Omlaag", systemImage: "arrow.down")
                                }
                            }
                            Divider()
                            Button(role: .destructive) {
                                store.dispatch("delete_step", payload: ["step_id": step.id], invalidateAllImages: true)
                            } label: {
                                Label(store.l10n.t("delete", fallback: "Verwijderen"), systemImage: "trash")
                            }
                        }
                }
                .onMove { from, to in
                    guard let src = from.first else { return }
                    let dst = to > src ? to - 1 : to
                    store.dispatch("reorder_steps", payload: ["from_index": src, "to_index": dst], invalidateAllImages: true)
                }
            }
            .listStyle(.sidebar)

            Divider()

            // Bottom utility dock: Verder opnemen -> Update badge -> Single sleek row [⚙ Instellingen | ☀ 🌙]
            VStack(spacing: 9) {
                Button {
                    store.startRecording(freshManual: false)
                } label: {
                    HStack(spacing: 7) {
                        Image(systemName: "record.circle")
                            .font(.body)
                            .foregroundStyle(.red)
                        Text(store.l10n.t("continue_recording", fallback: "Verder opnemen"))
                            .font(.callout.weight(.semibold))
                            .lineLimit(1)
                    }
                    .frame(maxWidth: .infinity)
                    .padding(.vertical, 7)
                    .padding(.horizontal, 10)
                    .background(.quaternary.opacity(0.32), in: RoundedRectangle(cornerRadius: 9, style: .continuous))
                    .overlay(
                        RoundedRectangle(cornerRadius: 9, style: .continuous)
                            .strokeBorder(.secondary.opacity(0.32), style: StrokeStyle(lineWidth: 1, dash: [4, 3]))
                    )
                    .contentShape(Rectangle())
                }
                .buttonStyle(.plain)

                if let u = store.updateInfo, u.update_available {
                    Button {
                        store.settingsSection = .updates
                        openSettings()
                    } label: {
                        Label("Update v\(u.latest_version)", systemImage: "arrow.down.circle.fill")
                            .font(.callout.weight(.semibold))
                            .lineLimit(1)
                            .frame(maxWidth: .infinity)
                    }
                    .buttonStyle(.borderedProminent)
                    .tint(store.appTint)
                    .controlSize(.regular)
                }

                // Sleek single-row Apple-HIG footer: Instellingen + Icon-only Sun/Moon appearance capsule!
                HStack(spacing: 8) {
                    Button {
                        openSettings()
                    } label: {
                        HStack(spacing: 7) {
                            Image(systemName: "gearshape.fill")
                                .font(.body)
                                .foregroundStyle(.secondary)
                            Text(store.l10n.t("settings", fallback: "Instellingen"))
                                .font(.body.weight(.medium))
                                .lineLimit(1)
                            Spacer(minLength: 0)
                        }
                        .padding(.horizontal, 8)
                        .padding(.vertical, 6)
                        .background(.primary.opacity(0.04), in: RoundedRectangle(cornerRadius: 8, style: .continuous))
                        .contentShape(Rectangle())
                    }
                    .buttonStyle(.plain)

                    appearanceIconPill
                }
            }
            .padding(12)
        }
    }

    private var appearanceIconPill: some View {
        let isDark = store.snapshot.settings.dark_mode
        return HStack(spacing: 2) {
            Button {
                if isDark {
                    store.dispatch("update_settings", payload: ["dark_mode": false])
                }
            } label: {
                Image(systemName: "sun.max.fill")
                    .font(.callout)
                    .foregroundStyle(!isDark ? Color.orange : Color.secondary)
                    .frame(width: 30, height: 26)
                    .background(
                        !isDark ? Color(nsColor: .controlBackgroundColor) : Color.clear,
                        in: Capsule()
                    )
                    .shadow(color: !isDark ? .black.opacity(0.10) : .clear, radius: 1.5, y: 1)
                    .contentShape(Capsule())
            }
            .buttonStyle(.plain)
            .help(store.l10n.t("light", fallback: "Lichte weergave"))

            Button {
                if !isDark {
                    store.dispatch("update_settings", payload: ["dark_mode": true])
                }
            } label: {
                Image(systemName: "moon.fill")
                    .font(.callout)
                    .foregroundStyle(isDark ? store.appTint : Color.secondary)
                    .frame(width: 30, height: 26)
                    .background(
                        isDark ? Color(nsColor: .controlBackgroundColor) : Color.clear,
                        in: Capsule()
                    )
                    .shadow(color: isDark ? .black.opacity(0.14) : .clear, radius: 1.5, y: 1)
                    .contentShape(Capsule())
            }
            .buttonStyle(.plain)
            .help(store.l10n.t("dark", fallback: "Donkere weergave"))
        }
        .padding(3)
        .background(.primary.opacity(0.07), in: Capsule())
        .fixedSize()
    }

    private func sidebarStepRow(step: GSStep, idx: Int) -> some View {
        HStack(spacing: 10) {
            ZStack(alignment: .topLeading) {
                if step.hasScreenshot {
                    AsyncStepImageView(
                        store: store,
                        stepId: step.id,
                        thumb: true,
                        includeBlur: true,
                        revision: store.stepRevision(for: step.id)
                    )
                    .frame(width: 58, height: 36)
                    .clipShape(RoundedRectangle(cornerRadius: 6, style: .continuous))
                    .overlay(
                        RoundedRectangle(cornerRadius: 6, style: .continuous)
                            .strokeBorder(.primary.opacity(0.12), lineWidth: 0.5)
                    )
                } else {
                    RoundedRectangle(cornerRadius: 6, style: .continuous)
                        .fill(.quaternary.opacity(0.6))
                        .frame(width: 58, height: 36)
                        .overlay {
                            Image(systemName: "note.text")
                                .font(.body)
                                .foregroundStyle(.secondary)
                        }
                }

                Text("\(idx + 1)")
                    .font(.system(size: 10.5, weight: .bold).monospacedDigit())
                    .foregroundStyle(.white)
                    .padding(.horizontal, 5)
                    .padding(.vertical, 1)
                    .background(Color.black.opacity(0.76), in: Capsule())
                    .padding(2)
            }

            VStack(alignment: .leading, spacing: 2) {
                Text(step.title.isEmpty ? "Dia \(idx + 1)" : step.title)
                    .font(.body.weight(.medium))
                    .lineLimit(1)
                HStack(spacing: 4) {
                    Image(systemName: stepKindIcon(step.kind))
                        .font(.caption)
                    Text(stepKindLabel(step.kind))
                        .font(.subheadline)
                        .lineLimit(1)
                }
                .foregroundStyle(.secondary)
            }

            Spacer(minLength: 0)

            if step.flagged_misclick || !step.check_note.isEmpty {
                Image(systemName: "exclamationmark.triangle.fill")
                    .font(.callout)
                    .foregroundStyle(.orange)
                    .fixedSize()
            }
        }
        .padding(.vertical, 3)
        .frame(maxWidth: .infinity, alignment: .leading)
        .contentShape(Rectangle())
    }

    // MARK: - Clean Unified Toolbar (Zero Duplicate Title + Explicit Labeled Pills + Activity Ring!)

    @ToolbarContentBuilder
    private var studioToolbar: some ToolbarContent {
        ToolbarItemGroup(placement: .navigation) {
            if store.screen == .editor {
                Button {
                    store.flushPendingTextEdits()
                    store.dispatch("undo", invalidateAllImages: true)
                } label: {
                    Image(systemName: "arrow.uturn.backward")
                }
                .disabled(!store.snapshot.can_undo)
                .help("Ongedaan maken (⌘Z)")

                Button {
                    store.flushPendingTextEdits()
                    store.dispatch("redo", invalidateAllImages: true)
                } label: {
                    Image(systemName: "arrow.uturn.forward")
                }
                .disabled(!store.snapshot.can_redo)
                .help("Opnieuw uitvoeren (⇧⌘Z)")

                TextField(store.l10n.t("untitled_manual", fallback: "Titel van handleiding…"), text: $titleDraft)
                    .textFieldStyle(.plain)
                    .font(.headline)
                    .focused($isTitleFocused)
                    .frame(minWidth: 150, maxWidth: 260)
                    .padding(.horizontal, 8)
                    .padding(.vertical, 4)
                    .background(
                        RoundedRectangle(cornerRadius: 7, style: .continuous)
                            .fill(isTitleFocused ? Color(nsColor: .textBackgroundColor) : Color.clear)
                    )
                    .overlay(
                        RoundedRectangle(cornerRadius: 7, style: .continuous)
                            .strokeBorder(isTitleFocused ? store.appTint.opacity(0.6) : Color.clear, lineWidth: 1.5)
                    )
                    .onSubmit {
                        isTitleFocused = false
                        commitTitleIfChanged()
                    }
            }
        }

        ToolbarItem(placement: .principal) {
            if store.screen == .editor && !store.showCoverEditor {
                // Custom icon+label mode capsule: zero truncation on macOS 26 Tahoe!
                HStack(spacing: 2) {
                    toolbarModePill(
                        mode: .slide,
                        icon: "rectangle.on.rectangle",
                        title: store.l10n.t("mode_slide", fallback: "Dia")
                    )
                    toolbarModePill(
                        mode: .document,
                        icon: "doc.richtext",
                        title: store.l10n.t("mode_document", fallback: "Document")
                    )
                }
                .padding(3)
                .background(.primary.opacity(0.06), in: Capsule())
                .fixedSize()
            }
        }

        ToolbarItemGroup(placement: .primaryAction) {
            // Safari/Xcode-style live Activity Indicator Pill whenever ANY download/AI/export runs!
            if let task = store.activeTask {
                Button {
                    showActivityPopover.toggle()
                } label: {
                    HStack(spacing: 6) {
                        ZStack {
                            Circle()
                                .stroke(store.appTint.opacity(0.22), lineWidth: 2.2)
                            Circle()
                                .trim(from: 0, to: CGFloat(Swift.min(Swift.max(task.progress, 0.04), 1.0)))
                                .stroke(store.appTint, style: StrokeStyle(lineWidth: 2.2, lineCap: .round))
                                .rotationEffect(.degrees(-90))
                        }
                        .frame(width: 15, height: 15)

                        Text("\(Int((task.progress * 100).rounded()))%")
                            .font(.callout.weight(.semibold).monospacedDigit())
                            .lineLimit(1)
                            .frame(minWidth: 36, alignment: .trailing)
                            .fixedSize(horizontal: true, vertical: false)
                    }
                    .padding(.horizontal, 6)
                }
                .buttonStyle(.bordered)
                .popover(isPresented: $showActivityPopover, arrowEdge: .bottom) {
                    activityPopoverView(task)
                }
                .help(task.message)
            }

            if store.screen == .editor {
                let activePreset = store.snapshot.settings.ai.builtin_preset
                let isAIReady = store.snapshot.ai_installed[activePreset] ?? false

                // Explicit icon + title + status dot pill (never collapses to bare mystery icon!)
                Button {
                    aiContextDraft = store.snapshot.project.ai_context
                    showAIPopover.toggle()
                } label: {
                    HStack(spacing: 6) {
                        Image(systemName: "sparkles")
                            .font(.callout.weight(.medium))
                            .foregroundStyle(isAIReady ? store.appTint : Color.secondary)
                        Text(store.l10n.t("ai_assistant", fallback: "Schrijfhulp"))
                            .font(.callout.weight(.medium))
                            .lineLimit(1)
                            .fixedSize(horizontal: true, vertical: false)
                        Circle()
                            .fill(isAIReady ? Color.green : Color.secondary.opacity(0.4))
                            .frame(width: 6, height: 6)
                        Image(systemName: "chevron.down")
                            .font(.caption)
                            .foregroundStyle(.secondary)
                    }
                    .padding(.horizontal, 6)
                }
                .buttonStyle(.bordered)
                .popover(isPresented: $showAIPopover, arrowEdge: .bottom) {
                    aiPopoverContent(isAIReady: isAIReady, preset: activePreset)
                        .tint(store.appTint)
                }

                // Single primary CTA in toolbar (explicit title + icon!)
                Button {
                    store.flushPendingTextEdits()
                    store.lastExportResult = nil
                    store.showExportSheet = true
                } label: {
                    Label(store.l10n.t("export", fallback: "Exporteren"), systemImage: "square.and.arrow.up")
                        .font(.callout.weight(.semibold))
                        .lineLimit(1)
                        .fixedSize(horizontal: true, vertical: false)
                        .padding(.horizontal, 6)
                }
                .buttonStyle(.borderedProminent)
                .tint(store.appTint)
            }
        }
    }

    private func toolbarModePill(mode: GSEditorMode, icon: String, title: String) -> some View {
        let active = (store.editorMode == mode)
        return Button {
            store.editorMode = mode
        } label: {
            HStack(spacing: 5) {
                Image(systemName: icon)
                    .font(.callout)
                Text(title)
                    .font(.callout.weight(active ? .semibold : .medium))
                    .lineLimit(1)
            }
            .foregroundStyle(active ? store.appTint : Color.primary.opacity(0.8))
            .padding(.horizontal, 10)
            .padding(.vertical, 4)
            .background(
                active ? Color(nsColor: .controlBackgroundColor) : Color.clear,
                in: Capsule()
            )
            .shadow(color: active ? .black.opacity(0.09) : .clear, radius: 1.5, y: 1)
            .contentShape(Capsule())
        }
        .buttonStyle(.plain)
        .fixedSize(horizontal: true, vertical: false)
    }

    private func activityPopoverView(_ task: GSActiveTask) -> some View {
        VStack(alignment: .leading, spacing: 12) {
            HStack {
                Text("Bezig…")
                    .font(.headline)
                    .lineLimit(1)
                    .fixedSize(horizontal: true, vertical: false)
                Spacer()
                Text("\(Int((task.progress * 100).rounded()))%")
                    .font(.callout.weight(.bold).monospacedDigit())
                    .foregroundStyle(store.appTint)
                    .lineLimit(1)
                    .fixedSize(horizontal: true, vertical: false)
            }
            ProgressView(value: task.progress, total: 1.0)
                .progressViewStyle(.linear)
                .tint(store.appTint)
            Text(task.message)
                .font(.callout)
                .foregroundStyle(.secondary)
            if task.canCancel {
                HStack {
                    Spacer()
                    Button {
                        store.cancelActiveTask()
                        showActivityPopover = false
                    } label: {
                        Label(store.l10n.t("cancel", fallback: "Annuleren"), systemImage: "xmark")
                            .lineLimit(1)
                            .fixedSize(horizontal: true, vertical: false)
                    }
                    .buttonStyle(.bordered)
                    .controlSize(.regular)
                }
            }
        }
        .padding(16)
        .frame(width: 330)
    }

    // MARK: - Schrijfhulp Popover (100% Windows Parity, Zero Jargon, Zero Wrapping!)

    private func aiPopoverContent(isAIReady: Bool, preset: String) -> some View {
        let sizeHint = switch preset {
        case "Qwen05B": "~400 MB"
        case "Qwen3B": "~2,0 GB"
        default: "~1,1 GB"
        }

        return VStack(alignment: .leading, spacing: 12) {
            HStack {
                Label(store.l10n.t("ai_assistant", fallback: "Schrijfhulp"), systemImage: "sparkles")
                    .font(.headline)
                    .lineLimit(1)
                    .fixedSize(horizontal: true, vertical: false)
                Spacer()
                Text(isAIReady ? "Klaar op deze Mac" : "Nog niet gedownload")
                    .font(.subheadline.weight(.semibold))
                    .foregroundStyle(isAIReady ? Color.green : Color.secondary)
                    .padding(.horizontal, 9)
                    .padding(.vertical, 3)
                    .background((isAIReady ? Color.green : Color.secondary).opacity(0.14), in: Capsule())
                    .lineLimit(1)
                    .fixedSize(horizontal: true, vertical: false)
            }

            // Per-manual steering context (exact match with Windows!)
            VStack(alignment: .leading, spacing: 5) {
                Text(store.l10n.t("ai_ctx_label", fallback: "Context voor deze handleiding (optioneel)"))
                    .font(.callout.weight(.medium))
                    .foregroundStyle(.secondary)
                TextField(
                    store.l10n.t("ai_ctx_ph", fallback: "Bijv. doelgroep, onderwerp of waar de nadruk op moet liggen…"),
                    text: $aiContextDraft,
                    axis: .vertical
                )
                .textFieldStyle(.roundedBorder)
                .font(.body)
                .lineLimit(2...3)
                .onChange(of: aiContextDraft) { _, val in
                    if val != store.snapshot.project.ai_context {
                        store.dispatch("update_project_meta", payload: ["ai_context": val])
                    }
                }
            }

            // Exact same 3 options in exact same order as Windows!
            popoverActionRow(
                icon: "sparkle.magnifyingglass",
                title: store.l10n.t("ai_quick_title", fallback: "Snelle foto-controle"),
                badge: store.l10n.t("ai_quick_badge", fallback: "Direct · zonder AI"),
                desc: store.l10n.t("ai_quick_desc", fallback: "Leest gemiste knopnamen uit je foto's en markeert dubbele klikken of foutjes."),
                accentBadge: false
            ) {
                showAIPopover = false
                store.runAIPolish(singleStepId: nil, offlineOnly: true)
            }

            if isAIReady, let cur = store.selectedStep, !store.showCoverEditor {
                popoverActionRow(
                    icon: "bolt.fill",
                    title: store.l10n.t("ai_single_title", fallback: "Alleen deze dia herschrijven"),
                    badge: store.l10n.t("ai_single_badge", fallback: "Snel · ~4 sec"),
                    desc: store.l10n.t("ai_single_desc", fallback: "Herschrijft alleen de titel, uitleg en tip van de huidige dia met AI."),
                    accentBadge: false
                ) {
                    showAIPopover = false
                    store.runAIPolish(singleStepId: cur.id, offlineOnly: false)
                }
            }

            popoverActionRow(
                icon: "sparkles",
                title: isAIReady
                    ? "Alles herschrijven met AI"
                    : "AI-schrijfhulp downloaden",
                badge: isAIReady ? "Op deze Mac" : "Eenmalig \(sizeHint)",
                desc: "Herschrijft elke titel, uitleg, tip en inleiding vlot in jouw gekozen schrijfstijl.",
                accentBadge: true
            ) {
                showAIPopover = false
                store.runAIPolish(singleStepId: nil, offlineOnly: false)
            }

            Divider()

            HStack {
                Spacer()
                Button {
                    showAIPopover = false
                    store.settingsSection = .ai
                    openSettings()
                } label: {
                    Label(store.l10n.t("ai_settings_link", fallback: "Taalmodel & schrijfstijl…"), systemImage: "slider.horizontal.3")
                        .font(.callout.weight(.medium))
                        .lineLimit(1)
                        .fixedSize(horizontal: true, vertical: false)
                }
                .buttonStyle(.plain)
                .foregroundStyle(store.appTint)
            }
        }
        .padding(16)
        .frame(width: 400)
    }

    private func popoverActionRow(
        icon: String,
        title: String,
        badge: String,
        desc: String,
        accentBadge: Bool,
        action: @escaping () -> Void
    ) -> some View {
        Button(action: action) {
            HStack(alignment: .top, spacing: 11) {
                Image(systemName: icon)
                    .font(.title3)
                    .foregroundStyle(accentBadge ? store.appTint : Color.secondary)
                    .frame(width: 34, height: 34)
                    .background((accentBadge ? store.appTint : Color.secondary).opacity(0.12), in: RoundedRectangle(cornerRadius: 8, style: .continuous))
                    .fixedSize()

                VStack(alignment: .leading, spacing: 3) {
                    HStack(spacing: 6) {
                        Text(title)
                            .font(.body.weight(.semibold))
                            .foregroundStyle(.primary)
                            .lineLimit(1)
                        Spacer(minLength: 4)
                        Text(badge)
                            .font(.subheadline.weight(.medium))
                            .foregroundStyle(accentBadge ? store.appTint : Color.secondary)
                            .padding(.horizontal, 7)
                            .padding(.vertical, 2)
                            .background((accentBadge ? store.appTint : Color.secondary).opacity(0.12), in: Capsule())
                            .lineLimit(1)
                            .fixedSize(horizontal: true, vertical: false)
                    }
                    Text(desc)
                        .font(.callout)
                        .foregroundStyle(.secondary)
                        .multilineTextAlignment(.leading)
                        .fixedSize(horizontal: false, vertical: true)
                }
            }
            .padding(10)
            .frame(maxWidth: .infinity, alignment: .leading)
            .background(.quaternary.opacity(0.4), in: RoundedRectangle(cornerRadius: 10, style: .continuous))
            .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
    }

    // MARK: - Overlays & Empty State

    private var dropOverlay: some View {
        ZStack {
            store.appTint.opacity(0.12).ignoresSafeArea()
            VStack(spacing: 10) {
                Image(systemName: "arrow.down.doc.fill")
                    .font(.system(size: 42))
                    .foregroundStyle(store.appTint)
                Text(store.l10n.t("drop_title", fallback: "Laat los om te openen in GuideSlide"))
                    .font(.title3.weight(.bold))
                Text(store.l10n.t("drop_sub", fallback: "Ondersteunt .guideslide-handleidingen, .gsconfig-instellingen en afbeeldingen (.png / .jpg)"))
                    .font(.body)
                    .foregroundStyle(.secondary)
            }
            .padding(28)
            .background(.regularMaterial, in: RoundedRectangle(cornerRadius: 18, style: .continuous))
            .overlay(
                RoundedRectangle(cornerRadius: 18, style: .continuous)
                    .strokeBorder(store.appTint, style: StrokeStyle(lineWidth: 2, dash: [8, 5]))
            )
        }
        .allowsHitTesting(false)
    }

    private func toastPill(_ toast: GSToast) -> some View {
        HStack(spacing: 11) {
            Image(systemName: toast.kind == "error" ? "exclamationmark.triangle.fill" : "checkmark.circle.fill")
                .font(.title3)
                .foregroundStyle(toast.kind == "error" ? Color.red : Color.green)
                .fixedSize()
            VStack(alignment: .leading, spacing: 2) {
                Text(toast.title)
                    .font(.callout.weight(.bold))
                Text(toast.message)
                    .font(.callout)
                    .foregroundStyle(.secondary)
                    .fixedSize(horizontal: false, vertical: true)
            }
            Spacer(minLength: 4)
            Button {
                store.toast = nil
            } label: {
                Image(systemName: "xmark")
                    .font(.callout)
                    .padding(4)
                    .contentShape(Rectangle())
            }
            .buttonStyle(.plain)
            .fixedSize()
        }
        .padding(.horizontal, 14)
        .padding(.vertical, 11)
        .frame(maxWidth: 400, alignment: .leading)
        .background(.regularMaterial, in: RoundedRectangle(cornerRadius: 12, style: .continuous))
        .overlay(RoundedRectangle(cornerRadius: 12, style: .continuous).strokeBorder(.primary.opacity(0.1)))
        .shadow(color: .black.opacity(0.12), radius: 10, y: 4)
    }

    private var emptyManualView: some View {
        VStack(spacing: 18) {
            Image(systemName: "sparkles.rectangle.stack")
                .font(.system(size: 50))
                .foregroundStyle(store.appTint)
            Text(store.l10n.t("start_new_manual", fallback: "Begin een nieuwe handleiding"))
                .font(.title.weight(.bold))
            Text(store.l10n.t("empty_desc", fallback: "Klik op Start opname en doorloop rustig je stappen. GuideSlide legt elke klik en invoer automatisch vast als een kant-en-klare handleiding."))
                .font(.body)
                .multilineTextAlignment(.center)
                .foregroundStyle(.secondary)
                .frame(maxWidth: 480)
            HStack(spacing: 12) {
                Button {
                    store.startRecording(freshManual: false)
                } label: {
                    Label(store.l10n.t("start_recording", fallback: "Start opname"), systemImage: "record.circle")
                        .lineLimit(1)
                        .fixedSize(horizontal: true, vertical: false)
                }
                .buttonStyle(.borderedProminent)
                .tint(store.appTint)
                .controlSize(.large)

                Button {
                    store.dispatch("load_demo_guide", invalidateAllImages: true)
                    store.openEditorForCurrentGuide()
                } label: {
                    Label(store.l10n.t("view_example", fallback: "Voorbeeld bekijken"), systemImage: "doc.richtext")
                        .lineLimit(1)
                        .fixedSize(horizontal: true, vertical: false)
                }
                .buttonStyle(.bordered)
                .controlSize(.large)

                Button {
                    store.pickManualImport()
                } label: {
                    Label(store.l10n.t("import_manual", fallback: "Handleiding importeren…"), systemImage: "square.and.arrow.down")
                        .lineLimit(1)
                        .fixedSize(horizontal: true, vertical: false)
                }
                .buttonStyle(.bordered)
                .controlSize(.large)
            }
        }
        .frame(maxWidth: .infinity, maxHeight: .infinity)
        .padding(32)
    }

    private func stepKindLabel(_ kind: String) -> String {
        switch kind {
        case "LeftClick": return store.l10n.t("kind_click", fallback: "Klik")
        case "RightClick": return store.l10n.t("kind_right_click", fallback: "Rechtsklik")
        case "DoubleClick": return store.l10n.t("kind_double_click", fallback: "Dubbelklik")
        case "TypeText": return store.l10n.t("kind_type", fallback: "Typen")
        case "Shortcut": return store.l10n.t("kind_shortcut", fallback: "Sneltoets")
        default: return store.l10n.t("kind_note", fallback: "Notitie")
        }
    }

    private func stepKindIcon(_ kind: String) -> String {
        switch kind {
        case "LeftClick": return "cursorarrow.click"
        case "RightClick": return "contextualmenu.and.cursorarrow"
        case "DoubleClick": return "cursorarrow.click.2"
        case "TypeText": return "keyboard"
        case "Shortcut": return "command"
        default: return "note.text"
        }
    }

    private func handleFileDrop(providers: [NSItemProvider]) -> Bool {
        var matched = false
        for prov in providers {
            if prov.canLoadObject(ofClass: URL.self) {
                matched = true
                _ = prov.loadObject(ofClass: URL.self) { url, _ in
                    guard let url else { return }
                    Task { @MainActor in
                        store.openExternalURLs([url])
                    }
                }
            } else if prov.hasItemConformingToTypeIdentifier(UTType.fileURL.identifier) {
                matched = true
                prov.loadItem(forTypeIdentifier: UTType.fileURL.identifier, options: nil) { item, _ in
                    if let url = item as? URL {
                        Task { @MainActor in store.openExternalURLs([url]) }
                    } else if let data = item as? Data, let url = URL(dataRepresentation: data, relativeTo: nil) {
                        Task { @MainActor in store.openExternalURLs([url]) }
                    }
                }
            }
        }
        return matched
    }
}

// MARK: - Single-Screen Non-Scrolling Dia Editor (Fits 100% on 13"/14"/16" MacBooks!)

private struct StepDetailView: View {
    @Bindable var store: GuideSlideStore
    let step: GSStep
    let index: Int

    @State private var title: String = ""
    @State private var desc: String = ""
    @State private var tip: String = ""
    @State private var isSyncing: Bool = false
    @State private var saveTask: Task<Void, Never>?

    var body: some View {
        VStack(alignment: .leading, spacing: 8) {
            // Band 1: Comfortable Step Header Strip (regular controls, icons, zero shift!)
            HStack(spacing: 10) {
                Text("\(store.l10n.t("dia_badge", fallback: "DIA").uppercased()) \(index + 1)")
                    .font(.callout.weight(.bold).monospacedDigit())
                    .foregroundStyle(.white)
                    .lineLimit(1)
                    .frame(minWidth: 64)
                    .padding(.horizontal, 10)
                    .padding(.vertical, 4)
                    .background(store.snapshot.settings.branding.swiftUIColor, in: Capsule())
                    .fixedSize(horizontal: true, vertical: false)

                Picker("", selection: Binding(
                    get: { step.kind },
                    set: { k in
                        flushNow()
                        store.dispatch("update_step", payload: ["step_id": step.id, "kind": k])
                    }
                )) {
                    Label(store.l10n.t("kind_click", fallback: "Klik"), systemImage: "cursorarrow.click").tag("LeftClick")
                    Label(store.l10n.t("kind_right_click", fallback: "Rechtsklik"), systemImage: "contextualmenu.and.cursorarrow").tag("RightClick")
                    Label(store.l10n.t("kind_double_click", fallback: "Dubbelklik"), systemImage: "cursorarrow.click.2").tag("DoubleClick")
                    Label(store.l10n.t("kind_type", fallback: "Typen"), systemImage: "keyboard").tag("TypeText")
                    Label(store.l10n.t("kind_shortcut", fallback: "Sneltoets"), systemImage: "command").tag("Shortcut")
                    Label(store.l10n.t("kind_note", fallback: "Notitie"), systemImage: "note.text").tag("ManualNote")
                }
                .labelsHidden()
                .controlSize(.regular)
                .frame(width: 156)
                .fixedSize(horizontal: true, vertical: false)

                if !step.ui_info.app_name.isEmpty {
                    Label(step.ui_info.app_name, systemImage: "macwindow")
                        .font(.callout)
                        .foregroundStyle(.secondary)
                        .lineLimit(1)
                }

                Spacer(minLength: 8)

                HStack(spacing: 6) {
                    Button {
                        flushNow()
                        if index > 0 {
                            store.dispatch("reorder_steps", payload: ["from_index": index, "to_index": index - 1], invalidateAllImages: true)
                        }
                    } label: { Image(systemName: "chevron.up") }
                    .buttonStyle(.bordered)
                    .controlSize(.regular)
                    .disabled(index == 0)
                    .help("Dia naar boven verplaatsen")

                    Button {
                        flushNow()
                        if index + 1 < store.snapshot.project.steps.count {
                            store.dispatch("reorder_steps", payload: ["from_index": index, "to_index": index + 1], invalidateAllImages: true)
                        }
                    } label: { Image(systemName: "chevron.down") }
                    .buttonStyle(.bordered)
                    .controlSize(.regular)
                    .disabled(index + 1 >= store.snapshot.project.steps.count)
                    .help("Dia naar beneden verplaatsen")

                    Button {
                        flushNow()
                        store.dispatch("duplicate_step", payload: ["step_id": step.id], invalidateAllImages: true)
                    } label: { Image(systemName: "plus.square.on.square") }
                    .buttonStyle(.bordered)
                    .controlSize(.regular)
                    .help("Dia dupliceren")

                    Button(role: .destructive) {
                        flushNow()
                        store.dispatch("delete_step", payload: ["step_id": step.id], invalidateAllImages: true)
                    } label: { Image(systemName: "trash") }
                    .buttonStyle(.bordered)
                    .controlSize(.regular)
                    .help("Dia verwijderen")
                }
                .fixedSize()
            }

            // Band 2: Optional Photo-Check / Privacy Callout (shows for warnings AND privacy tips!)
            if !step.check_note.isEmpty || step.flagged_misclick {
                HStack(spacing: 10) {
                    Image(systemName: "exclamationmark.triangle.fill")
                        .font(.callout)
                        .foregroundStyle(.orange)
                        .fixedSize()
                    Text(step.check_note.isEmpty ? "Controleer deze dia even op juistheid." : step.check_note)
                        .font(.callout)
                        .lineLimit(2)
                        .fixedSize(horizontal: false, vertical: true)
                    Spacer(minLength: 8)
                    Button {
                        store.dispatch("dismiss_step_warning", payload: ["step_id": step.id])
                    } label: {
                        Label(store.l10n.t("ignore", fallback: "Negeer"), systemImage: "xmark")
                            .lineLimit(1)
                            .fixedSize(horizontal: true, vertical: false)
                    }
                    .buttonStyle(.bordered)
                    .controlSize(.regular)
                }
                .padding(.horizontal, 12)
                .padding(.vertical, 7)
                .background(.orange.opacity(0.12), in: RoundedRectangle(cornerRadius: 9, style: .continuous))
            }

            // Band 3: Readable Editorial Title + Invariant 2-Line Description (ZERO vertical canvas jump!)
            VStack(alignment: .leading, spacing: 3) {
                TextField(store.l10n.t("slide_title_ph", fallback: "Titel van deze dia…"), text: $title)
                    .textFieldStyle(.plain)
                    .font(.title2.weight(.bold))
                    .onChange(of: title) { _, _ in scheduleSave() }

                TextField(store.l10n.t("slide_desc_ph", fallback: "Voeg een korte uitleg toe voor de lezer…"), text: $desc, axis: .vertical)
                    .textFieldStyle(.plain)
                    .font(.body)
                    .foregroundStyle(.secondary)
                    .lineLimit(2...2)
                    .onChange(of: desc) { _, _ in scheduleSave() }
            }

            // Band 4: Flexible Hero Interactive Canvas + Single Unified Media Dock (layoutPriority 1!)
            StepCanvasView(store: store, step: step, stepNumber: index + 1)
                .frame(maxWidth: .infinity, maxHeight: .infinity)
                .layoutPriority(1)

            // Band 5: Readable Tip Callout
            HStack(spacing: 9) {
                Image(systemName: "lightbulb.fill")
                    .font(.body)
                    .foregroundStyle(tip.isEmpty ? Color.secondary.opacity(0.55) : Color.orange)
                    .fixedSize()
                TextField(store.l10n.t("slide_tip_ph", fallback: "Tip of aandachtspunt toevoegen (optioneel)…"), text: $tip)
                    .textFieldStyle(.plain)
                    .font(.callout)
                    .onChange(of: tip) { _, _ in scheduleSave() }
            }
            .padding(.horizontal, 12)
            .padding(.vertical, 7)
            .background(.quaternary.opacity(0.35), in: RoundedRectangle(cornerRadius: 9, style: .continuous))

            // Band 6: Pinned Bottom Stepper Footer (regular controls, ALWAYS visible, NEVER scrolls away!)
            HStack {
                Button {
                    flushNow()
                    store.selectStepRelative(-1)
                } label: {
                    Label(store.l10n.t("prev", fallback: "Vorige"), systemImage: "chevron.left")
                        .lineLimit(1)
                        .fixedSize(horizontal: true, vertical: false)
                }
                .buttonStyle(.bordered)
                .controlSize(.regular)
                .disabled(index == 0)
                .help("Vorige dia (⌘[)")

                Spacer()

                Text("\(index + 1) / \(store.snapshot.project.steps.count)")
                    .font(.callout.weight(.medium).monospacedDigit())
                    .foregroundStyle(.secondary)
                    .lineLimit(1)
                    .frame(minWidth: 68)
                    .fixedSize(horizontal: true, vertical: false)

                Spacer()

                Button {
                    flushNow()
                    store.selectStepRelative(1)
                } label: {
                    HStack(spacing: 5) {
                        Text(store.l10n.t("next", fallback: "Volgende"))
                            .lineLimit(1)
                        Image(systemName: "chevron.right")
                    }
                    .fixedSize(horizontal: true, vertical: false)
                }
                .buttonStyle(.bordered)
                .controlSize(.regular)
                .disabled(index + 1 >= store.snapshot.project.steps.count)
                .help("Volgende dia (⌘])")
            }
        }
        .padding(.horizontal, 22)
        .padding(.vertical, 10)
        .frame(maxWidth: 1080, maxHeight: .infinity)
        .frame(maxWidth: .infinity, maxHeight: .infinity)
        .onAppear {
            syncFromStep()
            store.pendingTextFlush = { flushNow() }
        }
        .onDisappear {
            flushNow()
        }
        .onChange(of: step.title) { _, v in
            if !isSyncing && title != v { isSyncing = true; title = v; isSyncing = false }
        }
        .onChange(of: step.description) { _, v in
            if !isSyncing && desc != v { isSyncing = true; desc = v; isSyncing = false }
        }
        .onChange(of: step.tip) { _, v in
            if !isSyncing && tip != v { isSyncing = true; tip = v; isSyncing = false }
        }
    }

    private func syncFromStep() {
        isSyncing = true
        title = step.title
        desc = step.description
        tip = step.tip
        isSyncing = false
    }

    private func scheduleSave() {
        guard !isSyncing else { return }
        saveTask?.cancel()
        saveTask = Task {
            try? await Task.sleep(nanoseconds: 320_000_000)
            guard !Task.isCancelled else { return }
            flushNow()
        }
    }

    private func flushNow() {
        saveTask?.cancel()
        saveTask = nil
        guard !isSyncing,
              let live = store.snapshot.project.steps.first(where: { $0.id == step.id })
        else { return }
        var payload: [String: Any] = ["step_id": step.id]
        var dirty = false
        if title != live.title { payload["title"] = title; dirty = true }
        if desc != live.description { payload["description"] = desc; dirty = true }
        if tip != live.tip { payload["tip"] = tip; dirty = true }
        if dirty {
            store.dispatch("update_step", payload: payload)
        }
    }
}

// MARK: - Cover Page Editor (Debounced & Synced!)

private struct CoverEditorView: View {
    @Bindable var store: GuideSlideStore
    @State private var title: String = ""
    @State private var subtitle: String = ""
    @State private var intro: String = ""
    @State private var aiCtx: String = ""
    @State private var isSyncing: Bool = false
    @State private var saveTask: Task<Void, Never>?

    var body: some View {
        let rawSlide1 = store.l10n.t("to_slide_1", fallback: "Naar dia 1")
        let cleanSlide1 = rawSlide1.replacingOccurrences(of: " →", with: "")

        return ScrollView {
            VStack(alignment: .leading, spacing: 16) {
                Label(store.l10n.t("cover_page", fallback: "Voorblad").uppercased(), systemImage: "doc.richtext.fill")
                    .font(.callout.weight(.bold))
                    .foregroundStyle(.secondary)

                TextField(store.l10n.t("cover_title_ph", fallback: "Titel van je handleiding…"), text: $title)
                    .textFieldStyle(.plain)
                    .font(.largeTitle.weight(.bold))
                    .onChange(of: title) { _, _ in scheduleSave() }

                TextField(store.l10n.t("cover_sub_ph", fallback: "Korte ondertitel…"), text: $subtitle)
                    .textFieldStyle(.plain)
                    .font(.title3)
                    .foregroundStyle(.secondary)
                    .onChange(of: subtitle) { _, _ in scheduleSave() }

                Divider()

                Label("Inleiding", systemImage: "text.alignleft")
                    .font(.callout.weight(.semibold))
                    .foregroundStyle(.secondary)
                TextEditor(text: $intro)
                    .font(.body)
                    .frame(minHeight: 120)
                    .padding(8)
                    .background(Color(nsColor: .textBackgroundColor), in: RoundedRectangle(cornerRadius: 9))
                    .overlay(RoundedRectangle(cornerRadius: 9).strokeBorder(.primary.opacity(0.1)))
                    .onChange(of: intro) { _, _ in scheduleSave() }

                Label(store.l10n.t("ai_ctx_label", fallback: "Context voor deze handleiding (optioneel)"), systemImage: "sparkles")
                    .font(.callout.weight(.semibold))
                    .foregroundStyle(.secondary)
                TextField(store.l10n.t("ai_ctx_ph", fallback: "Bijv. doelgroep, onderwerp of waar de nadruk op moet liggen…"), text: $aiCtx)
                    .textFieldStyle(.roundedBorder)
                    .font(.body)
                    .onChange(of: aiCtx) { _, _ in scheduleSave() }

                if let first = store.snapshot.project.steps.first {
                    Button {
                        flushNow()
                        store.selectStep(first.id)
                    } label: {
                        HStack(spacing: 6) {
                            Text(cleanSlide1)
                                .lineLimit(1)
                            Image(systemName: "arrow.right")
                        }
                        .fixedSize(horizontal: true, vertical: false)
                    }
                    .buttonStyle(.borderedProminent)
                    .tint(store.appTint)
                    .controlSize(.large)
                    .padding(.top, 6)
                }
            }
            .padding(28)
            .frame(maxWidth: 780)
            .frame(maxWidth: .infinity)
        }
        .onAppear {
            syncFromProject()
            store.pendingTextFlush = { flushNow() }
        }
        .onDisappear { flushNow() }
        .onChange(of: store.snapshot.project.id) { _, _ in syncFromProject() }
        .onChange(of: store.snapshot.project.title) { _, _ in syncFromProject() }
    }

    private func syncFromProject() {
        isSyncing = true
        title = store.snapshot.project.title
        subtitle = store.snapshot.project.subtitle
        intro = store.snapshot.project.introduction
        aiCtx = store.snapshot.project.ai_context
        isSyncing = false
    }

    private func scheduleSave() {
        guard !isSyncing else { return }
        saveTask?.cancel()
        saveTask = Task {
            try? await Task.sleep(nanoseconds: 320_000_000)
            guard !Task.isCancelled else { return }
            flushNow()
        }
    }

    private func flushNow() {
        saveTask?.cancel()
        saveTask = nil
        guard !isSyncing else { return }
        let p = store.snapshot.project
        var payload: [String: Any] = [:]
        if title != p.title { payload["title"] = title }
        if subtitle != p.subtitle { payload["subtitle"] = subtitle }
        if intro != p.introduction { payload["introduction"] = intro }
        if aiCtx != p.ai_context { payload["ai_context"] = aiCtx }
        if !payload.isEmpty {
            store.dispatch("update_project_meta", payload: payload)
        }
    }
}

// MARK: - Document Overview Mode (LazyVStack + WYSIWYG Cropped & Annotated Previews!)

private struct DocumentOverviewView: View {
    @Bindable var store: GuideSlideStore

    var body: some View {
        ScrollView {
            LazyVStack(alignment: .leading, spacing: 18) {
                // Cover Card
                VStack(alignment: .leading, spacing: 6) {
                    HStack(spacing: 10) {
                        RoundedRectangle(cornerRadius: 2)
                            .fill(store.snapshot.settings.branding.swiftUIColor)
                            .frame(width: 4, height: 28)
                        Text(store.snapshot.project.title)
                            .font(.title.weight(.bold))
                        Spacer(minLength: 8)
                        Button {
                            store.selectCover()
                        } label: {
                            Label("Voorblad bewerken", systemImage: "pencil")
                                .lineLimit(1)
                                .fixedSize(horizontal: true, vertical: false)
                        }
                        .buttonStyle(.bordered)
                        .controlSize(.regular)
                    }
                    if !store.snapshot.project.subtitle.isEmpty {
                        Text(store.snapshot.project.subtitle)
                            .font(.title3)
                            .foregroundStyle(.secondary)
                    }
                    if !store.snapshot.project.introduction.isEmpty {
                        Text(store.snapshot.project.introduction)
                            .font(.body)
                            .padding(.top, 4)
                    }
                }
                .padding(20)
                .frame(maxWidth: .infinity, alignment: .leading)
                .background(Color(nsColor: .controlBackgroundColor), in: RoundedRectangle(cornerRadius: 14))

                ForEach(Array(store.snapshot.project.steps.enumerated()), id: \.element.id) { idx, step in
                    VStack(alignment: .leading, spacing: 11) {
                        HStack(spacing: 10) {
                            Text("Dia \(idx + 1)")
                                .font(.callout.weight(.bold).monospacedDigit())
                                .foregroundStyle(.white)
                                .lineLimit(1)
                                .padding(.horizontal, 10)
                                .padding(.vertical, 3.5)
                                .background(store.snapshot.settings.branding.swiftUIColor, in: Capsule())
                                .fixedSize(horizontal: true, vertical: false)
                            Text(step.title)
                                .font(.title3.weight(.semibold))
                            Spacer(minLength: 8)
                            Button {
                                store.selectStep(step.id)
                            } label: {
                                Label("Bewerken", systemImage: "pencil")
                                    .lineLimit(1)
                                    .fixedSize(horizontal: true, vertical: false)
                            }
                            .buttonStyle(.bordered)
                            .controlSize(.regular)
                        }

                        if !step.description.isEmpty {
                            Text(step.description).font(.body)
                        }

                        if step.hasScreenshot {
                            StepReadOnlyPreviewView(store: store, step: step, stepNumber: idx + 1)
                                .onTapGesture {
                                    store.selectStep(step.id)
                                }
                        }

                        if !step.tip.isEmpty {
                            HStack(alignment: .top, spacing: 8) {
                                Image(systemName: "lightbulb.fill")
                                    .foregroundStyle(.orange)
                                Text(step.tip)
                                    .fixedSize(horizontal: false, vertical: true)
                            }
                            .font(.callout)
                            .padding(10)
                            .background(.orange.opacity(0.11), in: RoundedRectangle(cornerRadius: 9))
                        }
                    }
                    .padding(18)
                    .frame(maxWidth: .infinity, alignment: .leading)
                    .background(Color(nsColor: .controlBackgroundColor), in: RoundedRectangle(cornerRadius: 14))
                }
            }
            .padding(24)
            .frame(maxWidth: 880)
            .frame(maxWidth: .infinity)
        }
    }
}

// MARK: - Calm Apple-HIG Permission Onboarding Sheet (Zero Jargon + 1-Click TCC Refresh & Relaunch!)

private struct PermissionsSheetView: View {
    @Bindable var store: GuideSlideStore
    @Environment(\.dismiss) private var dismiss

    @State private var hasScreen: Bool = MacRecorderService.hasScreenRecordingPermission()
    @State private var hasAccess: Bool = MacRecorderService.hasAccessibilityPermission()
    @State private var pollTimer: Timer?

    var body: some View {
        VStack(alignment: .leading, spacing: 18) {
            HStack(spacing: 12) {
                Image(systemName: "lock.shield.fill")
                    .font(.system(size: 36))
                    .foregroundStyle(store.appTint)
                    .fixedSize()
                VStack(alignment: .leading, spacing: 3) {
                    Text("Klaarzetten voor opnemen")
                        .font(.title2.weight(.bold))
                    Text("Alles blijft veilig op je eigen Mac — er wordt niets verstuurd.")
                        .font(.callout)
                        .foregroundStyle(.secondary)
                        .fixedSize(horizontal: false, vertical: true)
                }
            }

            VStack(spacing: 12) {
                permissionCard(
                    title: "Schermopname",
                    icon: "rectangle.dashed.badge.record",
                    desc: "Maakt automatisch scherpe afbeeldingen van elke stap.",
                    granted: hasScreen
                ) {
                    MacRecorderService.requestScreenRecordingPermission()
                    if let u = URL(string: "x-apple.systempreferences:com.apple.preference.security?Privacy_ScreenCapture") {
                        NSWorkspace.shared.open(u)
                    }
                }

                permissionCard(
                    title: "Toegankelijkheid",
                    icon: "hand.tap.fill",
                    desc: "Herkent automatisch op welke knop of veld je klikt voor duidelijke uitleg.",
                    granted: hasAccess
                ) {
                    if let u = URL(string: "x-apple.systempreferences:com.apple.preference.security?Privacy_Accessibility") {
                        NSWorkspace.shared.open(u)
                    }
                }
            }

            // Clear 1-click recovery box for macOS's stale-signature-after-update TCC quirk!
            VStack(alignment: .leading, spacing: 10) {
                HStack(alignment: .top, spacing: 8) {
                    Image(systemName: "info.circle.fill")
                        .font(.callout)
                        .foregroundStyle(store.appTint)
                        .padding(.top, 1)
                    Text("Staat GuideSlide al aan in Systeeminstellingen (bijv. na een update) of heb je net Schermopname aangezet? Gebruik een van de knoppen hieronder zodat macOS de toestemming direct oppakt.")
                        .font(.callout)
                        .foregroundStyle(.secondary)
                        .fixedSize(horizontal: false, vertical: true)
                }

                HStack(spacing: 10) {
                    Button {
                        store.resetPermissionsAndRelaunch()
                    } label: {
                        Label("Vernieuw toestemming & herstart", systemImage: "arrow.triangle.2.circlepath")
                            .lineLimit(1)
                            .fixedSize(horizontal: true, vertical: false)
                    }
                    .buttonStyle(.bordered)
                    .controlSize(.regular)

                    Button {
                        store.relaunchApp()
                    } label: {
                        Label("GuideSlide herstarten", systemImage: "arrow.clockwise")
                            .lineLimit(1)
                            .fixedSize(horizontal: true, vertical: false)
                    }
                    .buttonStyle(.bordered)
                    .controlSize(.regular)
                }
            }
            .padding(12)
            .frame(maxWidth: .infinity, alignment: .leading)
            .background(.quaternary.opacity(0.35), in: RoundedRectangle(cornerRadius: 11, style: .continuous))

            HStack(spacing: 12) {
                Button(store.l10n.t("cancel", fallback: "Annuleren")) {
                    dismiss()
                }
                .controlSize(.regular)
                .fixedSize(horizontal: true, vertical: false)
                .keyboardShortcut(.cancelAction)

                Spacer()

                Button {
                    let fresh = store.pendingRecordFreshManual
                    dismiss()
                    store.startRecording(freshManual: fresh)
                } label: {
                    Label(store.l10n.t("start_recording", fallback: "Start opname"), systemImage: "record.circle.fill")
                        .lineLimit(1)
                        .fixedSize(horizontal: true, vertical: false)
                }
                .buttonStyle(.borderedProminent)
                .tint(store.appTint)
                .controlSize(.large)
                .disabled(!(hasScreen && hasAccess))
            }
        }
        .padding(24)
        .frame(width: 560)
        .onAppear {
            refreshPermissions()
            pollTimer = Timer.scheduledTimer(withTimeInterval: 0.8, repeats: true) { _ in
                Task { @MainActor in refreshPermissions() }
            }
        }
        .onDisappear {
            pollTimer?.invalidate()
            pollTimer = nil
        }
        .onReceive(NotificationCenter.default.publisher(for: NSApplication.didBecomeActiveNotification)) { _ in
            refreshPermissions()
        }
    }

    private func refreshPermissions() {
        hasScreen = MacRecorderService.hasScreenRecordingPermission()
        hasAccess = MacRecorderService.hasAccessibilityPermission()
    }

    private func permissionCard(title: String, icon: String, desc: String, granted: Bool, action: @escaping () -> Void) -> some View {
        HStack(spacing: 12) {
            Image(systemName: granted ? "checkmark.circle.fill" : icon)
                .font(.title2)
                .foregroundStyle(granted ? Color.green : Color.orange)
                .frame(width: 34, height: 34)
                .background((granted ? Color.green : Color.orange).opacity(0.12), in: RoundedRectangle(cornerRadius: 8, style: .continuous))
                .fixedSize()
            VStack(alignment: .leading, spacing: 3) {
                Text(title)
                    .font(.headline)
                Text(desc)
                    .font(.callout)
                    .foregroundStyle(.secondary)
                    .fixedSize(horizontal: false, vertical: true)
            }
            Spacer(minLength: 8)
            Group {
                if granted {
                    Label("Toegestaan", systemImage: "checkmark.circle.fill")
                        .font(.callout.weight(.semibold))
                        .foregroundStyle(.green)
                        .lineLimit(1)
                        .fixedSize(horizontal: true, vertical: false)
                } else {
                    Button(action: action) {
                        Label("Open instellingen", systemImage: "arrow.up.forward.app")
                            .lineLimit(1)
                            .fixedSize(horizontal: true, vertical: false)
                    }
                    .buttonStyle(.bordered)
                    .controlSize(.regular)
                }
            }
            .frame(minWidth: 162, alignment: .trailing)
        }
        .padding(14)
        .frame(minHeight: 68)
        .background(Color(nsColor: .controlBackgroundColor), in: RoundedRectangle(cornerRadius: 11, style: .continuous))
        .overlay(RoundedRectangle(cornerRadius: 11, style: .continuous).strokeBorder(.primary.opacity(0.08)))
    }
}
