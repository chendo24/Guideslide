import AppKit
import SwiftUI

/// Native Apple-HIG macOS Settings window:
/// - 236pt translucent System Settings sidebar with 26×26 icon badges (zero truncation across 20 languages!)
/// - Comfortable `.controlSize(.regular)` controls & readable macOS `.body`/`.callout` typography
/// - Zero layout shifts on EVERY click (template delete, brand clear, AI activate, Check Updates spinner)
/// - Inline per-row download progress bar + percentage + MB + Cancel directly inside Schrijfhulp & Updates
/// - 1-click macOS TCC permission refresh & relaunch for seamless updates
/// - 100% everyday user-friendly language (zero ICT jargon)
struct SettingsView: View {
    @Bindable var store: GuideSlideStore

    @State private var profileName: String = ""
    @State private var companyName: String = ""
    @State private var customInstructions: String = ""
    @State private var customColor: Color = Color(red: 43 / 255, green: 89 / 255, blue: 240 / 255)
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

    // Exact same 6 accent presets as Windows (`index.html`)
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
                .frame(width: 236)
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
        .frame(width: 820, height: 600)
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
            VStack(spacing: 8) {
                Button {
                    flushDraftsNow()
                    store.exportSettingsBundleWithPanel()
                } label: {
                    Label(store.l10n.t("export_settings", fallback: "Instellingen exporteren"), systemImage: "square.and.arrow.up")
                        .font(.callout)
                        .lineLimit(1)
                        .frame(maxWidth: .infinity, alignment: .leading)
                }
                .buttonStyle(.bordered)
                .controlSize(.regular)

                Button {
                    store.pickSettingsBundleImport()
                } label: {
                    Label(store.l10n.t("import_settings", fallback: "Importeren…"), systemImage: "square.and.arrow.down")
                        .font(.callout)
                        .lineLimit(1)
                        .frame(maxWidth: .infinity, alignment: .leading)
                }
                .buttonStyle(.bordered)
                .controlSize(.regular)
            }
            .padding(12)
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

        return HStack(spacing: 10) {
            Image(systemName: icon)
                .font(.system(size: 13, weight: .semibold))
                .foregroundStyle(.white)
                .frame(width: 26, height: 26)
                .background(badgeColor, in: RoundedRectangle(cornerRadius: 7, style: .continuous))
            Text(title)
                .font(.body.weight(.medium))
                .lineLimit(1)
            Spacer(minLength: 0)
            if section == .ai && isDownloadingAI {
                ProgressView().controlSize(.small)
            }
            if section == .updates && hasUpdate {
                Circle().fill(.blue).frame(width: 8, height: 8)
            }
        }
        .padding(.vertical, 4)
        .contentShape(Rectangle())
    }

    // MARK: - Pane 1: Sjablonen (100% Windows Parity, Zero Layout Shift)

    private var templatesPane: some View {
        Form {
            Section("Actief sjabloon") {
                LabeledContent("Sjabloon") {
                    HStack(spacing: 8) {
                        Picker("", selection: Binding(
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
                        .labelsHidden()
                        .controlSize(.regular)

                        Button {
                            showNewProfilePrompt = true
                        } label: {
                            Label("Nieuw", systemImage: "plus")
                                .lineLimit(1)
                                .fixedSize(horizontal: true, vertical: false)
                        }
                        .buttonStyle(.bordered)
                        .controlSize(.regular)

                        // Always mounted so Picker & Nieuw NEVER jump horizontally!
                        Button(role: .destructive) {
                            confirmDeleteProfile = true
                        } label: {
                            Image(systemName: "trash")
                        }
                        .buttonStyle(.bordered)
                        .controlSize(.regular)
                        .disabled(store.snapshot.settings.profiles.count <= 1)
                        .help("Sjabloon verwijderen")
                    }
                }

                TextField("Naam van sjabloon", text: $profileName)
                    .onChange(of: profileName) { _, _ in scheduleDraftSave() }
                    .onSubmit { flushDraftsNow() }

                TextField("Koptekst / afzender (optioneel)", text: $companyName)
                    .onChange(of: companyName) { _, _ in scheduleDraftSave() }
                    .onSubmit { flushDraftsNow() }

                LabeledContent("Accentkleur") {
                    HStack(spacing: 9) {
                        ForEach(accentPresets, id: \.0) { name, rgb in
                            let isSel = store.snapshot.settings.branding.accent_color == rgb
                            Button {
                                applyAccentRGB(rgb)
                            } label: {
                                ZStack {
                                    Circle()
                                        .fill(Color(red: Double(rgb[0]) / 255, green: Double(rgb[1]) / 255, blue: Double(rgb[2]) / 255))
                                        .frame(width: 24, height: 24)
                                        .overlay(
                                            Circle()
                                                .strokeBorder(isSel ? Color.primary : Color.primary.opacity(0.18), lineWidth: isSel ? 2 : 1)
                                        )
                                    if isSel {
                                        Image(systemName: "checkmark")
                                            .font(.system(size: 10.5, weight: .bold))
                                            .foregroundStyle(.white)
                                    }
                                }
                            }
                            .buttonStyle(.plain)
                            .help(name)
                        }

                        Divider().frame(height: 18)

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
                    icon: "photo",
                    filename: store.snapshot.settings.branding.logo_source_name,
                    emptyText: "Geen logo ingesteld",
                    pickLabel: "Kiezen…",
                    filter: "logo",
                    clearTarget: "logo"
                )
                brandFileRow(
                    title: "Word-sjabloon",
                    icon: "doc.text",
                    filename: store.snapshot.settings.branding.docx_source_name,
                    emptyText: "Standaard opmaak",
                    pickLabel: "Kies .dotx/.docx…",
                    filter: "word",
                    clearTarget: "word"
                )
                brandFileRow(
                    title: "PowerPoint-sjabloon",
                    icon: "play.rectangle.on.rectangle",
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
        icon: String,
        filename: String?,
        emptyText: String,
        pickLabel: String,
        filter: String,
        clearTarget: String
    ) -> some View {
        LabeledContent {
            HStack(spacing: 8) {
                Text(filename ?? emptyText)
                    .font(.callout)
                    .foregroundStyle(filename != nil ? .primary : .secondary)
                    .lineLimit(1)
                    .truncationMode(.middle)
                    .frame(maxWidth: 165, alignment: .trailing)

                Button {
                    store.importBrandFileWithPanel(filter: filter)
                } label: {
                    Label(pickLabel, systemImage: "folder")
                        .lineLimit(1)
                        .fixedSize(horizontal: true, vertical: false)
                }
                .buttonStyle(.bordered)
                .controlSize(.regular)

                // Always mounted so attaching/removing a file causes ZERO horizontal shift!
                Button(role: .destructive) {
                    store.dispatch("clear_brand", payload: ["target": clearTarget], invalidateAllImages: true)
                } label: {
                    Image(systemName: "trash")
                }
                .buttonStyle(.bordered)
                .controlSize(.regular)
                .opacity(filename != nil ? 1.0 : 0.0)
                .disabled(filename == nil)
                .help("Verwijderen")
            }
        } label: {
            Label(title, systemImage: icon)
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
                .font(.callout)
                .foregroundStyle(.secondary)

                aiModelRow(
                    id: "Qwen05B",
                    icon: "bolt.fill",
                    iconTint: .orange,
                    title: store.l10n.t("preset_fast", fallback: "Snel & licht"),
                    detail: store.l10n.t("preset_fast_sub", fallback: "~400 MB · Razendsnel, geschikt voor elke Mac"),
                    recommended: false
                )

                aiModelRow(
                    id: "Qwen15B",
                    icon: "sparkles",
                    iconTint: .purple,
                    title: store.l10n.t("preset_rec", fallback: "Aanbevolen · Mooi Nederlands"),
                    detail: store.l10n.t("preset_rec_sub", fallback: "~1,1 GB · Natuurlijk Nederlands en sterke tips"),
                    recommended: true
                )

                aiModelRow(
                    id: "Qwen3B",
                    icon: "brain.head.profile",
                    iconTint: .indigo,
                    title: store.l10n.t("preset_smart", fallback: "Extra slim & grondig"),
                    detail: store.l10n.t("preset_smart_sub", fallback: "~2,0 GB · Hoogste schrijfkwaliteit"),
                    recommended: false
                )
            } header: {
                Text("Kies schrijfhulp")
            }

            Section(store.l10n.t("writing_style", fallback: "Schrijfstijl")) {
                // Exact same 3 tags as Windows (`index.html` & `src/ai.rs`)!
                Picker(store.l10n.t("writing_style", fallback: "Schrijfstijl"), selection: Binding(
                    get: { store.snapshot.settings.ai.tone },
                    set: { store.dispatch("update_settings", payload: ["ai_tone": $0]) }
                )) {
                    Text(store.l10n.t("tone_friendly", fallback: "Vriendelijk (je/jij)")).tag("Vriendelijk (je/jij)")
                    Text(store.l10n.t("tone_formal", fallback: "Zakelijk (u)")).tag("Zakelijk (u)")
                    Text(store.l10n.t("tone_concise", fallback: "Kort & bondig")).tag("Kort & bondig")
                }

                VStack(alignment: .leading, spacing: 6) {
                    Label(
                        store.l10n.t("global_ai_instr", fallback: "Vaste schrijfinstructies voor alle handleidingen (optioneel)"),
                        systemImage: "text.quote"
                    )
                    .font(.callout)
                    .foregroundStyle(.secondary)
                    TextField(
                        store.l10n.t("global_ai_instr_ph", fallback: "Bijv. schrijf voor beginners zonder vakjargon, gebruik altijd de term 'klantportaal'…"),
                        text: $customInstructions,
                        axis: .vertical
                    )
                    .font(.body)
                    .lineLimit(2...4)
                    .onChange(of: customInstructions) { _, _ in scheduleDraftSave() }
                    .onSubmit { flushDraftsNow() }
                }
            }
        }
        .formStyle(.grouped)
    }

    @ViewBuilder
    private func aiModelRow(
        id: String,
        icon: String,
        iconTint: Color,
        title: String,
        detail: String,
        recommended: Bool
    ) -> some View {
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
            VStack(alignment: .leading, spacing: 8) {
                HStack(spacing: 10) {
                    Image(systemName: icon)
                        .font(.body.weight(.semibold))
                        .foregroundStyle(iconTint)
                        .frame(width: 32, height: 32)
                        .background(iconTint.opacity(0.14), in: RoundedRectangle(cornerRadius: 8, style: .continuous))
                    Text(title)
                        .font(.headline)
                        .lineLimit(1)
                    Spacer(minLength: 8)
                    Text("\(Int((frac * 100).rounded()))%")
                        .font(.callout.weight(.semibold).monospacedDigit())
                        .foregroundStyle(store.appTint)
                        .frame(minWidth: 38, alignment: .trailing)
                        .fixedSize(horizontal: true, vertical: false)
                    Button {
                        store.cancelActiveTask()
                    } label: {
                        Label(store.l10n.t("cancel", fallback: "Annuleren"), systemImage: "xmark")
                            .lineLimit(1)
                            .fixedSize(horizontal: true, vertical: false)
                    }
                    .buttonStyle(.bordered)
                    .controlSize(.regular)
                }
                ProgressView(value: frac, total: 1.0)
                    .progressViewStyle(.linear)
                    .tint(store.appTint)
                Text(msg)
                    .font(.callout.monospacedDigit())
                    .foregroundStyle(.secondary)
            }
            .padding(.vertical, 4)
        } else {
            HStack(spacing: 12) {
                Image(systemName: icon)
                    .font(.body.weight(.semibold))
                    .foregroundStyle(iconTint)
                    .frame(width: 32, height: 32)
                    .background(iconTint.opacity(0.14), in: RoundedRectangle(cornerRadius: 8, style: .continuous))
                    .fixedSize()

                VStack(alignment: .leading, spacing: 2) {
                    HStack(spacing: 7) {
                        Text(title)
                            .font(.headline)
                            .lineLimit(1)
                        if installed {
                            Text("Klaar")
                                .font(.subheadline.weight(.semibold))
                                .foregroundStyle(.green)
                                .padding(.horizontal, 7)
                                .padding(.vertical, 1.5)
                                .background(.green.opacity(0.14), in: Capsule())
                                .lineLimit(1)
                                .fixedSize(horizontal: true, vertical: false)
                        }
                    }
                    Text(detail)
                        .font(.callout)
                        .foregroundStyle(.secondary)
                        .lineLimit(2)
                }

                Spacer(minLength: 8)

                if installed {
                    // Fixed minWidth slot keeps the trailing trash icon 100% locked in place!
                    Group {
                        if selected {
                            Label("Actief", systemImage: "checkmark.circle.fill")
                                .font(.callout.weight(.semibold))
                                .foregroundStyle(.green)
                                .lineLimit(1)
                                .fixedSize(horizontal: true, vertical: false)
                        } else {
                            Button {
                                store.dispatch("update_settings", payload: ["builtin_preset": id])
                            } label: {
                                Label("Gebruiken", systemImage: "checkmark")
                                    .lineLimit(1)
                                    .fixedSize(horizontal: true, vertical: false)
                            }
                            .buttonStyle(.bordered)
                            .controlSize(.regular)
                        }
                    }
                    .frame(minWidth: 108, alignment: .trailing)

                    Button {
                        pendingDeletePreset = id
                    } label: {
                        Image(systemName: "trash")
                            .foregroundStyle(.secondary)
                    }
                    .buttonStyle(.bordered)
                    .controlSize(.regular)
                    .help("Verwijderen")
                } else {
                    if recommended {
                        Button {
                            store.dispatch("update_settings", payload: ["builtin_preset": id])
                            store.installAIModel(preset: id)
                        } label: {
                            Label("Downloaden", systemImage: "arrow.down.circle")
                                .lineLimit(1)
                                .fixedSize(horizontal: true, vertical: false)
                        }
                        .buttonStyle(.borderedProminent)
                        .tint(store.appTint)
                        .controlSize(.regular)
                        .disabled(anyTaskActive)
                    } else {
                        Button {
                            store.dispatch("update_settings", payload: ["builtin_preset": id])
                            store.installAIModel(preset: id)
                        } label: {
                            Label("Downloaden", systemImage: "arrow.down.circle")
                                .lineLimit(1)
                                .fixedSize(horizontal: true, vertical: false)
                        }
                        .buttonStyle(.bordered)
                        .controlSize(.regular)
                        .disabled(anyTaskActive)
                    }
                }
            }
            .padding(.vertical, 3)
        }
    }

    // MARK: - Pane 3: Algemeen & Opnemen (100% Windows Parity + 1-Click macOS TCC Refresh!)

    private var generalPane: some View {
        Form {
            Section(store.l10n.t("language_label", fallback: "Taal van de app")) {
                Picker(selection: Binding(
                    get: { store.snapshot.settings.language },
                    set: { store.dispatch("update_settings", payload: ["language": $0]) }
                )) {
                    Text("\(store.l10n.t("language_auto", fallback: "Automatisch (systeemtaal)")) (\(store.l10n.nativeName(for: store.snapshot.detected_system_language)))")
                        .tag("auto")
                    Divider()
                    ForEach(store.l10n.languages) { lang in
                        Text(lang.native).tag(lang.code)
                    }
                } label: {
                    Label(store.l10n.t("language_label", fallback: "Taal van de app"), systemImage: "globe")
                }
            }

            Section("Opnamevoorkeuren") {
                Picker(selection: Binding(
                    get: { store.snapshot.settings.default_crop_mode },
                    set: { m in store.dispatch("update_settings", payload: ["default_crop_mode": m.jsonValue]) }
                )) {
                    Text(store.l10n.t("crop_smart_opt", fallback: "Zoom op klik (aanbevolen)")).tag(GSCropMode.smartZoom)
                    Text(store.l10n.t("crop_window_opt", fallback: "Actief venster")).tag(GSCropMode.activeWindow)
                    Text(store.l10n.t("crop_full_opt", fallback: "Volledig scherm")).tag(GSCropMode.fullScreen)
                } label: {
                    Label(store.l10n.t("default_crop", fallback: "Standaard uitsnede"), systemImage: "crop")
                }

                Toggle(isOn: Binding(
                    get: { store.snapshot.settings.capture_shortcuts },
                    set: { store.dispatch("update_settings", payload: ["capture_shortcuts": $0]) }
                )) {
                    Label(
                        store.l10n.t("capture_shortcuts", fallback: "Sneltoetsen (zoals ⌘S en ⌘C) ook als dia opnemen"),
                        systemImage: "command"
                    )
                }

                Toggle(isOn: Binding(
                    get: { store.snapshot.settings.dark_mode },
                    set: { store.dispatch("update_settings", payload: ["dark_mode": $0]) }
                )) {
                    Label("Donkere weergave", systemImage: "moon.fill")
                }

                Label(
                    store.l10n.t("password_privacy_note", fallback: "Wachtwoordvelden worden altijd automatisch onleesbaar gemaakt en nooit opgeslagen."),
                    systemImage: "lock.fill"
                )
                .font(.callout)
                .foregroundStyle(.secondary)
            }

            Section("Toestemming om op te nemen") {
                permissionRow(title: "Schermopname", icon: "rectangle.dashed.badge.record", granted: hasScreenPerm) {
                    MacRecorderService.requestScreenRecordingPermission()
                    if let u = URL(string: "x-apple.systempreferences:com.apple.preference.security?Privacy_ScreenCapture") {
                        NSWorkspace.shared.open(u)
                    }
                }
                permissionRow(title: "Toegankelijkheid", icon: "hand.tap.fill", granted: hasAccessPerm) {
                    if let u = URL(string: "x-apple.systempreferences:com.apple.preference.security?Privacy_Accessibility") {
                        NSWorkspace.shared.open(u)
                    }
                }

                if !hasScreenPerm || !hasAccessPerm {
                    HStack(spacing: 10) {
                        Text("Staat het vinkje al aan na een update? Vernieuw de koppeling met één klik.")
                            .font(.callout)
                            .foregroundStyle(.secondary)
                            .fixedSize(horizontal: false, vertical: true)
                        Spacer(minLength: 8)
                        Button {
                            store.resetPermissionsAndRelaunch()
                        } label: {
                            Label("Vernieuw & herstart", systemImage: "arrow.triangle.2.circlepath")
                                .lineLimit(1)
                                .fixedSize(horizontal: true, vertical: false)
                        }
                        .buttonStyle(.bordered)
                        .controlSize(.regular)
                    }
                }
            }
        }
        .formStyle(.grouped)
    }

    private func permissionRow(title: String, icon: String, granted: Bool, action: @escaping () -> Void) -> some View {
        LabeledContent {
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
        } label: {
            Label(title, systemImage: icon)
        }
    }

    // MARK: - Pane 4: Updates (Inline Progress, Zero Spinner Shift, Zero Jargon!)

    private var updatesPane: some View {
        Form {
            Section("Huidige versie") {
                LabeledContent {
                    HStack(spacing: 12) {
                        Text("v\(store.snapshot.app_version)")
                            .font(.body.weight(.semibold).monospacedDigit())
                            .lineLimit(1)
                            .fixedSize(horizontal: true, vertical: false)

                        // Button stays mounted inside ZStack so checking NEVER causes a 150pt jump!
                        ZStack {
                            Button {
                                Task { await store.checkForUpdates(manual: true) }
                            } label: {
                                Label(store.l10n.t("check_updates", fallback: "Controleren op updates"), systemImage: "arrow.clockwise")
                                    .lineLimit(1)
                                    .fixedSize(horizontal: true, vertical: false)
                                    .opacity(store.isCheckingUpdates ? 0 : 1)
                            }
                            .buttonStyle(.bordered)
                            .controlSize(.regular)
                            .disabled(store.isCheckingUpdates)

                            if store.isCheckingUpdates {
                                ProgressView()
                                    .controlSize(.small)
                            }
                        }
                        .fixedSize()
                    }
                } label: {
                    Label("GuideSlide", systemImage: "app.badge.checkmark")
                }

                Toggle(isOn: Binding(
                    get: { store.snapshot.settings.auto_check_updates },
                    set: { store.dispatch("update_settings", payload: ["auto_check_updates": $0]) }
                )) {
                    Label(
                        store.l10n.t("auto_check_updates", fallback: "Automatisch controleren op updates bij het opstarten"),
                        systemImage: "arrow.triangle.2.circlepath"
                    )
                }
            }

            if case .updateDownload(_, let ver, let frac, let msg) = store.activeTask {
                Section("Bijwerken naar v\(ver)") {
                    VStack(alignment: .leading, spacing: 8) {
                        HStack {
                            Text(msg)
                                .font(.body)
                            Spacer(minLength: 8)
                            Text("\(Int((frac * 100).rounded()))%")
                                .font(.callout.weight(.semibold).monospacedDigit())
                                .foregroundStyle(store.appTint)
                                .frame(minWidth: 38, alignment: .trailing)
                                .fixedSize(horizontal: true, vertical: false)
                        }
                        ProgressView(value: frac, total: 1.0)
                            .progressViewStyle(.linear)
                            .tint(store.appTint)
                        HStack {
                            Spacer()
                            Button {
                                store.cancelActiveTask()
                            } label: {
                                Label(store.l10n.t("cancel", fallback: "Annuleren"), systemImage: "xmark")
                                    .lineLimit(1)
                                    .fixedSize(horizontal: true, vertical: false)
                            }
                            .buttonStyle(.bordered)
                            .controlSize(.regular)
                        }
                    }
                    .padding(.vertical, 4)
                }
            } else if let info = store.updateInfo {
                Section("Status") {
                    if info.update_available {
                        HStack(spacing: 12) {
                            VStack(alignment: .leading, spacing: 4) {
                                Text("Nieuwe versie beschikbaar: v\(info.latest_version)")
                                    .font(.headline)
                                if !info.notes.isEmpty {
                                    Text(info.notes)
                                        .font(.callout)
                                        .foregroundStyle(.secondary)
                                        .fixedSize(horizontal: false, vertical: true)
                                }
                            }
                            Spacer(minLength: 8)
                            Button {
                                store.downloadAndInstallUpdate()
                            } label: {
                                Label("Nu bijwerken", systemImage: "arrow.down.circle.fill")
                                    .lineLimit(1)
                                    .fixedSize(horizontal: true, vertical: false)
                            }
                            .buttonStyle(.borderedProminent)
                            .tint(store.appTint)
                            .controlSize(.regular)
                        }
                        .padding(.vertical, 3)
                    } else {
                        Label("Je gebruikt de nieuwste versie (v\(info.current_version)).", systemImage: "checkmark.seal.fill")
                            .font(.body)
                            .foregroundStyle(.green)
                    }
                }
            }

            Section {
                Label("Elke update wordt automatisch op veiligheid gecontroleerd voordat GuideSlide bijwerkt.", systemImage: "checkmark.shield")
                    .font(.callout)
                    .foregroundStyle(.secondary)

                if let url = URL(string: "https://github.com/chendo24/Guideslide/releases") {
                    Link(destination: url) {
                        Label(store.l10n.t("open_releases", fallback: "Bekijk releases op GitHub"), systemImage: "arrow.up.right.square")
                            .font(.callout)
                    }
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
            payload["ai_custom_instructions"] = customInstructions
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
