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
                .navigationSplitViewColumnWidth(min: 240, ideal: 266, max: 310)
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

        return VStack(spacing: 0) {
            // Top Primary CTA + Bibliotheek (exact same order as Windows)
            VStack(spacing: 8) {
                Button {
                    store.startRecording(freshManual: true)
                } label: {
                    HStack(spacing: 6) {
                        Circle().fill(.red).frame(width: 8, height: 8)
                        Text(store.l10n.t("new_recording", fallback: "Nieuwe opname"))
                            .font(.subheadline.weight(.semibold))
                    }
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
                    HStack(spacing: 8) {
                        Image(systemName: "square.grid.2x2")
                            .font(.subheadline)
                            .foregroundStyle(store.screen == .library ? store.appTint : .secondary)
                        Text(store.l10n.t("library", fallback: "Bibliotheek"))
                            .font(.subheadline.weight(store.screen == .library ? .semibold : .regular))
                        Spacer()
                        Text("\(store.snapshot.library.count)")
                            .font(.caption.monospacedDigit())
                            .foregroundStyle(.secondary)
                            .padding(.horizontal, 6)
                            .padding(.vertical, 1.5)
                            .background(.quaternary.opacity(0.6), in: Capsule())
                    }
                    .padding(.horizontal, 8)
                    .padding(.vertical, 6)
                    .frame(maxWidth: .infinity, alignment: .leading)
                    .background(
                        store.screen == .library ? store.appTint.opacity(0.14) : Color.clear,
                        in: RoundedRectangle(cornerRadius: 7, style: .continuous)
                    )
                    .contentShape(Rectangle())
                }
                .buttonStyle(.plain)
            }
            .padding(12)

            Divider()

            // Section header: Deze handleiding + Notitie
            HStack {
                Text(store.l10n.t("this_manual", fallback: "DEZE HANDLEIDING").uppercased())
                    .font(.system(size: 10.5, weight: .semibold))
                    .foregroundStyle(.secondary)
                Spacer()
                Button {
                    store.flushPendingTextEdits()
                    let afterId = store.selectedStep?.id ?? ""
                    store.dispatch("add_note_step", payload: ["after_step_id": afterId])
                    store.openEditorForCurrentGuide()
                } label: {
                    Text(store.l10n.t("add_note", fallback: "+ Notitie"))
                        .font(.caption.weight(.semibold))
                        .foregroundStyle(store.appTint)
                        .padding(.horizontal, 6)
                        .padding(.vertical, 2)
                        .contentShape(Rectangle())
                }
                .buttonStyle(.plain)
            }
            .padding(.horizontal, 12)
            .padding(.vertical, 7)

            // Native macOS selection List — full-row hit target, zero dropped clicks!
            List(selection: sidebarSelection) {
                HStack(spacing: 8) {
                    Image(systemName: "doc.plaintext")
                        .font(.subheadline)
                        .foregroundStyle(.secondary)
                        .frame(width: 24)
                    VStack(alignment: .leading, spacing: 1) {
                        Text(store.snapshot.project.title.isEmpty
                             ? store.l10n.t("cover_page", fallback: "Voorblad")
                             : store.snapshot.project.title)
                            .font(.subheadline.weight(.medium))
                            .lineLimit(1)
                        Text("\(store.l10n.t("cover_page", fallback: "Voorblad")) · \(store.snapshot.project.steps.count) \(store.snapshot.project.steps.count == 1 ? store.l10n.t("dia_one", fallback: "dia") : store.l10n.t("dia_many", fallback: "dia's"))")
                            .font(.caption2)
                            .foregroundStyle(.secondary)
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
                            Button(store.l10n.t("duplicate", fallback: "Dupliceren")) {
                                store.dispatch("duplicate_step", payload: ["step_id": step.id], invalidateAllImages: true)
                            }
                            if idx > 0 {
                                Button("Omhoog") {
                                    store.dispatch("reorder_steps", payload: ["from_index": idx, "to_index": idx - 1], invalidateAllImages: true)
                                }
                            }
                            if idx + 1 < store.snapshot.project.steps.count {
                                Button("Omlaag") {
                                    store.dispatch("reorder_steps", payload: ["from_index": idx, "to_index": idx + 1], invalidateAllImages: true)
                                }
                            }
                            Divider()
                            Button(store.l10n.t("delete", fallback: "Verwijderen"), role: .destructive) {
                                store.dispatch("delete_step", payload: ["step_id": step.id], invalidateAllImages: true)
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

            // Bottom utility dock (exact Windows order: Verder opnemen -> Instellingen -> Licht/Donker)
            VStack(spacing: 8) {
                Button {
                    store.startRecording(freshManual: false)
                } label: {
                    HStack(spacing: 6) {
                        Circle().fill(.red).frame(width: 7, height: 7)
                        Text(store.l10n.t("continue_recording", fallback: "Verder opnemen"))
                            .font(.caption.weight(.medium))
                    }
                    .frame(maxWidth: .infinity)
                    .padding(.vertical, 4)
                    .background(.quaternary.opacity(0.3), in: RoundedRectangle(cornerRadius: 8))
                    .overlay(
                        RoundedRectangle(cornerRadius: 8)
                            .strokeBorder(.secondary.opacity(0.35), style: StrokeStyle(lineWidth: 1, dash: [4, 3]))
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
                            .font(.caption.weight(.semibold))
                            .frame(maxWidth: .infinity)
                    }
                    .buttonStyle(.borderedProminent)
                    .tint(store.appTint)
                    .controlSize(.small)
                }

                Button {
                    openSettings()
                } label: {
                    HStack(spacing: 6) {
                        Image(systemName: "gearshape")
                            .font(.subheadline)
                        Text(store.l10n.t("settings", fallback: "Instellingen"))
                            .font(.subheadline)
                        Spacer()
                    }
                    .padding(.horizontal, 6)
                    .padding(.vertical, 4)
                    .contentShape(Rectangle())
                }
                .buttonStyle(.plain)

                // Exact Windows Light / Dark segmented switcher
                Picker("", selection: Binding(
                    get: { store.snapshot.settings.dark_mode },
                    set: { dark in store.dispatch("update_settings", payload: ["dark_mode": dark]) }
                )) {
                    Label(store.l10n.t("light", fallback: "Licht"), systemImage: "sun.max").tag(false)
                    Label(store.l10n.t("dark", fallback: "Donker"), systemImage: "moon").tag(true)
                }
                .pickerStyle(.segmented)
                .labelsHidden()
                .controlSize(.small)
            }
            .padding(10)
        }
    }

    private func sidebarStepRow(step: GSStep, idx: Int) -> some View {
        HStack(spacing: 8) {
            ZStack(alignment: .topLeading) {
                if step.hasScreenshot {
                    AsyncStepImageView(
                        store: store,
                        stepId: step.id,
                        thumb: true,
                        includeBlur: true,
                        revision: store.stepRevision(for: step.id)
                    )
                    .frame(width: 50, height: 32)
                    .clipShape(RoundedRectangle(cornerRadius: 5, style: .continuous))
                    .overlay(
                        RoundedRectangle(cornerRadius: 5, style: .continuous)
                            .strokeBorder(.primary.opacity(0.12), lineWidth: 0.5)
                    )
                } else {
                    RoundedRectangle(cornerRadius: 5, style: .continuous)
                        .fill(.quaternary.opacity(0.6))
                        .frame(width: 50, height: 32)
                        .overlay {
                            Image(systemName: "note.text")
                                .font(.caption)
                                .foregroundStyle(.secondary)
                        }
                }

                Text("\(idx + 1)")
                    .font(.system(size: 9, weight: .bold).monospacedDigit())
                    .foregroundStyle(.white)
                    .padding(.horizontal, 4.5)
                    .padding(.vertical, 1)
                    .background(Color.black.opacity(0.75), in: Capsule())
                    .padding(2)
            }

            VStack(alignment: .leading, spacing: 2) {
                Text(step.title.isEmpty ? "Dia \(idx + 1)" : step.title)
                    .font(.subheadline.weight(.medium))
                    .lineLimit(1)
                Text(stepKindLabel(step.kind))
                    .font(.caption2)
                    .foregroundStyle(.secondary)
                    .lineLimit(1)
            }

            Spacer(minLength: 0)

            if step.flagged_misclick || !step.check_note.isEmpty {
                Image(systemName: "exclamationmark.triangle.fill")
                    .font(.caption2)
                    .foregroundStyle(.orange)
            }
        }
        .padding(.vertical, 2)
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
                Picker("", selection: $store.editorMode) {
                    Text(store.l10n.t("mode_slide", fallback: "Dia")).tag(GSEditorMode.slide)
                    Text(store.l10n.t("mode_document", fallback: "Document")).tag(GSEditorMode.document)
                }
                .pickerStyle(.segmented)
                .frame(width: 174)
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
                        .frame(width: 14, height: 14)

                        Text("\(Int((task.progress * 100).rounded()))%")
                            .font(.caption.weight(.semibold).monospacedDigit())
                    }
                    .padding(.horizontal, 8)
                    .padding(.vertical, 4)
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

                // Explicit title + status dot pill (never collapses to bare mystery icon!)
                Button {
                    aiContextDraft = store.snapshot.project.ai_context
                    showAIPopover.toggle()
                } label: {
                    HStack(spacing: 6) {
                        Circle()
                            .fill(isAIReady ? Color.green : Color.secondary.opacity(0.45))
                            .frame(width: 7, height: 7)
                        Text(store.l10n.t("ai_assistant", fallback: "Schrijfhulp"))
                            .font(.subheadline.weight(.medium))
                        Image(systemName: "chevron.down")
                            .font(.caption2)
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
                    HStack(spacing: 5) {
                        Image(systemName: "square.and.arrow.up")
                            .font(.subheadline.weight(.semibold))
                        Text(store.l10n.t("export", fallback: "Exporteren"))
                            .font(.subheadline.weight(.semibold))
                    }
                    .padding(.horizontal, 6)
                }
                .buttonStyle(.borderedProminent)
                .tint(store.appTint)
            }
        }
    }

    private func activityPopoverView(_ task: GSActiveTask) -> some View {
        VStack(alignment: .leading, spacing: 10) {
            HStack {
                Text("Bezig…").font(.headline)
                Spacer()
                Text("\(Int((task.progress * 100).rounded()))%")
                    .font(.caption.weight(.bold).monospacedDigit())
                    .foregroundStyle(store.appTint)
            }
            ProgressView(value: task.progress, total: 1.0)
                .progressViewStyle(.linear)
                .tint(store.appTint)
            Text(task.message)
                .font(.caption)
                .foregroundStyle(.secondary)
            if task.canCancel {
                HStack {
                    Spacer()
                    Button(store.l10n.t("cancel", fallback: "Annuleren")) {
                        store.cancelActiveTask()
                        showActivityPopover = false
                    }
                    .buttonStyle(.bordered)
                    .controlSize(.small)
                }
            }
        }
        .padding(14)
        .frame(width: 300)
    }

    // MARK: - Schrijfhulp Popover (100% Windows Parity, Zero Jargon!)

    private func aiPopoverContent(isAIReady: Bool, preset: String) -> some View {
        let sizeHint = switch preset {
        case "Qwen05B": "~400 MB"
        case "Qwen3B": "~2,0 GB"
        default: "~1,1 GB"
        }

        return VStack(alignment: .leading, spacing: 10) {
            HStack {
                Text(store.l10n.t("ai_assistant", fallback: "Schrijfhulp"))
                    .font(.headline)
                Spacer()
                Text(isAIReady ? "Klaar op deze Mac" : "Nog niet gedownload")
                    .font(.caption2.weight(.semibold))
                    .foregroundStyle(isAIReady ? .green : .secondary)
                    .padding(.horizontal, 8)
                    .padding(.vertical, 3)
                    .background((isAIReady ? Color.green : Color.secondary).opacity(0.14), in: Capsule())
            }

            // Per-manual steering context (exact match with Windows!)
            VStack(alignment: .leading, spacing: 4) {
                Text(store.l10n.t("ai_ctx_label", fallback: "Context voor deze handleiding (optioneel)"))
                    .font(.caption)
                    .foregroundStyle(.secondary)
                TextField(
                    store.l10n.t("ai_ctx_ph", fallback: "Bijv. doelgroep, onderwerp of waar de nadruk op moet liggen…"),
                    text: $aiContextDraft,
                    axis: .vertical
                )
                .textFieldStyle(.roundedBorder)
                .font(.caption)
                .lineLimit(2...3)
                .onChange(of: aiContextDraft) { _, val in
                    if val != store.snapshot.project.ai_context {
                        store.dispatch("update_project_meta", payload: ["ai_context": val])
                    }
                }
            }

            // Exact same 3 options in exact same order as Windows!
            popoverActionRow(
                icon: "eye",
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
                icon: "pencil.line",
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
                Button(store.l10n.t("ai_settings_link", fallback: "Taalmodel & schrijfstijl…")) {
                    showAIPopover = false
                    store.settingsSection = .ai
                    openSettings()
                }
                .buttonStyle(.plain)
                .font(.caption.weight(.medium))
                .foregroundStyle(store.appTint)
            }
        }
        .padding(14)
        .frame(width: 344)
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
            HStack(alignment: .top, spacing: 10) {
                Image(systemName: icon)
                    .font(.subheadline)
                    .foregroundStyle(accentBadge ? store.appTint : .secondary)
                    .frame(width: 28, height: 28)
                    .background((accentBadge ? store.appTint : Color.secondary).opacity(0.12), in: RoundedRectangle(cornerRadius: 7))

                VStack(alignment: .leading, spacing: 3) {
                    HStack {
                        Text(title).font(.subheadline.weight(.semibold))
                        Spacer(minLength: 4)
                        Text(badge)
                            .font(.caption2.weight(.medium))
                            .foregroundStyle(accentBadge ? store.appTint : .secondary)
                            .padding(.horizontal, 6)
                            .padding(.vertical, 2)
                            .background((accentBadge ? store.appTint : Color.secondary).opacity(0.12), in: Capsule())
                    }
                    Text(desc)
                        .font(.caption)
                        .foregroundStyle(.secondary)
                        .multilineTextAlignment(.leading)
                        .fixedSize(horizontal: false, vertical: true)
                }
            }
            .padding(9)
            .frame(maxWidth: .infinity, alignment: .leading)
            .background(.quaternary.opacity(0.4), in: RoundedRectangle(cornerRadius: 9, style: .continuous))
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
                    .font(.system(size: 40))
                    .foregroundStyle(store.appTint)
                Text(store.l10n.t("drop_title", fallback: "Laat los om te openen in GuideSlide"))
                    .font(.title3.weight(.bold))
                Text(store.l10n.t("drop_sub", fallback: "Ondersteunt .guideslide-handleidingen, .gsconfig-instellingen en afbeeldingen (.png / .jpg)"))
                    .font(.subheadline)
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
        HStack(spacing: 10) {
            Image(systemName: toast.kind == "error" ? "exclamationmark.triangle.fill" : "checkmark.circle.fill")
                .foregroundStyle(toast.kind == "error" ? .red : .green)
            VStack(alignment: .leading, spacing: 2) {
                Text(toast.title).font(.caption.weight(.bold))
                Text(toast.message).font(.caption).foregroundStyle(.secondary)
            }
            Button {
                store.toast = nil
            } label: {
                Image(systemName: "xmark")
                    .font(.caption2)
                    .padding(4)
                    .contentShape(Rectangle())
            }
            .buttonStyle(.plain)
        }
        .padding(.horizontal, 14)
        .padding(.vertical, 10)
        .frame(maxWidth: 380, alignment: .leading)
        .background(.regularMaterial, in: RoundedRectangle(cornerRadius: 12, style: .continuous))
        .overlay(RoundedRectangle(cornerRadius: 12, style: .continuous).strokeBorder(.primary.opacity(0.1)))
        .shadow(color: .black.opacity(0.12), radius: 10, y: 4)
    }

    private var emptyManualView: some View {
        VStack(spacing: 16) {
            Image(systemName: "sparkles.rectangle.stack")
                .font(.system(size: 46))
                .foregroundStyle(store.appTint)
            Text(store.l10n.t("start_new_manual", fallback: "Begin een nieuwe handleiding"))
                .font(.title.weight(.bold))
            Text(store.l10n.t("empty_desc", fallback: "Klik op Start opname en doorloop rustig je stappen. GuideSlide legt elke klik en invoer automatisch vast als een kant-en-klare handleiding."))
                .multilineTextAlignment(.center)
                .foregroundStyle(.secondary)
                .frame(maxWidth: 460)
            HStack(spacing: 12) {
                Button {
                    store.startRecording(freshManual: false)
                } label: {
                    Label(store.l10n.t("start_recording", fallback: "Start opname"), systemImage: "record.circle")
                }
                .buttonStyle(.borderedProminent)
                .tint(store.appTint)
                .controlSize(.large)

                Button {
                    store.dispatch("load_demo_guide", invalidateAllImages: true)
                    store.openEditorForCurrentGuide()
                } label: {
                    Label(store.l10n.t("view_example", fallback: "Voorbeeld bekijken"), systemImage: "doc.richtext")
                }
                .buttonStyle(.bordered)
                .controlSize(.large)

                Button {
                    store.pickManualImport()
                } label: {
                    Label(store.l10n.t("import_manual", fallback: "Handleiding importeren…"), systemImage: "square.and.arrow.down")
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
            // Band 1: Compact Step Header Strip (28pt)
            HStack(spacing: 8) {
                Text("\(store.l10n.t("dia_badge", fallback: "DIA").uppercased()) \(index + 1)")
                    .font(.caption.weight(.bold).monospacedDigit())
                    .foregroundStyle(.white)
                    .padding(.horizontal, 10)
                    .padding(.vertical, 4)
                    .background(store.snapshot.settings.branding.swiftUIColor, in: Capsule())

                Picker("", selection: Binding(
                    get: { step.kind },
                    set: { k in
                        flushNow()
                        store.dispatch("update_step", payload: ["step_id": step.id, "kind": k])
                    }
                )) {
                    Text(store.l10n.t("kind_click", fallback: "Klik")).tag("LeftClick")
                    Text(store.l10n.t("kind_right_click", fallback: "Rechtsklik")).tag("RightClick")
                    Text(store.l10n.t("kind_double_click", fallback: "Dubbelklik")).tag("DoubleClick")
                    Text(store.l10n.t("kind_type", fallback: "Typen")).tag("TypeText")
                    Text(store.l10n.t("kind_shortcut", fallback: "Sneltoets")).tag("Shortcut")
                    Text(store.l10n.t("kind_note", fallback: "Notitie")).tag("ManualNote")
                }
                .labelsHidden()
                .controlSize(.small)
                .frame(width: 118)

                if !step.ui_info.app_name.isEmpty {
                    Text("in \(step.ui_info.app_name)")
                        .font(.caption)
                        .foregroundStyle(.secondary)
                        .lineLimit(1)
                }

                Spacer()

                HStack(spacing: 4) {
                    Button {
                        flushNow()
                        if index > 0 {
                            store.dispatch("reorder_steps", payload: ["from_index": index, "to_index": index - 1], invalidateAllImages: true)
                        }
                    } label: { Image(systemName: "chevron.up") }
                    .buttonStyle(.bordered)
                    .controlSize(.small)
                    .disabled(index == 0)
                    .help("Dia naar boven verplaatsen")

                    Button {
                        flushNow()
                        if index + 1 < store.snapshot.project.steps.count {
                            store.dispatch("reorder_steps", payload: ["from_index": index, "to_index": index + 1], invalidateAllImages: true)
                        }
                    } label: { Image(systemName: "chevron.down") }
                    .buttonStyle(.bordered)
                    .controlSize(.small)
                    .disabled(index + 1 >= store.snapshot.project.steps.count)
                    .help("Dia naar beneden verplaatsen")

                    Button {
                        flushNow()
                        store.dispatch("duplicate_step", payload: ["step_id": step.id], invalidateAllImages: true)
                    } label: { Image(systemName: "plus.square.on.square") }
                    .buttonStyle(.bordered)
                    .controlSize(.small)
                    .help("Dia dupliceren")

                    Button(role: .destructive) {
                        flushNow()
                        store.dispatch("delete_step", payload: ["step_id": step.id], invalidateAllImages: true)
                    } label: { Image(systemName: "trash") }
                    .buttonStyle(.bordered)
                    .controlSize(.small)
                    .help("Dia verwijderen")
                }
            }

            // Band 2: Optional Photo-Check / Privacy Callout (shows for warnings AND privacy tips!)
            if !step.check_note.isEmpty || step.flagged_misclick {
                HStack(spacing: 8) {
                    Image(systemName: "exclamationmark.triangle.fill")
                        .font(.caption)
                        .foregroundStyle(.orange)
                    Text(step.check_note.isEmpty ? "Controleer deze dia even op juistheid." : step.check_note)
                        .font(.caption)
                        .lineLimit(2)
                    Spacer()
                    Button(store.l10n.t("ignore", fallback: "Negeer")) {
                        store.dispatch("dismiss_step_warning", payload: ["step_id": step.id])
                    }
                    .buttonStyle(.bordered)
                    .controlSize(.mini)
                }
                .padding(.horizontal, 10)
                .padding(.vertical, 6)
                .background(.orange.opacity(0.12), in: RoundedRectangle(cornerRadius: 8))
            }

            // Band 3: Compact Editorial Title + Description (debounced save, zero lag!)
            VStack(alignment: .leading, spacing: 3) {
                TextField(store.l10n.t("slide_title_ph", fallback: "Titel van deze dia…"), text: $title)
                    .textFieldStyle(.plain)
                    .font(.title3.weight(.bold))
                    .onChange(of: title) { _, _ in scheduleSave() }

                TextField(store.l10n.t("slide_desc_ph", fallback: "Voeg een korte uitleg toe voor de lezer…"), text: $desc, axis: .vertical)
                    .textFieldStyle(.plain)
                    .font(.callout)
                    .foregroundStyle(.secondary)
                    .lineLimit(1...2)
                    .onChange(of: desc) { _, _ in scheduleSave() }
            }

            // Band 4: Flexible Hero Interactive Canvas + Single Unified Media Dock (layoutPriority 1!)
            StepCanvasView(store: store, step: step, stepNumber: index + 1)
                .frame(maxWidth: .infinity, maxHeight: .infinity)
                .layoutPriority(1)

            // Band 5: Compact Tip Callout (30pt)
            HStack(spacing: 8) {
                Image(systemName: "lightbulb.fill")
                    .font(.caption)
                    .foregroundStyle(tip.isEmpty ? Color.secondary.opacity(0.55) : Color.orange)
                TextField(store.l10n.t("slide_tip_ph", fallback: "Tip of aandachtspunt toevoegen (optioneel)…"), text: $tip)
                    .textFieldStyle(.plain)
                    .font(.caption)
                    .onChange(of: tip) { _, _ in scheduleSave() }
            }
            .padding(.horizontal, 10)
            .padding(.vertical, 6)
            .background(.quaternary.opacity(0.35), in: RoundedRectangle(cornerRadius: 8, style: .continuous))

            // Band 6: Pinned Bottom Stepper Footer (28pt — ALWAYS visible, NEVER scrolls away!)
            HStack {
                Button {
                    flushNow()
                    store.selectStepRelative(-1)
                } label: {
                    Label(store.l10n.t("prev", fallback: "Vorige"), systemImage: "chevron.left")
                        .font(.caption.weight(.medium))
                }
                .buttonStyle(.bordered)
                .controlSize(.small)
                .disabled(index == 0)
                .help("Vorige dia (⌘[)")

                Spacer()

                Text("\(index + 1) / \(store.snapshot.project.steps.count)")
                    .font(.caption.weight(.medium).monospacedDigit())
                    .foregroundStyle(.secondary)

                Spacer()

                Button {
                    flushNow()
                    store.selectStepRelative(1)
                } label: {
                    HStack(spacing: 4) {
                        Text(store.l10n.t("next", fallback: "Volgende"))
                            .font(.caption.weight(.medium))
                        Image(systemName: "chevron.right")
                            .font(.caption2)
                    }
                }
                .buttonStyle(.bordered)
                .controlSize(.small)
                .disabled(index + 1 >= store.snapshot.project.steps.count)
                .help("Volgende dia (⌘])")
            }
        }
        .padding(.horizontal, 22)
        .padding(.vertical, 12)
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
        ScrollView {
            VStack(alignment: .leading, spacing: 14) {
                Text(store.l10n.t("cover_page", fallback: "Voorblad").uppercased())
                    .font(.caption.weight(.bold))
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

                Text("Inleiding")
                    .font(.caption.weight(.semibold))
                    .foregroundStyle(.secondary)
                TextEditor(text: $intro)
                    .font(.body)
                    .frame(minHeight: 110)
                    .padding(6)
                    .background(Color(nsColor: .textBackgroundColor), in: RoundedRectangle(cornerRadius: 8))
                    .overlay(RoundedRectangle(cornerRadius: 8).strokeBorder(.primary.opacity(0.1)))
                    .onChange(of: intro) { _, _ in scheduleSave() }

                Text(store.l10n.t("ai_ctx_label", fallback: "Context voor deze handleiding (optioneel)"))
                    .font(.caption.weight(.semibold))
                    .foregroundStyle(.secondary)
                TextField(store.l10n.t("ai_ctx_ph", fallback: "Bijv. doelgroep, onderwerp of waar de nadruk op moet liggen…"), text: $aiCtx)
                    .textFieldStyle(.roundedBorder)
                    .onChange(of: aiCtx) { _, _ in scheduleSave() }

                if let first = store.snapshot.project.steps.first {
                    Button {
                        flushNow()
                        store.selectStep(first.id)
                    } label: {
                        Text(store.l10n.t("to_slide_1", fallback: "Naar dia 1 →"))
                    }
                    .buttonStyle(.borderedProminent)
                    .tint(store.appTint)
                    .padding(.top, 8)
                }
            }
            .padding(28)
            .frame(maxWidth: 760)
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
                    HStack {
                        RoundedRectangle(cornerRadius: 2)
                            .fill(store.snapshot.settings.branding.swiftUIColor)
                            .frame(width: 4, height: 26)
                        Text(store.snapshot.project.title)
                            .font(.title.weight(.bold))
                        Spacer()
                        Button("Voorblad bewerken") {
                            store.selectCover()
                        }
                        .buttonStyle(.bordered)
                        .controlSize(.small)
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
                .padding(18)
                .frame(maxWidth: .infinity, alignment: .leading)
                .background(Color(nsColor: .controlBackgroundColor), in: RoundedRectangle(cornerRadius: 14))

                ForEach(Array(store.snapshot.project.steps.enumerated()), id: \.element.id) { idx, step in
                    VStack(alignment: .leading, spacing: 10) {
                        HStack {
                            Text("Dia \(idx + 1)")
                                .font(.caption.weight(.bold))
                                .foregroundStyle(.white)
                                .padding(.horizontal, 8)
                                .padding(.vertical, 3)
                                .background(store.snapshot.settings.branding.swiftUIColor, in: Capsule())
                            Text(step.title)
                                .font(.headline)
                            Spacer()
                            Button("Bewerken") {
                                store.selectStep(step.id)
                            }
                            .buttonStyle(.bordered)
                            .controlSize(.small)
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
                            Label(step.tip, systemImage: "lightbulb.fill")
                                .font(.subheadline)
                                .padding(8)
                                .background(.orange.opacity(0.1), in: RoundedRectangle(cornerRadius: 8))
                        }
                    }
                    .padding(16)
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

// MARK: - Calm Apple-HIG Permission Onboarding Sheet (Zero Jargon + Live Polling!)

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
                    .font(.system(size: 32))
                    .foregroundStyle(store.appTint)
                VStack(alignment: .leading, spacing: 2) {
                    Text("Klaarzetten voor opnemen")
                        .font(.title3.weight(.bold))
                    Text("Alles blijft veilig op je eigen Mac — er wordt niets verstuurd.")
                        .font(.caption)
                        .foregroundStyle(.secondary)
                }
            }

            VStack(spacing: 10) {
                permissionCard(
                    title: "Schermopname",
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
                    desc: "Herken automatisch op welke knop of veld je klikt voor duidelijke uitleg.",
                    granted: hasAccess
                ) {
                    if let u = URL(string: "x-apple.systempreferences:com.apple.preference.security?Privacy_Accessibility") {
                        NSWorkspace.shared.open(u)
                    }
                }
            }

            Text("Staat het vinkje al aan na een update? Zet de schakelaar kort uit en weer aan, of start GuideSlide opnieuw.")
                .font(.caption)
                .foregroundStyle(.secondary)

            HStack {
                Button(store.l10n.t("cancel", fallback: "Annuleren")) {
                    dismiss()
                }
                .keyboardShortcut(.cancelAction)

                Spacer()

                Button(store.l10n.t("start_recording", fallback: "Start opname")) {
                    let fresh = store.pendingRecordFreshManual
                    dismiss()
                    store.startRecording(freshManual: fresh)
                }
                .buttonStyle(.borderedProminent)
                .tint(store.appTint)
                .disabled(!(hasScreen && hasAccess))
            }
        }
        .padding(22)
        .frame(width: 490)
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

    private func permissionCard(title: String, desc: String, granted: Bool, action: @escaping () -> Void) -> some View {
        HStack(spacing: 12) {
            Image(systemName: granted ? "checkmark.circle.fill" : "circle.dashed")
                .font(.title3)
                .foregroundStyle(granted ? .green : .orange)
            VStack(alignment: .leading, spacing: 2) {
                Text(title).font(.subheadline.weight(.semibold))
                Text(desc).font(.caption).foregroundStyle(.secondary)
            }
            Spacer()
            if granted {
                Text("Toegestaan")
                    .font(.caption.weight(.semibold))
                    .foregroundStyle(.green)
            } else {
                Button("Open instellingen", action: action)
                    .buttonStyle(.bordered)
                    .controlSize(.small)
            }
        }
        .padding(12)
        .background(Color(nsColor: .controlBackgroundColor), in: RoundedRectangle(cornerRadius: 10))
        .overlay(RoundedRectangle(cornerRadius: 10).strokeBorder(.primary.opacity(0.08)))
    }
}
