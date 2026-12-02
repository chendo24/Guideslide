import AppKit
import SwiftUI

struct SettingsView: View {
    @Bindable var store: GuideSlideStore
    @Environment(\.dismiss) private var dismiss

    @State private var profileName: String = ""
    @State private var companyName: String = ""
    @State private var customInstructions: String = ""
    @State private var newProfileName: String = ""
    @State private var showNewProfilePrompt: Bool = false

    private let accentPresets: [(String, [UInt8])] = [
        ("Blauw", [37, 99, 235]),
        ("Indigo", [79, 70, 229]),
        ("Smaragd", [5, 150, 105]),
        ("Teal", [13, 148, 136]),
        ("Koraal", [225, 29, 72]),
        ("Oranje", [234, 88, 12]),
        ("Leigrijs", [51, 65, 85])
    ]

    var body: some View {
        VStack(spacing: 0) {
            HStack {
                Text(store.l10n.t("settings", fallback: "Instellingen"))
                    .font(.title2.weight(.bold))
                Spacer()
                Button {
                    dismiss()
                } label: {
                    Image(systemName: "xmark.circle.fill")
                        .font(.title2)
                        .foregroundStyle(.secondary)
                }
                .buttonStyle(.plain)
            }
            .padding(.horizontal, 20)
            .padding(.top, 16)
            .padding(.bottom, 10)

            TabView(selection: $store.settingsTab) {
                brandingTab
                    .tabItem { Label("Sjablonen", systemImage: "paintbrush") }
                    .tag(0)

                aiTab
                    .tabItem { Label(store.l10n.t("ai_assistant", fallback: "Schrijfhulp"), systemImage: "sparkles") }
                    .tag(1)

                generalTab
                    .tabItem { Label("Algemeen & Taal", systemImage: "gearshape") }
                    .tag(2)

                updatesTab
                    .tabItem { Label("Updates", systemImage: "arrow.down.circle") }
                    .tag(3)
            }
            .padding(.horizontal, 16)
            .padding(.bottom, 16)
        }
        .frame(width: 680, height: 520)
        .onAppear { syncDrafts() }
        .onChange(of: store.snapshot.settings.active_profile_id) { _, _ in syncDrafts() }
        .alert("Nieuw sjabloon", isPresented: $showNewProfilePrompt) {
            TextField("Naam van sjabloon", text: $newProfileName)
            Button("Aanmaken") {
                store.dispatch("create_profile", payload: ["name": newProfileName], showMessageToast: true)
                newProfileName = ""
                syncDrafts()
            }
            Button("Annuleren", role: .cancel) { newProfileName = "" }
        }
    }

    private func syncDrafts() {
        let s = store.snapshot.settings
        if let active = s.profiles.first(where: { $0.id == s.active_profile_id }) {
            profileName = active.name
            companyName = active.branding.company_name
        }
        customInstructions = s.ai.custom_instructions
    }

    // MARK: - Tab 0: Templates & Branding (.gsconfig)

    private var brandingTab: some View {
        ScrollView {
            VStack(alignment: .leading, spacing: 16) {
                GroupBox("Actief sjabloon") {
                    VStack(alignment: .leading, spacing: 10) {
                        HStack {
                            Picker("Sjabloon", selection: Binding(
                                get: { store.snapshot.settings.active_profile_id },
                                set: { store.dispatch("select_profile", payload: ["profile_id": $0], refreshImages: true) }
                            )) {
                                ForEach(store.snapshot.settings.profiles) { p in
                                    Text(p.name).tag(p.id)
                                }
                            }
                            .frame(maxWidth: 260)

                            Button("+ Nieuw") { showNewProfilePrompt = true }
                                .buttonStyle(.bordered)
                                .controlSize(.small)

                            if store.snapshot.settings.profiles.count > 1 {
                                Button("Verwijder", role: .destructive) {
                                    store.dispatch("delete_profile", payload: ["profile_id": store.snapshot.settings.active_profile_id], refreshImages: true, showMessageToast: true)
                                }
                                .buttonStyle(.bordered)
                                .controlSize(.small)
                            }
                        }

                        HStack(spacing: 12) {
                            TextField("Sjabloonnaam", text: $profileName)
                                .textFieldStyle(.roundedBorder)
                                .onSubmit { saveBrandingText() }
                            TextField("Bedrijfs- of teamnaam", text: $companyName)
                                .textFieldStyle(.roundedBorder)
                                .onSubmit { saveBrandingText() }
                            Button("Opslaan") { saveBrandingText() }
                                .buttonStyle(.borderedProminent)
                                .controlSize(.small)
                        }

                        // Accent color swatches
                        HStack(spacing: 10) {
                            Text("Accentkleur:")
                                .font(.caption)
                                .foregroundStyle(.secondary)
                            ForEach(accentPresets, id: \.0) { name, rgb in
                                let isSelected = store.snapshot.settings.branding.accent_color == rgb
                                Button {
                                    store.dispatch("update_settings", payload: ["accent_color": rgb], refreshImages: true)
                                } label: {
                                    Circle()
                                        .fill(Color(red: Double(rgb[0]) / 255, green: Double(rgb[1]) / 255, blue: Double(rgb[2]) / 255))
                                        .frame(width: 22, height: 22)
                                        .overlay(
                                            Circle().strokeBorder(isSelected ? Color.primary : Color.clear, lineWidth: 2.5)
                                        )
                                }
                                .buttonStyle(.plain)
                                .help(name)
                            }
                        }
                    }
                    .padding(6)
                }

                GroupBox("Logo, Word- & PowerPoint-huisstijl") {
                    VStack(alignment: .leading, spacing: 10) {
                        HStack {
                            Button {
                                store.importBrandFileWithPanel()
                            } label: {
                                Label("Logo, Word (.docx) of PowerPoint (.pptx/.potx) importeren…", systemImage: "square.and.arrow.down")
                            }
                            .buttonStyle(.borderedProminent)
                            .controlSize(.small)

                            if store.snapshot.settings.branding.logo_path != nil || store.snapshot.settings.branding.docx_template_path != nil || store.snapshot.settings.branding.pptx_template_path != nil {
                                Button("Alles wissen") {
                                    store.dispatch("clear_brand", payload: ["target": "all"], refreshImages: true, showMessageToast: true)
                                }
                                .buttonStyle(.bordered)
                                .controlSize(.small)
                            }
                        }
                        HStack(spacing: 14) {
                            statusPill(label: "Logo", value: store.snapshot.settings.branding.logo_source_name)
                            statusPill(label: "Word", value: store.snapshot.settings.branding.docx_source_name)
                            statusPill(label: "PowerPoint", value: store.snapshot.settings.branding.pptx_source_name)
                        }
                    }
                    .padding(6)
                }

                GroupBox("Sjablonen delen tussen Mac & Windows (.gsconfig)") {
                    HStack {
                        Button {
                            store.exportSettingsBundleWithPanel()
                        } label: {
                            Label("Sjablonen exporteren (.gsconfig)", systemImage: "square.and.arrow.up")
                        }
                        .buttonStyle(.bordered)

                        Button {
                            store.pickSettingsBundleImport()
                        } label: {
                            Label("Sjablonen importeren (.gsconfig)", systemImage: "square.and.arrow.down")
                        }
                        .buttonStyle(.bordered)
                    }
                    .padding(6)
                }
            }
            .padding(12)
        }
    }

    private func statusPill(label: String, value: String?) -> some View {
        HStack(spacing: 4) {
            Image(systemName: value != nil ? "checkmark.circle.fill" : "circle.dashed")
                .foregroundStyle(value != nil ? .green : .secondary)
            Text("\(label): \(value ?? "Standaard")")
                .font(.caption)
                .lineLimit(1)
        }
    }

    private func saveBrandingText() {
        store.dispatch("update_settings", payload: [
            "profile_name": profileName,
            "company_name": companyName
        ], showMessageToast: true)
    }

    // MARK: - Tab 1: Local AI (Apple Silicon Metal GPU)

    private var aiTab: some View {
        ScrollView {
            VStack(alignment: .leading, spacing: 14) {
                HStack {
                    Image(systemName: "cpu.fill")
                        .foregroundStyle(.purple)
                    Text("100% lokale schrijfhulp · Versnelling: \(store.snapshot.ai_backend)")
                        .font(.subheadline.weight(.semibold))
                    Spacer()
                }
                .padding(10)
                .background(.purple.opacity(0.1), in: RoundedRectangle(cornerRadius: 10))

                GroupBox("Lokaal taalmodel (Qwen 2.5)") {
                    VStack(spacing: 10) {
                        modelRow(id: "Qwen05B", title: "Snel & licht (0.5B)", detail: "~400 MB · Ideaal voor snelle controle")
                        Divider()
                        modelRow(id: "Qwen15B", title: "Aanbevolen (1.5B)", detail: "~1,1 GB · Beste balans snelheid & tekstkwaliteit")
                        Divider()
                        modelRow(id: "Qwen3B", title: "Extra slim & grondig (3B)", detail: "~2,0 GB · Razendsnel op Apple Silicon Metal GPU")
                    }
                    .padding(6)
                }

                GroupBox("Schrijfstijl & extra aanwijzingen") {
                    VStack(alignment: .leading, spacing: 10) {
                        Picker("Toon", selection: Binding(
                            get: { store.snapshot.settings.ai.tone },
                            set: { store.dispatch("update_settings", payload: ["ai_tone": $0]) }
                        )) {
                            Text("Vriendelijk (je/jij)").tag("Vriendelijk (je/jij)")
                            Text("Formeel (u)").tag("Formeel (u)")
                            Text("Kort & zakelijk").tag("Kort & zakelijk")
                        }
                        .frame(maxWidth: 320)

                        TextField("Vaste instructies (bijv. vakjargon of doelgroep)…", text: $customInstructions)
                            .textFieldStyle(.roundedBorder)
                            .onSubmit {
                                store.dispatch("update_settings", payload: ["custom_instructions": customInstructions])
                            }
                    }
                    .padding(6)
                }
            }
            .padding(12)
        }
    }

    private func modelRow(id: String, title: String, detail: String) -> some View {
        let installed = store.snapshot.ai_installed[id] ?? false
        let selected = store.snapshot.settings.ai.builtin_preset == id
        return HStack {
            VStack(alignment: .leading, spacing: 2) {
                HStack(spacing: 6) {
                    Text(title).font(.subheadline.weight(.semibold))
                    if installed {
                        Text("Geïnstalleerd")
                            .font(.caption2.weight(.semibold))
                            .foregroundStyle(.green)
                            .padding(.horizontal, 6)
                            .padding(.vertical, 2)
                            .background(.green.opacity(0.14), in: Capsule())
                    }
                }
                Text(detail).font(.caption).foregroundStyle(.secondary)
            }
            Spacer()
            if installed {
                if !selected {
                    Button("Gebruik") {
                        store.dispatch("update_settings", payload: ["builtin_preset": id])
                    }
                    .buttonStyle(.borderedProminent)
                    .controlSize(.small)
                } else {
                    Text("Actief")
                        .font(.caption.weight(.semibold))
                        .foregroundStyle(.secondary)
                }
                Button(role: .destructive) {
                    store.dispatch("delete_builtin_ai", payload: ["preset": id], showMessageToast: true)
                } label: {
                    Image(systemName: "trash")
                }
                .buttonStyle(.bordered)
                .controlSize(.small)
            } else {
                Button("Downloaden") {
                    store.dispatch("update_settings", payload: ["builtin_preset": id])
                    store.installAIModel(preset: id)
                }
                .buttonStyle(.borderedProminent)
                .controlSize(.small)
            }
        }
    }

    // MARK: - Tab 2: General, 20 Languages & macOS Permissions

    private var generalTab: some View {
        ScrollView {
            VStack(alignment: .leading, spacing: 14) {
                GroupBox(store.l10n.t("language_label", fallback: "Taal van de app (20 talen)")) {
                    VStack(alignment: .leading, spacing: 8) {
                        Picker("", selection: Binding(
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
                        .labelsHidden()
                        .frame(maxWidth: 340)
                        Text("Detecteert automatisch de taal van macOS en stuurt zowel de interface als de lokale schrijfhulp aan.")
                            .font(.caption)
                            .foregroundStyle(.secondary)
                    }
                    .padding(6)
                }

                GroupBox("Weergave & Opname-instellingen") {
                    VStack(alignment: .leading, spacing: 10) {
                        Toggle("Donkere modus", isOn: Binding(
                            get: { store.snapshot.settings.dark_mode },
                            set: { store.dispatch("update_settings", payload: ["dark_mode": $0]) }
                        ))
                        Toggle("Sneltoetsen vastleggen (Cmd+C / Cmd+V / Cmd+S)", isOn: Binding(
                            get: { store.snapshot.settings.capture_shortcuts },
                            set: { store.dispatch("update_settings", payload: ["capture_shortcuts": $0]) }
                        ))
                        Toggle("Standaard Smart Zoom op nieuwe opnames", isOn: Binding(
                            get: { store.snapshot.settings.default_crop_mode.modeTag == "SmartZoom" },
                            set: { isZoom in
                                store.dispatch("update_settings", payload: [
                                    "default_crop_mode": isZoom ? "SmartZoom" : "FullScreen"
                                ])
                            }
                        ))
                    }
                    .padding(6)
                }

                GroupBox("macOS Opnamemachtigingen") {
                    VStack(alignment: .leading, spacing: 8) {
                        permissionRow(
                            title: "Schermopname (ScreenCaptureKit)",
                            granted: MacRecorderService.hasScreenRecordingPermission()
                        ) {
                            MacRecorderService.requestScreenRecordingPermission()
                            if let u = URL(string: "x-apple.systempreferences:com.apple.preference.security?Privacy_ScreenCapture") {
                                NSWorkspace.shared.open(u)
                            }
                        }
                        permissionRow(
                            title: "Toegankelijkheid (knoppen & velden herkennen)",
                            granted: MacRecorderService.hasAccessibilityPermission()
                        ) {
                            MacRecorderService.requestAccessibilityPermission()
                            if let u = URL(string: "x-apple.systempreferences:com.apple.preference.security?Privacy_Accessibility") {
                                NSWorkspace.shared.open(u)
                            }
                        }
                    }
                    .padding(6)
                }
            }
            .padding(12)
        }
    }

    private func permissionRow(title: String, granted: Bool, action: @escaping () -> Void) -> some View {
        HStack {
            Image(systemName: granted ? "checkmark.circle.fill" : "exclamationmark.triangle.fill")
                .foregroundStyle(granted ? .green : .orange)
            Text(title).font(.subheadline)
            Spacer()
            if granted {
                Text("Toegestaan").font(.caption).foregroundStyle(.secondary)
            } else {
                Button("Open Systeeminstellingen", action: action)
                    .buttonStyle(.bordered)
                    .controlSize(.small)
            }
        }
    }

    // MARK: - Tab 3: Open-Source OTA Updates

    private var updatesTab: some View {
        VStack(alignment: .leading, spacing: 16) {
            GroupBox("Open-source automatische updates (chendo24/Guideslide)") {
                VStack(alignment: .leading, spacing: 12) {
                    HStack {
                        VStack(alignment: .leading, spacing: 3) {
                            Text("GuideSlide v\(store.snapshot.app_version) · macOS Apple Silicon (ARM64)")
                                .font(.headline)
                            Text("Open-source (MIT) · SHA-256 geverifieerde updates rechtstreeks vanaf GitHub Releases.")
                                .font(.caption)
                                .foregroundStyle(.secondary)
                        }
                        Spacer()
                        Button("Nu controleren") {
                            Task { await store.checkForUpdates(manual: true) }
                        }
                        .buttonStyle(.bordered)
                    }

                    Toggle("Automatisch controleren op updates bij starten", isOn: Binding(
                        get: { store.snapshot.settings.auto_check_updates },
                        set: { store.dispatch("update_settings", payload: ["auto_check_updates": $0]) }
                    ))

                    if let info = store.updateInfo {
                        Divider()
                        if info.update_available {
                            HStack {
                                VStack(alignment: .leading, spacing: 2) {
                                    Text("Nieuwe versie beschikbaar: v\(info.latest_version)")
                                        .font(.subheadline.weight(.semibold))
                                        .foregroundStyle(.blue)
                                    Text(info.notes).font(.caption).foregroundStyle(.secondary)
                                }
                                Spacer()
                                Button("Download & open DMG") {
                                    store.downloadAndInstallUpdate()
                                }
                                .buttonStyle(.borderedProminent)
                            }
                        } else {
                            Label("Je gebruikt de nieuwste versie (v\(info.current_version)).", systemImage: "checkmark.seal.fill")
                                .foregroundStyle(.green)
                        }
                    }

                    if let ghURL = URL(string: "https://github.com/chendo24/Guideslide") {
                        Link("Bekijk open-source broncode op GitHub →", destination: ghURL)
                            .font(.caption)
                    }
                }
                .padding(8)
            }
            Spacer()
        }
        .padding(12)
    }
}
