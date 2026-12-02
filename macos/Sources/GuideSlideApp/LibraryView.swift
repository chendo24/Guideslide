import SwiftUI

struct LibraryView: View {
    @Bindable var store: GuideSlideStore
    @State private var query: String = ""

    private var filtered: [GSLibraryEntry] {
        let q = query.trimmingCharacters(in: .whitespacesAndNewlines).lowercased()
        if q.isEmpty { return store.snapshot.library }
        return store.snapshot.library.filter { $0.title.lowercased().contains(q) }
    }

    var body: some View {
        ScrollView {
            VStack(alignment: .leading, spacing: 20) {
                HStack(alignment: .bottom) {
                    VStack(alignment: .leading, spacing: 4) {
                        Text(store.l10n.t("manuals", fallback: "Handleidingen"))
                            .font(.largeTitle.weight(.bold))
                        Text(store.l10n.t("library_sub", fallback: "Al je handleidingen veilig en overzichtelijk op je eigen Mac."))
                            .foregroundStyle(.secondary)
                    }
                    Spacer()
                    HStack(spacing: 8) {
                        Button {
                            store.pickManualImport()
                        } label: {
                            Label(store.l10n.t("import_manual", fallback: "Importeren (.guideslide)…"), systemImage: "square.and.arrow.down")
                        }
                        .buttonStyle(.bordered)

                        Button {
                            store.dispatch("create_new_guide", payload: ["title": store.l10n.t("untitled_manual", fallback: "Nieuwe handleiding")], refreshImages: true)
                            store.screen = .editor
                        } label: {
                            Label(store.l10n.t("empty_manual", fallback: "+ Lege handleiding"), systemImage: "plus")
                        }
                        .buttonStyle(.borderedProminent)
                    }
                }

                TextField(store.l10n.t("search_manual", fallback: "Zoek een handleiding…"), text: $query)
                    .textFieldStyle(.roundedBorder)
                    .frame(maxWidth: 360)

                if filtered.isEmpty {
                    VStack(spacing: 12) {
                        Image(systemName: "doc.text.magnifyingglass")
                            .font(.system(size: 36))
                            .foregroundStyle(.secondary)
                        Text(store.l10n.t("no_manuals_found", fallback: "Geen handleidingen gevonden."))
                            .foregroundStyle(.secondary)
                        Button {
                            store.dispatch("load_demo_guide", refreshImages: true)
                            store.screen = .editor
                        } label: {
                            Label(store.l10n.t("view_example", fallback: "Voorbeeld bekijken"), systemImage: "sparkles")
                        }
                        .buttonStyle(.bordered)
                    }
                    .frame(maxWidth: .infinity)
                    .padding(.vertical, 60)
                } else {
                    LazyVGrid(columns: [GridItem(.adaptive(minimum: 250, maximum: 320), spacing: 18)], spacing: 18) {
                        ForEach(filtered) { item in
                            libraryCard(item)
                        }
                    }
                }
            }
            .padding(28)
        }
        .background(Color(nsColor: .windowBackgroundColor))
    }

    private func libraryCard(_ item: GSLibraryEntry) -> some View {
        VStack(alignment: .leading, spacing: 0) {
            ZStack {
                if item.has_cover, let img = store.coverImage(dirName: item.dir_name) {
                    Image(nsImage: img)
                        .resizable()
                        .aspectRatio(contentMode: .fill)
                } else {
                    Color.secondary.opacity(0.1)
                    Image(systemName: "doc.richtext")
                        .font(.system(size: 28))
                        .foregroundStyle(.secondary)
                }
            }
            .frame(height: 144)
            .clipped()

            VStack(alignment: .leading, spacing: 6) {
                Text(item.title.isEmpty ? store.l10n.t("untitled_manual", fallback: "Naamloos") : item.title)
                    .font(.headline)
                    .lineLimit(1)
                HStack {
                    Text("\(item.step_count) \(item.step_count == 1 ? store.l10n.t("dia_one", fallback: "dia") : store.l10n.t("dia_many", fallback: "dia's"))")
                        .font(.caption)
                        .foregroundStyle(.secondary)
                    Spacer()
                    Text(String(item.updated_at.prefix(10)))
                        .font(.caption)
                        .foregroundStyle(.tertiary)
                }
            }
            .padding(12)
        }
        .background(Color(nsColor: .controlBackgroundColor), in: RoundedRectangle(cornerRadius: 14, style: .continuous))
        .overlay(
            RoundedRectangle(cornerRadius: 14, style: .continuous)
                .strokeBorder(.primary.opacity(0.08), lineWidth: 1)
        )
        .shadow(color: .black.opacity(0.05), radius: 6, y: 2)
        .contentShape(Rectangle())
        .onTapGesture {
            store.dispatch("open_library_guide", payload: ["dir_name": item.dir_name], refreshImages: true)
            store.screen = .editor
            store.showCoverEditor = false
        }
        .contextMenu {
            Button("Openen") {
                store.dispatch("open_library_guide", payload: ["dir_name": item.dir_name], refreshImages: true)
                store.screen = .editor
            }
            Button("Dupliceren") {
                store.dispatch("duplicate_library_guide", payload: ["dir_name": item.dir_name], refreshImages: true, showMessageToast: true)
                store.screen = .editor
            }
            Divider()
            Button("Verwijderen", role: .destructive) {
                store.dispatch("delete_library_guide", payload: ["dir_name": item.dir_name], refreshImages: true, showMessageToast: true)
            }
        }
    }
}
