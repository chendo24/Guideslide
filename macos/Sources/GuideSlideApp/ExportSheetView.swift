import AppKit
import SwiftUI

/// Export Sheet with 100% Windows parity (exact 6 cards in exact 2×3 order, uniform heights,
/// bottom Video settings strip, bottom Sjabloon picker, inline progress & completion state, zero jargon).
struct ExportSheetView: View {
    @Bindable var store: GuideSlideStore
    let onManageTemplates: () -> Void
    @Environment(\.dismiss) private var dismiss

    @State private var selectedProfileId: String = ""
    @State private var mp4Quality: String = "FullHd1080p"
    @State private var videoPace: String = "Normal"
    @State private var hoveredFormat: String?

    var body: some View {
        VStack(alignment: .leading, spacing: 14) {
            // Header
            VStack(alignment: .leading, spacing: 2) {
                Text(store.l10n.t("export_title", fallback: "Exporteren"))
                    .font(.title2.weight(.bold))
                Text(store.l10n.t("export_sub", fallback: "Kies het gewenste bestandstype — het gekozen sjabloon wordt automatisch toegepast."))
                    .font(.subheadline)
                    .foregroundStyle(.secondary)
            }

            if case .export(_, let fmt, let frac, let msg) = store.activeTask {
                // Inline Export Progress View (never hides progress behind a modal!)
                VStack(spacing: 14) {
                    Image(systemName: iconForFormat(fmt))
                        .font(.system(size: 36))
                        .foregroundStyle(store.appTint)
                    Text(msg)
                        .font(.headline)
                    ProgressView(value: frac, total: 1.0)
                        .progressViewStyle(.linear)
                        .tint(store.appTint)
                        .frame(maxWidth: 360)
                    Text("\(Int((frac * 100).rounded()))%")
                        .font(.caption.weight(.semibold).monospacedDigit())
                        .foregroundStyle(.secondary)
                    if fmt == "mp4" {
                        Button(store.l10n.t("cancel", fallback: "Annuleren")) {
                            store.cancelActiveTask()
                        }
                        .buttonStyle(.bordered)
                    }
                }
                .frame(maxWidth: .infinity)
                .padding(.vertical, 52)
            } else if let done = store.lastExportResult {
                // Crisp Completion State
                VStack(spacing: 14) {
                    Image(systemName: "checkmark.circle.fill")
                        .font(.system(size: 42))
                        .foregroundStyle(.green)
                    Text("Klaar! Bestand opgeslagen.")
                        .font(.headline)
                    Text(done.fileURL.lastPathComponent)
                        .font(.subheadline)
                        .foregroundStyle(.secondary)
                    HStack(spacing: 10) {
                        Button("Toon in Finder") {
                            NSWorkspace.shared.activateFileViewerSelecting([done.fileURL])
                        }
                        .buttonStyle(.bordered)

                        Button("Open bestand") {
                            NSWorkspace.shared.open(done.fileURL)
                        }
                        .buttonStyle(.bordered)

                        Button("Nog een export") {
                            store.lastExportResult = nil
                        }
                        .buttonStyle(.bordered)

                        Button("Gereed") {
                            store.lastExportResult = nil
                            dismiss()
                        }
                        .buttonStyle(.borderedProminent)
                        .tint(store.appTint)
                    }
                }
                .frame(maxWidth: .infinity)
                .padding(.vertical, 48)
            } else {
                // Exact same 6 Export Cards in exact same 2×3 order as Windows!
                let isEmpty = store.snapshot.project.steps.isEmpty
                if isEmpty {
                    Label("Voeg eerst minstens één dia toe voordat je exporteert.", systemImage: "info.circle")
                        .font(.caption)
                        .foregroundStyle(.orange)
                }

                LazyVGrid(columns: [GridItem(.flexible(), spacing: 10), GridItem(.flexible(), spacing: 10)], spacing: 10) {
                    exportCard(
                        id: "docx",
                        title: store.l10n.t("exp_docx_title", fallback: "Word (.docx)"),
                        desc: store.l10n.t("exp_docx_desc", fallback: "Bewerkbaar Word-document met genummerde stappen, afbeeldingen en jouw eigen sjabloon."),
                        icon: "doc.text.fill",
                        tint: .blue
                    )
                    exportCard(
                        id: "pdf",
                        title: store.l10n.t("exp_pdf_title", fallback: "PDF (.pdf)"),
                        desc: store.l10n.t("exp_pdf_desc", fallback: "Kant-en-klare handleiding met voorblad, genummerde afbeeldingen en paginanummers."),
                        icon: "doc.richtext.fill",
                        tint: .red
                    )
                    exportCard(
                        id: "pptx",
                        title: store.l10n.t("exp_pptx_title", fallback: "PowerPoint (.pptx)"),
                        desc: store.l10n.t("exp_pptx_desc", fallback: "Presentatie waarin je elke afbeelding, cirkel en tekst nog los kunt aanpassen."),
                        icon: "play.rectangle.on.rectangle.fill",
                        tint: .orange
                    )
                    exportCard(
                        id: "mp4",
                        title: store.l10n.t("exp_mp4_title", fallback: "Video (.mp4)"),
                        desc: store.l10n.t("exp_mp4_desc", fallback: "Automatische uitlegvideo met rustige zoom, klik-animatie en ondertiteling."),
                        icon: "film.fill",
                        tint: .purple
                    )
                    exportCard(
                        id: "html",
                        title: store.l10n.t("exp_html_title", fallback: "Webpagina (.html)"),
                        desc: store.l10n.t("exp_html_desc", fallback: "Eén los bestand dat iedereen direct in de browser kan bekijken of uitprinten."),
                        icon: "globe",
                        tint: .teal
                    )
                    exportCard(
                        id: "guideslide",
                        title: store.l10n.t("exp_gs_title", fallback: "GuideSlide (.guideslide)"),
                        desc: store.l10n.t("exp_gs_desc", fallback: "Deelbaar bestand met alle dia's en foto's zodat een collega verder kan werken."),
                        icon: "shippingbox.fill",
                        tint: .indigo
                    )
                }
                .disabled(isEmpty)
                .opacity(isEmpty ? 0.55 : 1.0)

                // Exact Windows Video-instellingen Panel (below the 6 cards!)
                VStack(alignment: .leading, spacing: 10) {
                    Text(store.l10n.t("video_settings_kicker", fallback: "VIDEO-INSTELLINGEN (ALLEEN VOOR .MP4)").uppercased())
                        .font(.system(size: 10, weight: .semibold))
                        .foregroundStyle(.secondary)

                    HStack(spacing: 8) {
                        qualityOption(id: "Standard720p", title: store.l10n.t("q_hd", fallback: "Standaard (HD)"), sub: store.l10n.t("q_hd_sub", fallback: "Klein bestand · Snel"))
                        qualityOption(id: "FullHd1080p", title: store.l10n.t("q_fhd", fallback: "Scherp (Full HD)"), sub: store.l10n.t("q_fhd_sub", fallback: "Aanbevolen"))
                        qualityOption(id: "Qhd1440p", title: store.l10n.t("q_qhd", fallback: "Extra scherp (2K)"), sub: store.l10n.t("q_qhd_sub", fallback: "Hoogste kwaliteit"))
                    }

                    VStack(alignment: .leading, spacing: 4) {
                        Text(store.l10n.t("video_pace_kicker", fallback: "TEMPO PER DIA IN VIDEO").uppercased())
                            .font(.system(size: 10, weight: .semibold))
                            .foregroundStyle(.secondary)
                        Picker("", selection: $videoPace) {
                            Text(store.l10n.t("pace_fast", fallback: "Vlot (3s)")).tag("Fast")
                            Text(store.l10n.t("pace_normal", fallback: "Normaal (4s)")).tag("Normal")
                            Text(store.l10n.t("pace_calm", fallback: "Rustig (6s)")).tag("Calm")
                        }
                        .pickerStyle(.segmented)
                        .labelsHidden()
                    }
                }
                .padding(12)
                .background(.quaternary.opacity(0.35), in: RoundedRectangle(cornerRadius: 11, style: .continuous))
            }

            Divider()

            // Footer (exact Windows order: Sjabloon picker + Sjablonen beheren… + Sluiten)
            HStack {
                HStack(spacing: 6) {
                    Circle()
                        .fill(selectedProfileColor)
                        .frame(width: 9, height: 9)
                    Text(store.l10n.t("template_label", fallback: "Sjabloon:"))
                        .font(.subheadline)
                        .foregroundStyle(.secondary)
                    Picker("", selection: $selectedProfileId) {
                        ForEach(store.snapshot.settings.profiles) { prof in
                            Text(prof.name).tag(prof.id)
                        }
                    }
                    .labelsHidden()
                    .frame(width: 170)
                }

                Button(store.l10n.t("manage_templates", fallback: "Sjablonen beheren…")) {
                    onManageTemplates()
                }
                .buttonStyle(.plain)
                .font(.caption.weight(.medium))
                .foregroundStyle(store.appTint)

                Spacer()

                Button("Sluiten") {
                    store.lastExportResult = nil
                    dismiss()
                }
                .keyboardShortcut(.cancelAction)
            }
        }
        .padding(20)
        .frame(width: 676)
        .onAppear {
            selectedProfileId = store.snapshot.settings.active_profile_id
            mp4Quality = store.snapshot.settings.mp4_quality
            videoPace = store.snapshot.settings.video_pace
        }
    }

    private var selectedProfileColor: Color {
        store.snapshot.settings.profiles
            .first(where: { $0.id == selectedProfileId })?
            .branding.swiftUIColor ?? store.appTint
    }

    private func exportCard(id: String, title: String, desc: String, icon: String, tint: Color) -> some View {
        let isHovered = (hoveredFormat == id)
        return Button {
            store.runExport(
                format: id,
                profileId: selectedProfileId.isEmpty ? nil : selectedProfileId,
                mp4Quality: mp4Quality,
                videoPace: videoPace
            )
        } label: {
            HStack(alignment: .top, spacing: 11) {
                Image(systemName: icon)
                    .font(.title3)
                    .foregroundStyle(tint)
                    .frame(width: 34, height: 34)
                    .background(tint.opacity(0.14), in: RoundedRectangle(cornerRadius: 8, style: .continuous))
                VStack(alignment: .leading, spacing: 3) {
                    Text(title)
                        .font(.subheadline.weight(.semibold))
                        .foregroundStyle(.primary)
                    Text(desc)
                        .font(.caption)
                        .foregroundStyle(.secondary)
                        .multilineTextAlignment(.leading)
                        .fixedSize(horizontal: false, vertical: true)
                }
                Spacer(minLength: 0)
            }
            .padding(11)
            .frame(maxWidth: .infinity, minHeight: 82, alignment: .topLeading)
            .background(
                Color(nsColor: .controlBackgroundColor),
                in: RoundedRectangle(cornerRadius: 11, style: .continuous)
            )
            .overlay(
                RoundedRectangle(cornerRadius: 11, style: .continuous)
                    .strokeBorder(isHovered ? store.appTint.opacity(0.75) : Color.primary.opacity(0.09), lineWidth: isHovered ? 1.5 : 1)
            )
            .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
        .onHover { h in hoveredFormat = h ? id : nil }
    }

    private func qualityOption(id: String, title: String, sub: String) -> some View {
        let active = (mp4Quality == id)
        return Button {
            mp4Quality = id
        } label: {
            VStack(alignment: .leading, spacing: 2) {
                Text(title)
                    .font(.caption.weight(.semibold))
                    .foregroundStyle(.primary)
                Text(sub)
                    .font(.caption2)
                    .foregroundStyle(.secondary)
            }
            .padding(.horizontal, 10)
            .padding(.vertical, 7)
            .frame(maxWidth: .infinity, alignment: .leading)
            .background(Color(nsColor: .controlBackgroundColor), in: RoundedRectangle(cornerRadius: 8, style: .continuous))
            .overlay(
                RoundedRectangle(cornerRadius: 8, style: .continuous)
                    .strokeBorder(active ? Color.primary : Color.primary.opacity(0.1), lineWidth: active ? 1.6 : 1)
            )
            .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
    }

    private func iconForFormat(_ fmt: String) -> String {
        switch fmt {
        case "docx": return "doc.text.fill"
        case "pdf": return "doc.richtext.fill"
        case "pptx": return "play.rectangle.on.rectangle.fill"
        case "mp4": return "film.fill"
        case "html": return "globe"
        default: return "shippingbox.fill"
        }
    }
}
