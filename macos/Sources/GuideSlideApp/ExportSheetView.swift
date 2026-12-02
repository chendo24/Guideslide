import SwiftUI

struct ExportSheetView: View {
    @Bindable var store: GuideSlideStore
    @Environment(\.dismiss) private var dismiss

    @State private var selectedProfileId: String = ""
    @State private var mp4Quality: String = "FullHd1080p"
    @State private var videoPace: String = "Normal"

    var body: some View {
        VStack(alignment: .leading, spacing: 18) {
            HStack {
                VStack(alignment: .leading, spacing: 2) {
                    Text(store.l10n.t("export_modal_title", fallback: "Handleiding exporteren"))
                        .font(.title2.weight(.bold))
                    Text(store.l10n.t("export_modal_sub", fallback: "Kies een formaat — klaar om te delen op macOS én Windows."))
                        .font(.subheadline)
                        .foregroundStyle(.secondary)
                }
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

            // Template Profile Selector
            HStack {
                Label(store.l10n.t("template_profile", fallback: "Sjabloon & huisstijl"), systemImage: "paintbrush")
                    .font(.subheadline.weight(.medium))
                Spacer()
                Picker("", selection: $selectedProfileId) {
                    ForEach(store.snapshot.settings.profiles) { prof in
                        Text(prof.name).tag(prof.id)
                    }
                }
                .labelsHidden()
                .frame(width: 220)
            }
            .padding(10)
            .background(.quaternary.opacity(0.4), in: RoundedRectangle(cornerRadius: 10))

            // 6 Export Format Cards in a crisp 2-column grid (zero vertical scrolling!)
            LazyVGrid(columns: [GridItem(.flexible(), spacing: 12), GridItem(.flexible(), spacing: 12)], spacing: 12) {
                exportCard(
                    title: "Word (.docx)",
                    desc: "Bewerkbaar document met huisstijl en logo.",
                    icon: "doc.text.fill",
                    tint: .blue
                ) {
                    run("docx")
                }

                exportCard(
                    title: "PDF (.pdf)",
                    desc: "Direct klaar om te mailen of printen.",
                    icon: "doc.richtext.fill",
                    tint: .red
                ) {
                    run("pdf")
                }

                exportCard(
                    title: "PowerPoint (.pptx)",
                    desc: "Elke dia netjes op een eigen slide met kader.",
                    icon: "play.rectangle.on.rectangle.fill",
                    tint: .orange
                ) {
                    run("pptx")
                }

                exportCard(
                    title: "Webpagina (.html)",
                    desc: "Interactieve handleiding in één los bestand.",
                    icon: "globe",
                    tint: .teal
                ) {
                    run("html")
                }

                exportCard(
                    title: "GuideSlide (.guideslide)",
                    desc: "Deelbaar bestand met alle dia's en foto's voor collega's op Mac en Windows.",
                    icon: "shippingbox.fill",
                    tint: .indigo
                ) {
                    run("guideslide")
                }

                // Video MP4 card with hardware H.264 options
                VStack(alignment: .leading, spacing: 8) {
                    HStack(spacing: 10) {
                        Image(systemName: "film.fill")
                            .font(.title2)
                            .foregroundStyle(.purple)
                            .frame(width: 34, height: 34)
                            .background(.purple.opacity(0.12), in: RoundedRectangle(cornerRadius: 8))
                        VStack(alignment: .leading, spacing: 2) {
                            Text("Video (.mp4)")
                                .font(.headline)
                            Text("Apple Silicon hardware H.264 walkthrough.")
                                .font(.caption)
                                .foregroundStyle(.secondary)
                        }
                    }
                    HStack(spacing: 8) {
                        Picker("", selection: $mp4Quality) {
                            Text("720p").tag("Standard720p")
                            Text("1080p").tag("FullHd1080p")
                            Text("1440p").tag("Qhd1440p")
                        }
                        .labelsHidden()
                        .controlSize(.small)

                        Picker("", selection: $videoPace) {
                            Text("Vlot").tag("Fast")
                            Text("Normaal").tag("Normal")
                            Text("Rustig").tag("Calm")
                        }
                        .labelsHidden()
                        .controlSize(.small)

                        Spacer()

                        Button("Exporteer") {
                            run("mp4")
                        }
                        .buttonStyle(.borderedProminent)
                        .tint(.purple)
                        .controlSize(.small)
                    }
                }
                .padding(12)
                .frame(maxWidth: .infinity, alignment: .leading)
                .background(Color(nsColor: .controlBackgroundColor), in: RoundedRectangle(cornerRadius: 12))
                .overlay(RoundedRectangle(cornerRadius: 12).strokeBorder(.primary.opacity(0.08)))
            }
        }
        .padding(22)
        .frame(width: 660)
        .onAppear {
            selectedProfileId = store.snapshot.settings.active_profile_id
            mp4Quality = store.snapshot.settings.mp4_quality
            videoPace = store.snapshot.settings.video_pace
        }
    }

    private func exportCard(
        title: String,
        desc: String,
        icon: String,
        tint: Color,
        action: @escaping () -> Void
    ) -> some View {
        Button(action: action) {
            HStack(alignment: .top, spacing: 12) {
                Image(systemName: icon)
                    .font(.title2)
                    .foregroundStyle(tint)
                    .frame(width: 36, height: 36)
                    .background(tint.opacity(0.12), in: RoundedRectangle(cornerRadius: 9))
                VStack(alignment: .leading, spacing: 3) {
                    Text(title)
                        .font(.headline)
                        .foregroundStyle(.primary)
                    Text(desc)
                        .font(.caption)
                        .foregroundStyle(.secondary)
                        .multilineTextAlignment(.leading)
                        .fixedSize(horizontal: false, vertical: true)
                }
                Spacer(minLength: 0)
            }
            .padding(12)
            .frame(maxWidth: .infinity, minHeight: 84, alignment: .topLeading)
            .background(Color(nsColor: .controlBackgroundColor), in: RoundedRectangle(cornerRadius: 12))
            .overlay(RoundedRectangle(cornerRadius: 12).strokeBorder(.primary.opacity(0.08)))
        }
        .buttonStyle(.plain)
    }

    private func run(_ format: String) {
        store.runExport(
            format: format,
            profileId: selectedProfileId.isEmpty ? nil : selectedProfileId,
            mp4Quality: mp4Quality,
            videoPace: videoPace
        )
    }
}
