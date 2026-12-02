import AppKit
import SwiftUI

/// Native Apple-HIG macOS Settings window:
/// - 208pt translucent System Settings sidebar (NEVER truncates labels into `Sj... | S...`!)
/// - Native `.formStyle(.grouped)` detail panes with exact 1-to-1 Windows choices & order
/// - Inline per-row download progress bar + percentage + MB + Cancel directly inside Schrijfhulp & Updates
/// - 100% everyday user-friendly language (zero ICT jargon)
struct SettingsView: View {
    @Bindable var store: GuideSlideStore

    @State private var profileName: String = ""
    @State private var companyName: String = ""
    @State private var customInstructions: String = ""
    @State private var customColor: Color = Color(red: 43/255, green: 89/255, blue: 240/255)
    @State private var newProfileName: String = ""
    @State private var showNewProfilePrompt: Bool = false
    @State private var confirmDeleteProfile: Bool = false
    @State private var pendingDeletePreset: String?
    @State private var isSyncing: Bool = false
    @State private var saveDraftTask: Task<Void, Never>?

    // Live-refreshed macOS permissions state
    @State private var hasScreenPerm: Bool = MacRecorderService.hasScreenRecordingPermission()
    @State private var hasAccessPerm: Bool = MacRecorderService.hasAccessibilityPermission()
    @State private var permTimer: Timer?

    // Exact same 6 accent presets as Windows (`index.html:693-698`)
    private let accentPresets: [(String, [UInt8])] = [
        ("Inktzwart", [28, 25, 23]),
        ("GuideSlide Blauw", [43, 89, 240]),
        ("Zeegroen", [15, 118, 110]),
        ("Oker", [180, 83, 9]),
        ("Bordeaux", [190, 18, 60]),
        ("Indigo", [79, 70, 229])
    ]

    var body: some View {
        HStack(spacing: 0) {
            settingsSidebar
                .frame(width: 216)
                .background(.ultraThinMaterial)

            Divider()

            Group {
                switch store.settingsSection {
                case .templates:
                    templatesPane
                case .ai:
                    aiPane
                case .general:
                    generalPane
                case .updates:
                    updatesPane
                }
            }
            .frame(maxWidth: .infinity, maxHeight: .infinity)
        }
        .frame(width: 760, height: 540)
        .onAppear {
            syncDrafts()
            refreshPermissions()
            permTimer = Timer.scheduledTimer(withTimeInterval: 1.0, repeats: true) { _ in
                Task { @MainActor in refreshPermissions() }
            }
        }
        .onDisappear {
            flushDraftsNow()
            permTimer?.invalidate()
            permTimer = nil
        }
        .onReceive(NotificationCenter.default.publisher(for: NSApplication.didBecomeActiveNotification)) { _ in
            refreshPermissions()
        }
        .onChange(of: store.snapshot.settings.active_profile_id) { _, _ in syncDrafts() }
        .onChange(of: store.snapshot.settings.profiles) { _, _ in syncDrafts() }
        .onChange(of: store.snapshot.settings.ai.custom_instructions) { _, v in
            if !isSyncing && customInstructions != v { isSyncing = true; customInstructions = v; isSyncing = false }
        }
        .alert("Nieuw sjabloon", isPresented: $showNewProfilePrompt) {
            TextField("Naam van sjabloon", text: $newProfileName)
            Button("Aanmaken") {
                store.dispatch("create_profile", payload: ["name": newProfileName], showMessageToast: true)
                newProfileName = ""
                syncDrafts()
            }
            Button(store.l10n.t("cancel", fallback: "Annuleren"), role: .cancel) { newProfileName = "" }
        }
        .alert("Sjabloon verwijderen?", isPresented: $confirmDeleteProfile) {
            Button(store.l10n.t("delete", fallback: "Verwijderen"), role: .destructive) {
                store.dispatch("delete_profile", payload: ["profile_id": store.snapshot.settings.active_profile_id], invalidateAllImages: true, showMessageToast: true)
            }
            Button(store.l10n.t("cancel", fallback: "Annuleren"), role: .cancel) {}
        } message: {
            Text("Het sjabloon en de gekoppelde bestanden worden verwijderd.")
        }
        .alert("Taalbestand verwijderen?", isPresented: Binding(
            get: { pendingDeletePreset != nil },
            set: { if !$0 { pendingDeletePreset = nil } }
        )) {
            Button(store.l10n.t("delete", fallback: "Verwijderen"), role: .destructive) {
                if let p = pendingDeletePreset {
                    store.dispatch("delete_builtin_ai", payload: ["preset": p], showMessageToast: true)
                }
                pendingDeletePreset = nil
            }
            Button(store.l10n.t("cancel", fallback: "Annuleren"), role: .cancel) { pendingDeletePreset = nil }
        } message: {
            Text("Je kunt dit taalbestand later altijd opnieuw downloaden.")
        }
    }

    // MARK: - Left System-Settings Sidebar (Zero Truncation Across All 20 Languages!)

    private var settingsSidebarSelection: Binding<GSSettingsSection?> {
        Binding(
            get: { store.settingsSection },
            set: { next in
                if let next {
                    store.settingsSection = next
                }
            }
        )
    }

    private var settingsSidebar: some View {
        VStack(spacing: 0) {
            List(GSSettingsSection.allCases, selection: settingsSidebarSelection) { section in
                sidebarRow(for: section)
                    .tag(section)
            }
            .listStyle(.sidebar)

            Divider()

            // Exact Windows Settings footer actions (`.gsconfig` export & import)
            VStack(spacing: 6) {
                Button {
                    flushDraftsNow()
                    store.exportSettingsBundleWithPanel()
                } label: {
                    Label(store.l10n.t("export_settings", fallback: "Instellingen exporteren"), systemImage: "square.and.arrow.up")
                        .font(.caption)
                        .frame(maxWidth: .infinity, alignment: .leading)
                }
                .buttonStyle(.bordered)
                .controlSize(.small)

                Button {
                    store.pickSettingsBundleImport()
                } label: {
                    Label(store.l10n.t("import_settings", fallback: "Importeren…"), systemImage: "square.and.arrow.down")
                        .font(.caption)
                        .frame(maxWidth: .infinity, alignment: .leading)
                }
                .buttonStyle(.bordered)
                .controlSize(.small)
            }
            .padding(10)
        }
    }

    private func sidebarRow(for section: GSSettingsSection) -> some View {
        let (title, icon, badgeColor): (String, String, Color) = switch section {
        case .templates:
            (store.l10n.t("tab_templates", fallback: "Sjablonen"), "paintbrush.fill", store.appTint)
        case .ai:
            (store.l10n.t("tab_ai", fallback: "Schrijfhulp"), "sparkles", .purple)
        case .general:
            (store.l10n.t("tab_general", fallback: "Algemeen & Opnemen"), "gearshape.fill", .gray)
        case .updates:
            (store.l10n.t("tab_updates", fallback: "Updates"), "arrow.down.circle.fill", .blue)
        }

        let isDownloadingAI: Bool = {
            if case .aiInstall = store.activeTask { return true }
            return false
        }()
        let hasUpdate = store.updateInfo?.update_available ?? false

        return HStack(spacing: 9) {
            Image(systemName: icon)
                .font(.system(size: 11.5, weight: .semibold))
                .foregroundStyle(.white)
                .frame(width: 22, height: 22)
                .background(badgeColor, in: RoundedRectangle(cornerRadius: 6, style: .continuous))
            Text(title)
                .font(.subheadline)
                .lineLimit(1)
            Spacer(minLength: 0)
            if section == .ai && isDownloadingAI {
                ProgressView().controlSize(.mini)
            }
            if section == .updates && hasUpdate {
                Circle().fill(.blue).frame(width: 7, height: 7)
            }
        }
        .padding(.vertical, 3)
        .contentShape(Rectangle())
    }

    // MARK: - Pane 1: Sjablonen (100% Windows Parity)

    private var templatesPane: some View {
        Form {
            Section("Actief sjabloon") {
                HStack(spacing: 8) {
                    Picker("Sjabloon", selection: Binding(
                        get: { store.snapshot.settings.active_profile_id },
                        set: {
                            flushDraftsNow()
                            store.dispatch("select_profile", payload: ["profile_id": $0], invalidateAllImages: true)
                        }
                    )) {
                        ForEach(store.snapshot.settings.profiles) { p in
                            Text(p.name).tag(p.id)
                        }
                    }

                    Button("+ Nieuw") { showNewProfilePrompt = true }
                        .buttonStyle(.bordered)
                        .controlSize(.small)

                    if store.snapshot.settings.profiles.count > 1 {
                        Button(store.l10n.t("delete", fallback: "Verwijderen"), role: .destructive) {
                            confirmDeleteProfile = true
                        }
                        .buttonStyle(.bordered)
                        .controlSize(.small)
                    }
                }

                TextField("Naam van sjabloon", text: $profileName)
                    .onChange(of: profileName) { _, _ in scheduleDraftSave() }
                    .onSubmit { flushDraftsNow() }

                TextField("Koptekst / afzender (optioneel)", text: $companyName)
                    .onChange(of: companyName) { _, _ in scheduleDraftSave() }
                    .onSubmit { flushDraftsNow() }

                LabeledContent("Accentkleur") {
                    HStack(spacing: 8) {
                        ForEach(accentPresets, id: \.0) { name, rgb in
                            let isSel = store.snapshot.settings.branding.accent_color == rgb
                            Button {
                                applyAccentRGB(rgb)
                            } label: {
                                Circle()
                                    .fill(Color(red: Double(rgb[0]) / 255, green: Double(rgb[1]) / 255, blue: Double(rgb[2]) / 255))
                                    .frame(width: 20, height: 20)
                                    .overlay(
                                        Circle()
                                            .strokeBorder(isSel ? Color.primary : Color.primary.opacity(0.18), lineWidth: isSel ? 2.5 : 1)
                                    )
                            }
                            .buttonStyle(.plain)
                            .help(name)
                        }

                        Divider().frame(height: 16)

                        ColorPicker("", selection: $customColor, supportsOpacity: false)
                            .labelsHidden()
                            .onChange(of: customColor) { _, newColor in
                                guard !isSyncing else { return }
                                if let ns = NSColor(newColor).usingColorSpace(.sRGB) {
                                    let rgb: [UInt8] = [
                                        UInt8((ns.redComponent * 255).rounded()),
                                        UInt8((ns.greenComponent * 255).rounded()),
                                        UInt8((ns.blueComponent * 255).rounded())
                                    ]
                                    if rgb != store.snapshot.settings.branding.accent_color {
                                        applyAccentRGB(rgb)
                                    }
                                }
                            }
                            .help("Eigen kleur kiezen")
                    }
                }

                Toggle(store.l10n.t("show_step_numbers", fallback: "Toon het nummer naast elk klikpunt"), isOn: Binding(
                    get: { store.snapshot.settings.branding.show_step_numbers },
                    set: { v in store.dispatch("update_settings", payload: ["show_step_numbers": v], invalidateAllImages: true) }
                ))
            }

            Section("Logo & gekoppelde bestanden") {
                brandFileRow(
                    title: "Logo",
                    filename: store.snapshot.settings.branding.logo_source_name,
                    emptyText: "Geen logo ingesteld",
                    pickLabel: "Logo kiezen…",
                    filter: "logo",
                    clearTarget: "logo"
                )
                brandFileRow(
                    title: "Word-sjabloon",
                    filename: store.snapshot.settings.branding.docx_source_name,
                    emptyText: "Standaard opmaak",
                    pickLabel: "Kies .dotx/.docx…",
                    filter: "word",
                    clearTarget: "word"
                )
                brandFileRow(
                    title: "PowerPoint-sjabloon",
                    filename: store.snapshot.settings.branding.pptx_source_name,
                    emptyText: "Standaard thema",
                    pickLabel: "Kies .potx/.pptx…",
                    filter: "pptx",
                    clearTarget: "pptx"
                )
            }
        }
        .formStyle(.grouped)
    }

    private func brandFileRow(
        title: String,
        filename: String?,
        emptyText: String,
        pickLabel: String,
        filter: String,
        clearTarget: String
    ) -> some View {
        LabeledContent(title) {
            HStack(spacing: 8) {
                Text(filename ?? emptyText)
                    .font(.caption)
                    .foregroundStyle(filename != nil ? .primary : .secondary)
                    .lineLimit(1)
                    .truncationMode(.middle)
                    .frame(maxWidth: 165, alignment: .trailing)

                Button(pickLabel) {
                    store.importBrandFileWithPanel(filter: filter)
                }
                .buttonStyle(.bordered)
                .controlSize(.small)

                if filename != nil {
                    Button(store.l10n.t("delete", fallback: "Verwijderen"), role: .destructive) {
                        store.dispatch("clear_brand", payload: ["target": clearTarget], invalidateAllImages: true)
                    }
                    .buttonStyle(.bordered)
                    .controlSize(.small)
                }
            }
        }
    }

    // MARK: - Pane 2: Schrijfhulp (Zero ICT Jargon + Inline Per-Row Progress!)

    private var aiPane: some View {
        Form {
            Section {
                Label(
                    store.l10n.t("ai_local_note", fallback: "100% lokaal op je eigen Mac — er gaat niets naar internet."),
                    systemImage: "lock.fill"
                )
                .font(.caption)
                .foregroundStyle(.secondary)

                aiModelRow(
                    id: "Qwen05B",
                    title: store.l10n.t("preset_fast", fallback: "Snel & licht"),
                    detail: store.l10n.t("preset_fast_sub", fallback: "~400 MB · Razendsnel, geschikt voor elke Mac"),
                    recommended: false
                )

                aiModelRow(
                    id: "Qwen15B",
                    title: store.l10n.t("preset_rec", fallback: "Aanbevolen · Mooi Nederlands"),
                    detail: store.l10n.t("preset_rec_sub", fallback: "~1,1 GB · Natuurlijk Nederlands en sterke tips"),
                    recommended: true
                )

                aiModelRow(
                    id: "Qwen3B",
                    title: store.l10n.t("preset_smart", fallback: "Extra slim & grondig"),
                    detail: store.l10n.t("preset_smart_sub", fallback: "~2,0 GB · Hoogste schrijfkwaliteit"),
                    recommended: false
                )
            } header: {
                Text("Kies schrijfhulp")
            }

            Section(store.l10n.t("writing_style", fallback: "Schrijfstijl")) {
                // Exact same 3 tags as Windows (`index.html:824-826` & `src/ai.rs`)!
                Picker(store.l10n.t("writing_style", fallback: "Schrijfstijl"), selection: Binding(
                    get: { store.snapshot.settings.ai.tone },
                    set: { store.dispatch("update_settings", payload: ["ai_tone": $0]) }
                )) {
                    Text(store.l10n.t("tone_friendly", fallback: "Vriendelijk (je/jij)")).tag("Vriendelijk (je/jij)")
                    Text(store.l10n.t("tone_formal", fallback: "Zakelijk (u)")).tag("Zakelijk (u)")
                    Text(store.l10n.t("tone_concise", fallback: "Kort & bondig")).tag("Kort & bondig")
                }

                VStack(alignment: .leading, spacing: 6) {
                    Text(store.l10n.t("global_ai_instr", fallback: "Vaste schrijfinstructies voor alle handleidingen (optioneel)"))
                        .font(.caption)
                        .foregroundStyle(.secondary)
                    TextField(
                        store.l10n.t("global_ai_instr_ph", fallback: "Bijv. schrijf voor beginners zonder vakjargon, gebruik altijd de term 'klantportaal'…"),
                        text: $customInstructions,
                        axis: .vertical
                    )
                    .lineLimit(2...4)
                    .onChange(of: customInstructions) { _, _ in scheduleDraftSave() }
                    .onSubmit { flushDraftsNow() }
                }
            }
        }
        .formStyle(.grouped)
    }

    @ViewBuilder
    private func aiModelRow(id: String, title: String, detail: String, recommended: Bool) -> some View {
        let installed = store.snapshot.ai_installed[id] ?? false
        let selected = store.snapshot.settings.ai.builtin_preset == id
        let downloadingThis: (Double, String)? = {
            if case .aiInstall(_, let preset, let frac, let msg) = store.activeTask, preset == id {
                return (frac, msg)
            }
            return nil
        }()
        let anyTaskActive = (store.activeTask != nil)

        if let (frac, msg) = downloadingThis {
            // Inline HIG progress bar directly inside the active row!
            VStack(alignment: .leading, spacing: 6) {
                HStack {
                    Text(title).font(.subheadline.weight(.semibold))
                    Spacer()
                    Text("\(Int((frac * 100).rounded()))%")
                        .font(.caption.weight(.semibold).monospacedDigit())
                        .foregroundStyle(store.appTint)
                    Button(store.l10n.t("cancel", fallback: "Annuleren")) {
                        store.cancelActiveTask()
                    }
                    .buttonStyle(.bordered)
                    .controlSize(.small)
                }
                ProgressView(value: frac, total: 1.0)
                    .progressViewStyle(.linear)
                    .tint(store.appTint)
                Text(msg)
                    .font(.caption.monospacedDigit())
                    .foregroundStyle(.secondary)
            }
            .padding(.vertical, 4)
        } else {
            HStack(spacing: 10) {
                VStack(alignment: .leading, spacing: 2) {
                    HStack(spacing: 6) {
                        Text(title).font(.subheadline.weight(.semibold))
                        if installed {
                            Text("Klaar")
                                .font(.caption2.weight(.semibold))
                                .foregroundStyle(.green)
                                .padding(.horizontal, 6)
                                .padding(.vertical, 1.5)
                                .background(.green.opacity(0.14), in: Capsule())
                        }
                    }
                    Text(detail)
                        .font(.caption)
                        .foregroundStyle(.secondary)
                }

                Spacer()

                if installed {
                    if selected {
                        Label("Actief", systemImage: "checkmark.circle.fill")
                            .font(.caption.weight(.semibold))
                            .foregroundStyle(.green)
                    } else {
                        Button("Gebruiken") {
                            store.dispatch("update_settings", payload: ["builtin_preset": id])
                        }
                        .buttonStyle(.bordered)
                        .controlSize(.small)
                    }
                    Button {
                        pendingDeletePreset = id
                    } label: {
                        Image(systemName: "trash")
                            .foregroundStyle(.secondary)
                    }
                    .buttonStyle(.borderless)
                    .help("Verwijderen")
                } else {
                    if recommended {
                        Button("Downloaden") {
                            store.dispatch("update_settings", payload: ["builtin_preset": id])
                            store.installAIModel(preset: id)
                        }
                        .buttonStyle(.borderedProminent)
                        .tint(store.appTint)
                        .controlSize(.small)
                        .disabled(anyTaskActive)
                    } else {
                        Button("Downloaden") {
                            store.dispatch("update_settings", payload: ["builtin_preset": id])
                            store.installAIModel(preset: id)
                        }
                        .buttonStyle(.bordered)
                        .controlSize(.small)
                        .disabled(anyTaskActive)
                    }
                }
            }
            .padding(.vertical, 2)
        }
    }

    // MARK: - Pane 3: Algemeen & Opnemen (100% Windows Parity + Plain Dutch Permissions)

    private var generalPane: some View {
        Form {
            Section(store.l10n.t("language_label", fallback: "Taal van de app")) {
                Picker(store.l10n.t("language_label", fallback: "Taal van de app"), selection: Binding(
                    get: { store.snapshot.settings.language },
                    set: { store.dispatch("update_settings", payload: ["language": $0]) }
                )) {
                    Text("\(store.l10n.t("language_auto", fallback: "Automatisch (systeemtaal)")) (\(store.l10n.nativeName(for: store.snapshot.detected_system_language)))")
                        .tag("auto")
                    Divider()
                    ForEach(store.l10n.languages) { lang in
                        Text(lang.native).tag(lang.code)
                    }
                }
            }

            Section("Opnamevoorkeuren") {
                Picker(store.l10n.t("default_crop", fallback: "Standaard uitsnede van afbeeldingen"), selection: Binding(
                    get: { store.snapshot.settings.default_crop_mode },
                    set: { m in store.dispatch("update_settings", payload: ["default_crop_mode": m.jsonValue]) }
                )) {
                    Text(store.l10n.t("crop_smart_opt", fallback: "Zoom op klik (aanbevolen)")).tag(GSCropMode.smartZoom)
                    Text(store.l10n.t("crop_window_opt", fallback: "Actief venster")).tag(GSCropMode.activeWindow)
                    Text(store.l10n.t("crop_full_opt", fallback: "Volledig scherm")).tag(GSCropMode.fullScreen)
                }

                Toggle(store.l10n.t("capture_shortcuts", fallback: "Sneltoetsen (zoals ⌘S en ⌘C) ook als dia opnemen"), isOn: Binding(
                    get: { store.snapshot.settings.capture_shortcuts },
                    set: { store.dispatch("update_settings", payload: ["capture_shortcuts": $0]) }
                ))

                Toggle("Donkere modus", isOn: Binding(
                    get: { store.snapshot.settings.dark_mode },
                    set: { store.dispatch("update_settings", payload: ["dark_mode": $0]) }
                ))

                Label(
                    store.l10n.t("password_privacy_note", fallback: "Wachtwoordvelden worden altijd automatisch onleesbaar gemaakt en nooit opgeslagen."),
                    systemImage: "lock.fill"
                )
                .font(.caption)
                .foregroundStyle(.secondary)
            }

            Section("Toestemming om op te nemen") {
                permissionRow(title: "Schermopname", granted: hasScreenPerm) {
                    MacRecorderService.requestScreenRecordingPermission()
                    if let u = URL(string: "x-apple.systempreferences:com.apple.preference.security?Privacy_ScreenCapture") {
                        NSWorkspace.shared.open(u)
                    }
                }
                permissionRow(title: "Toegankelijkheid", granted: hasAccessPerm) {
                    if let u = URL(string: "x-apple.systempreferences:com.apple.preference.security?Privacy_Accessibility") {
                        NSWorkspace.shared.open(u)
                    }
                }
            }
        }
        .formStyle(.grouped)
    }

    private func permissionRow(title: String, granted: Bool, action: @escaping () -> Void) -> some View {
        LabeledContent(title) {
            if granted {
                Label("Toegestaan", systemImage: "checkmark.circle.fill")
                    .font(.caption.weight(.semibold))
                    .foregroundStyle(.green)
            } else {
                Button("Open instellingen", action: action)
                    .buttonStyle(.bordered)
                    .controlSize(.small)
            }
        }
    }

    // MARK: - Pane 4: Updates (Inline Progress + Zero ICT Jargon!)

    private var updatesPane: some View {
        Form {
            Section("Huidige versie") {
                LabeledContent("GuideSlide") {
                    HStack(spacing: 10) {
                        Text("v\(store.snapshot.app_version)")
                            .font(.subheadline.weight(.semibold).monospacedDigit())
                        if store.isCheckingUpdates {
                            ProgressView().controlSize(.small)
                        } else {
                            Button(store.l10n.t("check_updates", fallback: "Controleren op updates")) {
                                Task { await store.checkForUpdates(manual: true) }
                            }
                            .buttonStyle(.bordered)
                            .controlSize(.small)
                        }
                    }
                }

                Toggle(store.l10n.t("auto_check_updates", fallback: "Automatisch controleren op updates bij het opstarten"), isOn: Binding(
                    get: { store.snapshot.settings.auto_check_updates },
                    set: { store.dispatch("update_settings", payload: ["auto_check_updates": $0]) }
                ))
            }

            if case .updateDownload(_, let ver, let frac, let msg) = store.activeTask {
                Section("Bijwerken naar v\(ver)") {
                    VStack(alignment: .leading, spacing: 6) {
                        HStack {
                            Text(msg).font(.subheadline)
                            Spacer()
                            Text("\(Int((frac * 100).rounded()))%")
                                .font(.caption.weight(.semibold).monospacedDigit())
                                .foregroundStyle(store.appTint)
                        }
                        ProgressView(value: frac, total: 1.0)
                            .progressViewStyle(.linear)
                            .tint(store.appTint)
                        HStack {
                            Spacer()
                            Button(store.l10n.t("cancel", fallback: "Annuleren")) {
                                store.cancelActiveTask()
                            }
                            .buttonStyle(.bordered)
                            .controlSize(.small)
                        }
                    }
                    .padding(.vertical, 4)
                }
            } else if let info = store.updateInfo {
                Section("Status") {
                    if info.update_available {
                        VStack(alignment: .leading, spacing: 8) {
                            HStack {
                                VStack(alignment: .leading, spacing: 2) {
                                    Text("Nieuwe versie beschikbaar: v\(info.latest_version)")
                                        .font(.subheadline.weight(.semibold))
                                    if !info.notes.isEmpty {
                                        Text(info.notes)
                                            .font(.caption)
                                            .foregroundStyle(.secondary)
                                    }
                                }
                                Spacer()
                                Button("Nu bijwerken") {
                                    store.downloadAndInstallUpdate()
                                }
                                .buttonStyle(.borderedProminent)
                                .tint(store.appTint)
                            }
                        }
                        .padding(.vertical, 2)
                    } else {
                        Label("Je gebruikt de nieuwste versie (v\(info.current_version)).", systemImage: "checkmark.seal.fill")
                            .foregroundStyle(.green)
                    }
                }
            }

            Section {
                Label("Elke update wordt automatisch op echtheid gecontroleerd voordat GuideSlide bijwerkt.", systemImage: "checkmark.shield")
                    .font(.caption)
                    .foregroundStyle(.secondary)

                if let url = URL(string: "https://github.com/chendo24/Guideslide/releases") {
                    Link(store.l10n.t("open_releases", fallback: "Bekijk releases op GitHub →"), destination: url)
                        .font(.caption)
                }
            }
        }
        .formStyle(.grouped)
    }

    // MARK: - Helpers

    private func applyAccentRGB(_ rgb: [UInt8]) {
        store.dispatch("update_settings", payload: ["accent_color": rgb], invalidateAllImages: true)
    }

    private func syncDrafts() {
        isSyncing = true
        let s = store.snapshot.settings
        if let active = s.profiles.first(where: { $0.id == s.active_profile_id }) {
            profileName = active.name
            companyName = active.branding.company_name
            customColor = active.branding.swiftUIColor
        }
        customInstructions = s.ai.custom_instructions
        isSyncing = false
    }

    private func scheduleDraftSave() {
        guard !isSyncing else { return }
        saveDraftTask?.cancel()
        saveDraftTask = Task {
            try? await Task.sleep(nanoseconds: 380_000_000)
            guard !Task.isCancelled else { return }
            flushDraftsNow()
        }
    }

    private func flushDraftsNow() {
        saveDraftTask?.cancel()
        saveDraftTask = nil
        guard !isSyncing else { return }
        let s = store.snapshot.settings
        let active = s.profiles.first(where: { $0.id == s.active_profile_id })
        var payload: [String: Any] = [:]
        let trimmedName = profileName.trimmingCharacters(in: .whitespacesAndNewlines)
        if !trimmedName.isEmpty && trimmedName != active?.name {
            payload["profile_name"] = trimmedName
        }
        if companyName != active?.branding.company_name {
            payload["company_name"] = companyName
        }
        if customInstructions != s.ai.custom_instructions {
            payload["custom_instructions"] = customInstructions
        }
        if !payload.isEmpty {
            store.dispatch("update_settings", payload: payload)
        }
    }

    private func refreshPermissions() {
        hasScreenPerm = MacRecorderService.hasScreenRecordingPermission()
        hasAccessPerm = MacRecorderService.hasAccessibilityPermission()
    }
}
