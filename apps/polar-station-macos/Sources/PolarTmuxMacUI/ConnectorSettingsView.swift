import Foundation
import PolarTmuxHostClient
import SwiftUI

/// Native drafts only; the Host validates and persists the complete revision.
@MainActor public struct ConnectorSettingsView: View {
    @State private var selectedEndpoints = Set<String>()
    @State private var batchConnector = ""
    @State private var batchDestination = ""
    @State private var batchEnabled = false
    @ObservedObject private var formBuffer:ConnectorFormBuffer
    private let embedded:Bool
    public let request: ConnectorRequestHandler
    public let requestCodex: CodexRequestHandler
    public let revision: UInt64
    public let dismiss: @MainActor () -> Void
    @Binding private var draft:MessageConnectorSettingsV1
    @Binding private var baseline:MessageConnectorSettingsV1
    @Binding private var sources:CodexControlSettingsV1
    @Binding private var localHost:String
    @Binding private var loaded:Bool
    @Binding private var dirty:Bool
    @Binding private var busy:Bool
    @Binding private var error:String?
    @Binding private var streams:[ConnectorStreamV1]
    @Binding private var selectedStream:ConnectorStreamV1?
    @Binding private var returnHost:String
    @Binding private var returnEndpoint:String
    public init(request: @escaping ConnectorRequestHandler, requestCodex: @escaping CodexRequestHandler, revision: UInt64, embedded:Bool = false, formBuffer:ConnectorFormBuffer? = nil, dismiss: @escaping @MainActor () -> Void) {
        let formBuffer=formBuffer ?? ConnectorFormBuffer()
        self.formBuffer=formBuffer;self.embedded=embedded
        self._draft=Binding(get:{formBuffer.draft},set:{formBuffer.draft=$0})
        self._baseline=Binding(get:{formBuffer.baseline},set:{formBuffer.baseline=$0})
        self._sources=Binding(get:{formBuffer.sources},set:{formBuffer.sources=$0})
        self._localHost=Binding(get:{formBuffer.localHost},set:{formBuffer.localHost=$0})
        self._loaded=Binding(get:{formBuffer.loaded},set:{formBuffer.loaded=$0})
        self._dirty=Binding(get:{formBuffer.dirty},set:{formBuffer.dirty=$0})
        self._busy=Binding(get:{formBuffer.busy},set:{formBuffer.busy=$0})
        self._error=Binding(get:{formBuffer.error},set:{formBuffer.error=$0})
        self._streams=Binding(get:{formBuffer.streams},set:{formBuffer.streams=$0})
        self._selectedStream=Binding(get:{formBuffer.selectedStream},set:{formBuffer.selectedStream=$0})
        self._returnHost=Binding(get:{formBuffer.returnHost},set:{formBuffer.returnHost=$0})
        self._returnEndpoint=Binding(get:{formBuffer.returnEndpoint},set:{formBuffer.returnEndpoint=$0})

        self.request = request; self.requestCodex = requestCodex; self.revision = revision; self.dismiss = dismiss
    }
    public var body: some View {
        VStack(alignment: .leading) {
            if !embedded { HStack { Text("Codex monitoring and messages").font(.headline); Spacer(); Button("Close", action: dismiss) } }
            if let error { Text(error).foregroundStyle(.red).textSelection(.enabled) }
            if busy { ProgressView() }
            Form {
                Section("App-server monitoring") {
                    ForEach(sources.endpoints, id: \.id) { endpoint in
                        Toggle("\(endpoint.id) · \(endpoint.control_mode)", isOn: Binding(get: { !draft.disabled_monitors.contains(endpoint.id) }, set: { enabled in
                            draft.disabled_monitors.removeAll { $0 == endpoint.id }
                            if !enabled { draft.disabled_monitors.append(endpoint.id) }
                            dirty = true
                        }))
                    }
                    if sources.endpoints.isEmpty { Text("No app-server sources configured on this Host.") }
                    Text("Monitoring sources and message senders are selected independently.").foregroundStyle(.secondary)
                }
                Section("Message connectors") {
                    ForEach(draft.connectors.indices, id: \.self) { i in
                        VStack(alignment: .leading) {
                            TextField("Connector name", text: $draft.connectors[i].id)
                            Picker("Provider", selection: $draft.connectors[i].provider) { Text("Telegram").tag("telegram"); Text("iMessage").tag("imessage") }
                            Picker("Host", selection: Binding(get: { draft.connectors[i].connection_ref ?? "" }, set: { ref in
                                draft.connectors[i].connection_ref = ref.isEmpty ? nil : ref
                                draft.connectors[i].host_id = sources.host_connections.first(where: { $0.id == ref })?.host_id ?? localHost
                                dirty = true
                            })) {
                                Text("This Host").tag("")
                                ForEach(sources.host_connections, id: \.id) { Text($0.id).tag($0.id) }
                            }
                            Toggle("Enabled", isOn: $draft.connectors[i].enabled)
                            TextField("Allowed source Host IDs, one per line", text: Binding(get: { draft.connectors[i].allowed_source_hosts.joined(separator: "\n") }, set: { draft.connectors[i].allowed_source_hosts = $0.split(separator: "\n").map(String.init); dirty = true }), axis: .vertical)
                            if draft.connectors[i].provider == "telegram" { Text("Requires private Topics enabled for this bot. Replies inside each topic return to its Codex session.").font(.caption) }
                            else { Text("Native iMessage threads are unavailable until the SIP-enabled Messages integration is verified.").font(.caption).foregroundStyle(.secondary) }
                            HStack {
                                Button("Message streams") { loadStreams(draft.connectors[i].id) }.disabled(dirty || draft.connectors[i].connection_ref != nil)
                                Button("Remove", role: .destructive) { draft.connectors.remove(at: i); dirty = true }
                            }
                        }.padding(.vertical, 6)
                    }
                    Button("Add connector") { var c = MessageConnectorV1(); c.host_id = localHost; draft.connectors.append(c); dirty = true }
                }
                batchEditor
                Section("Routes") {
                    ForEach(draft.routes.indices, id: \.self) { i in
                        VStack(alignment: .leading) {
                            Picker("Source", selection: $draft.routes[i].endpoint_id) {
                                Text("Choose source").tag("")
                                ForEach(sources.endpoints, id: \.id) { Text($0.id).tag($0.id) }
                            }
                            TextField("Session ID (empty means all)", text: Binding(get: { draft.routes[i].thread_id ?? "" }, set: { draft.routes[i].thread_id = $0.isEmpty ? nil : $0; dirty = true }))
                            Picker("Connector", selection: $draft.routes[i].connector_id) {
                                Text("Choose connector").tag("")
                                ForEach(draft.connectors, id: \.id) { Text($0.id).tag($0.id) }
                            }
                            TextField("Destination name", text: $draft.routes[i].destination_ref)
                            Toggle("Send completions", isOn: $draft.routes[i].enabled)
                            Button("Remove route", role: .destructive) { draft.routes.remove(at: i); dirty = true }
                        }.padding(.vertical, 6)
                    }
                    Button("Add route") { draft.routes.append(.init()); dirty = true }
                }
                if !streams.isEmpty {
                    Section("Message streams") {
                        ForEach(streams, id: \.id) { stream in
                            VStack(alignment: .leading) {
                                Text(stream.title).font(.headline)
                                Text(stream.thread_id).textSelection(.enabled)
                                Text("\(stream.status) · reply Host: \(stream.return_host_id)")
                                if let code = stream.error_code { Text(code).foregroundStyle(.red) }
                                Button("Change reply destination") {
                                    selectedStream = stream
                                    returnHost = stream.return_host_id
                                    returnEndpoint = stream.return_endpoint_id
                                }
                            }
                        }
                    }
                }
                if let stream = selectedStream {
                    Section("Reply destination: \(stream.title)") {
                        TextField("Host ID", text: $returnHost)
                        TextField("App-server source ID on that Host", text: $returnEndpoint)
                        Text("Pending or uncertain replies must be resolved before changing the destination.").font(.caption)
                        HStack {
                            Button("Apply reply destination") { changeReturnRoute(stream) }
                            Button("Cancel") { selectedStream = nil }
                        }
                    }
                }
            }.formStyle(.grouped).disabled(busy || !loaded)
            HStack {
                Button("Reload and discard draft") { Task { await reload(force: true) } }.disabled(busy)
                Spacer()
                Button("Save") { Task { await save() } }.disabled(!loaded || busy || !dirty)
            }
        }.padding(embedded ? 8 : 16).frame(minWidth: embedded ? nil : 580, idealWidth: embedded ? nil : 680, minHeight: embedded ? nil : 540, idealHeight: embedded ? nil : 700)
        .task { if !loaded { await reload(force: false) } }
        .onChange(of: draft) { value in dirty = value != baseline }
        .onChange(of: revision) { _ in if !dirty { Task { await reload(force: false) } } }
    }
    private var batchEditor: some View {
        Section("Apply to selected endpoints") {
            Text("Direct Telegram replies use the original message for 24 hours. Topic replies return to the linked session. An unknown delivery is never retried automatically.")
                .font(.caption).foregroundStyle(.secondary)
            if !sources.telegram.enabled { Text("Telegram is off on this Host. Check Telegram setup for the sender and allowed accounts.").foregroundStyle(.secondary) }
            ForEach(sources.endpoints, id: \.id) { endpoint in
                Toggle(endpoint.id, isOn: Binding(get: { selectedEndpoints.contains(endpoint.id) }, set: { selected in
                    if selected { selectedEndpoints.insert(endpoint.id) } else { selectedEndpoints.remove(endpoint.id) }
                }))
            }
            Picker("Connector", selection: $batchConnector) {
                Text("Choose connector").tag("")
                ForEach(draft.connectors.filter { !$0.id.isEmpty }, id: \.id) { c in
                    Text(c.enabled ? c.id : "\(c.id) (off)").tag(c.id)
                }
            }
            TextField("Destination name", text: $batchDestination)
            Toggle("Send completions", isOn: $batchEnabled)
            Button("Apply to draft") { applyEndpoints() }
                .disabled(selectedEndpoints.isEmpty || batchDestination.isEmpty || !draft.connectors.contains { $0.id == batchConnector && !$0.id.isEmpty })
            Text("Only endpoint defaults change. Session overrides stay in place. Save to apply the draft.").font(.caption)
        }
    }

    private func applyEndpoints() {
        for endpoint in sources.endpoints where selectedEndpoints.contains(endpoint.id) {
            if let index = draft.routes.firstIndex(where: {
                $0.endpoint_id == endpoint.id && $0.thread_id == nil && $0.connector_id == batchConnector && $0.destination_ref == batchDestination
            }) {
                draft.routes[index].enabled = batchEnabled
            } else {
                var route = CodexMessageRouteV1()
                route.endpoint_id = endpoint.id
                route.connector_id = batchConnector
                route.destination_ref = batchDestination
                route.enabled = batchEnabled
                draft.routes.append(route)
            }
        }
        selectedEndpoints.removeAll()
        batchEnabled = false
    }

    @MainActor private func reload(force: Bool) async {
        guard !busy, force || !dirty else { return }; busy = true; error = nil
        defer { busy = false }
        do {
            let result = try await request(.getSettings)
            selectedEndpoints.removeAll()
            batchConnector = ""
            batchDestination = ""
            batchEnabled = false
            if let settings = result.settings { baseline = settings; draft = settings; localHost = result.host_id ?? ""; loaded = true; dirty = false }
            if case .settings(let value) = try await requestCodex(nil, .getSettings).result { sources = value }
        } catch { self.error = error.localizedDescription }
    }
    @MainActor private func save() async {
        guard !busy else { return }; busy = true; error = nil
        defer { busy = false }
        do { if let settings = try await request(.updateSettings(draft)).settings { baseline = settings; draft = settings; dirty = false } }
        catch { self.error = "Save failed; your draft is preserved. \(error.localizedDescription)" }
    }
    private func loadStreams(_ id: String) {
        Task { @MainActor in
            guard !busy else { return }; busy = true; error = nil
            defer { busy = false }
            do { streams = try await request(.getStreams(id)).streams ?? [] }
            catch { self.error = error.localizedDescription }
        }
    }
    private func changeReturnRoute(_ stream: ConnectorStreamV1) {
        Task { @MainActor in
            guard !busy else { return }; busy = true; error = nil
            defer { busy = false }
            do {
                _ = try await request(.setReturnRoute(stream: stream.id, expectedHost: stream.return_host_id, host: returnHost, endpoint: returnEndpoint))
                streams = try await request(.getStreams(stream.connector_id)).streams ?? []
                selectedStream = nil
            } catch { self.error = error.localizedDescription }
        }
    }
}
