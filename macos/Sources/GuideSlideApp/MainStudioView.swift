import AppKit
import SwiftUI
import UniformTypeIdentifiers

struct MainStudioView: View {
    @Bindable var store: GuideSlideStore
    @State private var showAIPopover: Bool = false
    @State private var isDropTargeted: Bool = false
    @State private var titleDraft: String = ""

    var body: some View {
        ZStack {
            NavigationSplitView {
                sidebarView
                    .navigationSplitViewColumnWidth(min: 230, ideal: 265, max: 320)
            } detail: {
                VStack(spacing: 0) {
                    if let banner = store.progressBanner {
                        progressBar(banner)
                    }

                    if store.screen == .library {
                        LibraryView(store: store)
                    } else if store.showCoverEditor {
                        CoverEditorView(store: store)
                    } else if store.editorMode == .document {
                        DocumentOverviewView(store: store)
                    } else if let step = store.selectedStep, let idx = store.selectedStepIndex {
                        StepDetailView(store: store, step: step, index: idx)
                    } else {
                        emptyManualView
                    }
                }
            }
            .toolbar {
                studioToolbar
            }

            // Native Drag & Drop Overlay (.guideslide, .gsconfig, images)
            if isDropTargeted {
                ZStack {
                    Color.accentColor.opacity(0.14).ignoresSafeArea()
                    VStack(spacing: 12) {
                        Image(systemName: "arrow.down.doc.fill")
                            .font(.system(size: 42))
                            .foregroundStyle(Color.accentColor)
                        Text("Laat los om te openen of toe te voegen")
                            .font(.title3.weight(.bold))
                        Text("Ondersteunt .guideslide handleidingen, .gsconfig sjablonen en afbeeldingen")
                            .font(.subheadline)
                            .foregroundStyle(.secondary)
                    }
                    .padding(32)
                    .background(.regularMaterial, in: RoundedRectangle(cornerRadius: 20, style: .continuous))
                    .overlay(RoundedRectangle(cornerRadius: 20).strokeBorder(Color.accentColor, style: StrokeStyle(lineWidth: 2, dash: [8, 5])))
                }
                .allowsHitTesting(false)
            }

            // Floating Toast
            if let toast = store.toast {
                VStack {
                    Spacer()
                    HStack(spacing: 10) {
                        Image(systemName: toast.kind == "error" ? "exclamationmark.triangle.fill" : "checkmark.circle.fill")
                            .foregroundStyle(toast.kind == "error" ? .red : .green)
                        VStack(alignment: .leading, spacing: 2) {
                            Text(toast.title).font(.caption.weight(.bold))
                            Text(toast.message).font(.caption).foregroundStyle(.secondary)
                        }
                        Spacer(minLength: 8)
                        Button {
                            store.toast = nil
                        } label: {
                            Image(systemName: "xmark")
                                .font(.caption2)
                        }
                        .buttonStyle(.plain)
                    }
                    .padding(.horizontal, 14)
                    .padding(.vertical, 10)
                    .frame(maxWidth: 420)
                    .background(.regularMaterial, in: RoundedRectangle(cornerRadius: 12, style: .continuous))
                    .overlay(RoundedRectangle(cornerRadius: 12).strokeBorder(.primary.opacity(0.1)))
                    .shadow(color: .black.opacity(0.14), radius: 12, y: 4)
                    .padding(.bottom, 18)
                }
                .transition(.move(edge: .bottom).combined(with: .opacity))
            }
        }
        .onDrop(of: [.fileURL], isTargeted: $isDropTargeted) { providers in
            handleFileDrop(providers: providers)
        }
        .sheet(isPresented: $store.showExportSheet) {
            ExportSheetView(store: store)
        }
        .sheet(isPresented: $store.showSettingsSheet) {
            SettingsView(store: store)
        }
        .alert("macOS-machtigingen nodig voor opnemen", isPresented: $store.showPermissionAlert) {
            Button("Schermopname openen") {
                MacRecorderService.requestScreenRecordingPermission()
                if let u = URL(string: "x-apple.systempreferences:com.apple.preference.security?Privacy_ScreenCapture") {
                    NSWorkspace.shared.open(u)
                }
            }
            Button("Toegankelijkheid openen") {
                MacRecorderService.requestAccessibilityPermission()
                if let u = URL(string: "x-apple.systempreferences:com.apple.preference.security?Privacy_Accessibility") {
                    NSWorkspace.shared.open(u)
                }
            }
            Button("Annuleren", role: .cancel) {}
        } message: {
            Text("Geef GuideSlide toestemming onder Systeeminstellingen → Privacy en beveiliging voor zowel Schermopname als Toegankelijkheid, en start daarna de opname opnieuw.")
        }
        .onAppear { titleDraft = store.snapshot.project.title }
        .onChange(of: store.snapshot.project.title) { _, next in titleDraft = next }
    }

    // MARK: - Sidebar

    private var sidebarView: some View {
        VStack(spacing: 0) {
            VStack(spacing: 8) {
                Button {
                    store.startRecording(freshManual: true)
                } label: {
                    Label(store.l10n.t("new_recording", fallback: "Nieuwe opname"), systemImage: "record.circle")
                        .frame(maxWidth: .infinity)
                }
                .buttonStyle(.borderedProminent)
                .tint(store.snapshot.settings.branding.swiftUIColor)
                .controlSize(.large)

                Button {
                    store.screen = .library
                } label: {
                    HStack {
                        Label(store.l10n.t("library", fallback: "Bibliotheek"), systemImage: "books.vertical")
                        Spacer()
                        Text("\(store.snapshot.library.count)")
                            .font(.caption)
                            .foregroundStyle(.secondary)
                    }
                    .padding(.horizontal, 8)
                    .padding(.vertical, 5)
                    .background(store.screen == .library ? Color.accentColor.opacity(0.14) : Color.clear, in: RoundedRectangle(cornerRadius: 7))
                }
                .buttonStyle(.plain)
            }
            .padding(12)

            Divider()

            // Active manual outline
            HStack {
                Text(store.l10n.t("this_manual", fallback: "Deze handleiding"))
                    .font(.caption.weight(.semibold))
                    .foregroundStyle(.secondary)
                Spacer()
                Button {
                    store.dispatch("add_note_step", payload: ["after_step_id": store.selectedStep?.id ?? ""])
                    store.screen = .editor
                    store.showCoverEditor = false
                } label: {
                    Text(store.l10n.t("add_note", fallback: "+ Notitie"))
                        .font(.caption.weight(.medium))
                }
                .buttonStyle(.plain)
                .foregroundStyle(Color.accentColor)
            }
            .padding(.horizontal, 12)
            .padding(.vertical, 8)

            List {
                Button {
                    store.screen = .editor
                    store.showCoverEditor = true
                } label: {
                    Label(store.l10n.t("cover_page", fallback: "Voorblad"), systemImage: "doc.plaintext")
                        .font(.subheadline.weight(store.showCoverEditor && store.screen == .editor ? .semibold : .regular))
                }
                .buttonStyle(.plain)
                .listRowBackground(
                    store.showCoverEditor && store.screen == .editor
                        ? Color.accentColor.opacity(0.14)
                        : Color.clear
                )

                ForEach(Array(store.snapshot.project.steps.enumerated()), id: \.element.id) { idx, step in
                    let isSel = store.screen == .editor && !store.showCoverEditor && store.selectedStep?.id == step.id
                    Button {
                        store.screen = .editor
                        store.selectStep(step.id)
                    } label: {
                        HStack(spacing: 8) {
                            Text("\(idx + 1)")
                                .font(.caption2.weight(.bold))
                                .foregroundStyle(.white)
                                .frame(width: 20, height: 20)
                                .background(isSel ? store.snapshot.settings.branding.swiftUIColor : Color.secondary.opacity(0.55), in: Circle())
                            VStack(alignment: .leading, spacing: 2) {
                                Text(step.title.isEmpty ? "Dia \(idx + 1)" : step.title)
                                    .font(.subheadline.weight(isSel ? .semibold : .regular))
                                    .lineLimit(1)
                                Text(stepKindLabel(step.kind))
                                    .font(.caption2)
                                    .foregroundStyle(.secondary)
                            }
                            Spacer(minLength: 0)
                            if step.flagged_misclick {
                                Image(systemName: "exclamationmark.triangle.fill")
                                    .font(.caption2)
                                    .foregroundStyle(.orange)
                            }
                        }
                        .padding(.vertical, 2)
                    }
                    .buttonStyle(.plain)
                    .listRowBackground(isSel ? Color.accentColor.opacity(0.14) : Color.clear)
                }
                .onMove { from, to in
                    guard let src = from.first else { return }
                    let dst = to > src ? to - 1 : to
                    store.dispatch("reorder_steps", payload: ["from_index": src, "to_index": dst])
                }
            }
            .listStyle(.sidebar)

            Divider()

            VStack(spacing: 6) {
                Button {
                    store.startRecording(freshManual: false)
                } label: {
                    Label(store.l10n.t("continue_recording", fallback: "Verder opnemen"), systemImage: "plus.circle")
                        .frame(maxWidth: .infinity, alignment: .leading)
                }
                .buttonStyle(.bordered)
                .controlSize(.small)

                HStack {
                    Button {
                        store.showSettingsSheet = true
                    } label: {
                        Label(store.l10n.t("settings", fallback: "Instellingen"), systemImage: "gearshape")
                    }
                    .buttonStyle(.plain)
                    .font(.caption)

                    Spacer()

                    Button {
                        store.dispatch("update_settings", payload: ["dark_mode": !store.snapshot.settings.dark_mode])
                    } label: {
                        Image(systemName: store.snapshot.settings.dark_mode ? "sun.max.fill" : "moon.fill")
                    }
                    .buttonStyle(.plain)
                    .help(store.snapshot.settings.dark_mode ? "Licht" : "Donker")
                }

                if let u = store.updateInfo, u.update_available {
                    Button {
                        store.settingsTab = 3
                        store.showSettingsSheet = true
                    } label: {
                        Label("Update v\(u.latest_version) beschikbaar", systemImage: "arrow.down.circle.fill")
                            .font(.caption.weight(.semibold))
                            .frame(maxWidth: .infinity)
                    }
                    .buttonStyle(.borderedProminent)
                    .tint(.blue)
                    .controlSize(.small)
                }
            }
            .padding(10)
        }
    }

    // MARK: - Toolbar

    @ToolbarContentBuilder
    private var studioToolbar: some ToolbarContent {
        ToolbarItem(placement: .navigation) {
            if store.screen == .editor {
                TextField(store.l10n.t("untitled_manual", fallback: "Titel van handleiding…"), text: $titleDraft)
                    .textFieldStyle(.plain)
                    .font(.headline)
                    .frame(minWidth: 180, maxWidth: 280)
                    .onSubmit {
                        store.dispatch("update_project_meta", payload: ["title": titleDraft])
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
                .frame(width: 170)
            }
        }

        ToolbarItemGroup(placement: .primaryAction) {
            if store.screen == .editor {
                Button {
                    showAIPopover.toggle()
                } label: {
                    Label(store.l10n.t("ai_assistant", fallback: "Schrijfhulp"), systemImage: "sparkles")
                }
                .popover(isPresented: $showAIPopover, arrowEdge: .bottom) {
                    aiPopoverContent
                }

                Button {
                    store.showExportSheet = true
                } label: {
                    Label(store.l10n.t("export", fallback: "Exporteren"), systemImage: "square.and.arrow.up")
                }
                .buttonStyle(.borderedProminent)
                .tint(store.snapshot.settings.branding.swiftUIColor)
            }
        }
    }

    private var aiPopoverContent: some View {
        VStack(alignment: .leading, spacing: 10) {
            HStack {
                Text(store.l10n.t("ai_assistant", fallback: "Lokale Schrijfhulp"))
                    .font(.headline)
                Spacer()
                Text(store.snapshot.ai_backend)
                    .font(.caption2.weight(.semibold))
                    .padding(.horizontal, 6)
                    .padding(.vertical, 2)
                    .background(.purple.opacity(0.14), in: Capsule())
            }

            Button {
                showAIPopover = false
                store.runAIPolish(singleStepId: nil, offlineOnly: false)
            } label: {
                VStack(alignment: .leading, spacing: 2) {
                    Text("Alle dia's herschrijven").font(.subheadline.weight(.semibold))
                    Text("Gebruikt Apple Vision OCR + lokale Qwen 2.5 AI op je Mac.").font(.caption).foregroundStyle(.secondary)
                }
                .frame(maxWidth: .infinity, alignment: .leading)
                .padding(8)
                .background(.quaternary.opacity(0.45), in: RoundedRectangle(cornerRadius: 8))
            }
            .buttonStyle(.plain)

            if let cur = store.selectedStep {
                Button {
                    showAIPopover = false
                    store.runAIPolish(singleStepId: cur.id, offlineOnly: false)
                } label: {
                    VStack(alignment: .leading, spacing: 2) {
                        Text("Alleen deze dia herschrijven").font(.subheadline.weight(.semibold))
                        Text("Snel (~2-4 sec) alleen de huidige dia verbeteren.").font(.caption).foregroundStyle(.secondary)
                    }
                    .frame(maxWidth: .infinity, alignment: .leading)
                    .padding(8)
                    .background(.quaternary.opacity(0.45), in: RoundedRectangle(cornerRadius: 8))
                }
                .buttonStyle(.plain)
            }

            Button {
                showAIPopover = false
                store.runAIPolish(singleStepId: nil, offlineOnly: true)
            } label: {
                VStack(alignment: .leading, spacing: 2) {
                    Text("Alleen foto's controleren (direct)").font(.subheadline.weight(.semibold))
                    Text("Directe Apple Vision controle op knopnamen en privacy (IBAN/e-mail).").font(.caption).foregroundStyle(.secondary)
                }
                .frame(maxWidth: .infinity, alignment: .leading)
                .padding(8)
                .background(.quaternary.opacity(0.45), in: RoundedRectangle(cornerRadius: 8))
            }
            .buttonStyle(.plain)

            Divider()

            Button("Schrijfhulp-instellingen…") {
                showAIPopover = false
                store.settingsTab = 1
                store.showSettingsSheet = true
            }
            .buttonStyle(.plain)
            .font(.caption)
            .foregroundStyle(Color.accentColor)
        }
        .padding(14)
        .frame(width: 320)
    }

    // MARK: - Progress Bar & Empty State

    private func progressBar(_ b: GSProgressBanner) -> some View {
        HStack(spacing: 12) {
            ProgressView(value: b.progress, total: 1.0)
                .progressViewStyle(.linear)
                .frame(maxWidth: 240)
            Text(b.message)
                .font(.caption.weight(.medium))
                .lineLimit(1)
            Spacer()
            if b.canCancel {
                Button("Annuleren") {
                    store.cancelActiveTask()
                }
                .buttonStyle(.bordered)
                .controlSize(.small)
            }
        }
        .padding(.horizontal, 16)
        .padding(.vertical, 8)
        .background(.bar)
    }

    private var emptyManualView: some View {
        VStack(spacing: 16) {
            Image(systemName: "sparkles.rectangle.stack")
                .font(.system(size: 46))
                .foregroundStyle(store.snapshot.settings.branding.swiftUIColor)
            Text(store.l10n.t("start_new_manual", fallback: "Begin een nieuwe handleiding"))
                .font(.title.weight(.bold))
            Text("Klik op Start opname en doorloop rustig je stappen op macOS. GuideSlide legt elke klik en invoer automatisch vast als een kant-en-klare handleiding.")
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
                .controlSize(.large)

                Button {
                    store.dispatch("load_demo_guide", refreshImages: true)
                } label: {
                    Label(store.l10n.t("view_example", fallback: "Voorbeeld bekijken"), systemImage: "doc.richtext")
                }
                .buttonStyle(.bordered)
                .controlSize(.large)

                Button {
                    store.pickManualImport()
                } label: {
                    Label(".guideslide openen…", systemImage: "square.and.arrow.down")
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
            if prov.hasItemConformingToTypeIdentifier(UTType.fileURL.identifier) {
                matched = true
                prov.loadItem(forTypeIdentifier: UTType.fileURL.identifier, options: nil) { item, _ in
                    guard let data = item as? Data,
                          let url = URL(dataRepresentation: data, relativeTo: nil) else { return }
                    Task { @MainActor in
                        store.openExternalURLs([url])
                    }
                }
            }
        }
        return matched
    }
}

// MARK: - Step Detail View (Dia Mode)

private struct StepDetailView: View {
    @Bindable var store: GuideSlideStore
    let step: GSStep
    let index: Int

    @State private var title: String = ""
    @State private var desc: String = ""
    @State private var tip: String = ""

    var body: some View {
        ScrollView {
            VStack(alignment: .leading, spacing: 14) {
                // Header strip
                HStack(spacing: 10) {
                    Text("DIA \(index + 1)")
                        .font(.caption.weight(.bold))
                        .foregroundStyle(.white)
                        .padding(.horizontal, 10)
                        .padding(.vertical, 4)
                        .background(store.snapshot.settings.branding.swiftUIColor, in: Capsule())

                    Picker("", selection: Binding(
                        get: { step.kind },
                        set: { store.dispatch("update_step", payload: ["step_id": step.id, "kind": $0]) }
                    )) {
                        Text(store.l10n.t("kind_click", fallback: "Klik")).tag("LeftClick")
                        Text(store.l10n.t("kind_right_click", fallback: "Rechtsklik")).tag("RightClick")
                        Text(store.l10n.t("kind_double_click", fallback: "Dubbelklik")).tag("DoubleClick")
                        Text(store.l10n.t("kind_type", fallback: "Typen")).tag("TypeText")
                        Text(store.l10n.t("kind_shortcut", fallback: "Sneltoets")).tag("Shortcut")
                        Text(store.l10n.t("kind_note", fallback: "Notitie")).tag("ManualNote")
                    }
                    .labelsHidden()
                    .frame(width: 130)

                    if !step.ui_info.app_name.isEmpty {
                        Text("in \(step.ui_info.app_name)")
                            .font(.caption)
                            .foregroundStyle(.secondary)
                    }

                    Spacer()

                    Button {
                        if index > 0 { store.dispatch("reorder_steps", payload: ["from_index": index, "to_index": index - 1]) }
                    } label: { Image(systemName: "chevron.up") }
                    .buttonStyle(.bordered)
                    .controlSize(.small)
                    .disabled(index == 0)

                    Button {
                        if index + 1 < store.snapshot.project.steps.count {
                            store.dispatch("reorder_steps", payload: ["from_index": index, "to_index": index + 1])
                        }
                    } label: { Image(systemName: "chevron.down") }
                    .buttonStyle(.bordered)
                    .controlSize(.small)
                    .disabled(index + 1 >= store.snapshot.project.steps.count)

                    Button {
                        store.dispatch("duplicate_step", payload: ["step_id": step.id], refreshImages: true)
                    } label: { Image(systemName: "plus.square.on.square") }
                    .buttonStyle(.bordered)
                    .controlSize(.small)

                    Button(role: .destructive) {
                        store.dispatch("delete_step", payload: ["step_id": step.id], refreshImages: true)
                    } label: { Image(systemName: "trash") }
                    .buttonStyle(.bordered)
                    .controlSize(.small)
                }

                // Optional photo-check warning callout
                if step.flagged_misclick && !step.check_note.isEmpty {
                    HStack(spacing: 10) {
                        Image(systemName: "exclamationmark.triangle.fill")
                            .foregroundStyle(.orange)
                        VStack(alignment: .leading, spacing: 2) {
                            Text(store.l10n.t("photo_check", fallback: "Foto-controle"))
                                .font(.caption.weight(.bold))
                            Text(step.check_note).font(.caption)
                        }
                        Spacer()
                        Button(store.l10n.t("ignore", fallback: "Negeer")) {
                            store.dispatch("dismiss_step_warning", payload: ["step_id": step.id])
                        }
                        .buttonStyle(.bordered)
                        .controlSize(.small)
                    }
                    .padding(10)
                    .background(.orange.opacity(0.12), in: RoundedRectangle(cornerRadius: 10))
                }

                // Editable Title & Description
                TextField(store.l10n.t("slide_title_ph", fallback: "Titel van deze dia…"), text: $title)
                    .textFieldStyle(.plain)
                    .font(.title2.weight(.bold))
                    .onChange(of: title) { _, v in
                        if v != step.title {
                            store.dispatch("update_step", payload: ["step_id": step.id, "title": v])
                        }
                    }

                TextField(store.l10n.t("slide_desc_ph", fallback: "Voeg een korte uitleg toe voor de lezer…"), text: $desc, axis: .vertical)
                    .textFieldStyle(.plain)
                    .font(.body)
                    .lineLimit(2...6)
                    .onChange(of: desc) { _, v in
                        if v != step.description {
                            store.dispatch("update_step", payload: ["step_id": step.id, "description": v])
                        }
                    }

                // Interactive Canvas
                StepCanvasView(store: store, step: step, stepNumber: index + 1)

                // Optional Tip field
                HStack(spacing: 8) {
                    Image(systemName: "lightbulb.fill")
                        .foregroundStyle(.yellow)
                    TextField(store.l10n.t("slide_tip_ph", fallback: "Tip of aandachtspunt toevoegen (optioneel)…"), text: $tip)
                        .textFieldStyle(.plain)
                        .font(.subheadline)
                        .onChange(of: tip) { _, v in
                            if v != step.tip {
                                store.dispatch("update_step", payload: ["step_id": step.id, "tip": v])
                            }
                        }
                }
                .padding(10)
                .background(.quaternary.opacity(0.4), in: RoundedRectangle(cornerRadius: 10))

                // Prev / Next Footer
                HStack {
                    Button {
                        store.selectStepRelative(-1)
                    } label: {
                        Label("Vorige dia", systemImage: "chevron.left")
                    }
                    .buttonStyle(.bordered)
                    .disabled(index == 0)

                    Spacer()
                    Text("\(index + 1) / \(store.snapshot.project.steps.count)")
                        .font(.caption)
                        .foregroundStyle(.secondary)
                    Spacer()

                    Button {
                        store.selectStepRelative(1)
                    } label: {
                        HStack {
                            Text("Volgende dia")
                            Image(systemName: "chevron.right")
                        }
                    }
                    .buttonStyle(.bordered)
                    .disabled(index + 1 >= store.snapshot.project.steps.count)
                }
                .padding(.top, 4)
            }
            .padding(24)
            .frame(maxWidth: 960)
            .frame(maxWidth: .infinity)
        }
        .background(Color(nsColor: .windowBackgroundColor))
        .onAppear { syncFields() }
        .onChange(of: step.id) { _, _ in syncFields() }
        .onChange(of: step.title) { _, v in if title != v { title = v } }
        .onChange(of: step.description) { _, v in if desc != v { desc = v } }
        .onChange(of: step.tip) { _, v in if tip != v { tip = v } }
    }

    private func syncFields() {
        title = step.title
        desc = step.description
        tip = step.tip
    }
}

// MARK: - Cover Editor

private struct CoverEditorView: View {
    @Bindable var store: GuideSlideStore
    @State private var title: String = ""
    @State private var subtitle: String = ""
    @State private var intro: String = ""
    @State private var aiCtx: String = ""

    var body: some View {
        ScrollView {
            VStack(alignment: .leading, spacing: 16) {
                Text(store.l10n.t("cover_page", fallback: "Voorblad"))
                    .font(.caption.weight(.bold))
                    .foregroundStyle(.secondary)

                TextField(store.l10n.t("cover_title_ph", fallback: "Titel van je handleiding…"), text: $title)
                    .textFieldStyle(.plain)
                    .font(.largeTitle.weight(.bold))
                    .onChange(of: title) { _, v in
                        store.dispatch("update_project_meta", payload: ["title": v])
                    }

                TextField(store.l10n.t("cover_sub_ph", fallback: "Korte ondertitel…"), text: $subtitle)
                    .textFieldStyle(.plain)
                    .font(.title3)
                    .foregroundStyle(.secondary)
                    .onChange(of: subtitle) { _, v in
                        store.dispatch("update_project_meta", payload: ["subtitle": v])
                    }

                Divider()

                Text("Inleiding")
                    .font(.caption.weight(.semibold))
                    .foregroundStyle(.secondary)
                TextEditor(text: $intro)
                    .font(.body)
                    .frame(minHeight: 110)
                    .padding(6)
                    .background(Color(nsColor: .textBackgroundColor), in: RoundedRectangle(cornerRadius: 8))
                    .onChange(of: intro) { _, v in
                        store.dispatch("update_project_meta", payload: ["introduction": v])
                    }

                Text("Context voor de schrijfhulp (optioneel)")
                    .font(.caption.weight(.semibold))
                    .foregroundStyle(.secondary)
                TextField("Bijv. doelgroep, applicatienaam of vaste begrippen…", text: $aiCtx)
                    .textFieldStyle(.roundedBorder)
                    .onChange(of: aiCtx) { _, v in
                        store.dispatch("update_project_meta", payload: ["ai_context": v])
                    }

                if let first = store.snapshot.project.steps.first {
                    Button {
                        store.selectStep(first.id)
                    } label: {
                        Text(store.l10n.t("to_slide_1", fallback: "Naar dia 1 →"))
                    }
                    .buttonStyle(.borderedProminent)
                    .padding(.top, 8)
                }
            }
            .padding(28)
            .frame(maxWidth: 780)
            .frame(maxWidth: .infinity)
        }
        .onAppear {
            title = store.snapshot.project.title
            subtitle = store.snapshot.project.subtitle
            intro = store.snapshot.project.introduction
            aiCtx = store.snapshot.project.ai_context
        }
    }
}

// MARK: - Document Overview Mode

private struct DocumentOverviewView: View {
    @Bindable var store: GuideSlideStore

    var body: some View {
        ScrollView {
            VStack(alignment: .leading, spacing: 22) {
                VStack(alignment: .leading, spacing: 6) {
                    Text(store.snapshot.project.title)
                        .font(.largeTitle.weight(.bold))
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
                .padding(.bottom, 8)

                ForEach(Array(store.snapshot.project.steps.enumerated()), id: \.element.id) { idx, step in
                    VStack(alignment: .leading, spacing: 10) {
                        HStack {
                            Text("Stap \(idx + 1)")
                                .font(.caption.weight(.bold))
                                .foregroundStyle(.white)
                                .padding(.horizontal, 8)
                                .padding(.vertical, 3)
                                .background(store.snapshot.settings.branding.swiftUIColor, in: Capsule())
                            Text(step.title)
                                .font(.headline)
                            Spacer()
                            Button("Bewerken") {
                                store.editorMode = .slide
                                store.selectStep(step.id)
                            }
                            .buttonStyle(.bordered)
                            .controlSize(.small)
                        }

                        if !step.description.isEmpty {
                            Text(step.description).font(.body)
                        }

                        if step.hasScreenshot, let img = store.stepImage(stepId: step.id, thumb: false, includeBlur: true) {
                            Image(nsImage: img)
                                .resizable()
                                .aspectRatio(contentMode: .fit)
                                .frame(maxHeight: 380)
                                .clipShape(RoundedRectangle(cornerRadius: 10))
                        }

                        if !step.tip.isEmpty {
                            Label(step.tip, systemImage: "lightbulb.fill")
                                .font(.subheadline)
                                .padding(8)
                                .background(.yellow.opacity(0.12), in: RoundedRectangle(cornerRadius: 8))
                        }
                    }
                    .padding(16)
                    .frame(maxWidth: .infinity, alignment: .leading)
                    .background(Color(nsColor: .controlBackgroundColor), in: RoundedRectangle(cornerRadius: 14))
                }
            }
            .padding(28)
            .frame(maxWidth: 880)
            .frame(maxWidth: .infinity)
        }
    }
}
