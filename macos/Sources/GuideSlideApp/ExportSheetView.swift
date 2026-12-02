import AppKit
import SwiftUI

/// Export Sheet with 100% Windows parity, macOS 26 Tahoe comfortable scale, crisp SF Symbols,
/// invariant sheet height (zero vertical jumps across states), and zero vertical text wrapping.
struct ExportSheetView: View {
    @Bindable var store: GuideSlideStore
    let onManageTemplates: () -> Void
    @Environment(\.dismiss) private var dismiss

    @State private var selectedProfileId: String = ""
    @State private var mp4Quality: String = "FullHd1080p"
    @State private var videoPace: String = "Normal"
    @State private var hoveredFormat: String?

    var body: some View {
        VStack(alignment: .leading, spacing: 16) {
            // Header
            HStack(spacing: 12) {
                Image(systemName: "square.and.arrow.up.circle.fill")
                    .font(.system(size: 32))
                    .foregroundStyle(store.appTint)
                    .fixedSize()
                VStack(alignment: .leading, spacing: 2) {
                    Text(store.l10n.t("export_title", fallback: "Exporteren"))
                        .font(.title2.weight(.bold))
                    Text(store.l10n.t("export_sub", fallback: "Kies het gewenste bestandstype — het gekozen sjabloon wordt automatisch toegepast."))
                        .font(.callout)
                        .foregroundStyle(.secondary)
                        .fixedSize(horizontal: false, vertical: true)
                }
            }

            // Fixed-minHeight state body prevents vertical sheet jump when exporting or finishing!
            Group {
                if case .export(_, let fmt, let frac, let msg) = store.activeTask {
                    VStack(spacing: 16) {
                        Image(systemName: iconForFormat(fmt))
                            .font(.system(size: 40))
                            .foregroundStyle(store.appTint)
                        Text(msg)
                            .font(.headline)
                        ProgressView(value: frac, total: 1.0)
                            .progressViewStyle(.linear)
                            .tint(store.appTint)
                            .frame(maxWidth: 380)
                        Text("\(Int((frac * 100).rounded()))%")
                            .font(.callout.weight(.semibold).monospacedDigit())
                            .foregroundStyle(.secondary)
                        if fmt == "mp4" {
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
                    .frame(maxWidth: .infinity, maxHeight: .infinity)
                } else if let done = store.lastExportResult {
                    VStack(spacing: 16) {
                        Image(systemName: "checkmark.circle.fill")
                            .font(.system(size: 46))
                            .foregroundStyle(.green)
                        Text("Klaar! Bestand opgeslagen.")
                            .font(.title3.weight(.bold))
                        Text(done.fileURL.lastPathComponent)
                            .font(.body)
                            .foregroundStyle(.secondary)
                            .lineLimit(1)
                            .truncationMode(.middle)
                        HStack(spacing: 10) {
                            Button {
                                NSWorkspace.shared.activateFileViewerSelecting([done.fileURL])
                            } label: {
                                Label("Toon in Finder", systemImage: "folder")
                                    .lineLimit(1)
                                    .fixedSize(horizontal: true, vertical: false)
                            }
                            .buttonStyle(.bordered)
                            .controlSize(.regular)

                            Button {
                                NSWorkspace.shared.open(done.fileURL)
                            } label: {
                                Label("Open bestand", systemImage: "arrow.up.forward.app")
                                    .lineLimit(1)
                                    .fixedSize(horizontal: true, vertical: false)
                            }
                            .buttonStyle(.bordered)
                            .controlSize(.regular)

                            Button {
                                store.lastExportResult = nil
                            } label: {
                                Label("Nog een export", systemImage: "arrow.counterclockwise")
                                    .lineLimit(1)
                                    .fixedSize(horizontal: true, vertical: false)
                            }
                            .buttonStyle(.bordered)
                            .controlSize(.regular)

                            Button {
                                store.lastExportResult = nil
                                dismiss()
                            } label: {
                                Label("Gereed", systemImage: "checkmark")
                                    .lineLimit(1)
                                    .fixedSize(horizontal: true, vertical: false)
                            }
                            .buttonStyle(.borderedProminent)
                            .tint(store.appTint)
                            .controlSize(.regular)
                        }
                    }
                    .frame(maxWidth: .infinity, maxHeight: .infinity)
                } else {
                    VStack(alignment: .leading, spacing: 14) {
                        let isEmpty = store.snapshot.project.steps.isEmpty
                        if isEmpty {
                            Label("Voeg eerst minstens één dia toe voordat je exporteert.", systemImage: "info.circle.fill")
                                .font(.callout)
                                .foregroundStyle(.orange)
                        }

                        // Exact same 6 Export Cards in exact same 2×3 order as Windows
                        LazyVGrid(
                            columns: [GridItem(.flexible(), spacing: 12), GridItem(.flexible(), spacing: 12)],
                            spacing: 12
                        ) {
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

                        // Exact Windows Video-instellingen Panel (below the 6 cards)
                        VStack(alignment: .leading, spacing: 12) {
                            Label(
                                store.l10n.t("video_settings_kicker", fallback: "VIDEO-INSTELLINGEN (ALLEEN VOOR .MP4)").uppercased(),
                                systemImage: "film"
                            )
                            .font(.subheadline.weight(.semibold))
                            .foregroundStyle(.secondary)

                            HStack(spacing: 10) {
                                qualityOption(
                                    id: "Standard720p",
                                    title: store.l10n.t("q_hd", fallback: "Standaard (HD)"),
                                    sub: store.l10n.t("q_hd_sub", fallback: "Klein bestand · Snel")
                                )
                                qualityOption(
                                    id: "FullHd1080p",
                                    title: store.l10n.t("q_fhd", fallback: "Scherp (Full HD)"),
                                    sub: store.l10n.t("q_fhd_sub", fallback: "Aanbevolen")
                                )
                                qualityOption(
                                    id: "Qhd1440p",
                                    title: store.l10n.t("q_qhd", fallback: "Extra scherp (2K)"),
                                    sub: store.l10n.t("q_qhd_sub", fallback: "Hoogste kwaliteit")
                                )
                            }

                            VStack(alignment: .leading, spacing: 6) {
                                Label(
                                    store.l10n.t("video_pace_kicker", fallback: "TEMPO PER DIA IN VIDEO").uppercased(),
                                    systemImage: "gauge.medium"
                                )
                                .font(.subheadline.weight(.semibold))
                                .foregroundStyle(.secondary)

                                Picker("", selection: $videoPace) {
                                    Text(store.l10n.t("pace_fast", fallback: "Vlot (3s)")).tag("Fast")
                                    Text(store.l10n.t("pace_normal", fallback: "Normaal (4s)")).tag("Normal")
                                    Text(store.l10n.t("pace_calm", fallback: "Rustig (6s)")).tag("Calm")
                                }
                                .pickerStyle(.segmented)
                                .labelsHidden()
                                .controlSize(.regular)
                            }
                        }
                        .padding(14)
                        .background(.quaternary.opacity(0.35), in: RoundedRectangle(cornerRadius: 12, style: .continuous))
                    }
                }
            }
            .frame(maxWidth: .infinity, minHeight: 455, alignment: .top)

            Divider()

            // Footer: every label & control explicitly fixedSize(horizontal: true) so NOTHING ever wraps vertically!
            HStack(spacing: 12) {
                Circle()
                    .fill(selectedProfileColor)
                    .frame(width: 10, height: 10)
                    .fixedSize()

                Text(store.l10n.t("template_label", fallback: "Sjabloon:"))
                    .font(.callout.weight(.medium))
                    .foregroundStyle(.secondary)
                    .lineLimit(1)
                    .fixedSize(horizontal: true, vertical: false)

                Picker("", selection: $selectedProfileId) {
                    ForEach(store.snapshot.settings.profiles) { prof in
                        Text(prof.name).tag(prof.id)
                    }
                }
                .labelsHidden()
                .controlSize(.regular)
                .frame(width: 185)
                .fixedSize(horizontal: true, vertical: false)

                Button {
                    onManageTemplates()
                } label: {
                    Label(store.l10n.t("manage_templates", fallback: "Sjablonen beheren…"), systemImage: "slider.horizontal.3")
                        .font(.callout.weight(.medium))
                        .lineLimit(1)
                        .fixedSize(horizontal: true, vertical: false)
                }
                .buttonStyle(.plain)
                .foregroundStyle(store.appTint)

                Spacer(minLength: 8)

                Button("Sluiten") {
                    store.lastExportResult = nil
                    dismiss()
                }
                .controlSize(.regular)
                .fixedSize(horizontal: true, vertical: false)
                .keyboardShortcut(.cancelAction)
            }
        }
        .padding(22)
        .frame(width: 720)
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
            HStack(alignment: .top, spacing: 12) {
                Image(systemName: icon)
                    .font(.title2)
                    .foregroundStyle(tint)
                    .frame(width: 40, height: 40)
                    .background(tint.opacity(0.14), in: RoundedRectangle(cornerRadius: 10, style: .continuous))
                    .fixedSize()
                VStack(alignment: .leading, spacing: 4) {
                    Text(title)
                        .font(.headline)
                        .foregroundStyle(.primary)
                        .lineLimit(1)
                    Text(desc)
                        .font(.callout)
                        .foregroundStyle(.secondary)
                        .multilineTextAlignment(.leading)
                        .fixedSize(horizontal: false, vertical: true)
                }
                Spacer(minLength: 0)
            }
            .padding(12)
            .frame(maxWidth: .infinity, minHeight: 96, maxHeight: .infinity, alignment: .topLeading)
            .background(
                Color(nsColor: .controlBackgroundColor),
                in: RoundedRectangle(cornerRadius: 12, style: .continuous)
            )
            .overlay(
                RoundedRectangle(cornerRadius: 12, style: .continuous)
                    .strokeBorder(isHovered ? store.appTint.opacity(0.8) : Color.primary.opacity(0.09), lineWidth: isHovered ? 1.6 : 1)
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
            HStack(spacing: 8) {
                VStack(alignment: .leading, spacing: 2) {
                    Text(title)
                        .font(.callout.weight(.semibold))
                        .foregroundStyle(.primary)
                        .lineLimit(1)
                    Text(sub)
                        .font(.subheadline)
                        .foregroundStyle(.secondary)
                        .lineLimit(1)
                }
                Spacer(minLength: 4)
                Image(systemName: active ? "checkmark.circle.fill" : "circle")
                    .font(.body)
                    .foregroundStyle(active ? store.appTint : Color.secondary.opacity(0.4))
                    .fixedSize()
            }
            .padding(.horizontal, 12)
            .padding(.vertical, 9)
            .frame(maxWidth: .infinity, alignment: .leading)
            .background(
                active ? store.appTint.opacity(0.09) : Color(nsColor: .controlBackgroundColor),
                in: RoundedRectangle(cornerRadius: 9, style: .continuous)
            )
            .overlay(
                RoundedRectangle(cornerRadius: 9, style: .continuous)
                    .strokeBorder(active ? store.appTint : Color.primary.opacity(0.1), lineWidth: active ? 1.6 : 1)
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
