import SwiftUI

struct LibraryView: View {
    @Bindable var store: GuideSlideStore
    @State private var query: String = ""
    @State private var hoveredDir: String?
    @State private var pendingDelete: GSLibraryEntry?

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
                            Label(store.l10n.t("import_manual", fallback: "Handleiding importeren…"), systemImage: "square.and.arrow.down")
                        }
                        .buttonStyle(.bordered)

                        Button {
                            store.dispatch("create_new_guide", payload: ["title": store.l10n.t("untitled_manual", fallback: "Nieuwe handleiding")], invalidateAllImages: true)
                            store.openEditorForCurrentGuide()
                        } label: {
                            Label(store.l10n.t("empty_manual", fallback: "+ Lege handleiding"), systemImage: "plus")
                        }
                        .buttonStyle(.borderedProminent)
                        .tint(store.appTint)
                    }
                }

                TextField(store.l10n.t("search_manual", fallback: "Zoek een handleiding…"), text: $query)
                    .textFieldStyle(.roundedBorder)
                    .frame(maxWidth: 360)

                if filtered.isEmpty {
                    if !query.isEmpty {
                        ContentUnavailableView.search(text: query)
                            .padding(.vertical, 48)
                    } else {
                        ContentUnavailableView {
                            Label(store.l10n.t("manuals", fallback: "Geen handleidingen"), systemImage: "doc.text.magnifyingglass")
                        } description: {
                            Text(store.l10n.t("no_manuals_found", fallback: "Geen handleidingen gevonden. Klik links op Nieuwe opname om te beginnen."))
                        } actions: {
                            Button(store.l10n.t("view_example", fallback: "Voorbeeld bekijken")) {
                                store.dispatch("load_demo_guide", invalidateAllImages: true)
                                store.openEditorForCurrentGuide()
                            }
                            .buttonStyle(.bordered)
                        }
                        .padding(.vertical, 48)
                    }
                } else {
                    LazyVGrid(columns: [GridItem(.adaptive(minimum: 250, maximum: 320), spacing: 18)], spacing: 18) {
                        ForEach(filtered) { item in
                            libraryCard(item)
                        }
                    }
                }
            }
            .padding(26)
        }
        .background(Color(nsColor: .windowBackgroundColor))
        .onAppear {
            store.dispatch("refresh_library")
        }
        .alert("Handleiding verwijderen?", isPresented: Binding(
            get: { pendingDelete != nil },
            set: { if !$0 { pendingDelete = nil } }
        )) {
            Button(store.l10n.t("delete", fallback: "Verwijderen"), role: .destructive) {
                if let item = pendingDelete {
                    store.dispatch("delete_library_guide", payload: ["dir_name": item.dir_name], invalidateAllImages: true, showMessageToast: true)
                }
                pendingDelete = nil
            }
            Button(store.l10n.t("cancel", fallback: "Annuleren"), role: .cancel) {
                pendingDelete = nil
            }
        } message: {
            Text("'\(pendingDelete?.title ?? "")' wordt blijvend verwijderd van je Mac.")
        }
    }

    private func libraryCard(_ item: GSLibraryEntry) -> some View {
        let isHovered = (hoveredDir == item.dir_name)

        return ZStack(alignment: .topTrailing) {
            Button {
                store.dispatch("open_library_guide", payload: ["dir_name": item.dir_name], invalidateAllImages: true)
                store.openEditorForCurrentGuide()
            } label: {
                VStack(alignment: .leading, spacing: 0) {
                    ZStack {
                        if item.has_cover {
                            AsyncCoverImageView(store: store, dirName: item.dir_name, revision: store.coverRevision)
                                .frame(maxWidth: .infinity, maxHeight: .infinity)
                        } else {
                            Color.secondary.opacity(0.08)
                            Image(systemName: "doc.richtext")
                                .font(.system(size: 26))
                                .foregroundStyle(.secondary)
                        }
                    }
                    .frame(maxWidth: .infinity)
                    .frame(height: 146)
                    .clipped()

                    VStack(alignment: .leading, spacing: 5) {
                        Text(item.title.isEmpty ? store.l10n.t("untitled_manual", fallback: "Naamloos") : item.title)
                            .font(.headline)
                            .foregroundStyle(.primary)
                            .lineLimit(1)
                        HStack {
                            Text("\(item.step_count) \(item.step_count == 1 ? store.l10n.t("dia_one", fallback: "dia") : store.l10n.t("dia_many", fallback: "dia's"))")
                                .font(.caption)
                                .foregroundStyle(.secondary)
                            Spacer()
                            Text(formattedDate(item.updated_at))
                                .font(.caption)
                                .foregroundStyle(.tertiary)
                        }
                    }
                    .padding(12)
                }
                .background(Color(nsColor: .controlBackgroundColor), in: RoundedRectangle(cornerRadius: 14, style: .continuous))
                .overlay(
                    RoundedRectangle(cornerRadius: 14, style: .continuous)
                        .strokeBorder(isHovered ? store.appTint.opacity(0.75) : Color.primary.opacity(0.08), lineWidth: isHovered ? 1.5 : 1)
                )
                .shadow(color: .black.opacity(isHovered ? 0.1 : 0.05), radius: isHovered ? 9 : 5, y: 2)
                .contentShape(RoundedRectangle(cornerRadius: 14, style: .continuous))
            }
            .buttonStyle(.plain)

            // Visible trackpad-friendly overflow menu (no hidden right-click only!)
            Menu {
                Button("Openen") {
                    store.dispatch("open_library_guide", payload: ["dir_name": item.dir_name], invalidateAllImages: true)
                    store.openEditorForCurrentGuide()
                }
                Button(store.l10n.t("duplicate", fallback: "Dupliceren")) {
                    store.dispatch("duplicate_library_guide", payload: ["dir_name": item.dir_name], invalidateAllImages: true, showMessageToast: true)
                    store.openEditorForCurrentGuide()
                }
                Divider()
                Button(store.l10n.t("delete", fallback: "Verwijderen"), role: .destructive) {
                    pendingDelete = item
                }
            } label: {
                Image(systemName: "ellipsis.circle.fill")
                    .font(.title3)
                    .symbolRenderingMode(.palette)
                    .foregroundStyle(.primary, Color(nsColor: .windowBackgroundColor).opacity(0.9))
                    .padding(8)
            }
            .menuStyle(.borderlessButton)
            .menuIndicator(.hidden)
            .fixedSize()
            .opacity(isHovered ? 1.0 : 0.72)
        }
        .onHover { h in hoveredDir = h ? item.dir_name : nil }
        .contextMenu {
            Button("Openen") {
                store.dispatch("open_library_guide", payload: ["dir_name": item.dir_name], invalidateAllImages: true)
                store.openEditorForCurrentGuide()
            }
            Button(store.l10n.t("duplicate", fallback: "Dupliceren")) {
                store.dispatch("duplicate_library_guide", payload: ["dir_name": item.dir_name], invalidateAllImages: true, showMessageToast: true)
                store.openEditorForCurrentGuide()
            }
            Divider()
            Button(store.l10n.t("delete", fallback: "Verwijderen"), role: .destructive) {
                pendingDelete = item
            }
        }
    }

    private func formattedDate(_ iso: String) -> String {
        let fmt = ISO8601DateFormatter()
        fmt.formatOptions = [.withInternetDateTime, .withFractionalSeconds]
        let date = fmt.date(from: iso) ?? ISO8601DateFormatter().date(from: iso)
        guard let date else { return String(iso.prefix(10)) }
        let df = DateFormatter()
        df.doesRelativeDateFormatting = true
        df.dateStyle = .medium
        df.timeStyle = .none
        return df.string(from: date)
    }
}
