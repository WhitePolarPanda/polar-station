import SwiftUI
import AppKit
import LocalAuthentication
import CryptoKit
import UniformTypeIdentifiers
import PolarTmuxHostClient

/// Native window-local drafts; all validation, conflicts and references come from Host.
public struct ConnectionsView: View {
    let projection: ConnectionsProjectionV1
    let controlRevision: UInt64
    let initialPolar: String?
    let initialEndpoint: String?
    let initialMachine: String
    let initialPage: String
    let embedded: Bool
    let openSavedHost: (@MainActor (String) -> Void)?
    let readSSH: SessionEditorReader?
    let setupPorts: ToolSetupNativePorts?
    let hostTools: AnyView?
    let refreshHost: (() -> Void)?
    let hostActions: [SettingsNavigation.Entry]
    let latestHostConnections: (() -> ConnectionsProjectionV1?)?
    let navigateHostAction: ((SettingsNavigation.Route) -> Void)?
    @State private var hardwareName = ""
    @State private var useTouchID = false
    @State private var hardwareKind = ""
    @State private var touchIDReady = false
    private enum KeyFocus: Hashable { case choose, create, chooserCreate, source }
    @FocusState private var keyNameFocused: Bool
    @FocusState private var keyFocus: KeyFocus?
    @State private var hostKeyFocus: KeyFocus = .choose
    private var keyPage: ConnectionsInteraction.SshAdd.KeyPage { interaction.state?.ssh_add?.key_page ?? .host }
    @State private var aliases: [String] = []
    let sidebarAction: String?
    let newMachine: Bool
    let close: (@MainActor () -> Void)?
    let onKeepEditing: (@MainActor () -> Void)?
    let requestHostTransfer: HostTransferReader?
    @State private var exportSelection = Set<String>()
    @State private var choosingExport = false
    let requestCodex: CodexRequestHandler?
    let submit: @MainActor (ControlCenterIntentV1, @escaping @MainActor (String?) -> Void) -> Void
    @ObservedObject private var interaction: ConnectionsInteraction
    @Environment(\.dismiss) private var dismiss
    @ObservedObject private var formBuffer: ConnectionsFormBuffer
    @Binding private var machine: MachineConnectionV1
    @Binding private var polar: PolarConnectionV1
    @Binding private var editingPolar: Bool
    @Binding private var existing: Bool
    @Binding private var draftRevision: String
    @Binding private var submitting: Bool
    @Binding private var message: String?
    private struct TrustPrompt: Identifiable {
        let id: UInt64
        let title, detail, fingerprint, accept: String
    }
    @State private var trustPrompt: TrustPrompt?
    @Binding private var confirmingRemove: Bool
    @Binding private var savedHostID: String?
    @Binding private var newPolarBaseline: Set<String>?
    @Binding private var checkedTarget: String?

    public init(formBuffer: ConnectionsFormBuffer, projection: ConnectionsProjectionV1, controlRevision: UInt64, close: (@MainActor () -> Void)? = nil, requestCodex: CodexRequestHandler? = nil, requestHostTransfer: HostTransferReader? = nil,
                readSSH: SessionEditorReader? = nil, setupPorts: ToolSetupNativePorts? = nil,
                initialMachine: String = "local", initialPage: String = "Connection",
                initialPolar: String? = nil, initialEndpoint: String? = nil, embedded: Bool = false, newMachine: Bool = false, sidebarAction: String? = nil,
                openSavedHost: (@MainActor (String) -> Void)? = nil,
                onKeepEditing: (@MainActor () -> Void)? = nil, hostTools: AnyView? = nil, refreshHost: (() -> Void)? = nil,
                hostActions: [SettingsNavigation.Entry] = [], latestHostConnections: (() -> ConnectionsProjectionV1?)? = nil, navigateHostAction: ((SettingsNavigation.Route) -> Void)? = nil,
                submit: @escaping @MainActor (ControlCenterIntentV1, @escaping @MainActor (String?) -> Void) -> Void) {
        self.openSavedHost = openSavedHost
        self.hostTools = hostTools
        self.refreshHost = refreshHost
        self.hostActions = hostActions
        self.latestHostConnections = latestHostConnections
        self.navigateHostAction = navigateHostAction
        self.onKeepEditing = onKeepEditing
        self.readSSH = readSSH; self.setupPorts = setupPorts
        self.sidebarAction = sidebarAction; self.embedded = embedded; self.newMachine = newMachine; self.initialPolar = initialPolar; self.initialEndpoint = initialEndpoint
        self.initialMachine = initialMachine; self.initialPage = initialPage
        let buffer = formBuffer
        self._formBuffer = ObservedObject(wrappedValue: buffer)
        self._machine = Binding(get:{buffer.machine},set:{buffer.machine=$0})
        self._polar = Binding(get:{buffer.polar},set:{buffer.polar=$0})
        self._editingPolar = Binding(get:{buffer.editingPolar},set:{buffer.editingPolar=$0})
        self._existing = Binding(get:{buffer.existing},set:{buffer.existing=$0})
        self._draftRevision = Binding(get:{buffer.draftRevision},set:{buffer.draftRevision=$0})
        self._submitting = Binding(get:{buffer.submitting},set:{buffer.submitting=$0})
        self._message = Binding(get:{buffer.message},set:{buffer.message=$0})
        self._confirmingRemove = Binding(get:{buffer.confirmingRemove},set:{buffer.confirmingRemove=$0})
        self._savedHostID = Binding(get:{buffer.savedHostID},set:{buffer.savedHostID=$0})
        self._newPolarBaseline = Binding(get:{buffer.newPolarBaseline},set:{buffer.newPolarBaseline=$0})
        self._checkedTarget = Binding(get:{buffer.checkedTarget},set:{buffer.checkedTarget=$0})
        self._selectedMachine = Binding(get:{buffer.selectedMachine},set:{buffer.selectedMachine=$0})
        self._page = Binding(get:{buffer.page},set:{buffer.page=$0})
        self._search = Binding(get:{buffer.search},set:{buffer.search=$0})
        self._editing = Binding(get:{buffer.editing},set:{buffer.editing=$0})
        self._codexEditing = Binding(get:{buffer.codexEditing},set:{buffer.codexEditing=$0})
        self._interaction = ObservedObject(wrappedValue: buffer.interaction)
        self.projection = projection; self.controlRevision = controlRevision; self.close = close; self.requestCodex = requestCodex; self.requestHostTransfer = requestHostTransfer; self.submit = submit
    }
    @Binding private var selectedMachine: String
    @Binding private var page: String
    @Binding private var search: String
    @Binding private var editing: Bool
    @Binding private var codexEditing: Bool

    private var machineTitle: String {
        projection.machines.first(where: { $0.id == selectedMachine })?.displayName
            ?? projection.namedHosts?.first(where: { $0.id == selectedMachine })?.display_name
            ?? "Local"
    }
    private var instances: [PolarConnectionV1] {
        projection.polarInstances.filter { $0.executionTargetID == selectedMachine }
    }
    private func machineRow(_ machine: MachineConnectionV1) -> some View {
        let connection = projection.machineStatuses?.first(where: { $0.id == machine.id })?.connection
        return VStack(alignment: .leading, spacing: 3) {
            Text(machine.displayName).lineLimit(1)
            if let connection {
                HStack(spacing: 4) {
                    Image(systemName: connection.status == "connected" ? "checkmark.circle.fill" : "circle.fill")
                        .foregroundColor(connection.status == "connected" ? .green : (connection.status == "offline" ? .red : (connection.status == "inactive" ? .gray : .orange)))
                    Text(connection.label)
                    if let route = connection.route { Text(route.rawValue.uppercased()) }
                }.font(.caption).accessibilityLabel(connection.accessibilityLabel)
            }
        }
    }
    public var body: some View {
        HStack(spacing: 0) {
            if !embedded {
            VStack(alignment: .leading, spacing: 12) {
                Text("Machines").font(.headline)
                TextField("Search machines", text: $search)
                List(selection: Binding(get: { selectedMachine }, set: { id in
                    selectedMachine = id; page = "Connection"; selectMachine()
                })) {
                    Text("Local · This computer").tag("local")
                    ForEach(projection.machines.filter { search.isEmpty || $0.displayName.localizedCaseInsensitiveContains(search) }) {
                        machineRow($0).tag($0.id)
                    }
                }
                Button("+ Add machine") { beginMachine(nil); startEditing(); page = "Connection" }
            }.padding(16).frame(width: 200).disabled(editing || codexEditing || submitting)
            Divider()
            }
            VStack(alignment: .leading, spacing: 16) {
                if requestHostTransfer != nil && (sidebarAction == nil || ["import", "export"].contains(sidebarAction ?? "")) {
                    HStack {
                        Button("Import Hosts…") { importHostsFile() }
                        Button("Export Hosts…") { exportSelection=[selectedMachine]; choosingExport=true }
                    }.disabled(editing || codexEditing || submitting || projection.hostTransferSupported != true)
                }
                if embedded && !newMachine && sidebarAction == nil {
                    Picker("Machine",selection:Binding(get:{selectedMachine},set:{id in selectedMachine=id; page="Connection"; selectMachine()})) {
                        Text("Local · This computer").tag("local")
                        ForEach(projection.machines) { machine in Text(machine.displayName).tag(machine.id) }
                    }.disabled(editing || codexEditing || submitting)
                    Button("+ Add machine") { beginMachine(nil); startEditing(); page="Connection" }.disabled(editing || codexEditing || submitting)
                }
                if !["import", "export"].contains(sidebarAction ?? "") {
                if keyPage == .host && hostTools == nil && sidebarAction != "edit_ssh" { Text(editing ? (editingPolar ? (existing ? "Edit connection" : "Add Polar") : (machine.id.isEmpty ? "Add host" : machine.destination.isEmpty ? "Add SSH" : "SSH connection")) : machineTitle).font(.title2) }
                if let hostTools {
                    scrolling { hostOverview(hostTools) }
                } else if editing {
                    connectionEditor
                } else {
                    if sidebarAction == nil { Picker("Connection type", selection: $page) {
                        Text("Connection").tag("Connection")
                        Text("Polar").tag("Polar")
                        Text("Codex").tag("Codex")
                    }.pickerStyle(.segmented).disabled(codexEditing) }
                    if page == "Codex" {
                        if let requestCodex {
                            CodexEndpointsView(interaction: interaction, consume: consume, request: requestCodex, machines: projection.machines,
                                machineID: selectedMachine, initialEndpoint: initialEndpoint, embedded: embedded, startAdding: sidebarAction == "add_endpoint", onEditingChanged: { codexEditing = $0 }, close: { leave("close") }).id(selectedMachine)
                        } else { Text("Codex connection management is unavailable.") }
                    } else {
                    scrolling {
                        VStack(alignment: .leading, spacing: 16) {
                            if page == "Connection" {
                                if selectedMachine == "local" {
                                    Text("This computer").font(.headline)
                                    Text("Local connections do not use SSH.").foregroundStyle(.secondary)
                                } else {
                                    if let status = projection.machineStatuses?.first(where: { $0.id == selectedMachine }) {
                                        Text(status.connection.accessibilityLabel).font(.headline)
                                        negotiatedAlgorithms(status)
                                    }
                                    Text("Saved configuration").font(.headline)
                                    LabeledContent("SSH destination", value: machine.destination)
                                    if let route = machine.routeProfile {
                                        let status = projection.machineStatuses?.first(where: { $0.id == selectedMachine })
                                        Text("Addresses").font(.headline)
                                        ForEach(Array(route.addresses.enumerated()), id: \.offset) { index, address in
                                            let jump = address.jumpHostID.flatMap { id in projection.machines.first(where: { $0.id == id })?.displayName }
                                            let route = jump.map { " via \($0)" } ?? ""
                                            LabeledContent(status?.activeAddress == index ? "In use" : address.lanOnly ? "Local network only" : "Address",
                                                           value: "\(address.host):\(address.port)\(route)")
                                        }
                                        ForEach(status?.addressErrors ?? [], id: \.self) { Text($0).font(.caption).foregroundStyle(.secondary) }
                                    }
                                    DisclosureGroup("Connection details") {
                                        Text(machine.id).textSelection(.enabled)
                                        if machine.routeProfile != nil { Text("Multiple address routing configured") }
                                    }
                                }
                            } else if page == "Polar" {
                                HStack {
                                    Text("Polar instances").font(.headline)
                                    Spacer()
                                    Button("+ Add Polar") { beginPolar(nil); polar.executionTargetID = selectedMachine; startEditing() }
                                }
                                if instances.isEmpty { Text("No Polar instance on this machine. Add one to enable chat.").foregroundStyle(.secondary) }
                                ForEach(instances) { item in
                                    Button { beginPolar(item) } label: {
                                        HStack { Text(item.displayName); Spacer(); if polar.id == item.id { Image(systemName: "checkmark") } }
                                    }.buttonStyle(.bordered)
                                }
                                if editingPolar && existing && polar.executionTargetID == selectedMachine {
                                    Divider()
                                    Text(polar.displayName).font(.headline)
                                    DisclosureGroup("Connection details") {
                                        Text(polar.socketPath).textSelection(.enabled)
                                        Text("Expected node: " + polar.expectedNodeID).textSelection(.enabled)
                                        Text("Chat access is authorized by the Polar Vault on this machine.").foregroundStyle(.secondary)
                                    }
                                }
                            }
                        }.frame(maxWidth: .infinity, alignment: .leading)
                    }
                    Spacer(minLength: 0)
                    if page != "Codex", existing { Text(formBuffer.connectionMessage ?? "Not checked").foregroundStyle(.secondary).textSelection(.enabled) }
                    HStack {
                        if page == "Connection" && selectedMachine != "local" || page == "Polar" && editingPolar && existing { connectionActions }
                        Spacer()
                        Button("Close") { leave("close") }.keyboardShortcut(.cancelAction)
                    }
                    }
                }
                }
            }.padding(embedded ? 12 : 20).frame(minWidth: embedded ? 0 : 440, maxWidth: .infinity, maxHeight: .infinity)
        }.frame(minWidth: embedded ? 0 : 700, minHeight: embedded ? 0 : 480)
        .sheet(isPresented:Binding(get:{interaction.state?.host_import_plan != nil},set:{if !$0 { consume(interaction.action("cancel_host_import")) }})) {
            HostImportReviewView(interaction:interaction,consume:consume)
        }
        .sheet(item: $trustPrompt) { prompt in
            VStack(alignment: .leading, spacing: 14) {
                Text(prompt.title).font(.title2.bold())
                Text(prompt.detail).textSelection(.enabled)
                HStack {
                    Text(prompt.fingerprint).font(.system(.body, design: .monospaced)).textSelection(.enabled)
                    Button("Copy") {
                        NSPasteboard.general.clearContents()
                        NSPasteboard.general.setString(prompt.fingerprint, forType: .string)
                    }
                }
                Text("Verify the fingerprint with your administrator. Cancel if you cannot verify this server.")
                    .foregroundStyle(.secondary)
                HStack {
                    Spacer()
                    Button("Cancel") { resolveTrust(prompt, accept: false) }.keyboardShortcut(.cancelAction)
                    Button(prompt.accept) { resolveTrust(prompt, accept: true) }.buttonStyle(.borderedProminent)
                }
            }.padding(24).frame(width: 530).fixedSize(horizontal: false, vertical: true)
                .interactiveDismissDisabled()
        }
        .sheet(isPresented:$choosingExport) {
            VStack(alignment:.leading,spacing:14) {
                Text("Export Hosts").font(.title2)
                Text("Connection configuration only. No passwords, private keys or OAuth.").foregroundStyle(.secondary)
                List {
                    exportToggle("local","This computer")
                    ForEach(projection.machines) { item in exportToggle(item.id,item.displayName) }
                    ForEach(projection.namedHosts ?? []) { item in exportToggle(item.id, item.display_name) }
                }.frame(minHeight:180)
                HStack {
                    Button("Cancel") { choosingExport=false }; Spacer()
                    Button("Export…") { choosingExport=false; consume(interaction.exportHosts(exportSelection.sorted())) }.disabled(exportSelection.isEmpty)
                }
            }.padding(24).frame(width:520)
        }
        .interactiveDismissDisabled(editing || codexEditing || submitting)
        .onAppear {
            consume(interaction.snapshot(projection))
            if sidebarAction == "import" { importHostsFile() }
            if sidebarAction == "export" { exportSelection = [initialMachine]; choosingExport = true }
            if !editing && !codexEditing {
                let route = [initialMachine,initialPage,initialPolar ?? "",initialEndpoint ?? "",String(newMachine)]
                if formBuffer.presentedRoute != route {
                    selectedMachine = initialMachine; page = initialPage
                    formBuffer.presentedRoute = route
                }
                selectMachine()
                if newMachine { beginMachine(nil); startEditing() }
                else if existing && page == "Connection" && ["connections", "edit_connection", "edit_ssh"].contains(sidebarAction ?? "") { startEditing() }
                if sidebarAction == "add_polar" { beginPolar(nil); polar.executionTargetID = selectedMachine; startEditing() }
                if let initialPolar, let item = instances.first(where: { $0.id == initialPolar }) { beginPolar(item) }
            }
            formBuffer.initialized = true
            interaction.requestClose = { leave("close") }
        }
        .task(id: editing && !editingPolar) {
            guard editing, !editingPolar, let readSSH else { return }
            if case .sshAliases(let values) = try? await readSSH(.listSshAliases) { aliases = values }
        }
        .onChange(of: polar) { value in if editing && editingPolar { interaction.draft(.savePolar(value)) } }
        .onDisappear { interaction.requestClose = nil }
        .onChange(of: page) { value in
            message = nil; checkedTarget = nil
            if value == "Connection" && !editing { selectMachine() }
        }
        .onChange(of: projection) { latest in
            consume(interaction.snapshot(latest))
            resolveCreatedSelection()
        }
        .onChange(of: projection.lastCheck) { value in
            if let value, value.targetID == checkedTarget, value.polar == editingPolar {
                message = hostTools != nil && value.ready ? nil : value.summary
            }
        }
        .confirmationDialog(interaction.state?.confirmation ?? "", isPresented: Binding(get: { interaction.state?.confirm_discard == true }, set: { _ in })) {
            if interaction.state?.field_problem == nil && interaction.state?.ssh_add?.enabled != false {
                Button(interaction.state?.save_label ?? "Save") { saveDraft() }
            }
            Button(interaction.state?.discard_label ?? "Discard", role: .destructive) {
                finishLeaving(interaction.action("discard"))
            }
            Button(interaction.state?.keep_label ?? "Keep editing", role: .cancel) { _ = interaction.action("keep_editing"); onKeepEditing?() }
        }
        .confirmationDialog(hostTools != nil ? "Remove \(machineTitle)?" : "Remove this connection?", isPresented: $confirmingRemove) {
            Button("Remove", role: .destructive) { save(editingPolar ? .removePolar(polar.id) : .removeMachine(machine.id)) }
        } message: { Text("Connections in use cannot be removed. Running sessions remain active.") }
    }
    private func scrolling<Content: View>(@ViewBuilder content: () -> Content) -> some View {
        ScrollView { content() }
    }

    @State private var showingTransport = false
    private func hostOverview(_ diagnostics: AnyView) -> some View {
        VStack(alignment: .leading, spacing: 12) {
            if let edit = hostActions.first {
                let configured = projection.machines.contains { $0.id == initialMachine }
                HStack {
                    Button { finish() } label: { Image(systemName: "chevron.left") }
                        .buttonStyle(.plain).help("Back to Remote hosts").accessibilityLabel("Back to Remote hosts")
                    Text(machineTitle).font(.title2.bold()).lineLimit(2)
                    Spacer(minLength: 4)
                    Button { navigateHostAction?(edit.route) } label: {
                        Text(edit.title)
                    }.buttonStyle(.bordered).disabled(submitting)
                    if configured {
                        Button { refreshHost?() } label: { Image(systemName: "arrow.clockwise") }
                            .accessibilityLabel("Refresh").help("Refresh")
                    }
                }
                VStack(alignment: .leading, spacing: 8) {
                    if let ssh = edit.ssh {
                        let connected = ssh.details != nil
                        Button {
                            showingTransport.toggle()
                        } label: {
                            HStack {
                                Image(systemName: connected ? "checkmark.circle" : "minus.circle")
                                    .foregroundStyle(connected ? Color.green : Color.secondary)
                                Text("SSH").font(.headline)
                                Spacer(minLength: 4)
                                Text(ssh.status).foregroundStyle(connected ? Color.green : Color.secondary)
                                    .multilineTextAlignment(.trailing)
                                if connected { Image(systemName: showingTransport ? "chevron.up" : "chevron.down") }
                            }.contentShape(Rectangle())
                        }.buttonStyle(.plain).disabled(!connected)
                        if !edit.subtitle.isEmpty {
                            Text(edit.subtitle).textSelection(.enabled).foregroundStyle(.secondary)
                                .fixedSize(horizontal: false, vertical: true).padding(.leading, 23)
                        }
                        if showingTransport, let details = ssh.details {
                            Text(details).font(.callout).textSelection(.enabled)
                                .fixedSize(horizontal: false, vertical: true).padding(.leading, 23)
                        }
                        if configured, let action = ssh.action {
                            Button(submitting ? "Connecting…" : action, action: checkSavedConnection)
                                .buttonStyle(.borderedProminent).disabled(submitting || machine.id != initialMachine)
                        }
                    }
                    if let message = formBuffer.connectionMessage { Text(message).textSelection(.enabled) }
                }
                .padding(12).frame(maxWidth: .infinity, alignment: .leading)
                .background(Color.secondary.opacity(0.08), in: RoundedRectangle(cornerRadius: 10))
                diagnostics
                Divider()
                Button("Remove host…", role: .destructive) { confirmingRemove = true }
                    .buttonStyle(.bordered).disabled(submitting || machine.id != initialMachine)
            } else { Text("Host unavailable") }
        }.frame(maxWidth: .infinity, alignment: .leading)
    }

    private func checkSavedConnection() {
        let target = editingPolar ? polar.id : machine.id
        if !editingPolar, let key = machine.identity, key.source == "station_private",
           key.wait_for_unlock == true, let readSSH {
            submitting = true
            Task { @MainActor in
                guard await formBuffer.setSSHKeyAccess(key, using: readSSH) else { submitting = false; return }
                checkTarget(target)
            }
            return
        }
        checkTarget(target)
    }
    private func checkTarget(_ target: String) {
        checkedTarget = target
        submitting = true
        message = "Connecting…"
        submit(.init(controlRevision: controlRevision, operation: .checkConnection(targetID: target, polar: editingPolar))) { error in
            submitting = false
            if let error { message = error }
        }
    }
    @ViewBuilder private var connectionActions: some View {
        HStack {
            Button(submitting ? "Checking…" : "Check", action: checkSavedConnection)
                .disabled(submitting)
            Button("Edit…") { startEditing() }.disabled(submitting)
            Spacer()
            Menu {
                Button("Remove…", role: .destructive) { confirmingRemove = true }
            } label: { Image(systemName: "ellipsis") }.menuStyle(.borderlessButton).frame(width: 26).disabled(submitting)
        }
    }
    private var connectionEditor: some View {
        ZStack(alignment: .topLeading) {
            hostEditor
                .opacity(keyPage == .host ? 1 : 0)
                .allowsHitTesting(keyPage == .host)
                .accessibilityHidden(keyPage != .host)
                .disabled(keyPage != .host)
            if let add = interaction.state?.ssh_add, add.key_page != .host {
                sshKeyEditor(add)
            }
        }
        .onChange(of: keyPage) { previous, page in
            switch page {
            case .host: keyFocus = hostKeyFocus
            case .choose: keyFocus = previous == .create ? .chooserCreate : .source
            case .create: break
            }
        }
    }

    private var hostEditor: some View {
        VStack(alignment: .leading, spacing: 16) {
            scrolling {
                VStack(alignment: .leading, spacing: 16) {
                    editor
                }.frame(maxWidth: .infinity, alignment: .leading)
            }
            if let feedback = interaction.state?.message ?? formBuffer.connectionMessage { Text(feedback).textSelection(.enabled) }
            if interaction.state?.revision_changed == true {
                Text("The saved configuration changed. Your edits are still here.").font(.caption)
            }
            Divider()
            HStack {
                if machine.id.isEmpty, let add = interaction.state?.ssh_add {
                    Button("Save name only") { consume(interaction.action("save_name_only")) }
                        .buttonStyle(.link).disabled(!add.can_save_name_only)
                }
                Spacer(minLength: 2)
                let reloadSaved = interaction.state?.revision_changed == true
                Button(reloadSaved ? "Reload saved…" : "Cancel") {
                    let settingsSSH = embedded && (newMachine || sidebarAction == "edit_ssh" || (sidebarAction == "connections" && initialPage == "Connection"))
                    leave(settingsSSH && !reloadSaved ? "close" : "cancel")
                }.disabled(submitting)
                if let add = interaction.state?.ssh_add {
                    Button(add.label) { saveDraft() }.disabled(!add.enabled).keyboardShortcut(.defaultAction)
                } else {
                    Button(submitting ? "Saving…" : "Save changes") { saveDraft() }
                        .disabled(submitting || draftRevision.isEmpty || interaction.state?.dirty != true || interaction.state?.field_problem != nil)
                }
            }
        }
    }

    @ViewBuilder
    private func negotiatedAlgorithms(_ status: MachineConnectionStatusV1) -> some View {
        if let algorithms = status.negotiatedAlgorithms {
            Text(algorithms)
                .font(.callout)
                .foregroundStyle(.secondary)
                .textSelection(.enabled)
                .fixedSize(horizontal: false, vertical: true)
        }
    }

    @ViewBuilder private var editor: some View {
        if editingPolar {
            Form {
                TextField("Name", text: $polar.displayName)
                LabeledContent("Machine", value: machineTitle)
                TextField("Socket path", text: $polar.socketPath)
                Section("Identity verification") { TextField("Expected Node ID", text: $polar.expectedNodeID) }
            }.textFieldStyle(.roundedBorder).disabled(submitting)
        } else {
            VStack(alignment: .leading, spacing: 12) {
                let add = interaction.state?.ssh_add
                if let form = interaction.state?.ssh_form { sshAddressFields(form) }
                if !newMachine, let add, let key = add.selected_key, !add.waiting_hosts.isEmpty {
                    Button("Unlock and connect") {
                        Task { @MainActor in
                            guard let readSSH else { return }
                            _ = await formBuffer.setSSHKeyAccess(key, using: readSSH)
                        }
                    }
                    Text(add.waiting_hosts.joined(separator: ", ")).font(.caption)
                }
                if add?.can_release_card == true, let key = add?.selected_key {
                    Button("Lock & release card") {
                        Task { @MainActor in
                            guard let readSSH else { return }
                            _ = await formBuffer.setSSHKeyAccess(key, lockCard: true, using: readSSH)
                        }
                    }
                    Text("Locks all slots on this card. Connected hosts stay online.").font(.caption)
                }
                if let add, add.device_keys_supported {
                    Divider()
                    Text("Sign-in").font(.headline)
                    VStack(alignment: .leading, spacing: 8) {
                        VStack(alignment: .leading, spacing: 4) {
                            Label(add.key_label, systemImage: "key").font(.headline)
                                .lineLimit(1).help(add.key_label)
                            if let algorithm = add.bound_key_description?.algorithm {
                                Text([add.source_label, algorithm].joined(separator: " · "))
                                    .font(.caption).foregroundStyle(.secondary)
                            }
                        }
                        .frame(maxWidth: .infinity, alignment: .leading)
                        .padding(10).background(.quaternary, in: RoundedRectangle(cornerRadius: 8))
                        ViewThatFits(in: .horizontal) {
                            HStack(spacing: 8) { hostKeyActions }
                            VStack(alignment: .leading, spacing: 8) { hostKeyActions }
                        }.buttonStyle(.bordered).disabled(!add.can_edit_key)
                        if sidebarAction != "edit_ssh" && !newMachine && add.selected_key?.source != "station_private" && add.selected_key?.source != "password_fido2" && add.selected_key?.source != "piv" {
                            Toggle("Wait for unlock at startup", isOn: Binding(get: { add.selected_key?.wait_for_unlock == true }, set: { enabled in
                                guard var key = add.selected_key else { return }
                                key.wait_for_unlock = enabled
                                consume(interaction.chooseKey(key))
                            })).disabled(add.selected_key == nil)
                        }
                    }
                }
                if existing && sidebarAction != "edit_ssh" { Menu { Button("Remove host…", role: .destructive) { confirmingRemove = true } } label: { Image(systemName: "ellipsis") }.accessibilityLabel("Host actions") }
                if let add {
                    if let key = add.selected_key {
                        DisclosureGroup("Key details") {
                            if let algorithm = add.bound_key_description?.algorithm { Text(algorithm) }
                            if let hosts = add.key_hosts, !hosts.isEmpty {
                                Text("Used by \(hosts.joined(separator: ", "))").font(.caption)
                            }
                            Text(key.fingerprint).font(.caption.monospaced()).textSelection(.enabled)
                            Button("Copy fingerprint") {
                                NSPasteboard.general.clearContents()
                                NSPasteboard.general.setString(key.fingerprint, forType: .string)
                            }
                            if let publicKey = add.bound_public_key {
                                Button("Copy public key") {
                                    NSPasteboard.general.clearContents()
                                    NSPasteboard.general.setString(publicKey, forType: .string)
                                }
                            }
                        }
                    }
                    Button(add.test_label ?? "Test connection") { consume(interaction.action("test_ssh")) }
                        .buttonStyle(.bordered).disabled(add.test_enabled == false)
                    if let status = add.test_status { Text(status).font(.caption).textSelection(.enabled) }
                    if let key = add.tested_public_key { Text(key).font(.caption).textSelection(.enabled) }
                    if add.offer_replacement_install == true {
                        Button("Install new public key…") { consume(interaction.action("install_replacement_ssh_key")) }
                            .buttonStyle(.bordered)
                    }
                    if add.offer_key_install {
                        setupAction("Sign in & install public key…", add: add)
                    } else if add.offer_interactive_login {
                        setupAction(add.confirm_server_identity ? "Confirm server fingerprint" : "Open SSH terminal", add: add)
                    }
                    if let previous = add.removal_confirmation {
                        Text("Remove the old public key from \(previous.destination)?")
                        Text(previous.fingerprint).font(.caption.monospaced()).textSelection(.enabled)
                        Text("Other devices using this key will lose access to this account.").font(.caption)
                        HStack {
                            Button("Cancel") { consume(interaction.action("cancel_previous_ssh_key_removal")) }
                            Button("Remove public key", role: .destructive) { consume(interaction.action("revoke_previous_ssh_key")) }
                        }.buttonStyle(.bordered)
                    } else if add.previous_key != nil {
                        Button("Remove old public key…", role: .destructive) { consume(interaction.action("confirm_previous_ssh_key_removal")) }
                            .buttonStyle(.bordered)
                    }
                    if let status = add.authorization_status { Text(status).font(.caption).textSelection(.enabled) }
                }
                if let id = add?.existing_host {
                    Button("Open existing host") {
                        _ = interaction.action("open_existing")
                        editing = false; selectedMachine = id; selectMachine()
                    }
                }
            }.frame(maxWidth:.infinity, alignment:.leading).textFieldStyle(.roundedBorder).disabled(submitting)
        }
    }
    @ViewBuilder private var hostKeyActions: some View {
        Button {
            hostKeyFocus = .choose
            consume(interaction.action("open_key_picker"))
        } label: {
            Label("Choose key…", systemImage: "key").frame(maxWidth: .infinity)
        }.focused($keyFocus, equals: .choose)
        Button {
            hostKeyFocus = .create
            openKeyCreation()
        } label: {
            Label("Create key…", systemImage: "plus").frame(maxWidth: .infinity)
        }.focused($keyFocus, equals: .create)
    }

    private func openKeyCreation() {
        hardwareName = ""
        hardwareKind = ""
        useTouchID = false
        consume(interaction.action("open_hardware_key_form"))
    }

    private func sshKeyEditor(_ add: ConnectionsInteraction.SshAdd) -> some View {
        let choosing = add.key_page == .choose
        let back = choosing ? "close_ssh_configuration" : "close_hardware_key_form"
        return VStack(alignment: .leading, spacing: 12) {
            Button { consume(interaction.action(back)) } label: {
                Label(add.key_back_label, systemImage: "chevron.left")
            }.buttonStyle(.plain)
            ViewThatFits(in: .horizontal) {
                HStack {
                    keyPageTitle(choosing)
                    Spacer(minLength: 0)
                }
                VStack(alignment: .leading, spacing: 8) { keyPageTitle(choosing) }
            }
            Divider()
            if choosing {
                scrolling { keyPicker(add) }
                Divider()
                HStack {
                    Button("Cancel") { consume(interaction.action(back)) }.keyboardShortcut(.cancelAction)
                    Spacer(minLength: 4)
                    Button(add.selected_source == nil ? "Use configuration" : "Use selected key") {
                        consume(interaction.action("confirm_key_choice"))
                    }.buttonStyle(.borderedProminent).disabled(!add.can_confirm_key).keyboardShortcut(.defaultAction)
                }
            } else if let form = add.hardware_form {
                scrolling { hardwareKeyForm(form) }
                Divider()
                hardwareKeyActions(form)
            }
        }
    }

    @ViewBuilder private func keyPageTitle(_ choosing: Bool) -> some View {
        Text(choosing ? "Choose key" : "Create key").font(.title2).fixedSize(horizontal: true, vertical: false)
        if choosing {
            Button(action: openKeyCreation) {
                Label("Create key…", systemImage: "plus")
            }.buttonStyle(.bordered).focused($keyFocus, equals: .chooserCreate)
        }
    }

    private func keyPicker(_ add: ConnectionsInteraction.SshAdd) -> some View {
        VStack(alignment: .leading, spacing: 8) {
            LabeledContent("Current key", value: add.key_label)
                .padding(10).background(.quaternary, in: RoundedRectangle(cornerRadius: 8))
            Text("Key source").font(.subheadline)
            Menu {
                ForEach(add.source_groups.indices, id: \.self) { index in
                    if index > 0 { Divider() }
                    ForEach(add.source_groups[index], id: \.source) { option in
                        Toggle(option.label, isOn: Binding(
                            get: { add.selected_source == option.source },
                            set: { _ in
                                if let source = option.source { consume(interaction.listKeys(source)) }
                                else { consume(interaction.action("inspect_ssh_configuration")) }
                            }
                        ))
                    }
                }
            } label: {
                Text(add.source_label).lineLimit(1).truncationMode(.tail)
            }.menuOrder(.fixed).help(add.source_label).focused($keyFocus, equals: .source)
            if add.selected_source == nil {
                Text("OpenSSH selects the key for this host.").font(.caption).foregroundStyle(.secondary)
            }
            if let status = add.picker_status { Text(status).font(.caption).foregroundStyle(.secondary) }
            if add.can_restore_handle {
                Button("Restore encrypted handle…") { consume(interaction.action("restore_fido_handle")) }.buttonStyle(.bordered)
            }
            if add.can_save_handle {
                Button("Save encrypted copy…") { consume(interaction.action("save_fido_handle")) }.buttonStyle(.bordered)
            }
            if add.picker_can_recheck {
                Button("Recheck") { consume(interaction.action("recheck_key_source")) }.buttonStyle(.bordered)
            }
            ForEach(add.keys, id: \.identity) { key in
                Button { consume(interaction.selectKeyCandidate(key.identity)) } label: {
                    HStack {
                        publicKeyRow(name: key.name, algorithm: key.algorithm, fingerprint: key.identity.fingerprint)
                        Spacer(minLength: 4)
                        if add.key_candidate == key.identity.fingerprint {
                            Image(systemName: "checkmark").accessibilityLabel("Selected")
                        }
                    }
                }.buttonStyle(.bordered)
            }
            ForEach(add.configuration_keys ?? [], id: \.fingerprint) { key in
                publicKeyRow(name: key.name, algorithm: key.algorithm, fingerprint: key.fingerprint)
            }
        }
    }

    private func publicKeyRow(name: String, algorithm: String, fingerprint: String) -> some View {
        VStack(alignment: .leading, spacing: 2) {
            if !name.isEmpty { Text(name).lineLimit(1).truncationMode(.tail) }
            Text(algorithm).font(.caption)
            Text(fingerprint).font(.caption.monospaced()).lineLimit(1).truncationMode(.middle)
        }.frame(maxWidth: .infinity, alignment: .leading).help(fingerprint)
    }

    private func hardwareKeyForm(_ form: ConnectionsInteraction.HardwareForm) -> some View {
        let kind = form.options.contains(where: { $0.kind == hardwareKind }) ? hardwareKind : form.options.first?.kind
        let isEnclave = form.source == "secure_enclave" || form.source == "station_private"
        return VStack(alignment: .leading, spacing: 9) {
            Text("Key source").font(.subheadline)
            Picker("Key source", selection: Binding(get: { form.source }, set: { source in
                useTouchID = false
                hardwareKind = ""
                consume(interaction.checkHardwareTypes(source))
            })) {
                ForEach(form.sources, id: \.self) { source in
                    if source.count == 2 { Text(source[1]).tag(source[0]) }
                }
            }.labelsHidden().disabled(form.submitting)
            Text("Key name").font(.subheadline)
            TextField("Key name", text: $hardwareName).textFieldStyle(.roundedBorder).focused($keyNameFocused).disabled(form.submitting)
            Text("Key type").font(.subheadline)
            if form.options.count > 1 {
                Picker("Key type", selection: Binding(get: { kind ?? "" }, set: { hardwareKind = $0 })) {
                    ForEach(form.options, id: \.kind) { Text($0.label).tag($0.kind) }
                }.labelsHidden().disabled(form.submitting)
            } else { Text(form.options.first?.label ?? "—") }
            Text("Authorization").font(.subheadline)
            if isEnclave && !form.options.isEmpty {
                Toggle("Require Touch ID", isOn: $useTouchID).disabled(!touchIDReady || form.submitting)
                if !touchIDReady { Text("Automatic · Touch ID unavailable").font(.caption) }
            } else { Text(form.authorization ?? "—") }
            if let hint = form.message { Text(hint).font(.caption).fixedSize(horizontal: false, vertical: true) }
            if !form.submitting {
                Button("Recheck") { consume(interaction.checkHardwareTypes(form.source)) }.disabled(form.checking || form.submitting)
            }
        }.onAppear { keyNameFocused = true }
    }

    private func hardwareKeyActions(_ form: ConnectionsInteraction.HardwareForm) -> some View {
        let kind = form.options.contains(where: { $0.kind == hardwareKind }) ? hardwareKind : form.options.first?.kind
        let canCreate = !form.checking && kind != nil && !hardwareName.trimmingCharacters(in: .whitespaces).isEmpty
        return HStack {
            Button("Cancel") { consume(interaction.action("close_hardware_key_form")) }.keyboardShortcut(.cancelAction)
            Spacer(minLength: 4)
            Button(form.submit_label) {
                switch form.submit_action {
                case .showPane: consume(interaction.action("open_hardware_key_form"))
                case .recheck: consume(interaction.action("recheck_created_hardware_key"))
                case .wait: break
                case .create:
                    guard let kind, canCreate else { return }
                    consume(interaction.createHardwareKey(.init(name: hardwareName, kind: kind,
                        requireBiometry: ["secure_enclave", "station_private"].contains(form.source) && useTouchID)))
                }
            }
            .buttonStyle(.borderedProminent).keyboardShortcut(.defaultAction)
            .disabled(form.submit_action == .wait || (form.submit_action == .create && !canCreate))
        }
    }

    @ViewBuilder private func setupAction(_ title:String, add:ConnectionsInteraction.SshAdd?) -> some View {
        let rows = interaction.state?.ssh_form?.rows ?? []
        if add?.login_pending == true {
            Button("Show setup pane") { consume(interaction.openSshLoginAt(nil)) }.disabled(add?.login_pane == nil)
        } else if rows.count > 1 {
            Menu(title) { ForEach(Array(rows.enumerated()), id: \.element.id) { index,row in
                Button("\(row.host):\(row.port)") { consume(interaction.openSshLoginAt(index)) }
            } }
        } else {
            Button(title) { consume(interaction.openSshLoginAt(nil)) }
        }
    }
    @ViewBuilder private func fieldProblem(_ key:String) -> some View {
        if let problem = interaction.state?.field_problem, problem.first == key, let text = problem.last {
            Text(text).font(.caption).foregroundStyle(.red)
        }
    }
    private var editableCandidate: ConnectionChangeV1 {
        editingPolar ? .savePolar(polar) : interaction.state?.draft ?? .saveMachine(machine)
    }
    private func sshBinding(_ field: String, _ value: String, row: UInt64 = 0) -> Binding<String> {
        Binding(get: { value }, set: { interaction.sshField(field, row: row, value: $0) })
    }
    private func sshTextField(_ label: String, _ field: String, _ value: String,
                              row: UInt64 = 0, prompt: String = "") -> some View {
        VStack(alignment: .leading, spacing: 4) {
            Text(label).font(.subheadline).foregroundStyle(.secondary)
            TextField(label, text:sshBinding(field, value, row:row), prompt:Text(prompt))
                .labelsHidden().frame(minWidth:0, maxWidth:.infinity)
        }
    }
    @FocusState private var focusedSSHRow: UInt64?
    @ViewBuilder private func sshAddressFields(_ form: ConnectionsInteraction.SSHForm) -> some View {
        VStack(alignment: .leading, spacing: 4) {
            Text("SSH backend").font(.subheadline).foregroundStyle(.secondary)
            Picker("SSH backend", selection: sshBinding("backend", form.managed ? "station_ssh" : "open_ssh")) {
                Text("Polar SSH").tag("station_ssh")
                Text("OpenSSH").tag("open_ssh")
            }
            .labelsHidden()
            .pickerStyle(.segmented)
        }
        if !form.managed {
            Picker("Connection method", selection: sshBinding("mode", form.alias_mode ? "alias" : "direct")) {
                Text("SSH alias").tag("alias")
                Text("Host address").tag("direct")
            }
            .pickerStyle(.menu)
        }
        if form.alias_mode {
            HStack {
                sshTextField("SSH config alias", "alias", form.alias)
                sshTextField("Port", "alias_port", form.alias_port, prompt:"Config").frame(width: 64)
            }
            if !aliases.isEmpty {
                Menu("Choose configured alias") { ForEach(aliases,id: \.self) { alias in
                    Button(alias) { interaction.sshField("alias", value: alias) }
                } }
            }
        } else if form.managed {
            if let saved = interaction.state?.ssh_add?.saved_server_key {
                Text("Server fingerprint").foregroundStyle(.secondary)
                Text(saved).font(.system(.caption, design: .monospaced)).textSelection(.enabled)
                Button("Replace server fingerprint…") { consume(interaction.action("replace_server_fingerprint")) }
                    .disabled(interaction.state?.ssh_add?.test_enabled != true)
            } else {
                DisclosureGroup("Advanced") {
                    sshTextField("Expected server fingerprint (optional)", "managed_host_key", form.managed_host_key, prompt: "SHA256:…")
                }
            }
            fieldProblem("managed_host_key")
        }
        ForEach(form.rows) { row in
            VStack(alignment: .leading, spacing: 4) {
                HStack {
                    sshTextField("Host or IP", "host", row.host, row:row.id, prompt:"e.g. build.example")
                        .focused($focusedSSHRow,equals:row.id)
                    sshTextField("Port", "port", row.port, row:row.id).frame(width: 64)
                }
                HStack {
                    if form.managed && !form.jump_hosts.isEmpty {
                        Picker("Route", selection: Binding(get: {row.jump_host_id ?? ""}, set: {
                            interaction.sshField("jump_host", row: row.id, value: $0)
                        })) {
                            Text("Direct").tag("")
                            ForEach(form.jump_hosts) { host in Text(host.label).tag(host.id) }
                        }.pickerStyle(.menu)
                    }
                    if !form.managed || row.jump_host_id == nil {
                        Toggle("Local network only",isOn: Binding(get:{row.lan_only},set:{interaction.sshField("lan",row:row.id,value:String($0))}))
                    }
                    Spacer()
                    if form.selection == "prefer_rank" {
                        Button { interaction.sshField("up",row:row.id) } label: { Image(systemName:"chevron.up") }.help("Move up").disabled(row.id == form.rows.first?.id)
                        Button { interaction.sshField("down",row:row.id) } label: { Image(systemName:"chevron.down") }.help("Move down").disabled(row.id == form.rows.last?.id)
                    }
                    if form.alias_mode || form.rows.count > 1 {
                        Button { interaction.sshField("remove",row:row.id) } label:{Image(systemName:"minus.circle")}.help("Remove address")
                    }
                }.font(.callout)
            }
        }
        Button("+ Add address") {
            interaction.sshField("add")
            focusedSSHRow = interaction.state?.ssh_form?.rows.last?.id
        }
        .buttonStyle(.link)
        .onAppear { if !existing { focusedSSHRow = form.rows.first?.id } }
        if sidebarAction == "edit_ssh" || newMachine {
            Toggle("Auto-connect on launch", isOn: Binding(get: { form.auto_connect }, set: {
                interaction.sshField("auto_connect", value: String($0))
            }))
        }
        fieldProblem("addresses")
        Divider()
        ViewThatFits(in:.horizontal) {
            HStack(alignment:.top,spacing:10) {
                sshTextField("Username","username",form.username,prompt:form.alias_mode ? "From config" : "e.g. sam").frame(minWidth:108)
                sshTextField("Display name · optional","display_name",form.display_name,prompt:"Defaults to host").frame(minWidth:124)
            }
            VStack(alignment:.leading,spacing:8) {
                sshTextField("Username","username",form.username,prompt:form.alias_mode ? "From config" : "e.g. sam")
                sshTextField("Display name · optional","display_name",form.display_name,prompt:"Defaults to host")
            }
        }
        fieldProblem("username")
        VStack(spacing: 0) {
            HStack {
                Text("Connect using")
                Spacer(minLength: 4)
                Picker("Connect using",selection:sshBinding("strategy",form.selection)) {
                    Text("Fastest available").tag("first_ready")
                    Text("Prefer address order").tag("prefer_rank")
                }.labelsHidden()
            }.padding(8)
            Divider()
            HStack {
                Text("DNS order")
                Spacer(minLength: 4)
                Picker("DNS order",selection:sshBinding("dns",form.dns.joined(separator:", "))) {
                    ForEach(["google, cloudflare","cloudflare, google","google","cloudflare"],id:\.self) { Text($0.capitalized.replacingOccurrences(of:", ",with:", then ")).tag($0) }
                }.labelsHidden()
            }.padding(8)
        }.background(.quaternary, in: RoundedRectangle(cornerRadius: 7))
        fieldProblem("dns")
    }
    private func startEditing(_ current: ConnectionsProjectionV1? = nil) {
        var baseline = current ?? projection
        baseline.revision = draftRevision
        interaction.snapshot(baseline)
        consume(interaction.begin(editingPolar ? .savePolar(polar) : .saveMachine(machine)))
        editing = true
    }
    private func leave(_ action: String) {
        guard !submitting else { onKeepEditing?(); return }
        if editing && editingPolar { interaction.draft(.savePolar(polar)) }
        finishLeaving(interaction.action(action))
    }
    private func finishLeaving(_ effects: [ConnectionsInteraction.Effect]) {
        if interaction.state?.editing == false {
            editing = false
            if !effects.contains(where:{ $0.type == "close" }) { selectMachine() }
        }
        consume(effects)
    }
    private func resolveTrust(_ prompt: TrustPrompt, accept: Bool) {
        trustPrompt = nil
        consume(interaction.decideHostKey(prompt.id, accept: accept))
    }

    private func consume(_ effects: [ConnectionsInteraction.Effect]) {
        for effect in effects {
            if effect.type == "saved_host", let saved = effect.machine {
                selectedMachine = saved.id
                beginMachine(saved)
                editing = false
                openSavedHost?(saved.id)
                message = "Saved."
                continue
            }
            if effect.type == "note_ssh_setup", let id = effect.setup_id, let phase = effect.phase, let readSSH {
                Task { @MainActor in
                    do { _ = try await readSSH(.noteSshSetup(id,phase)) }
                    catch { message = error.localizedDescription }
                }
            }
            if let status=effect.status, let token=effect.token {
                setupPorts?.result(status) { consume(interaction.retrySetup(token)) }
            }
            if effect.type == "focus_setup", let id = effect.setup_id { setupPorts?.focus(id) }
            if effect.type == "launch_setup", let token = effect.token, let setup = effect.setup {
                guard let setupPorts else {
                    consume(interaction.setupStarted(token, error: "This workspace cannot open the setup Pane."))
                    continue
                }
                setupPorts.launch(setup, effect.replace_setup_id, { consume(interaction.setupStarted(token, error: $0)) },
                                        { consume(interaction.setupExited(token, code: $0)) })
            }
            if effect.type == "list_hardware_key_types", let token = effect.token, let source = effect.source {
                Task { @MainActor in
                    do {
                        guard let readSSH, case .hardwareKeyTypes(let kinds) = try await readSSH(.hardwareKeyTypes(source)) else {
                            consume(interaction.keyTypesResult(token, kinds: [], error: "Update Station Host to create hardware keys.")); return
                        }
                        if source == "secure_enclave" || source == "station_private" {
                            guard SecureEnclave.isAvailable else {
                                consume(interaction.keyTypesResult(token, kinds: [], error: "Secure Enclave is unavailable on this Mac.")); return
                            }
                            let context = LAContext()
                            touchIDReady = context.canEvaluatePolicy(.deviceOwnerAuthenticationWithBiometrics, error: nil) && context.biometryType == .touchID
                            if !touchIDReady { useTouchID = false }
                        }
                        consume(interaction.keyTypesResult(token, kinds: kinds, error: nil))
                    } catch { consume(interaction.keyTypesResult(token, kinds: [], error: error.localizedDescription)) }
                }
            }
            if effect.type == "prepare_hardware_key", let token = effect.token, let key = effect.key {
                Task { @MainActor in
                    do {
                        let result = try await readSSH?(.prepareHardwareKey(key))
                        guard case .toolsPrepared(let setup) = result else {
                            consume(interaction.sshPrepared(token, setup: nil, error: "Could not prepare key creation.")); return
                        }
                        consume(interaction.sshPrepared(token, setup: setup, error: nil))
                    } catch { consume(interaction.sshPrepared(token, setup: nil, error: error.localizedDescription)) }
                }
            }
            if ["create_private_key", "read_created_hardware_key"].contains(effect.type),
               let token = effect.token, let key = effect.key {
                Task { @MainActor in
                    do {
                        let result = try await readSSH?(effect.type == "create_private_key" ? .prepareHardwareKey(key) : .readCreatedHardwareKey(key))
                        guard case .sshKeys(let keys) = result else {
                            consume(interaction.keysResult(token, keys: [], error: "Could not read the created key.")); return
                        }
                        consume(interaction.keysResult(token, keys: keys, error: nil))
                    } catch { consume(interaction.keysResult(token, keys: [], error: error.localizedDescription)) }
                }
            }
            if ["list_keys", "save_fido_handle", "restore_fido_handle"].contains(effect.type), let token = effect.token {
                let request: SessionEditorRequestV1
                switch effect.type {
                case "save_fido_handle":
                    guard let identity = effect.identity else { continue }
                    request = .saveFidoHandle(identity)
                case "restore_fido_handle": request = .restoreFidoHandle
                default:
                    guard let source = effect.source, let destination = effect.destination else { continue }
                    request = .listKeys(destination, source)
                }
                Task { @MainActor in
                    do {
                        guard let readSSH, case .sshKeys(let keys) = try await readSSH(request) else {
                            consume(interaction.keysResult(token, keys:[], error:"The Host could not list keys.")); return
                        }
                        consume(interaction.keysResult(token,keys:keys,error:nil))
                    } catch { consume(interaction.keysResult(token,keys:[],error:error.localizedDescription)) }
                }
            }
            if effect.type == "prepare_ssh_login", let token = effect.token, let draft = effect.machine {
                Task { @MainActor in
                    do {
                        guard let readSSH, case .toolsPrepared(let setup) = try await readSSH(.prepareSshLogin(draft.destination, draft.routeProfile, draft.identity, trustOnly:effect.trust_only == true)) else {
                            consume(interaction.sshPrepared(token, setup: nil, error: "The Host could not prepare SSH login.")); return
                        }
                        consume(interaction.sshPrepared(token, setup: setup, error: nil))
                    } catch { consume(interaction.sshPrepared(token, setup: nil, error: error.localizedDescription)) }
                }
            }
            if effect.type == "inspect_ssh_configuration", let token = effect.token, let destination = effect.destination {
                Task { @MainActor in
                    do {
                        guard let readSSH, case .sshConfiguration(let summary) = try await readSSH(.inspectSshConfiguration(destination)) else {
                            consume(interaction.sshConfigurationResult(token, summary: nil, error: nil)); return
                        }
                        consume(interaction.sshConfigurationResult(token, summary: summary, error: nil))
                    } catch { consume(interaction.sshConfigurationResult(token, summary: nil, error: error.localizedDescription)) }
                }
            }
            if let token = effect.token, let revision = effect.expected_revision {
                if effect.type == "install_replacement_ssh_key", let machine = effect.machine, let key = machine.identity {
                    requestAuthorization(.installReplacementSshKey(host: machine.id, key: key, revision: revision), token: token)
                } else if effect.type == "revoke_previous_ssh_key", let previous = effect.previous {
                    requestAuthorization(.revokePreviousSshKey(host: previous.host_id, fingerprint: previous.fingerprint, revision: revision), token: token)
                }
            }
            if effect.type == "confirm_ssh_host_key", let token = effect.token, let title = effect.title,
               let detail = effect.detail, let fingerprint = effect.fingerprint, let accept = effect.accept_label {
                trustPrompt = TrustPrompt(id: token, title: title, detail: detail, fingerprint: fingerprint, accept: accept)
            }
            if (effect.type == "test_ssh" || effect.type == "discover_ssh_host_key"),
               let token = effect.token, let machine = effect.machine {
                let request: SessionEditorRequestV1
                if effect.type == "discover_ssh_host_key" {
                    guard let profile = machine.routeProfile else {
                        consume(interaction.sshResult(token, error: "Missing Polar SSH addresses."))
                        continue
                    }
                    request = .discoverSshHostKey(machine.destination, profile)
                } else if let revision = effect.expected_revision {
                    request = .applySshHost(machine, revision: revision, confirmation: effect.confirmation)
                } else {
                    request = .probeSshDestination(machine.destination, machine.routeProfile, machine.identity,
                        hostID: machine.id.isEmpty ? nil : machine.id)
                }
                Task { @MainActor in
                    do {
                        let result = try await readSSH?(request)
                        switch result {
                        case .sshDestinationVerified(let verified, let address, let fingerprint, let host, let previous, let applyState)
                            where verified.destination == machine.destination && verified.routeProfile == machine.routeProfile && verified.identity == machine.identity:
                            let effects = interaction.sshResult(token, error: nil, address: address, fingerprint: fingerprint,
                                host: host, previous: previous, applyState: applyState)
                            if applyState == "saved", interaction.state?.editing == false {
                                editing = false
                                message = "Saved."
                                if effects.isEmpty, let current = latestHostConnections?() {
                                    consume(interaction.snapshot(current))
                                }
                            }
                            consume(effects)
                        case .sshHostKeyDiscovered(let observation):
                            consume(interaction.discoveredHostKey(token, observation))
                        case .sshHostKeyChanged(let change):
                            consume(interaction.sshResult(token, error: nil, change: change))
                        default:
                            consume(interaction.sshResult(token, error: "The Host did not verify this SSH configuration."))
                        }
                    } catch { consume(interaction.sshResult(token, error:error.localizedDescription, code:(error as? ControlCenterErrorV1)?.code)) }
                }
            }
            else if effect.type == "host_transfer", let token=effect.token, let request=effect.request, let requestHostTransfer {
                submitting=true
                Task { @MainActor in
                    do { let result=try await requestHostTransfer(request); submitting=false; consume(interaction.transferComplete(token,result:result,error:nil)) }
                    catch { submitting=false; consume(interaction.transferComplete(token,result:nil,error:error.localizedDescription)) }
                    message=interaction.state?.message
                }
            }
            else if effect.type == "write_host_export", let bundle=effect.bundle { saveHostsFile(bundle) }
            else if effect.type == "close" { finish() }
            else if effect.type == "save_codex", let settings = effect.settings,
                    let revision = effect.codex_revision, let token = effect.token, let requestCodex {
                submitting = true
                Task { @MainActor in
                    var error: String?
                    do {
                        let response = try await requestCodex(nil, .updateSettings(revision: revision, settings: settings))
                        switch response.result {
                        case .settings(let value): interaction.codexSnapshot(value, owner: response.ownerHostID)
                        case .error(let code): error = "Settings were not saved: \(code). Your draft is retained."
                        default: error = "Save outcome is unknown. Reload settings before retrying."
                        }
                    } catch let failure { error = failure.localizedDescription }
                    submitting = false
                    consume(interaction.complete(token, error: error))
                }
            }
            else if let change = effect.change, let token = effect.token, let revision = effect.expected_revision {
                save(change, revision: revision, token: token)
            }
        }
    }

    private func requestAuthorization(_ request: SessionEditorRequestV1, token: UInt64) {
        Task { @MainActor in
            do {
                guard let readSSH, case .sshAuthorizationChanged = try await readSSH(request) else {
                    consume(interaction.sshAuthorizationResult(token, error: "The Host did not confirm the SSH authorization change."))
                    return
                }
                consume(interaction.sshAuthorizationResult(token, error: nil))
            } catch {
                consume(interaction.sshAuthorizationResult(token, error: error.localizedDescription))
            }
        }
    }
    private func exportToggle(_ id:String,_ title:String) -> some View {
        Toggle(title,isOn:Binding(get:{exportSelection.contains(id)},set:{if $0 {exportSelection.insert(id)} else {exportSelection.remove(id)}}))
    }
    private func importHostsFile() {
        let panel=NSOpenPanel(); panel.canChooseDirectories=false; panel.allowsMultipleSelection=false; panel.allowedContentTypes=[.json]
        panel.begin { response in
            guard response == .OK, let url=panel.url else { return }
            do {
                let file=try FileHandle(forReadingFrom:url); defer { try? file.close() }
                let bytes=try file.read(upToCount:524289) ?? Data()
                guard bytes.count <= 524288 else { message="Host import file is too large."; return }
                consume(interaction.importHosts(try JSONDecoder().decode(HostExportBundleV1.self,from:bytes)))
            } catch { message="Cannot read Host import: " + error.localizedDescription }
        }
    }
    private func saveHostsFile(_ bundle:HostExportBundleV1) {
        let panel=NSSavePanel(); panel.nameFieldStringValue="hosts.polar-hosts.json"; panel.allowedContentTypes=[.json]
        panel.begin { response in
            guard response == .OK, let url=panel.url else { return }
            do { let encoder=JSONEncoder(); encoder.outputFormatting=[.prettyPrinted,.sortedKeys]; try encoder.encode(bundle).write(to:url,options:.atomic); try FileManager.default.setAttributes([.posixPermissions:0o600],ofItemAtPath:url.path); message="Hosts exported." }
            catch { message="Host export was not saved: " + error.localizedDescription }
        }
    }
    private func saveEdited(_ change: ConnectionChangeV1) {
        interaction.draft(change)
        consume(interaction.action("save"))
    }
    private func finish() { if let close { close() } else { dismiss() } }
    private func selectMachine() {
        if let named = projection.namedHosts?.first(where: { $0.id == selectedMachine }) {
            beginMachine(.init(id:named.id, displayName:named.display_name))
        } else { beginMachine(projection.machines.first(where: { $0.id == selectedMachine })) }
    }
    private func beginMachine(_ value: MachineConnectionV1?) {
        checkedTarget = nil
        machine = value ?? .init(); editingPolar = false; existing = value != nil
        draftRevision = projection.revision; message = nil
    }
    private func beginPolar(_ value: PolarConnectionV1?) {
        checkedTarget = nil
        polar = value ?? .init(); editingPolar = true; existing = value != nil
        draftRevision = projection.revision; message = nil
    }
    private func saveDraft() {
        if interaction.state?.codex_draft != nil { interaction.saveCodexDraft?(); return }
        if editingPolar { saveEdited(.savePolar(polar)); return }
        consume(interaction.action("save"))
    }
    private func resolveCreatedSelection() {
        guard !submitting else { return }
        if let id = savedHostID, projection.machines.contains(where: { $0.id == id }) || projection.namedHosts?.contains(where: { $0.id == id }) == true {
            selectedMachine = id
            selectMachine()
            savedHostID = nil
        }
        if let baseline = newPolarBaseline {
            let added = projection.polarInstances.filter { !baseline.contains($0.id) }
            if added.count == 1 { beginPolar(added[0]); newPolarBaseline = nil }
        }
    }
    private func save(_ change: ConnectionChangeV1, revision: String? = nil, token: UInt64? = nil) {
        if case .savePolar(let value) = change, value.id.isEmpty { newPolarBaseline = Set(projection.polarInstances.map(\.id)) }
        checkedTarget = nil
        submitting = true
        submit(.init(controlRevision: controlRevision, operation: .updateConnection(expectedRevision: revision ?? draftRevision, change: change))) { error in
            submitting = false
            let effects = token.map { interaction.complete($0, error: error) } ?? []
            if let error { message = error }
            consume(effects)
            if error == nil { finishSavedChange(change) }
        }
    }

    private func finishSavedChange(_ change: ConnectionChangeV1) {
        editing = false
        if case .saveNamedHost(let host) = change { savedHostID = host.id }
        if case .saveMachine(let machine) = change { savedHostID = machine.id }
        if case .removeMachine = change, hostTools != nil { finish(); return }
        existing = true
        resolveCreatedSelection()
        message = "Saved."
        if let openSavedHost {
            switch change {
            case .saveMachine(let machine) where hostTools == nil: openSavedHost(machine.id)
            case .saveNamedHost(let host): openSavedHost(host.id)
            default: break
            }
        }
    }
}
