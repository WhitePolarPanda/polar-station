import SwiftUI
import PolarTmuxHostClient

struct ColumbusTreeEditor: View {
    @State var draft: ColumbusTreeDraft
    let question: String
    var base: ColumbusRevision? = nil
    @State var viewID: String
    let confirmed: (String) -> Void
    let search: ColumbusSearch
    let close: () -> Void
    @State private var selected: UUID?
    @State private var mounted = false
    @State private var saving = false
    @State private var error: String?
    @State private var requestID = UUID().uuidString
    @Environment(\.polarStationInterfaceTextScale) private var scale

    private func path(_ id: UUID?) -> [ColumbusTreeDraft.Topic] {
        var result: [ColumbusTreeDraft.Topic] = []
        var cursor = id
        while let item = draft.topics.first(where: { $0.id == cursor }), !result.contains(where: { $0.id == item.id }) {
            result.insert(item, at: 0)
            cursor = item.parent
        }
        return result
    }

    var body: some View {
        VStack(alignment: .leading, spacing: 12) {
            Text("Save results").font(.system(size: 20 * scale, weight: .semibold))
            Text("\(question) · Selected sessions: \(draft.members.count)").foregroundStyle(.secondary)
            if let targets = draft.targets, !targets.isEmpty {
                Menu("Target: " + ((draft.sequence ?? 0) == 0 ? "New tree" : draft.title)) {
                    Button("New tree") { choose(nil) }
                    ForEach(targets) { tree in Button(tree.title) { choose(tree.tree) } }
                }
            }
            LabeledContent("Result name") {
                TextField("Result name", text: Binding(get: { draft.result_name ?? question }, set: { draft.result_name = $0 })).labelsHidden()
            }
            LabeledContent("Classification tree") { TextField("Tree name", text: $draft.title).labelsHidden().disabled((draft.sequence ?? 0) > 0) }
            LabeledContent("Perspective") { TextField("Perspective", text: $draft.perspective).labelsHidden().disabled((draft.sequence ?? 0) > 0) }
            HStack(alignment: .top, spacing: 18) {
                VStack(alignment: .leading) {
                    Text("Topic tree").fontWeight(.semibold)
                    ScrollView {
                        VStack(alignment: .leading) {
                            ForEach(draft.topics) { item in
                                Button {
                                    selected = item.id
                                } label: {
                                    HStack {
                                        Text(path(item.id).map(\.title).joined(separator: " › ")).multilineTextAlignment(.leading)
                                        Spacer()
                                        Text(String(draft.members.filter { $0.contains(item.id) }.count))
                                    }.padding(4).background(selected == item.id ? Color.accentColor.opacity(0.16) : .clear)
                                }.buttonStyle(.plain)
                            }
                        }
                    }
                    Button("+ Add topic") {
                        let item = ColumbusTreeDraft.Topic(parent: selected)
                        draft.topics.append(item); selected = item.id
                    }
                }.frame(maxWidth: .infinity, alignment: .leading)
                Divider()
                ScrollView {
                    VStack(alignment: .leading, spacing: 10) {
                        if let i = draft.topics.firstIndex(where: { $0.id == selected }) {
                            TextField("Topic name", text: $draft.topics[i].title)
                            TextField("Description", text: $draft.topics[i].explanation, axis: .vertical)
                            Picker("Parent topic", selection: $draft.topics[i].parent) {
                                Text("Root").tag(nil as UUID?)
                                ForEach(draft.topics.filter { !path($0.id).contains(where: { $0.id == selected }) }) {
                                    Text(path($0.id).map(\.title).joined(separator: " › ")).tag(Optional($0.id))
                                }
                            }
                        }
                        Text(selected == nil ? "Unassigned sessions" : "Sessions in this topic").fontWeight(.semibold)
                        LazyVStack(alignment: .leading) {
                            ForEach($draft.members) { $member in
                                Toggle(member.title, isOn: Binding(
                                    get: { selected.map { member.contains($0) } ?? false },
                                    set: { enabled in if let selected { member.assign(selected, enabled: enabled) } }
                                )).toggleStyle(.checkbox).disabled(selected == nil)
                                ForEach(member.keywords ?? [], id: \.self) { word in
                                    Button("Remove keyword: " + word) { member.keywords?.removeAll { $0 == word } }
                                        .buttonStyle(.borderless)
                                }
                            }
                        }
                    }
                }.frame(maxWidth: .infinity, alignment: .leading)
            }
            if let error { Text(error).foregroundStyle(.red) }
            HStack {
                Text("Sessions: \(draft.members.count) · Topics: \(draft.topics.count)")
                Spacer()
                Button("Cancel", action: close)
                Button("Save", action: save).disabled([draft.result_name ?? question, draft.title].contains { $0.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty })
            }
        }.padding(20).font(.system(size: 14 * scale)).disabled(saving)
        .onAppear { mounted = true; selected = draft.topics.first?.id }
        .onDisappear { mounted = false }
        .onChange(of: draft) { _ in requestID = UUID().uuidString }
    }

    private func choose(_ tree: String?) {
        saving = true
        Task { @MainActor in
            defer { saving = false }
            do {
                let r = try await search(.init(draftFor: viewID, sources: draft.members.map(\.source), target: tree))
                guard mounted, let updated = r.draft, let view = r.view_id else { return }
                let previousName = draft.result_name
                draft = updated; draft.result_name = previousName ?? updated.result_name; viewID = view; selected = draft.topics.first?.id; error = nil
            } catch { self.error = error.localizedDescription }
        }
    }

    private func save() {
        saving = true
        Task { @MainActor in
            defer { saving = false }
            do {
                let result = try await search(.init(save: draft, view: viewID, base: base, requestID: requestID))
                guard mounted else { return }
                if result.kind == "active_tree" { confirmed(draft.id.uuidString); close() } else { error = result.code ?? "Could not save search" }
            } catch { self.error = error.localizedDescription }
        }
    }
}

struct ColumbusSavedResults: View {
    let search: ColumbusSearch
    let selected: ColumbusTreeSource?
    let open: (ColumbusTreeSource) -> Void
    @State private var entries: [ColumbusSavedResult] = []
    @State private var loading = true
    @State private var more = false
    @State private var error: String?
    @State private var request = 0

    var body: some View {
        ScrollView {
            LazyVStack(alignment: .leading, spacing: 6) {
                ForEach(entries) { item in
                    Button {
                        open(.result(item.id))
                    } label: {
                        VStack(alignment: .leading, spacing: 3) {
                            Text(item.title).fontWeight(.semibold)
                            let saved = Date(timeIntervalSince1970: Double(item.saved_ms) / 1000)
                            Text("\(item.count) sessions · \(saved.formatted(date: .abbreviated, time: .shortened))")
                                .foregroundStyle(.secondary)
                        }.padding(6).frame(maxWidth: .infinity, alignment: .leading).contentShape(Rectangle())
                    }.buttonStyle(.plain).background(selected == .result(item.id) ? Color.accentColor.opacity(0.17) : Color.clear)
                }
                if loading { ProgressView() }
                else if let error {
                    Text(error)
                    Button("Retry") { request += 1 }
                } else if entries.isEmpty {
                    Text("No saved results yet").fontWeight(.semibold)
                    Text("Select sessions in Search, then choose Save…").foregroundStyle(.secondary)
                } else if more {
                    Button("Show more") { request += 1 }
                }
            }
        }.task(id: request) {
            loading = true; error = nil
            do {
                let response = try await search(.init(savedResultsAfter: entries.last))
                try Task.checkCancellation()
                guard let rows = response.results else { throw CocoaError(.fileReadCorruptFile) }
                entries += rows
                more = response.more == true
            } catch {
                if Task.isCancelled { return }
                self.error = error.localizedDescription
            }
            loading = false
        }
    }
}
