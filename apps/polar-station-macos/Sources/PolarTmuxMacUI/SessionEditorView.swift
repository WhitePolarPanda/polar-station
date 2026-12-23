import AppKit
import SwiftUI
import PolarTmuxHostClient

struct SessionTargetChoice: Identifiable, Hashable {
    let id: String
    let label: String
}

struct SessionEditorRequest: Identifiable {
    enum Kind {
        case createShell
        case createCommand
        case createRemote
        case rename(SessionRowProjectionV1)
    }

    let id = UUID()
    let kind: Kind
    var bindPane: String? = nil
    var bindView: String? = nil
    var initialType: String = "shell"
    var initialMode: String = "new"
    var resumeAgent: AgentSessionCatalogRowV1? = nil
    var resumeTerminal: SessionRowProjectionV1.Identity? = nil
    var restartTerminal: SessionRowProjectionV1.Identity? = nil
    var targetWorkspaceID: String? = nil
    var targetTabID: String? = nil

    static let createShell = Self(kind: .createShell)
    static let createCommand = Self(kind: .createCommand)
    static let createRemote = Self(kind: .createRemote)

    static func rename(_ row: SessionRowProjectionV1) -> Self {
        Self(kind: .rename(row))
    }
}

struct SessionEditorSheet: View {
    let endpointStates: [String: String]
    let connections: ConnectionsProjectionV1?
    let controlRevision: UInt64
    let submitConnections: SessionEditorSubmit
    let codexStateRevision: UInt64
    @State private var manageOpen = false
    let recovery: AgentSessionResumeV1?
    let request: SessionEditorRequest
    let destination: String
    let endpoints: [CodexEndpointSettingsV1]
    let remoteTargets: [SessionTargetChoice]
    let localTargetID: String
    let sourceSession: SessionRowProjectionV1.Identity?
    let requestCodex: CodexRequestHandler?
    let readSessionEditor: SessionEditorReader?
    let pick: (@MainActor (String,String,String,String) -> Void)?
    let knownSessions: [SessionEditorInteraction.Candidate]
    let layout: NativeWorkspaceLayoutView?
    let agents: [AgentSessionCatalogRowV1]
    let attach: @MainActor ([SessionRowProjectionV1.Identity], @escaping @MainActor (String?) -> Void) -> Void
    let cancel: @MainActor () -> Void
    let submit: @MainActor (ControlCenterIntentOperationV1, @escaping @MainActor (String?, [String]) -> Void) -> Void
    @FocusState private var nameFocused: Bool
    @FocusState private var directoryFocused: Bool
    @FocusState private var searchFocused: Bool
    @State private var capturedDestination = ""
    @Environment(\.stationToolSetupPorts) private var toolSetup
    @StateObject private var editor = SessionEditorInteraction()
    @StateObject private var connectionForm = ConnectionsFormBuffer()
    @State private var manualOpen = false
    @State private var manualDraft = ""
    @State private var previewExpanded = false
    @State private var optionsOpen = false
    @State private var resumeAdvancedOpen = false
    @State private var showResumeRunSettings = false
    @State private var templatePopover = false
    @State private var templateName = ""
    @State private var showingRecovery = false
    @State private var historyFocusRequest = 0

    private func field<T>(_ key: WritableKeyPath<SessionEditorInteraction.Draft, T>) -> Binding<T> {
        Binding(get: { (editor.state?.draft ?? .init())[keyPath: key] },
                set: { value in editor.edit { $0[keyPath: key] = value } })
    }

    private var autoRestart: Bool {
        get { editor.state?.draft.auto_restart ?? false }
        nonmutating set { editor.edit { $0.auto_restart = newValue } }
    }
    private var yolo: Bool {
        get { editor.state?.draft.yolo ?? false }
        nonmutating set { editor.edit { $0.yolo = newValue } }
    }
    private var endpointID: String {
        get { editor.state?.draft.endpoint ?? "" }
        nonmutating set { editor.edit { $0.endpoint = newValue } }
    }
    private var sessionType: String {
        get { editor.state?.draft.session_type ?? "" }
        nonmutating set { editor.edit { $0.session_type = newValue } }
    }
    private var agentMode: String {
        get { editor.state?.draft.mode ?? "" }
        nonmutating set { editor.edit { $0.mode = newValue } }
    }
    private var originalSessionID: String {
        get { editor.state?.draft.original_id ?? "" }
        nonmutating set { editor.edit { $0.original_id = newValue } }
    }
    private var openLocalCLI: Bool {
        get { editor.state?.draft.open_local_cli ?? false }
        nonmutating set { editor.edit { $0.open_local_cli = newValue } }
    }
    private var historySearch: String {
        get { editor.state?.draft.search ?? "" }
        nonmutating set { editor.edit { $0.search = newValue } }
    }
    private var historyArchived: Bool {
        get { editor.state?.draft.archived ?? false }
        nonmutating set { editor.edit { $0.archived = newValue } }
    }
    private var historySubagents: Bool {
        get { editor.state?.draft.subagents ?? false }
        nonmutating set { editor.edit { $0.subagents = newValue } }
    }
    private var name: String {
        get { editor.state?.draft.name ?? "" }
        nonmutating set { editor.edit { $0.name = newValue } }
    }
    private var workingDirectory: String { editor.state?.draft.directory ?? "" }
    private var command: String {
        get { editor.state?.draft.command ?? "" }
        nonmutating set { editor.edit { $0.command = newValue } }
    }
    private var selectedTargetID: String {
        get { editor.state?.draft.target ?? "" }
        nonmutating set { editor.edit { $0.target = newValue } }
    }
    private var pending: Bool { editor.state?.pending ?? false }
    private var forking: Bool { editor.state?.draft.codex_options?.fork == true }
    private var readingDirectory: Bool { editor.state?.directory_loading ?? false }
    private var submissionError: String? { editor.state?.message }
    private var history: [CodexHistoryThreadV1] { editor.state?.history ?? [] }
    private var selectedThreads: [String] { editor.state?.selected ?? [] }
    private var manualID: Bool { editor.state?.manual ?? false }
    private var historyLoading: Bool { editor.state?.history_loading ?? false }
    private var historyError: String? { editor.state?.history_error }
    private var detail: CodexHistoryDetailV1? { editor.state?.detail }
    private var detailLoading: Bool { editor.state?.detail_loading ?? false }
    private var detailError: String? { editor.state?.detail_error }

    init(
        request: SessionEditorRequest,
        destination: String,
        remoteTargets: [SessionTargetChoice],
        localTargetID: String,
        endpoints: [CodexEndpointSettingsV1],
        sourceSession: SessionRowProjectionV1.Identity?,
        requestCodex: CodexRequestHandler?,
        readSessionEditor: SessionEditorReader?,
        recovery: AgentSessionResumeV1?,
        connections: ConnectionsProjectionV1?,
        endpointStates: [String: String],
        controlRevision: UInt64,
        codexStateRevision: UInt64,
        submitConnections: @escaping SessionEditorSubmit,
        pick: (@MainActor (String,String,String,String) -> Void)? = nil,
        knownSessions: [SessionEditorInteraction.Candidate],
        layout: NativeWorkspaceLayoutView?,
        agents: [AgentSessionCatalogRowV1],
        attach: @escaping @MainActor ([SessionRowProjectionV1.Identity], @escaping @MainActor (String?) -> Void) -> Void,
        cancel: @escaping @MainActor () -> Void,
        submit:
            @escaping @MainActor (ControlCenterIntentOperationV1, @escaping @MainActor (String?, [String]) -> Void) -> Void
    ) {
        self.endpointStates = endpointStates
        self.connections = connections
        self.controlRevision = controlRevision
        self.codexStateRevision = codexStateRevision
        self.submitConnections = submitConnections
        self.recovery = recovery
        self.request = request
        self.destination = destination
        self.endpoints = endpoints
        self.remoteTargets = remoteTargets
        self.localTargetID = localTargetID
        self.sourceSession = sourceSession
        self.requestCodex = requestCodex
        self.readSessionEditor = readSessionEditor
        self.pick = pick
        self.knownSessions = knownSessions
        self.layout = layout
        self.agents = agents
        self.attach = attach
        self.cancel = cancel
        self.submit = submit

    }

    private var binding: Bool { request.bindPane != nil }
    private var restarting: Bool { request.restartTerminal != nil }
    private var availableEndpoints: [CodexEndpointSettingsV1] { editor.state?.endpoints ?? endpoints }
    private var newCodex: Bool {
        showsCreationOptions && !binding && !restarting && agentMode == "new" &&
            (sessionType == "codex" || sessionType == "codex_terminal")
    }
    private var browsingHistory: Bool { showsCreationOptions && sessionType == "codex" && agentMode == "resume" }

    var body: some View {
        VStack(spacing: 0) {
            editorHeader.padding(.horizontal, 20).padding(.vertical, 12).disabled(forking)
            Divider()
            if browsingHistory && !restarting {
                if request.resumeTerminal != nil {
                    knownSessionPicker.padding(20)
                } else {
                    historyPicker.padding(.horizontal, 20).padding(.vertical, 12)
                }
            } else if showsCreationOptions && agentMode == "resume" {
                knownSessionPicker.padding(20)
            } else {
                ScrollView { sessionForm.padding(24).frame(maxWidth: showsCreationOptions && sessionType == "codex" ? .infinity : 720, alignment: .leading) }
                    .frame(minWidth: 420, maxWidth: .infinity, maxHeight: .infinity)
            }
            if pending {
                ProgressView(restarting ? "Restarting Codex…" : "Opening Session…")
            } else if editor.state?.restart_waiting == true {
                ProgressView(editor.state?.message ?? "Waiting for Codex…")
            } else if editor.state?.restart_loading != true, let submissionError {
                Text(submissionError).foregroundStyle(.red).fixedSize(horizontal: false, vertical: true).padding(.horizontal, 20)
            }
            Divider()
            HStack(spacing: 12) {
                Text(restarting ? "Existing Pane" : capturedDestination.isEmpty ? destination : capturedDestination)
                    .font(.caption).foregroundStyle(.secondary).fixedSize(horizontal: false, vertical: true).layoutPriority(1)
                Spacer(minLength: 0)
                if browsingHistory && !selectedThreads.isEmpty && !forking {
                    Text("\(selectedThreads.count) selected").font(.caption).foregroundStyle(.secondary)
                }
                Button("Cancel", role: .cancel, action: dismissEditor).keyboardShortcut(.cancelAction).disabled(pending)
                Button(submitLabel, action: submitOnce).keyboardShortcut(.defaultAction).buttonStyle(.borderedProminent)
                    .disabled(!canSubmit || pending || (readingDirectory && agentMode != "resume"))
            }.padding(.horizontal, 20).padding(.vertical, 12)
        }
        .frame(minWidth: showsCreationOptions ? 800 : 420,
               maxWidth: .infinity, minHeight: showsCreationOptions ? 494 : 180,
               maxHeight: .infinity)
        .stationTheme()
        .background(SessionEditorWindowSizing(enabled: showsCreationOptions, pending: pending))
        .disabled(pending)
        .sheet(isPresented: $manageOpen) {
            if let connections {
                ConnectionsView(formBuffer: connectionForm, projection: connections, controlRevision: controlRevision, close: { manageOpen = false }, requestCodex: requestCodex, initialMachine: selectedTargetID, initialPage: "Codex", submit: submitConnections)
            }
        }
        .onAppear {
            optionsOpen = true
            if capturedDestination.isEmpty { capturedDestination = destination }
            editor.submit = submit
            if let identity = request.restartTerminal {
                editor.openRestart(identity, read: readSessionEditor)
                return
            }
            editor.pick = pick
            editor.attach = attach
            var draft = SessionEditorInteraction.Draft()
            draft.bind_only = binding
            draft.target = request.resumeAgent?.execution_target_id ?? request.resumeTerminal?.executionTargetID ?? sourceSession?.executionTargetID ?? localTargetID
            draft.session_type = request.initialType; draft.mode = request.initialMode
            if case .createCommand = request.kind { draft.session_type = "command" }
            if case .rename(let row) = request.kind { draft.name = row.displayName; draft.rename = row.identity }
            if let agent = request.resumeAgent {
                draft.mode = "resume"; draft.endpoint = agent.endpoint_id; draft.original_id = agent.thread_id
            }
            if binding { draft.target = localTargetID }
            editor.toolSetup=toolSetup
            editor.open(draft, endpoints: availableEndpoints, source: sourceSession, read: readSessionEditor)
            editor.action("show_codex_run_settings")
            editor.knownSessions(knownSessions)
            editor.conversationRows(agents)
            if let terminal = request.resumeTerminal { editor.chooseKnownSession(terminal) }
            nameFocused = !showsCreationOptions || newCodex
            directoryFocused = showsCreationOptions && !newCodex && agentMode == "new"
        }
        .onChange(of: newCodex) { entering in
            if entering {
                directoryFocused = false
                nameFocused = true
            }
        }
        .onDisappear { editor.action("close") }
        .onChange(of: codexStateRevision) { _ in editor.action("restart_status_changed") }
        .onChange(of: endpoints) { _ in editor.endpoints(endpoints) }
        .onChange(of: knownSessions) { editor.knownSessions($0) }
        .onChange(of: agents) { editor.conversationRows($0) }
        .onReceive(NotificationCenter.default.publisher(for:NSApplication.didBecomeActiveNotification)) { _ in editor.action("returned_from_tools") }
        .onChange(of: recovery) { value in
            guard let value else { return }
            editor.edit { $0.target = value.execution_target_id; $0.session_type = "codex"; $0.endpoint = value.endpoint_id; $0.mode = "resume"; $0.original_id = value.thread_id }
            editor.manual(value.thread_id)
        }
        .interactiveDismissDisabled(pending)
    }

    @ViewBuilder
    private var sessionForm: some View {
        if restarting {
            if let preview = editor.state?.restart_preview {
                VStack(alignment: .leading, spacing: 14) {
                    HStack {
                        Text(preview.title).font(.headline).lineLimit(1)
                        Spacer()
                        Button("Copy Thread ID") {
                            NSPasteboard.general.clearContents()
                            NSPasteboard.general.setString(preview.thread_id, forType: .string)
                        }
                    }
                    LabeledContent("Working directory") {
                        Text(preview.directory).font(.callout.monospaced())
                            .lineLimit(1).truncationMode(.middle).textSelection(.enabled)
                    }
                    LabeledContent("Installed Codex CLI", value: preview.installed_cli_version ?? "Version unavailable")
                    DisclosureGroup("Options", isExpanded: $resumeAdvancedOpen) {
                        VStack(alignment: .leading, spacing: 12) {
                            codexModelFields(resuming: true)
                            codexAdvancedOptions
                        }.padding(.top, 10)
                    }.onChange(of: resumeAdvancedOpen) { expanded in
                        if expanded { editor.action("show_codex_run_settings") }
                    }
                    Divider()
                    restartConfirmation(preview)
                }.disabled(editor.state?.restart_waiting == true).frame(maxWidth: .infinity, alignment: .leading)
            } else if editor.state?.restart_loading ?? true {
                ProgressView("Checking the original Session…")
            } else if !pending {
                Button("Refresh") { editor.action("refresh_restart") }
            }
        } else {
            newSessionForm
        }
    }

    @ViewBuilder
    private func restartConfirmation(_ preview: CodexRestartPreviewV1) -> some View {
        if let server = preview.server {
            VStack(alignment: .leading, spacing: 6) {
                Toggle("Restart shared App Server · \(server.managed_version)", isOn: Binding(
                    get: { editor.state?.restart_app_server ?? false },
                    set: { editor.includeAppServerInRestart($0) }
                ))
                if !server.affected_threads.isEmpty {
                    Text(server.affected_threads.joined(separator: " · "))
                        .font(.caption).foregroundStyle(.secondary)
                }
            }
        }
        if preview.active && editor.state?.restart_app_server != true {
            Picker("Current turn", selection: Binding(
                get: { editor.state?.restart_interrupt ?? false },
                set: { editor.interruptOnRestart($0) }
            )) {
                Text("Wait for current turn").tag(false)
                if preview.can_interrupt { Text("Interrupt this turn").tag(true) }
            }.pickerStyle(.radioGroup)
        } else if !preview.active {
            LabeledContent("Current turn", value: "Idle")
        }
        Text("Restarts in the existing Pane and resumes the same thread.").foregroundStyle(.secondary)
    }

    @ViewBuilder private var recoveryPanel: some View {
        if let panel = editor.state?.recovery {
            VStack(alignment: .leading, spacing: 12) {
                Text("Recover agent terminals").font(.headline)
                if let message = panel.message { Text(message).foregroundStyle(.secondary).fixedSize(horizontal: false, vertical: true) }
                if panel.busy { ProgressView() }
                ScrollView {
                    VStack(alignment: .leading, spacing: 10) {
                        ForEach(panel.items.indices, id: \.self) { i in
                            let item = panel.items[i]
                            Toggle(isOn: Binding(get: { panel.selected.contains(i) }, set: { _ in editor.selectRecovery(i) })) {
                                VStack(alignment: .leading) {
                                    Text("\(item.harness) · \(item.title)").lineLimit(1)
                                    Text(item.state).font(.callout).bold()
                                    Text(item.original).font(.caption).textSelection(.enabled)
                                    if let path = item.directory { Text(path).font(.caption).lineLimit(2) }
                                    if item.verified_ms > 0 {
                                        Text(Date(timeIntervalSince1970: Double(item.verified_ms) / 1000).formatted()).font(.caption)
                                    }
                                }
                            }.disabled(!item.selectable || panel.busy)
                            Divider()
                        }
                    }
                }.frame(maxHeight: 360)
                HStack {
                    Button("Refresh") { editor.action("load_recovery") }
                    if panel.next_cursor != nil { Button("Next page") { editor.action("next_recovery") }.disabled(!panel.selected.isEmpty) }
                    Spacer()
                    if panel.operation_id != nil {
                        Button("Check receipt") { editor.action("check_recovery") }
                        if !panel.ready.isEmpty {
                            Button("Add to tab") { editor.action("place_recovered") }
                        }
                    } else {
                        Button("Resume selected (\(panel.selected.count))") { editor.action("resume_selected") }
                            .disabled(panel.selected.isEmpty)
                    }
                }.disabled(panel.busy || pending)
            }.padding(16).frame(width: 520)
        }
    }

    private var editorHeader: some View {
        VStack(alignment: .leading, spacing: 10) {
            HStack(spacing: 12) {
                Text(restarting ? "Restart Codex" : showsCreationOptions ? "Add Session" : title).font(.headline).fixedSize()
                if showsCreationOptions && !restarting {
                    Picker("Type", selection: field(\.session_type)) {
                        Text("Codex").tag("codex"); Text("Claude").tag("claude")
                        Text("Shell").tag("shell"); Text("Command").tag("command")
                    }.labelsHidden().frame(width: 100).accessibilityLabel("Type").disabled(binding)
                    Spacer(minLength: 0)
                    if !binding {
                        Button("Recover…") { showingRecovery = true; editor.action("load_recovery") }
                            .popover(isPresented: $showingRecovery) { recoveryPanel }
                        modeTab("New", value: "new"); modeTab("Resume", value: "resume")
                    }
                }
            }
            if restarting, let preview = editor.state?.restart_preview {
                HStack(spacing: 16) {
                    LabeledContent("Host", value: remoteTargets.first { $0.id == preview.execution_target_id }?.label ?? preview.execution_target_id)
                    LabeledContent("App server", value: [preview.endpoint_id, preview.app_server_version].compactMap { $0 }.joined(separator: " · "))
                }.controlSize(.small)
            } else if showsCreationOptions && !restarting {
                HStack(spacing: 10) {
                    Text("Host").foregroundStyle(.secondary)
                    Picker("Host", selection: field(\.target)) {
                        Text("This computer").tag(localTargetID)
                        ForEach(remoteTargets) { Text($0.label).tag($0.id) }
                    }.labelsHidden().frame(minWidth: 120, maxWidth: 180).accessibilityLabel("Host")
                    if sessionType == "codex" {
                        Text("App server").foregroundStyle(.secondary)
                        Picker("App server", selection: field(\.endpoint)) {
                            Text("Select app server").tag("")
                            ForEach(availableEndpoints.filter { $0.execution_target_id == selectedTargetID }, id: \.id) { Text($0.id).tag($0.id) }
                        }.labelsHidden().frame(minWidth: 120, maxWidth: 185).accessibilityLabel("App server")
                        Text(endpointID.isEmpty ? "Not configured" : editor.state?.server_starting == true ? "Connecting…" : (endpointStates[endpointID] ?? "Unknown"))
                            .font(.caption).foregroundStyle(.secondary).lineLimit(1)
                            .frame(minWidth: 86, alignment: .leading)
                        if let state = editor.state, state.can_start_local_server || state.can_check_endpoint || state.endpoint_checking {
                            Button { editor.action("app_server_action") } label: { Image(systemName: "arrow.clockwise") }
                                .help("Check app server").accessibilityLabel("Check app server").disabled(state.endpoint_checking)
                        }
                        Button { manageOpen = true } label: { Image(systemName: "gearshape") }
                            .help("Manage app servers").accessibilityLabel("Manage app servers").disabled(connections == nil)
                    }
                    Spacer(minLength: 0)
                    if let notice = editor.state?.tmux_notice {
                        Text(notice).font(.caption).foregroundStyle(.orange).lineLimit(1)
                    }
                    if let section = editor.state?.diagnostics_section, let open = toolSetup?.openDiagnostics {
                        Button("Setup & Diagnostics") {
                            open(selectedTargetID, section, request.id) { [weak editor] in
                                editor?.action("returned_from_diagnostics")
                            }
                        }
                    } else if let label = editor.state?.prepare_label {
                        Button(label) { editor.action("prepare_tools") }.disabled(editor.state?.can_prepare != true)
                    }
                }.controlSize(.small)
            }
        }
    }

    private func modeTab(_ label: String, value: String) -> some View {
        Button { agentMode = value } label: {
            Text(label).fontWeight(agentMode == value ? .semibold : .regular)
                .foregroundStyle(agentMode == value ? StationTheme.shared.accent : Color.secondary)
                .padding(.vertical, 5)
                .overlay(alignment: .bottom) {
                    if agentMode == value { Rectangle().fill(StationTheme.shared.accent).frame(height: 2) }
                }
        }.buttonStyle(.plain).accessibilityAddTraits(agentMode == value ? .isSelected : [])
    }

    private var newSessionForm: some View {
        VStack(alignment: .leading, spacing: 16) {
            HStack(alignment: .top, spacing: 14) {
                VStack(alignment: .leading, spacing: 6) {
                    Text("Session name").font(.caption.weight(.medium))
                    TextField("Session name", text: field(\.name)).focused($nameFocused).onSubmit(submitOnce)
                }.frame(minWidth: 180, maxWidth: 240)
                if showsCreationOptions {
                    VStack(alignment: .leading, spacing: 6) {
                        Text("Working directory").font(.caption.weight(.medium))
                        HStack {
                            TextField("Working directory", text: field(\.directory)).focused($directoryFocused).onSubmit(submitOnce)
                            if agentMode != "resume", readSessionEditor != nil {
                                Button("Browse…") { editor.action("toggle_directory_browser") }
                                    .accessibilityValue(editor.state?.directory_browser == nil ? "Collapsed" : "Expanded")
                            }
                        }
                    }.frame(maxWidth: .infinity)
                }
            }
            if let browser = editor.state?.directory_browser {
                SessionDirectoryPicker(state: browser, selectedPath: workingDirectory,
                    navigate: editor.browseDirectory, choose: editor.chooseDirectory,
                    retry: { editor.action("retry_directory_browse") })
            }
            if sessionType == "claude" && agentMode == "resume" {
                TextField("Claude session UUID", text: field(\.original_id)).onSubmit(submitOnce)
            }
            if requiresCommand {
                Text("Command").font(.caption.weight(.medium))
                TextEditor(text: field(\.command)).font(.body.monospaced()).frame(minHeight: 120).accessibilityLabel("Command")
            }
            if readingDirectory { ProgressView("Reading startup directory…").controlSize(.small) }
            if requiresCommand { Toggle("Automatically restart command after server loss", isOn: field(\.auto_restart)) }
            if showsCreationOptions && sessionType == "codex" {
                codexModelFields(resuming: false)
                Divider()
                HStack {
                    DisclosureGroup("Options", isExpanded: $optionsOpen) {}
                        .frame(minWidth: 85)
                    if !optionsOpen { Text(optionsSummary).font(.caption).foregroundStyle(.secondary) }
                    Spacer()
                    templateActions
                }
                if optionsOpen { codexAdvancedOptions }

            }
        }.frame(maxWidth: .infinity, alignment: .leading)
    }

    private func runOption(_ key: WritableKeyPath<CodexRunOptionsV1, String?>) -> Binding<String> {
        Binding(get: { editor.state?.draft.codex_options?[keyPath: key] ?? "" }, set: { value in
            editor.edit {
                var options = $0.codex_options ?? CodexRunOptionsV1()
                options[keyPath: key] = value.isEmpty ? nil : value
                $0.codex_options = options
            }
        })
    }

    private func codexWorkspaceToggle(_ enabled: Bool) -> some View {
        Toggle("Codex TUI Workspace", isOn: Binding(
            get: { editor.state?.draft.codex_options?.tui_workspace ?? enabled },
            set: { value in editor.edit {
                var options = $0.codex_options ?? CodexRunOptionsV1()
                options.tui_workspace = value
                $0.codex_options = options
            } }
        ))
    }

    private var codexPermissionFields: some View {
        VStack(alignment: .leading, spacing: 8) {
            Picker("Approvals", selection: runOption(\.approval_policy)) {
                Text("Use saved or default setting").tag("")
                Text("Ask as needed").tag("on-request")
                Text("Ask on failure").tag("on-failure")
                Text("Never ask").tag("never")
            }
            Picker("Sandbox", selection: runOption(\.sandbox)) {
                Text("Use saved or default setting").tag("")
                Text("Read only").tag("read-only")
                Text("Workspace write").tag("workspace-write")
                Text("Full access").tag("danger-full-access")
            }
        }.disabled(yolo)
    }

    private var codexAdvancedFields: some View {
        TextField("Context window", text: Binding(
            get: { editor.state?.draft.codex_options?.context_window.map(String.init) ?? "" },
            set: { value in
                guard value.isEmpty || UInt64(value) != nil else { return }
                editor.edit {
                    var options = $0.codex_options ?? CodexRunOptionsV1()
                    options.context_window = UInt64(value)
                    $0.codex_options = options
                }
            }
        ), prompt: Text("Model default"))
    }

    private var templateActions: some View {
        HStack {
            Menu("Templates") {
                let templates = editor.state?.codex_templates ?? []
                if templates.isEmpty { Text("No compatible templates") }
                ForEach(templates, id: \.self) { name in
                    Button(name) { editor.applyCodexTemplate(name) }
                }
            }
            Button("Save as template…") {
                templateName = ""
                templatePopover = true
            }.popover(isPresented: $templatePopover) {
                VStack(alignment: .leading, spacing: 12) {
                    Text("Save as template").font(.headline)
                    TextField("Template name", text: $templateName)
                    HStack {
                        Button("Cancel") { templatePopover = false }.keyboardShortcut(.cancelAction)
                        Button("Save Template") {
                            editor.saveCodexTemplate(templateName)
                            templatePopover = false
                        }.disabled(templateName.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty)
                    }
                }.padding(16).frame(minWidth: 260)
            }
            if let message = editor.state?.codex_template_feedback {
                Text(message).font(.caption).foregroundStyle(.secondary)
            }
        }
    }

    private var optionsSummary: String {
        let options = editor.state?.draft.codex_options
        let reasoning = options?.reasoning_effort ?? editor.state?.codex_catalog.original_reasoning_effort
        return [reasoning.map { "\($0.capitalized) reasoning" } ?? "Default reasoning",
                yolo ? "YOLO on" : "YOLO off",
                "Workspace follows App Server"].joined(separator: " · ")
    }

    private var codexAdvancedOptions: some View {
        VStack(alignment: .leading, spacing: 12) {
            codexPermissionFields
            codexAdvancedFields
            if !restarting { Toggle("YOLO · Skip approvals and sandbox", isOn: field(\.yolo)) }
            if let enabled = editor.state?.restart_preview?.server?.tui_workspace {
                codexWorkspaceToggle(enabled).disabled(editor.state?.restart_app_server != true)
            } else {
                LabeledContent("Codex TUI Workspace", value: "Follows App Server")
            }
            if !restarting {
                Toggle("Open CLI on this Station Host", isOn: field(\.open_local_cli)).disabled(!localCLIEndpointSupported)
            }
        }
    }

    private func codexModelFields(resuming: Bool) -> some View {
        let catalog = editor.state?.codex_catalog
        return VStack(alignment: .leading, spacing: 8) {
            ViewThatFits(in: .horizontal) {
                HStack(alignment: .top, spacing: 14) {
                    providerAndProfile(resuming: resuming).frame(minWidth: 374)
                    modelAndReasoning.frame(minWidth: 374)
                }
                VStack(alignment: .leading, spacing: 12) {
                    providerAndProfile(resuming: resuming)
                    modelAndReasoning
                }
            }
            let canRefresh = !resuming && editor.state?.draft.codex_options?.model_provider != nil
                && catalog?.error == nil && catalog?.profiles_loading != true && catalog?.loading != true
            if catalog?.profile_status != nil || canRefresh {
                HStack(alignment: .firstTextBaseline) {
                    if let summary = catalog?.profile_status {
                        Text(summary).font(.caption).foregroundStyle(.secondary)
                            .fixedSize(horizontal: false, vertical: true).textSelection(.enabled)
                    }
                    if canRefresh {
                        Button("Refresh") { editor.action("retry_codex_run_catalog") }.controlSize(.small)
                    }
                }
            }
            if catalog?.loading == true { ProgressView("Loading model catalog…").controlSize(.small) }
            if let error = catalog?.error {
                HStack {
                    Text(error).font(.caption).foregroundStyle(.secondary)
                    Button("Retry") { editor.action("retry_codex_run_catalog") }
                    if let reset = catalog?.reset_label {
                        Button(reset) { editor.action("use_codex_defaults") }
                    }
                }
            }
        }
    }

    private func providerAndProfile(resuming: Bool) -> some View {
        let catalog = editor.state?.codex_catalog
        return HStack(alignment: .top, spacing: 14) {
            VStack(alignment: .leading, spacing: 6) {
                Text(resuming && !forking ? "Saved provider" : "Model provider").font(.caption.weight(.medium))
                if resuming && !forking {
                    Text(catalog?.providers.first(where: { $0.id == catalog?.original_provider_id })?.label
                         ?? catalog?.original_provider_id ?? "From the conversation")
                } else {
                    Picker("Model provider", selection: runOption(\.model_provider)) {
                        Text(forking ? "Choose a provider" : "Server default").tag("")
                        ForEach(catalog?.providers ?? []) { provider in Text(provider.label).tag(provider.id) }
                    }.labelsHidden()
                }
            }.frame(minWidth: 140, maxWidth: .infinity, alignment: .leading)
            VStack(alignment: .leading, spacing: 6) {
                Text(resuming && !forking ? "Saved Profile" : "Profile").font(.caption.weight(.medium))
                if resuming && !forking {
                    Text(catalog?.saved_profile ?? "No profile").lineLimit(1).truncationMode(.middle)
                } else {
                    Picker("Profile", selection: runOption(\.profile_name)) {
                        Text("No profile").tag("")
                        ForEach(catalog?.profiles ?? [], id: \.self) { Text($0).tag($0) }
                    }.labelsHidden()
                    .disabled(editor.state?.draft.codex_options?.model_provider == nil || catalog?.profiles_loading == true)
                    .help(editor.state?.draft.codex_options?.profile_name ?? "Choose a Profile on the selected Host")
                }
            }.frame(maxWidth: .infinity, alignment: .leading)
        }
    }

    private var modelAndReasoning: some View {
        let catalog = editor.state?.codex_catalog
        let efforts = catalog?.efforts ?? []
        return HStack(alignment: .top, spacing: 14) {
            VStack(alignment: .leading, spacing: 6) {
                Text("Model").font(.caption.weight(.medium))
                Picker("Model", selection: runOption(\.model)) {
                    Text(catalog?.model_placeholder ?? "Choose a model").tag("")
                    ForEach(catalog?.models ?? []) { model in Text(model.id).tag(model.id) }
                }
                .labelsHidden()
                .disabled(catalog?.models.isEmpty != false || catalog?.loading == true)
            }.frame(maxWidth: .infinity, alignment: .leading)
            VStack(alignment: .leading, spacing: 6) {
                Text("Reasoning").font(.caption.weight(.medium))
                Picker("Reasoning", selection: runOption(\.reasoning_effort)) {
                    Text(catalog?.original_reasoning_effort?.capitalized ?? (restarting ? "Keep current" : "Default")).tag("")
                    ForEach(efforts.isEmpty ? ["minimal", "low", "medium", "high", "xhigh"] : efforts, id: \.self) { effort in
                        Text(effort.capitalized).tag(effort)
                    }
                }.labelsHidden()
            }.frame(maxWidth: .infinity, alignment: .leading)
        }
    }

    private var forkAction: some View {
        Button("Fork with new provider…") { editor.action("begin_fork") }
            .disabled(editor.state?.can_fork != true)
    }

    private var forkConfirmation: some View {
        ScrollView {
            VStack(alignment: .leading, spacing: 16) {
                let original = history.first { $0.id == originalSessionID } ?? detail?.thread
                Text(original?.display_name ?? originalSessionID).font(.headline)
                if let cwd = original?.cwd { Text(cwd).font(.caption).foregroundStyle(.secondary).lineLimit(1).truncationMode(.middle) }
                Divider()
                Text("Fork with new provider").font(.title3.weight(.semibold))
                Text("Copy the selected history into a new conversation.").foregroundStyle(.secondary)
                codexModelFields(resuming: true)
                if let provider = editor.state?.codex_catalog.original_provider_id {
                    LabeledContent("Original provider", value: provider).foregroundStyle(.secondary)
                }
            }.padding(16).frame(maxWidth: .infinity, alignment: .leading)
        }
    }

    private var knownSessionPicker: some View {
        VStack(alignment: .leading, spacing: 10) {
            let rows = editor.state?.known_sessions ?? []
            ScrollView {
                LazyVStack(alignment: .leading, spacing: 4) {
                    ForEach(rows) { row in
                        let selected = editor.state?.known_selection == row.identity
                        let hidden = layout?.hiddenSessionTabTitles([row.identity]) ?? []
                        SessionListRow(selected: selected) {
                            Button { editor.chooseKnownSession(row.identity) } label: {
                                SessionListLabel(title: row.display_name,
                                    subtitle: hidden.isEmpty ? nil : hidden.joined(separator: " · "),
                                    numbers: layout?.sessionTabNumbers([row.identity]) ?? [])
                            }.buttonStyle(.plain).accessibilityAddTraits(selected ? .isSelected : [])
                            if selected { Image(systemName: "checkmark") }
                        }
                    }
                    if let terminal = request.resumeTerminal, !rows.contains(where: { $0.identity == terminal }) {
                        Text("This Session is unavailable.").foregroundStyle(.secondary)
                    } else if rows.isEmpty {
                        Text("No existing Sessions on this Host").foregroundStyle(.secondary)
                    }
                }
            }
            if sessionType == "claude" {
                TextField("Claude session UUID", text: field(\.original_id)).onSubmit(submitOnce)
                TextField("Session name", text: field(\.name)).onSubmit(submitOnce)
            }
        }
    }

    private func selectHistory(_ id: String, checked: Bool) {
        editor.select(id, checked: checked)
        historyFocusRequest += 1
    }

    private var historyPicker: some View {
        VStack(alignment: .leading, spacing: 8) {
            HSplitView {
                VStack(alignment: .leading, spacing: 8) {
                    HStack(spacing: 8) {
                        TextField("Search conversations", text: field(\.search))
                            .focused($searchFocused).onAppear { searchFocused = request.resumeAgent == nil }.submitScope()
                        Menu("Filters") {
                            Toggle("Archived", isOn: field(\.archived))
                            Toggle("Include subagents", isOn: field(\.subagents))
                        }.fixedSize()
                    }
                    if let historyError {
                        HStack { Text(historyError).foregroundStyle(.red); Button("Retry") { editor.action("retry_history") } }
                    }
                GeometryReader { viewport in
                    ScrollViewReader { scroller in
                    ScrollView {
                        SessionListRows {
                            ForEach(history) { row in
                                SessionListRow(selected: originalSessionID == row.id) {
                                    Toggle("Select \(row.display_name)", isOn: Binding(
                                        get: { selectedThreads.contains(row.id) },
                                        set: { selectHistory(row.id, checked: $0) }))
                                        .labelsHidden().toggleStyle(.checkbox)
                                    let terminals = editor.state?.history_terminals[row.thread_id] ?? []
                                    let places = layout?.hiddenSessionTabTitles(terminals) ?? []
                                    SessionListLabel(title: row.display_name,
                                        subtitle: ([URL(fileURLWithPath: row.cwd).lastPathComponent] + places)
                                            .filter { !$0.isEmpty }.joined(separator: " · "),
                                        numbers: layout?.sessionTabNumbers(terminals) ?? [])
                                        .gesture(TapGesture(count: 2).exclusively(before: TapGesture(count: 1)).onEnded { result in
                                            switch result {
                                            case .first: editor.activate(row.id)
                                            case .second: editor.select(row.id); historyFocusRequest += 1
                                            }
                                        })
                                    if row.history_mode == "legacy", let badge = editor.state?.legacy_label {
                                        Text(badge).font(.caption.weight(.semibold)).foregroundStyle(.orange)
                                            .padding(.horizontal, 8).padding(.vertical, 4)
                                            .background(Color.orange.opacity(0.12), in: Capsule())
                                    }
                                }
                                    .id(row.id)
                                    .help(row.display_name + "\n" + row.cwd)
                            }
                            Color.clear.frame(height: 1).background(GeometryReader { marker in
                                Color.clear.preference(key: SessionHistoryBottom.self,
                                    value: marker.frame(in: .named("session-history")).maxY)
                            })
                            if editor.state?.can_more == true && !trimmed(historySearch).isEmpty {
                                Button("More conversations") { editor.action("more") }
                            }
                        }
                    }.coordinateSpace(name: "session-history")
                        .onPreferenceChange(SessionHistoryBottom.self) { bottom in
                            if bottom > 0 && bottom <= viewport.size.height + 160 && editor.state?.can_more == true {
                                editor.action("more")
                            }
                        }
                        .onChange(of: originalSessionID) { id in scroller.scrollTo(id) }
                    }
                    .background(SessionHistoryKeyboard(focusRequest: historyFocusRequest) { action in
                        if action == "cancel" { if !pending { dismissEditor() } }
                        else { editor.action(action) }
                    })
                }
                    HStack {
                        Button("Open using ID…") { manualDraft = originalSessionID; manualOpen = true }
                            .popover(isPresented: $manualOpen) { manualIDEditor }
                        if manualID { Text("Using entered ID").font(.caption).foregroundStyle(.secondary) }
                    }
                }.frame(minWidth: 280, idealWidth: 340, maxWidth: 480).disabled(forking)
                VStack(alignment: .leading, spacing: 0) {
                    if !binding && !forking {
                        Picker("Conversation inspector", selection: $showResumeRunSettings) {
                            Text("Conversation").tag(false)
                            Text("Options").tag(true)
                        }.pickerStyle(.segmented).labelsHidden().padding(.horizontal, 16).padding(.vertical, 8)
                    }
                    if forking {
                        forkConfirmation
                    } else if showResumeRunSettings && !binding {
                        ScrollView {
                            VStack(alignment: .leading, spacing: 12) {
                                if selectedThreads.count > 1 {
                                    Text("Select one conversation to edit its options or fork it.").foregroundStyle(.secondary)
                                } else {
                                    codexModelFields(resuming: true)
                                    templateActions
                                    DisclosureGroup("Advanced", isExpanded: $resumeAdvancedOpen) { codexAdvancedOptions }
                                    forkAction
                                }
                            }.padding(16).frame(maxWidth: .infinity, alignment: .leading)
                        }
                    } else {
                        historyDetails
                        if !binding {
                            HStack { Spacer(); forkAction }.padding(.horizontal, 16).padding(.vertical, 8)
                        }
                    }
                }.frame(minWidth: 360, maxWidth: .infinity)
            }.frame(maxHeight: .infinity)
            if historyLoading { ProgressView("Loading conversations…").controlSize(.small) }
            else if history.isEmpty && historyError == nil { Text("No conversations found.").foregroundStyle(.secondary) }
        }
    }

    private func messageCard(_ title: String, icon: String, text: String) -> some View {
        VStack(alignment: .leading, spacing: 10) {
            Label(title, systemImage: icon).font(.subheadline.weight(.semibold)).foregroundStyle(.secondary)
            Text(text).textSelection(.enabled).frame(maxWidth: .infinity, alignment: .leading)
        }.padding(16).frame(maxWidth: .infinity, alignment: .leading)
            .background(StationTheme.shared.surface, in: RoundedRectangle(cornerRadius: 10))
    }

    private func upgradeCard(_ notice: SessionEditorInteraction.HistoryUpgrade) -> some View {
        let tint: Color = switch notice.state {
        case "pending": .blue
        case "success": .green
        case "failed", "unknown": .red
        default: .orange
        }
        return VStack(alignment: .leading, spacing: 10) {
            HStack {
                if notice.state == "pending" { ProgressView().controlSize(.small) }
                Label(notice.title, systemImage: "clock.arrow.circlepath")
                    .font(.headline).foregroundStyle(tint)
                Spacer(minLength: 4)
                if let action = notice.action {
                    Button(action) { editor.action(notice.check_only ? "retry_detail" : "upgrade_history") }
                        .accessibilityLabel(notice.accessibility)
                        .buttonStyle(.borderedProminent).tint(tint)
                }
            }
            Text(notice.message).fixedSize(horizontal: false, vertical: true)
        }
        .padding(16).frame(maxWidth: .infinity, alignment: .leading)
        .background(tint.opacity(0.11), in: RoundedRectangle(cornerRadius: 10))
    }

    @ViewBuilder
    private func historyMetadata(_ row: CodexHistoryThreadV1) -> some View {
        HStack {
            Label(row.cwd, systemImage: "folder").lineLimit(1).truncationMode(.middle).help(row.cwd)
            Button { NSPasteboard.general.clearContents(); NSPasteboard.general.setString(row.cwd, forType: .string) }
                label: { Image(systemName: "doc.on.doc") }.help("Copy directory").accessibilityLabel("Copy directory")
        }.font(.callout).foregroundStyle(.secondary)
        HStack(spacing: 12) {
            Image(systemName: "clock")
            let time = Date(timeIntervalSince1970: Double(row.recency_at ?? row.updated_at))
            Text(row.recency_at == nil ? "Updated" : "Last activity")
            Text(time, style: .relative).help(time.formatted())
            Spacer()
        }.font(.caption).foregroundStyle(.secondary)
        historyIdentity
    }

    private var historyIdentity: some View {
        HStack(spacing: 8) {
            Text("Thread ID")
            Text(originalSessionID).font(.caption.monospaced()).textSelection(.enabled)
                .fixedSize(horizontal: false, vertical: true)
                .frame(maxWidth: .infinity, alignment: .leading)
            Button("Copy ID") {
                NSPasteboard.general.clearContents()
                NSPasteboard.general.setString(originalSessionID, forType: .string)
            }.disabled(originalSessionID.isEmpty)
        }.font(.caption).foregroundStyle(.secondary)
    }

    private var historyDetails: some View {
        VStack(alignment: .leading, spacing: 0) {
            if let row = history.first(where: { $0.thread_id == originalSessionID }) ?? detail?.thread, row.thread_id == originalSessionID {
                VStack(alignment: .leading, spacing: 10) {
                    HStack(alignment: .top) {
                        Text(row.display_name).font(.title3.weight(.semibold)).lineLimit(2).help(row.display_name).textSelection(.enabled)
                        Spacer(minLength: 12)
                        Text(row.status).font(.caption).padding(.horizontal, 10).padding(.vertical, 5)
                            .background(StationTheme.shared.accent.opacity(0.12), in: Capsule())
                    }
                    if editor.state?.history_upgrade == nil {
                        historyMetadata(row)
                    }
                }.padding(16)
                Divider()
                ScrollView {
                    VStack(alignment: .leading, spacing: 12) {
                        if let notice = editor.state?.history_upgrade {
                            upgradeCard(notice)
                            historyMetadata(row)
                        }
                        if let preview = row.preview, !preview.isEmpty, preview != row.display_name {
                            VStack(alignment: .leading, spacing: 8) {
                                Label("Opening preview", systemImage: "text.bubble").font(.subheadline.weight(.semibold))
                                Text(preview).lineLimit(previewExpanded ? nil : 4).textSelection(.enabled)
                                Button(previewExpanded ? "Show less" : "Show more") { previewExpanded.toggle() }.buttonStyle(.plain).font(.caption)
                            }.padding(16).frame(maxWidth: .infinity, alignment: .leading)
                                .background(StationTheme.shared.surface, in: RoundedRectangle(cornerRadius: 10))
                        }
                        if detailLoading { ProgressView("Loading latest exchange…").frame(maxWidth: .infinity, minHeight: 100) }
                        if let detail, detail.thread.id == row.id {
                            if let text = detail.user_text { messageCard("You", icon: "person.crop.circle", text: text) }
                            if let text = detail.assistant_text { messageCard("Codex", icon: "sparkles", text: text) }
                            if detail.upgrade == nil && detail.user_text == nil && detail.assistant_text == nil { Label("No messages yet", systemImage: "bubble.left.and.bubble.right").foregroundStyle(.secondary).padding(24) }
                        }
                        if let detailError {
                            Label(detailError, systemImage: "exclamationmark.triangle").foregroundStyle(.red)
                            Button("Retry") { editor.action("retry_detail") }
                        }
                    }.padding(16).frame(maxWidth: .infinity, alignment: .leading)
                }
            } else if !originalSessionID.isEmpty {
                historyIdentity.padding(16)
                if detailLoading { ProgressView("Loading latest exchange…") }
                if let detailError {
                    Label(detailError, systemImage: "exclamationmark.triangle").foregroundStyle(.red)
                    Button("Retry") { editor.action("retry_detail") }
                }
                Spacer()
            } else {
                Spacer()
                Label("Select a conversation to see its details", systemImage: "bubble.left.and.text.bubble.right")
                    .foregroundStyle(.secondary).frame(maxWidth: .infinity)
                Spacer()
            }
        }.onChange(of: originalSessionID) { _ in previewExpanded = false }
    }

    private var manualIDEditor: some View {
        VStack(alignment: .leading, spacing: 12) {
            Text("Open using original ID").font(.headline)
            TextField("Codex Thread ID", text: $manualDraft).submitScope()
            HStack { Spacer(); Button("Cancel") { manualOpen = false }
                Button("Use ID") { editor.manual(manualDraft); manualOpen = false }
                    .disabled(trimmed(manualDraft).isEmpty)
            }
        }.padding(16).frame(width: 390)
    }

    private func submitOnce() { editor.action("submit") }
    private func dismissEditor() {
        if forking { editor.action("cancel_fork") }
        else { cancel() }
    }

    private var title: String {
        switch request.kind {
        case .createShell, .createCommand, .createRemote:
            "Add Session"
        case .rename:
            "Rename Session"
        }
    }

    private var submitLabel: String { editor.state?.submit_label ?? "New & Open" }

    private var showsCreationOptions: Bool {
        if case .rename = request.kind { false } else { true }
    }

    private var requiresCommand: Bool {
        showsCreationOptions && sessionType == "command"
    }

    private var localCLIEndpointSupported: Bool { editor.state?.local_cli_supported ?? false }
    private var canSubmit: Bool { editor.state?.can_submit ?? false }

    private func trimmed(_ value: String) -> String {
        value.trimmingCharacters(in: .whitespacesAndNewlines)
    }
}

// Geometry is a native preference, independent of Session/Tab identity.
private struct SessionEditorWindowSizing: NSViewRepresentable {
    let enabled: Bool
    let pending: Bool
    func makeNSView(context: Context) -> SizingView { SizingView() }
    func updateNSView(_ view: SizingView, context: Context) {
        view.enabled = enabled
        view.window?.isDocumentEdited = pending
        DispatchQueue.main.async { [weak view] in view?.configure() }
    }
    static func dismantleNSView(_ view: SizingView, coordinator: ()) { view.stopObserving() }

    final class SizingView: NSView {
        var enabled = false
        private var configured = false
        private let defaults = ProcessInfo.processInfo.environment["GHOSTTY_USER_DEFAULTS_SUITE"]
            .flatMap(UserDefaults.init(suiteName:)) ?? .standard
        private var key: String { "PolarStation.sessionEditor.golden.v3.size" }
        @objc private func saveUserSize() {
            guard configured, let window else { return }
            let size = window.contentLayoutRect.size
            defaults.set(window.isZoomed, forKey: key + ".maximized")
            if !window.isZoomed { defaults.set([size.width, size.height], forKey: key) }
        }
        func stopObserving() {
            NotificationCenter.default.removeObserver(self)
        }
        override func viewDidMoveToWindow() {
            super.viewDidMoveToWindow()
            stopObserving()
            if let window {
                NotificationCenter.default.addObserver(self, selector: #selector(saveUserSize),
                    name: NSWindow.didEndLiveResizeNotification, object: window)
                NotificationCenter.default.addObserver(self, selector: #selector(saveUserSize),
                    name: NSWindow.willCloseNotification, object: window)
            }
            DispatchQueue.main.async { [weak self] in self?.configure() }
        }
        func configure() {
            guard enabled, let window else { return }
            guard !configured else { return }; configured = true
            let available = (window.screen ?? NSScreen.main)?.visibleFrame.size ?? NSSize(width: 1280, height: 800)
            let stored = defaults.array(forKey: key) as? [Double]
            let goldenWidth = min(max(800, available.width * 0.618), (available.height - 64) * 1.618)
            var size = NSSize(width: goldenWidth, height: goldenWidth / 1.618)
            if let stored, stored.count == 2, stored.allSatisfy({ $0.isFinite && $0 > 0 }) { size = NSSize(width: stored[0], height: stored[1]) }
            size.width = min(max(800, size.width), available.width - 32)
            size.height = min(max(494, size.height), available.height - 64)
            window.styleMask.insert(.resizable)
            window.contentMinSize = NSSize(width: min(800, available.width - 32), height: min(494, available.height - 64))
            window.setContentSize(size)
            if let frame = (window.screen ?? NSScreen.main)?.visibleFrame {
                window.setFrameOrigin(NSPoint(x: frame.minX + max(0, (frame.width - window.frame.width) / 2),
                                              y: frame.minY + max(0, (frame.height - window.frame.height) / 2)))
            }
            if defaults.bool(forKey: key + ".maximized") { window.zoom(nil) }
        }
    }
}

private struct SessionHistoryBottom: PreferenceKey {
    static let defaultValue: CGFloat = 0
    static func reduce(value: inout CGFloat, nextValue: () -> CGFloat) { value = nextValue() }
}
