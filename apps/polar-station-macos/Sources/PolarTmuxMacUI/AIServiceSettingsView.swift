import PolarTmuxHostClient
import SwiftUI

/// Shared Host projection, embedded in the management, Voice and summary pages.
@MainActor public struct AIServiceSettingsView: View {
    private struct Row: Decodable {
        var id: String?
        var name: String
        var label: String
        var enabled: Bool
        var kind, title, model, adapter, format, connection: String?
        var destination, base_url, impact, confirmation, summary_model: String?
        var has_key: Bool?
    }
    private struct Adapter: Decodable, Identifiable {
        let id, label: String
    }
    private struct Catalog: Decodable {
        var revision: UInt64
        var adapters: [Adapter]
        var connections, choices: [Row]
        var asr, editing, hint: String
    }
    private struct Draft {
        var connection = ""
        var previous = ""
        var connectionName = ""
        var url = ""
        var key = ""
        var gateway = false
        var editConnection = false
        var removeKey = false
        var name = ""
        var model = ""
        var api = "audio_transcriptions"
        var wav = false
        var reuse: Bool { !connection.isEmpty && !editConnection }
        var fields: [String: Any] {
            ["connection":connection, "previous":previous, "connection_name":connectionName,
             "base_url":reuse ? "" : url, "api_key":reuse ? "" : key, "remove_key":removeKey,
             "destination":gateway ? "gateway" : "direct", "adapter":api, "name":name,
             "model":model, "format":wav ? "wav" : "webm"]
        }
    }
    private let purpose: String
    private let allowedAdapters: [String]?
    private let profileSaved: (String) -> Void
    private let manage: () -> Void
    private let changed: (Bool) -> Void
    @Binding private var summary: String?
    @State private var client = VoiceClient()
    @State private var catalog: Catalog?
    @State private var draft = Draft()
    @State private var editing = false
    @State private var busy = false
    @State private var message = ""
    @State private var generation = UUID()

    public init(purpose: String = "manage", summary: Binding<String?> = .constant(nil),
                manage: @escaping () -> Void = {}, changed: @escaping (Bool) -> Void = { _ in },
                allowedAdapters: [String]? = nil, profileSaved: @escaping (String) -> Void = { _ in }) {
        self.purpose = purpose
        self.allowedAdapters = allowedAdapters
        self.profileSaved = profileSaved
        self._summary = summary
        self.manage = manage
        self.changed = changed
    }

    public var body: some View {
        VStack(alignment: .leading, spacing: 12) {
            if let catalog {
                if purpose == "manage" {
                    management(catalog)
                } else {
                    choices(catalog)
                    Button("AI services", action: manage)
                    Text(catalog.hint).font(.caption).foregroundStyle(.secondary)
                }
            } else if !busy {
                Button("Reload AI services") { Task { await send("ai_services") } }
            }
            if busy { ProgressView().controlSize(.small) }
            if !message.isEmpty { Text(message).font(.callout).textSelection(.enabled) }
        }
        .disabled(busy)
        .task(id: purpose) { await send("ai_services") }
        .onDisappear { generation = UUID(); busy = false; cancel() }
    }

    @ViewBuilder private func choices(_ data: Catalog) -> some View {
        let kind = purpose == "summary" ? "editing" : purpose
        let items = data.choices.filter { $0.kind == kind && (purpose != "summary" || $0.summary_model != nil) }
        let selection = purpose == "summary" ? summary ?? "" : kind == "asr" ? data.asr : data.editing
        if !selection.isEmpty && !items.contains(where: { (purpose == "summary" ? $0.summary_model : $0.name) == selection }) {
            Text("Unavailable selection · \(selection)").foregroundStyle(.secondary)
        }
        ForEach(items.indices, id: \.self) { index in
            let row = items[index]
            let selected = (purpose == "summary" ? row.summary_model : row.name) == selection
            DisclosureGroup {
                if purpose == "summary" {
                    Text("Summaries and reply drafts will send text to this destination when enabled.")
                    Button("Select for summaries") { summary = row.summary_model }.disabled(!row.enabled)
                } else {
                    Text(row.confirmation ?? "")
                    Button("Use for this purpose") {
                        Task { await send("ai_select", ["kind":kind,"name":row.name]) }
                    }.disabled(!row.enabled || selected)
                }
            } label: {
                Text((selected ? "✓ " : "") + row.label + (row.enabled ? "" : " (disabled)"))
            }.id(row.name)
        }
        if purpose == "summary" { Button("Clear selection") { summary = nil } }
    }

    @ViewBuilder private func management(_ data: Catalog) -> some View {
        if editing {
            editor(data)
        } else {
            Text("Connections").font(.headline)
            ForEach(data.connections.indices, id: \.self) { index in
                let row = data.connections[index]
                DisclosureGroup(row.label + (row.enabled ? "" : " (disabled)")) {
                    Text(row.impact ?? "")
                    if row.enabled {
                        Button("Add profile") { begin(row, connection: true) }
                        Button("Edit as new version") { begin(row, connection: true, edit: true) }
                        Button("Disable connection", role: .destructive) {
                            Task { await send("ai_disable_connection", ["connection":row.id ?? ""]) }
                        }
                    }
                }
            }
            Button("Add connection") { cancel(); editing = true }
            Divider()
            Text("Profiles").font(.headline)
            ForEach(data.choices.indices, id: \.self) { index in
                let row = data.choices[index]
                if !row.name.isEmpty && (allowedAdapters?.contains(row.adapter ?? "") ?? true) {
                    DisclosureGroup(row.label + (row.enabled ? "" : " (disabled)")) {
                        Text(row.impact ?? "")
                        if row.enabled {
                            Button("Edit as new version") { begin(row, connection: false) }
                            Button("Disable profile", role: .destructive) {
                                Task { await send("ai_disable_profile", ["name":row.name]) }
                            }
                        }
                    }
                }
            }
            Button("Add profile") { cancel(); draft.connection = data.connections.first(where: { $0.enabled })?.id ?? ""; editing = true }
            Text(data.hint).font(.caption)
        }
    }

    @ViewBuilder private func editor(_ data: Catalog) -> some View {
        Text("Saving leaves current assignments unchanged.").font(.caption)
        if !draft.editConnection {
            Picker("Connection", selection: $draft.connection) {
                Text("New connection").tag("")
                ForEach(data.connections.indices, id: \.self) { index in
                    let row = data.connections[index]
                    if row.enabled { Text(row.label).tag(row.id ?? "") }
                }
            }
        }
        if !draft.reuse {
            TextField("Connection name", text: $draft.connectionName)
            TextField("Base URL including /v1", text: $draft.url)
            Toggle("External gateway (otherwise direct)", isOn: $draft.gateway)
            SecureField("API key (optional)", text: $draft.key)
            if draft.editConnection {
                Toggle("Remove existing key", isOn: $draft.removeKey)
                Text("Leave blank to keep the saved key at the same address.").font(.caption)
            }
            Button("Save connection") { Task { await send("ai_connection_save", draft.fields) } }
        }
        Button("Check models") {
            var fields = draft.fields
            if draft.editConnection { fields["connection"] = "" }
            Task { await send("ai_models", fields) }
        }
        if !draft.editConnection {
            TextField("Profile name", text: $draft.name)
            Picker("API", selection: $draft.api) {
                ForEach(data.adapters.filter { allowedAdapters?.contains($0.id) ?? true }) { adapter in
                    Text(adapter.label).tag(adapter.id)
                }
            }
            TextField("Model or alias", text: $draft.model)
            if draft.api == "audio_transcriptions" { Toggle("Upload WAV instead of WebM", isOn: $draft.wav) }
            Button("Save profile") { Task { await send("ai_profile_save", draft.fields) } }
        }
        Button("Cancel", action: cancel).keyboardShortcut(.cancelAction)
    }

    private func begin(_ row: Row, connection: Bool, edit: Bool = false) {
        cancel()
        draft.connection = (connection ? row.id : row.connection) ?? ""
        draft.editConnection = edit
        if edit {
            draft.connectionName = row.name
            draft.url = row.base_url ?? ""
            draft.gateway = row.destination == "gateway"
        } else if !connection {
            draft.previous = row.name
            draft.name = row.title ?? ""
            draft.model = row.model ?? ""
            draft.api = row.adapter ?? ""
            draft.wav = row.format == "wav"
        }
        editing = true
    }
    private func cancel() {
        editing = false
        draft = Draft()
        if let first = allowedAdapters?.first { draft.api = first }
        message = ""
    }
    private func send(_ op: String, _ fields: [String: Any] = [:]) async {
        guard !busy else { return }
        let token = generation
        var input = fields
        input["op"] = op
        input["revision"] = catalog?.revision
        busy = true
        defer { if token == generation { busy = false } }
        do {
            let data = try JSONSerialization.data(withJSONObject: input)
            let response = await client.request(data)
            guard token == generation, !Task.isCancelled else { return }
            let output = try JSONSerialization.jsonObject(with: response) as? [String: Any]
            guard output?["ok"] as? Bool == true, let payload = output?["payload"] as? [String: Any] else {
                message = output?["error"] as? String ?? "AI services unavailable"
                if op != "ai_services" { catalog = nil }
                return
            }
            if op == "ai_models" { message = payload["message"] as? String ?? ""; return }
            let result = try JSONDecoder().decode(Catalog.self, from: JSONSerialization.data(withJSONObject: payload))
            catalog = result
            cancel()
            changed(!result.asr.isEmpty)
            if op == "ai_profile_save", let adapter = fields["adapter"] as? String {
                profileSaved(adapter)
            }
        } catch { message = error.localizedDescription }
    }
}
