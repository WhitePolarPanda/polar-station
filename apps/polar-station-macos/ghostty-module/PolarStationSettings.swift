#if POLAR_STATION
    import AppKit
    import AVFoundation
    import CPolarStationDesktopClient
    import PolarTmuxHostClient
    import PolarTmuxMacUI
    import SwiftUI

    struct PolarStationSettings: View {
        @ViewBuilder private func remoteTools(_ target: String, scroll: ScrollViewProxy) -> some View {
            if model.projection?.connections.machines.contains(where: { $0.id == target }) == true {
                PolarStationDiagnosticsRoot(model: model,
                    route: .init(page: "setup", remote: true, section: route.section, target: target),
                    context: windowContext, hostScroll: scroll)
            }
        }

        let route: SettingsNavigation.Route
        @ObservedObject var windowContext: PolarStationWindowContext
        @ObservedObject var model: ControlCenterStore
        @ObservedObject var navigation: SettingsNavigation

        var body: some View {
            switch route.page {
            case "columbus_prompt":
                Color.clear.onAppear {
                    PolarStationRuntime.shared.settingsText.edit("columbus_review")
                    windowContext.settingsNavigation.completeBack()
                }
            case "station_backend":
                StationHostPreferences(socket: model.selectedBackendSocket ?? PolarTmuxSocketPath.resolve(), model: model)
                    .id(model.selectedBackendSocket)
            case "workspace_layout":
                Button("Open Layout") {
                    PolarStationRuntime.shared.previewWorkspace(windowContext.executor.workspaceID, in: windowContext)
                }
            case "setup": PolarStationDiagnosticsRoot(model:model,route:route,context:windowContext)
            case "remote_host", "edit_ssh":
                if let target = route.target, let projection = model.projection {
                    let form = windowContext.connectionForms.form(addingHost: false, hostID: target)
                    let overview = route.page == "remote_host"
                    ScrollViewReader { scroll in
                        ConnectionsView(formBuffer: form, projection: projection.connections,
                            controlRevision: projection.controlRevision, close: windowContext.settingsNavigation.completeBack,
                            readSSH: model.readSessionEditor, setupPorts: windowContext.toolSetup, initialMachine: target,
                            embedded: true, sidebarAction: overview ? "remote_host" : "edit_ssh",
                            openSavedHost: { windowContext.settingsNavigation.open(.init(page: "remote_host", target: $0)) },
                            hostTools: overview ? AnyView(remoteTools(target, scroll: scroll)) : nil,
                            refreshHost: { windowContext.diagnostics.refresh() },
                            hostActions: navigation.state?.entries ?? [],
                            latestHostConnections: { model.projection?.connections },
                            navigateHostAction: windowContext.settingsNavigation.navigate, submit: model.submitSSHTarget)
                    }
                    .id(route.page + ":" + target)
                    .onAppear {
                        guard !overview else { return }
                        windowContext.settingsNavigation.requestEditorClose = { [weak interaction = form.interaction] in
                            interaction?.requestClose?()
                        }
                    }
                    .onDisappear { windowContext.settingsNavigation.requestEditorClose = nil }
                }
            case "connections", "add_host", "add_polar", "add_endpoint", "host_transfer":
                if let projection = model.projection {
                    let form = windowContext.connectionForms.form(addingHost: route.page == "add_host")
                    ConnectionsView(formBuffer:form,projection:projection.connections,controlRevision:projection.controlRevision,
                        close:windowContext.settingsNavigation.completeBack, requestCodex:model.requestCodex, requestHostTransfer:model.requestHostTransfer, readSSH:model.readSessionEditor, setupPorts:windowContext.toolSetup,
                        initialMachine:route.target ?? "local", initialPage:route.page == "add_endpoint" || route.section == "codex" ? "Codex" : route.page == "add_polar" || route.section == "polar" ? "Polar" : "Connection",
                        initialPolar:route.section == "polar" ? route.object : nil,initialEndpoint:route.section == "codex" ? route.object : nil,embedded:true, newMachine:route.page == "add_host", sidebarAction:route.page == "host_transfer" ? route.section : route.page,
                        openSavedHost:{ windowContext.settingsNavigation.open(.init(page:"agent_host",target:$0)) }, submit:model.submitSSHTarget)
                        .id(ObjectIdentifier(form))
                        .onAppear {
                            windowContext.settingsNavigation.requestEditorClose = { [weak interaction=form.interaction] in interaction?.requestClose?() }
                        }
                        .onDisappear { windowContext.settingsNavigation.requestEditorClose=nil }
                }
            case "connectors":
                ConnectorSettingsView(request:model.requestConnector,requestCodex:model.requestCodex,revision:model.codexStateRevision,
                    embedded:true,formBuffer:windowContext.connectorFormBuffer,dismiss:windowContext.settingsNavigation.back)
            case "resources":
                VStack(spacing:0) {
                    BackendStatusBanner(availability:model.backendAvailability,retry:model.retryBackend)
                    ResourcesControlView(resourceEditor:model.resourceEditor,initialResourceID:route.resource,embedded:true,projection:model.resourcesProjection,
                        logTail:model.resourceLogTail,isLoading:model.isResourcesLoading,errorMessage:model.resourcesError,
                        backendActionsEnabled:model.backendAvailability.hostActionsEnabled,load:model.loadResources,
                        apply:model.applyResources,restart:model.restartResource,openMirror:model.openAndroidMirror,
                        loadLog:model.loadResourceLog,dismiss:windowContext.settingsNavigation.back)
                }
            case "workspace":
                WorkspaceFontSettings(context: windowContext)
            case "tmux_status_bar":
                TmuxStatusBarSettings(model: model, windowContext: windowContext, formBuffer: windowContext.settingsFormBuffer, editLease: windowContext.settingsEdits)
            case "ai_services":
                ScrollView {
                    AIServiceSettingsView(
                        allowedAdapters: windowContext.settingsNavigation.state?.service_adapters,
                        profileSaved: windowContext.settingsNavigation.profileSaved
                    ).padding(12)
                }
            case "voice":
                ScrollView {
                    VoiceSettingsView(platform: PolarStationRuntime.shared.settingsVoiceTools.request,
                        promptEditor: AnyView(SettingsPromptControls(interaction: PolarStationRuntime.shared.settingsText, buffer: PolarStationRuntime.shared.settingsTextBuffer)),
                        formBuffer: windowContext.voiceFormBuffer, navigation: windowContext.settingsNavigation,
                        openHistory: { PolarStationRuntime.shared.openRecordingHistory() })
                        .padding(12)
                }
            case "notifications", "monitoring", "summaries", "codex_notify", "appearance":
                RetainedSettingsForm(context:windowContext,page:route.page,root:PolarStationSettingsRoot(initialVoicePage:route.page == "voice",embedded:true,
                    initialPage:route.page == "notifications" ? "Notifications" : route.page == "monitoring" ? "Session monitoring" : route.page == "summaries" ? "Automatic summaries" : route.page == "codex_notify" ? "Codex Notify" : "Appearance",
                    promptEditor:AnyView(SettingsPromptControls(interaction:PolarStationRuntime.shared.settingsText,buffer:PolarStationRuntime.shared.settingsTextBuffer)),
                    voiceTools:PolarStationRuntime.shared.settingsVoiceTools,model:model,windowContext:windowContext,editLease:windowContext.settingsEdits,formBuffer:windowContext.settingsFormBuffer,voiceFormBuffer:windowContext.voiceFormBuffer,
                    openResources:{ windowContext.settingsNavigation.open(.init(page:"resources")) },
                    openConnectors:{ windowContext.settingsNavigation.open(.init(page:"connectors")) },
                    dismiss:windowContext.settingsNavigation.back)).id(route.page)
            default:
                Text("Setting unavailable").foregroundStyle(.secondary)
            }
        }

    }

    /// Retain the original form tree and native fields across directory navigation.
    private struct RetainedSettingsForm:NSViewRepresentable {
        let context:PolarStationWindowContext
        let page:String
        let root:PolarStationSettingsRoot
        func makeNSView(context:Context)->NSHostingView<PolarStationSettingsRoot> {
            if let host=self.context.settingsFormHosts[page] {host.rootView=root;return host}
            let host=NSHostingView(rootView:root);self.context.settingsFormHosts[page]=host;return host
        }
        func updateNSView(_ view:NSHostingView<PolarStationSettingsRoot>,context:Context) {view.rootView=root}
    }

    struct PolarStationSettingsRoot: View {
        var initialVoicePage = false
        var embedded = false
        var initialPage: String? = nil
        var promptEditor:AnyView?=nil
        let voiceTools: PolarStationVoiceTools
        @ObservedObject var model: ControlCenterStore
        @ObservedObject var windowContext: PolarStationWindowContext
        var editLease:SettingsEditInteraction?=nil
        let formBuffer:SettingsFormBuffer
        let voiceFormBuffer:VoiceFormBuffer
        let openResources: @MainActor () -> Void
        let openConnectors:@MainActor () -> Void
        let dismiss: @MainActor () -> Void

        var body: some View {
            PolarStationSettingsView(
                projection: model.settingsProjection,
                isLoading: model.isSettingsLoading,
                errorMessage: model.settingsError,
                providerTestResult: model.settingsProviderTestResult,
                codexNotifyStatus: model.codexNotifyStatus,
                reload: model.loadSettings,
                updateAppearance: {model.updateAppearanceSettings($0,editLease:editLease)},
                updateAttention: {model.updateAttentionSettings($0,editLease:editLease)},
                updateMonitoring: {model.updateMonitoringSettings($0,editLease:editLease)},
                updateSessionSummary: {model.updateSessionSummarySettings($0,editLease:editLease)},
                testSessionSummary: model.testSessionSummaryProvider,
                inspectCodexNotify: model.inspectCodexNotify,
                openConnections: { PolarStationRuntime.shared.openSettingsRoute(.init(page:"connections"), in: windowContext) },
                openAI: { windowContext.settingsNavigation.navigate(.init(page:"ai_services")) },
                openResources: openResources,
                openConnectors:openConnectors,
                dismiss: dismiss,
                messagesSettings: model.messagesSettings,
                messagesStatus: model.messagesStatus,
                requestConnector: model.requestConnector,
                requestCodex: model.requestCodex,
                messagesError: model.messagesError,
                isMessagesLoading: model.isMessagesLoading,
                reloadMessages: model.loadMessagesSender,
                authorizeMessages: model.authorizeMessagesSender,
                saveMessages: { model.saveMessagesSender($0,recipient:$1,editLease:formBuffer.messagesEdits) { clean in if clean {formBuffer.messagesRecipient=""} } },
                voicePlatform: voiceTools.request, initialVoicePage: initialVoicePage,
                openSetup: { section in PolarStationRuntime.shared.openSettingsRoute(.init(page:"setup", remote:false, section:section), in: windowContext) },
                embedded:embedded, initialPage:initialPage,promptEditor:promptEditor,editLease:editLease,formBuffer:formBuffer,voiceFormBuffer:voiceFormBuffer
            )
            .polarStationInterfaceTextScale(
                percent: model.settingsProjection?.appearance.interfaceTextScalePercent ?? 100
            )
        }
    }

    @MainActor
    struct PolarStationDiagnosticsRoot: View {
        @ObservedObject var model: ControlCenterStore
        let route: SettingsNavigation.Route
        private var remote: Bool { route.remote ?? false }
        @ObservedObject var context:PolarStationWindowContext
        @ObservedObject private var interaction:DiagnosticsInteraction
        private let hostScroll: ScrollViewProxy?
        private var hasHostHeader: Bool { hostScroll != nil }
        init(model:ControlCenterStore,route:SettingsNavigation.Route,context:PolarStationWindowContext,hostScroll: ScrollViewProxy? = nil) {
            self.model=model;self.route=route;self.context=context;self.interaction=context.diagnostics
            self.hostScroll = hostScroll
            _selectedMachine = State(initialValue: route.target)
        }
        private func connectionForm(_ editor: InlineEditor) -> ConnectionsFormBuffer {
            context.connectionForms.form(addingHost: editor.action.type == "add_machine_connection")
        }
        private enum EditorKind { case voice, connection }
        private struct InlineEditor: Equatable {
            let action: DiagnosticsInteraction.Action
            let row: DiagnosticsInteraction.Row
            let group: String
            let remote: Bool
            let host: DiagnosticsInteraction.Host?

            var kind: EditorKind {
                switch action.type {
                case "edit_voice_setup": return .voice
                default: return .connection
                }
            }
        }
        @State private var editors: [EditorKind: InlineEditor] = [:]
        @State private var pendingConnection: InlineEditor?
        private var visibleEditors: [InlineEditor] { editors.values.filter { $0.remote == remote } }
        @State private var selectedMachine: String?
        @State private var trialID: UUID?
        @State private var verifiedDetailsExpanded = false
        @ObservedObject private var globalAccess = GlobalDictationAccess.shared
        @State private var voiceFacts: [String: Any] = [:]
        @State private var voice = VoiceClient()
        @ObservedObject private var accountObservation = VoiceAccountObservation.shared
        private var voiceTools:PolarStationVoiceTools { PolarStationRuntime.shared.settingsVoiceTools }
        @State private var revealedSection: String?

        private func object<T: Encodable>(_ value: T) -> Any {
            (try? JSONSerialization.jsonObject(with: JSONEncoder().encode(value))) ?? NSNull()
        }
        @MainActor private func updateFacts() {
            interaction.toolSetup=context.toolSetup
            interaction.read = model.readSessionEditor
            let generation: UInt64
            if case .ready(let value) = model.backendAvailability { generation = value } else { generation = 0 }
            interaction.facts(generation:generation, value:[
                "host":model.backendAvailability.hostActionsEnabled ? "connected" : "offline",
                "connections":model.projection.map { object($0.connections) } ?? NSNull(),
                "inspection_targets":remote ? route.target.map { [$0] } ?? [] : ["local"],
                "inspection_supported":model.projection.map { $0.targetToolsInspection as Any } ?? NSNull(),
                "voice":remote ? NSNull() as Any : voiceFacts.merging(globalAccess.facts) { _, current in current } as Any])
        }
        @MainActor private func sampleVoice() async {
            globalAccess.refresh()
            await accountObservation.read()
            let data = await voice.request(Data(#"{"op":"voice_settings"}"#.utf8))
            if let response = try? JSONSerialization.jsonObject(with: data) as? [String: Any],
               let settings = response["payload"] as? [String: Any] {
                let id = settings["microphone"] as? String ?? ""
                let device = id.isEmpty ? AVCaptureDevice.default(for: .audio) : AVCaptureDevice(uniqueID: id)
                voiceFacts["input_device"] = device?.isConnected == true ? "available" : "missing"
                voiceFacts["input_name"] = id.isEmpty ? "System default · " + (device?.localizedName ?? "Unavailable") : device?.localizedName ?? "Configured microphone (unavailable)"
                voiceFacts["service_available"] = true
            } else {
                voiceFacts["service_available"] = false
            }
            updateFacts()
        }
        var body: some View {
            ScrollViewReader { scroll in
            Group {
                if hasHostHeader { diagnosticsContent } else { ScrollView { diagnosticsContent } }
            }
            .onAppear { revealSection(scroll) }
            .onChange(of: route) { _ in
                revealedSection = nil
                pendingConnection = nil
                if let voice = editors[.voice], voice.remote != remote, voice.action.section == "microphone" {
                    editors[.voice] = nil
                }
                selectedMachine = route.target
                revealSection(scroll)
            }
            .onChange(of: interaction.projection?.dictate_card?.verified) { verified in
                if verified == true {
                    verifiedDetailsExpanded = route.section.map {
                        $0 != "voice_trial" && interaction.projection?.capability_sections?[$0] == "Dictate"
                    } ?? false
                }
            }
            .onChange(of: interaction.projection) { _ in revealSection(scroll) }
            }
            .stationTheme()
            .polarStationInterfaceTextScale(percent:model.settingsProjection?.appearance.interfaceTextScalePercent ?? 100)
            .task { updateFacts(); interaction.refresh(); if !remote { await sampleVoice() } }
            .onDisappear {
                if trialID != nil {
                    interaction.dictateTrialProgress("cancelled")
                }
                trialID = nil
            }
            .onReceive(NotificationCenter.default.publisher(for: AVCaptureDevice.wasConnectedNotification)) { _ in
                if !remote { Task { await sampleVoice() } }
            }
            .onReceive(NotificationCenter.default.publisher(for: AVCaptureDevice.wasDisconnectedNotification)) { _ in
                if !remote { Task { await sampleVoice() } }
            }
            .onReceive(accountObservation.$snapshot) { status in
                guard !remote else { return }
                voiceFacts["setup_trial_verified"] = status["setup_trial_verified"]
                voiceFacts["account_signed_in"] = status["signed_in"]
                updateFacts()
            }
            .onReceive(NotificationCenter.default.publisher(for: Notification.Name("PolarStationVoiceSettingsChanged"))) { _ in if !remote { Task { await sampleVoice() } } }
            .onChange(of: globalAccess.facts) { _ in if !remote { updateFacts() } }
            .onChange(of:model.backendAvailability) { _ in updateFacts() }
            .onChange(of:model.projection?.connections) { _ in updateFacts() }
            .onChange(of:model.projection?.targetToolsInspection) { _ in updateFacts() }
            .onReceive(NotificationCenter.default.publisher(for:NSApplication.didBecomeActiveNotification)) { _ in
                interaction.returned()
                if !remote { Task { await sampleVoice() } }
            }
        }

        private var diagnosticsContent: some View {
            VStack(alignment:.leading, spacing:10) {
                if let projection = interaction.projection {
                    if !hasHostHeader {
                    HStack {
                        Text(remote ? projection.remote_title : projection.local_title).font(.title2.weight(.semibold))
                        Spacer()
                        Button {
                            interaction.refresh()
                            if !remote { Task { await sampleVoice() } }
                        } label: { Image(systemName: "arrow.clockwise") }
                        .accessibilityLabel(projection.refresh_label).help(projection.refresh_label)
                    }
                    }
                    if let returnToSessionEditor = context.returnToSessionEditor {
                        Button("Back to Add Session") {
                            context.returnToSessionEditor = nil
                            returnToSessionEditor()
                        }
                    }
                    if remote {
                        let hosts = visibleHosts(projection.remote)
                        if let target = route.target {
                            if let host = hosts.first(where: { $0.id == target }) {
                                let hiddenRows = hasHostHeader ? projection.remote_settings_hidden_rows ?? [] : []
                                let rows = host.rows.filter { !hiddenRows.contains($0.id) }
                                renderCards(rows, group:host.id, sections:projection.capability_sections ?? [:])
                            } else { Text("Host unavailable") }
                        } else {
                            ForEach(projection.remote_setup) { row in render(row, group:"remote_setup") }
                            if hosts.isEmpty { Text(projection.empty_remote_label) }
                            else {
                                Picker("Managed host", selection:selection($selectedMachine, ids:hosts.map(\.id))) {
                                    ForEach(hosts) { host in Text(host.name).tag(host.id) }
                                }
                                if let host = hosts.first(where: { $0.id == selectedMachine }) ?? hosts.first {
                                    renderCards(host.rows, group:host.id, sections:projection.capability_sections ?? [:])
                                }
                            }
                        }
                    } else {
                        renderCards(projection.local, group: "local", sections: projection.capability_sections ?? [:])
                    }
                }
                if let message = interaction.message { Text(message).foregroundStyle(.secondary).textSelection(.enabled) }
                if interaction.busy { ProgressView() }
            }.padding(hasHostHeader ? 0 : 12).frame(maxWidth:.infinity, alignment:.leading)
        }

        private func revealSection(_ scroll: ScrollViewProxy) {
            guard let id = route.section, revealedSection != id,
                  let projection = interaction.projection else { return }
            let host = remote ? projection.remote.first(where: { $0.id == selectedMachine }) : nil
            guard let row = (remote ? host?.rows : projection.local)?.first(where: { $0.id == id }) else { return }
            revealedSection = id
            if projection.dictate_card?.verified == true && projection.capability_sections?[id] == "Dictate" { verifiedDetailsExpanded = true }
            (hostScroll ?? scroll).scrollTo(id, anchor: .top)
            if row.action?.type == "edit_voice_setup" {
                if let action = row.action { openEditor(action, row: row, group: host?.id ?? "local", host: host) }
            }
        }
        private func selection(_ value: Binding<String?>, ids: [String]) -> Binding<String> {
            Binding(get: { value.wrappedValue.flatMap { ids.contains($0) ? $0 : nil } ?? ids.first ?? "" },
                    set: { value.wrappedValue = $0 })
        }
        private func openEditor(_ action: DiagnosticsInteraction.Action, row: DiagnosticsInteraction.Row,
                                group: String, host: DiagnosticsInteraction.Host? = nil) {
            let next = InlineEditor(action: action, row: row, group: group, remote: remote, host: host)
            if let current = editors[next.kind] {
                if current.remote == next.remote, current.group == next.group, current.row.id == next.row.id { return }
                if next.kind == .connection {
                    let connectionsInteraction = connectionForm(current).interaction
                    if let requestClose = connectionsInteraction.requestClose {
                        pendingConnection = next
                        requestClose()
                        return
                    }
                    if connectionsInteraction.state?.editing == true {
                        interaction.showOperationError("Return to the open connection form to finish editing.")
                        return
                    }
                }
            }
            editors[next.kind] = next
        }
        private func finishEditor(_ closed: InlineEditor) {
            guard let editor = editors[closed.kind], editor.group == closed.group,
                  editor.row.id == closed.row.id, editor.remote == closed.remote else { return }
            if closed.kind == .connection {
                editors[.connection] = pendingConnection
                pendingConnection = nil
            } else {
                editors[closed.kind] = nil
            }
        }
        private func visibleHosts(_ hosts: [DiagnosticsInteraction.Host]) -> [DiagnosticsInteraction.Host] {
            var retained = hosts
            for editor in visibleEditors {
                if let host = editor.host, !retained.contains(where: { $0.id == host.id }) { retained.append(host) }
            }
            return retained
        }
        private func visibleRows(_ rows: [DiagnosticsInteraction.Row], group: String) -> [DiagnosticsInteraction.Row] {
            rows + visibleEditors.filter { editor in
                editor.group == group && !rows.contains(where: { $0.id == editor.row.id })
            }.map(\.row)
        }
        private struct DiagnosticsCard: Identifiable {
            let id: String
            let title: String?
            var rows: [DiagnosticsInteraction.Row]
        }

        private func renderCards(
            _ rows: [DiagnosticsInteraction.Row], group: String, sections: [String: String]
        ) -> some View {
            var cards: [DiagnosticsCard] = []
            for row in visibleRows(rows, group: group) {
                let section = sections[row.id]
                let id = section.map { "section/" + $0 } ?? row.id
                if let index = cards.firstIndex(where: { $0.id == id }) {
                    cards[index].rows.append(row)
                } else {
                    cards.append(DiagnosticsCard(id: id, title: section, rows: [row]))
                }
            }
            return ForEach(cards) { card in
                let verified = card.title == "Dictate" && interaction.projection?.dictate_card?.verified == true
                VStack(alignment: .leading, spacing: verified ? 0 : 10) {
                    if let title = card.title {
                        if verified, let state = interaction.projection?.dictate_card?.status {
                            Button {
                                verifiedDetailsExpanded.toggle()
                            } label: {
                                HStack {
                                    Text(title).font(.headline)
                                    Spacer()
                                    Label(state, systemImage: "checkmark.circle.fill")
                                        .font(.callout).foregroundStyle(.green)
                                    Image(systemName: verifiedDetailsExpanded ? "chevron.down" : "chevron.right")
                                        .font(.caption).foregroundStyle(.secondary)
                                }
                                .padding(.horizontal, 16)
                                .frame(maxWidth: .infinity, minHeight: 48)
                                .contentShape(Rectangle())
                            }
                            .buttonStyle(.plain)
                            .accessibilityValue(verifiedDetailsExpanded ? "Expanded" : "Collapsed")
                        } else {
                            HStack {
                                Text(title).font(.headline)
                                if title == "Dictate", let state = interaction.projection?.dictate_card?.status {
                                    Spacer()
                                    Text(state).font(.callout).foregroundStyle(.secondary)
                                }
                            }
                        }
                    }
                    if verified && !verifiedDetailsExpanded,
                       let optional = card.rows.first(where: { $0.id == "voice_external_input" && $0.state != "ready" }) {
                        render(optional, group: group)
                            .padding(.horizontal, 16).padding(.bottom, 12)
                            .id(optional.id)
                    }
                    if !verified || verifiedDetailsExpanded {
                        VStack(alignment: .leading, spacing: 8) {
                            if card.title == "Dictate" { Divider() }
                            ForEach(card.rows) { row in
                                if interaction.projection?.dictate_card?.hidden_rows.contains(row.id) != true || visibleEditors.contains(where: { $0.row.id == row.id && $0.group == group }) {
                                    if verified && row.id == "voice_trial" { Divider() }
                                    render(row, group: group).id(row.id)
                                }
                            }
                        }
                        .padding(.horizontal, verified ? 16 : 0)
                        .padding(.bottom, verified ? 12 : 0)
                    }
                }
                .padding(verified ? 0 : 12)
                .frame(maxWidth: .infinity, alignment: .leading)
                .background(verified ? Color(nsColor: .controlBackgroundColor) : Color.secondary.opacity(0.08), in: RoundedRectangle(cornerRadius: 10))
                .overlay {
                    if verified { RoundedRectangle(cornerRadius: 10).strokeBorder(Color(nsColor: .separatorColor)).allowsHitTesting(false) }
                }
            }
        }
        private func startTrial() {
            let attempt = UUID()
            trialID = attempt
            let started = PolarStationRuntime.shared.startSetupDictate(progress: { phase, error, retryID in
                guard trialID == attempt else { return }
                interaction.dictateTrialProgress(phase, error:error, retryID:retryID)
            }) { text in
                guard trialID == attempt, !text.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty else { return .unchanged }
                interaction.dictateTrialSucceeded()
                trialID = nil
                return .applied
            }
            if !started {
                interaction.dictateTrialProgress("failed", error:"Dictate is unavailable. Check audio input or finish the current recording.")
            }
        }
        private func present(_ action: DiagnosticsInteraction.Action, row: DiagnosticsInteraction.Row, group: String) {
            switch action.type {
            case "manage_services":
                guard action.target_id == (remote ? group : "local"), let section = action.section else { return }
                context.settingsNavigation.open(.init(page:"host_services", section:section, target:action.target_id))
            case "reconnect_host": model.retryBackend()
            case "retry_dictate_trial":
                guard trialID != nil, let id = action.operation_id, PolarStationRuntime.shared.retrySetupDictate(id) else {
                    interaction.dictateTrialProgress("failed", error:"Start a new test to record again.")
                    return
                }
            case "try_dictate":
                startTrial()
            case "request_microphone_access":
                Task { await globalAccess.allowMicrophone() }
            case "open_microphone_settings": MicrophonePermissionPresentation.openSettings()
            case "request_external_input_access", "open_external_input_settings", "open_dictation_keyboard_settings":
                globalAccess.perform(action)
            default:
                openEditor(action, row: row, group: group, host: interaction.projection?.remote.first { $0.id == group })
            }
        }
        @ViewBuilder private func rowAction(_ row: DiagnosticsInteraction.Row, group: String) -> some View {
            if let label = row.action_label {
                let compact = row.state == "not_enabled" && (row.id == "codex" || row.id == "claude")
                let button = Button(compact ? "Install…" : label) {
                    guard let action = row.action else { return }
                    interaction.perform(action) { present($0, row: row, group: group) }
                }.accessibilityLabel(Text(label)).disabled(row.action == nil)
                if row.action?.type == "manage_services" {
                    button.buttonStyle(.link)
                } else if (row.action?.type == "prepare_tools" && (row.explanation != nil || row.state == "missing")) || interaction.projection?.dictate_card?.primary_row == row.id {
                    button.buttonStyle(.borderedProminent)
                } else if row.id == "voice_input_device" {
                    button.buttonStyle(.link)
                } else { button }
            }
        }
        @ViewBuilder private func diagnosticCheck(_ row: DiagnosticsInteraction.Row, group: String) -> some View {
            if row.action?.type == "manage_services" {
                if row.id == "manage_endpoints" { Divider() }
                HStack {
                    rowAction(row, group: group)
                    Spacer(minLength: 4)
                    if !row.detail.isEmpty { Text(row.detail).foregroundStyle(.secondary) }
                    Image(systemName: "chevron.right").font(.caption).foregroundStyle(.secondary)
                }
            } else {
                let ready = row.state == "ready"
                let warning = ["missing", "offline", "needs_attention"].contains(row.state)
                let inline = interaction.projection?.capability_sections?[row.id] != nil
                    || (row.id == "station_host" && ready)
                let accessory = inline && row.action_label != nil && (row.state == "not_enabled" || row.id == "tmux")
                let symbol = ready ? "checkmark.circle" : warning ? "exclamationmark.circle" :
                    row.state == "busy" ? "clock" : "minus.circle"
                VStack(alignment: .leading, spacing: 6) {
                    HStack(alignment: .firstTextBaseline, spacing: 7) {
                        Image(systemName: symbol)
                            .foregroundStyle(ready ? Color.green : warning ? Color.orange : Color.secondary)
                            .frame(width: 16)
                        Text(row.title).fontWeight(inline && row.id != "station_host" ? .regular : .semibold)
                            .layoutPriority(1)
                        Spacer(minLength: 4)
                        if inline && !row.detail.isEmpty {
                            Text(row.detail).foregroundStyle(warning ? Color.orange : Color.secondary)
                                .multilineTextAlignment(.trailing).fixedSize(horizontal: false, vertical: true)
                        }
                        if accessory { rowAction(row, group: group) }
                    }
                    if let note = (inline ? row.explanation : Optional(row.detail)), !note.isEmpty {
                        Text(note).font(.callout).foregroundStyle(.secondary).textSelection(.enabled)
                            .fixedSize(horizontal: false, vertical: true).padding(.leading, 23)
                    }
                    if !accessory { rowAction(row, group: group).padding(.leading, 23) }
                }
                .padding(row.explanation != nil && warning ? 8 : 0)
                .background(Color.orange.opacity(row.explanation != nil && warning ? 0.09 : 0), in: RoundedRectangle(cornerRadius: 7))
            }
        }
        @ViewBuilder private func render(_ row: DiagnosticsInteraction.Row, group: String) -> some View {
            VStack(alignment:.leading, spacing:10) {
                if !row.id.hasPrefix("voice_") {
                    diagnosticCheck(row, group: group)
                } else if row.id == "voice_external_input" {
                    GlobalDictationRow(row: row) { action in
                        interaction.perform(action) { present($0, row: row, group: group) }
                    }
                } else if interaction.projection?.dictate_card?.verified == true,
                   row.state == "ready", ["voice_microphone", "voice_service"].contains(row.id) {
                    HStack {
                        Image(systemName: "checkmark.circle.fill").foregroundStyle(.green)
                        Text(row.title)
                        Spacer()
                        Text(row.detail).foregroundStyle(.secondary)
                    }
                } else if row.id == "voice_trial" && row.state == "ready" {
                    HStack(alignment: .top, spacing: 8) {
                        Image(systemName: "checkmark.circle.fill").foregroundStyle(.green)
                        VStack(alignment: .leading, spacing: 3) {
                            Text(row.title).fontWeight(.medium)
                            Text(row.detail).font(.callout).foregroundStyle(.secondary)
                        }
                    }
                } else if row.id == "voice_input_device" || row.id == "voice_account" {
                    HStack(alignment:.top, spacing:8) {
                        if row.state == "ready" {
                            Image(systemName:"checkmark.circle.fill").foregroundStyle(.green).accessibilityLabel("Ready")
                        }
                        VStack(alignment:.leading, spacing:3) {
                            HStack(alignment:.firstTextBaseline) {
                                Text(row.title).fontWeight(.medium)
                                Spacer(minLength:4)
                                if row.id == "voice_input_device" { rowAction(row,group:group) }
                                else {
                                    Button(accountObservation.checking ? "Checking…" : "Recheck") { Task { await accountObservation.read(recheck:true) } }
                                        .buttonStyle(.link).disabled(accountObservation.checking)
                                }
                            }
                            Text(row.detail).font(.callout).foregroundStyle(.secondary)
                        }
                    }
                    if row.id == "voice_account" {
                        rowAction(row,group:group)
                        if let failure = accountObservation.failure { Text(failure).foregroundStyle(.secondary) }
                    }
                } else {
                    if row.id != "voice_trial" || row.state == "ready" || !row.detail.isEmpty {
                    HStack(alignment:.top, spacing:8) {
                        if row.state == "ready" {
                            Image(systemName: "checkmark.circle.fill").foregroundStyle(.green)
                        }
                        VStack(alignment:.leading, spacing:4) {
                            if row.id != "voice_trial" || row.state == "ready" { Text(row.title).font(.headline) }
                            Text(row.detail).foregroundStyle(.secondary).textSelection(.enabled)
                        }
                    }
                    }
                    HStack {
                        rowAction(row,group:group)
                        if row.id == "voice_trial", let id = interaction.projection?.dictate_card?.saved_trial_id {
                            Button("Listen") {
                                voiceTools.request(["op":"toggle_recording","id":id]) { result in
                                    if let message = result["error"] as? String { interaction.showOperationError(message) }
                                }
                            }
                        }
                    }
                }
                if let editor = visibleEditors.first(where: { $0.row.id == row.id && $0.group == group }) {
                    setupEditor(editor)
                    if editor.action.type != "edit_voice_setup" || editor.action.section != "microphone" {
                        Button("Close details") {
                            if editor.kind == .connection {
                                pendingConnection = nil
                                connectionForm(editor).interaction.requestClose?()
                            } else { finishEditor(editor) }
                        }
                    }
                }
            }.frame(maxWidth:.infinity, alignment:.leading)
        }
        @ViewBuilder private func setupEditor(_ editor: InlineEditor) -> some View {
            let action = editor.action
            switch action.type {
            case "edit_voice_setup":
                VoiceSettingsView(platform:voiceTools.request, setupSection:action.section, closeSetup: { finishEditor(editor) }, formBuffer:context.voiceFormBuffer)
            case "edit_connection", "edit_polar_connection", "edit_codex_endpoint", "add_machine_connection":
                if let projection = model.projection {
                    let form = connectionForm(editor)
                    ConnectionsView(formBuffer:form, projection:projection.connections, controlRevision:projection.controlRevision,
                        close:{ finishEditor(editor) }, requestCodex:model.requestCodex, requestHostTransfer:model.requestHostTransfer, readSSH:model.readSessionEditor, setupPorts:context.toolSetup, initialMachine:action.target_id ?? "local",
                        initialPage:action.type == "edit_codex_endpoint" ? "Codex" : action.type == "edit_polar_connection" ? "Polar" : "Connection",
                        initialPolar:action.connection_id, initialEndpoint:action.endpoint_id,
                        embedded:true, newMachine:action.type == "add_machine_connection", sidebarAction:action.type,
                        onKeepEditing: { pendingConnection = nil },
                        submit:model.submitSSHTarget).id(ObjectIdentifier(form)).frame(minHeight:380)
                }
            default: EmptyView()
            }
        }
    }

    private struct TmuxStatusBarSettings: View {
        @ObservedObject var model: ControlCenterStore
        @ObservedObject var windowContext: PolarStationWindowContext
        @ObservedObject var formBuffer: SettingsFormBuffer
        let editLease: SettingsEditInteraction
        @State private var preview: Preview?
        @State private var purposeDraft: String?

        private struct Selection: Equatable {
            let binding: PolarTmuxPaneContentBinding
            let workspaceName: String?
        }

        private struct PreviewRequest: Equatable {
            let selection: Selection?
            let revision: UInt64?
        }

        private struct Preview {
            let selection: Selection
            let facts: [String: String]?
        }

        private struct PreviewInput: Encodable {
            let fields: Set<String>
            let facts: [String: String]?
            let purpose: String?
        }

        private struct Projection: Decodable {
            struct Field: Decodable, Identifiable {
                let id: String
                let label: String
                let selected: Bool
            }
            let fields: [Field]
            let preview: String
        }

        private func projection(for draft: Set<String>, facts: [String: String]?) -> Projection? {
            guard let input = try? JSONEncoder().encode(PreviewInput(fields: draft, facts: facts, purpose: purposeDraft)) else { return nil }
            return input.withUnsafeBytes { buffer in
                guard let output = polar_station_tmux_status_bar_view(
                    buffer.bindMemory(to: UInt8.self).baseAddress, buffer.count
                ) else { return nil }
                defer { polar_station_desktop_string_free(output) }
                return try? JSONDecoder().decode(Projection.self, from: Data(String(cString: output).utf8))
            }
        }

        var body: some View {
            let binding = windowContext.executor.selectedTerminalBinding()
            let workspaceName = windowContext.executor.workspaceName
            let selection = binding.map { Selection(binding: $0, workspaceName: workspaceName) }
            let currentPreview = preview.flatMap { $0.selection == selection ? $0 : nil }
            let request = PreviewRequest(
                selection: model.backendAvailability.hostActionsEnabled ? selection : nil,
                revision: model.settingsProjection?.revision
            )
            Form {
                if let draft = formBuffer.tmuxStatusFieldsDraft,
                   let projection = projection(for: draft, facts: currentPreview?.facts) {
                    Text(previewText(binding: binding, current: currentPreview, draft: draft, line: projection.preview))
                        .font(.system(.body, design: .monospaced))
                        .textSelection(.enabled)
                    Text("Save updates open panes in this workspace and sets the default for new sessions.")
                        .foregroundStyle(.secondary)
                    if let facts = currentPreview?.facts {
                        TextField("Task or purpose for this pane", text: Binding(
                            get: { purposeDraft ?? facts["purpose"] ?? "" },
                            set: { value in
                                let text = String(value.unicodeScalars.prefix(128))
                                purposeDraft = text == (facts["purpose"] ?? "") ? nil : text
                                editLease.edited(.tmuxStatusBar)
                            }
                        )).disabled(model.isSettingsLoading)
                    }
                    Button("Save") {
                        let purpose = binding.flatMap { pane in
                            purposeDraft.map { TmuxStatusPurposeEditV1(pane: pane, text: $0) }
                        }
                        model.updateTmuxStatusBar(
                            draft.sorted(), workspaceSessions: windowContext.executor.workspaceTerminalBindings(),
                            workspaceName: workspaceName, purpose: purpose, editLease: editLease
                        )
                    }
                    .disabled(model.isSettingsLoading)
                    ForEach(projection.fields) { field in
                        Toggle(field.label, isOn: Binding(
                            get: { field.selected },
                            set: { selected in
                                editLease.edited(.tmuxStatusBar)
                                if selected { formBuffer.tmuxStatusFieldsDraft?.insert(field.id) }
                                else { formBuffer.tmuxStatusFieldsDraft?.remove(field.id) }
                            }
                        )).disabled(model.isSettingsLoading)
                    }
                } else {
                    Text("tmux Status Bar settings are unavailable.")
                }
                if let error = model.settingsError { Text(error).foregroundStyle(.secondary) }
                if let warning = model.tmuxStatusWarning { Text(warning).foregroundStyle(.secondary) }
                if editLease.canRebase {
                    Button(editLease.rebaseLabel) {
                        editLease.rebase()
                        model.loadSettings()
                    }
                }
            }
            .formStyle(.grouped)
            .onChange(of: selection) { purposeDraft = nil }
            .task(id: request) {
                guard let selection = request.selection else {
                    preview = nil
                    return
                }
                let facts = await model.readTmuxStatusFacts(selection.binding, workspaceName: selection.workspaceName)
                guard !Task.isCancelled else { return }
                if let draft = purposeDraft, draft.trimmingCharacters(in: .whitespaces) == (facts?["purpose"] ?? "") {
                    purposeDraft = nil
                }
                preview = Preview(selection: selection, facts: facts)
            }
            .onChange(of: model.settingsProjection?.tmuxStatusBar, initial: true) {
                if formBuffer.tmuxStatusFieldsDraft == nil || editLease.replaces(.tmuxStatusBar) {
                    formBuffer.tmuxStatusFieldsDraft = model.settingsProjection?.tmuxStatusBar.map { Set($0) }
                }
            }
        }

        private func previewText(binding: PolarTmuxPaneContentBinding?, current: Preview?, draft: Set<String>, line: String) -> String {
            guard binding != nil else { return "Select a tmux pane to preview." }
            guard model.backendAvailability.hostActionsEnabled else { return "Preview unavailable for this pane." }
            guard let current else { return "Loading preview…" }
            guard current.facts != nil else { return "Preview unavailable for this pane." }
            if draft.isEmpty { return "Status bar hidden" }
            return line.isEmpty ? "No selected fields available." : line
        }
    }

    private struct WorkspaceFontSettings: View {
        @ObservedObject var context: PolarStationWindowContext
        @State private var preference: Preference?
        @State private var draft = 0
        @State private var saving = false
        @State private var message: String?

        private struct Preference: Decodable {
            let workspace_id: String
            let points: Int
            let min: Int
            let max: Int
        }

        var body: some View {
            Form {
                Section("Current Workspace Font") {
                    if let preference {
                        Stepper(value: $draft, in: preference.min...preference.max) {
                            Text("\(draft) pt").monospacedDigit()
                        }
                        .disabled(saving)
                        HStack {
                            Button("Cancel") { draft = preference.points; message = nil }
                                .disabled(saving || draft == preference.points)
                            Button("Apply") { apply(preference.workspace_id, points: draft) }
                                .disabled(saving)
                        }
                    } else {
                        Text("Open a Workspace to edit its terminal font.").foregroundStyle(.secondary)
                    }
                    if let message { Text(message).foregroundStyle(.secondary) }
                }
            }
            .formStyle(.grouped)
            .onChange(of: context.layout?.workspaceID, initial: true) { refresh() }
            .onChange(of: context.layout?.managedTerminalFontSizePoints) { refresh() }
        }

        private func refresh() {
            guard let layout = context.layout, !layout.workspaceID.isEmpty else {
                preference = nil
                message = nil
                return
            }
            let prior = preference
            do {
                let projection = try WorkspaceManagerWindow.transfer([
                    "action": "workspace_font", "workspace_id": layout.workspaceID,
                    "points": layout.managedTerminalFontSizePoints,
                ])
                let value = try JSONDecoder().decode(Preference.self, from: JSONSerialization.data(withJSONObject: projection))
                if prior?.workspace_id != value.workspace_id || prior?.points == draft {
                    draft = value.points
                    message = nil
                }
                preference = value
            } catch {
                preference = nil
                message = error.localizedDescription
            }
        }

        private func apply(_ id: String, points: Int) {
            saving = true
            message = nil
            Task {
                defer { saving = false }
                do {
                    let failures = try await context.executor.saveTerminalFont(workspaceID: id, points: points)
                    if preference?.workspace_id == id {
                        refresh()
                        message = failures == 0 ? "Workspace font saved" : "Workspace font saved. Some terminals could not apply it."
                    }
                } catch {
                    if preference?.workspace_id == id { message = error.localizedDescription }
                }
            }
        }
    }
    struct StationHostPreferences: View {
        struct Projection: Decodable {
            let enabled, follow, running: Bool
            let detail, impact: String
            let status, scope, heading, background, background_detail, default_label: String
            let app, app_detail, note, warning, apply, cancel, advanced, error: String
            let `switch`: String
        }

        let socket: URL
        @ObservedObject var model: ControlCenterStore
        private var connected: Bool {
            model.backendAvailability.hostActionsEnabled &&
                model.selectedBackendSocket?.standardizedFileURL == socket.standardizedFileURL
        }
        @State private var view: Projection?
        @State private var follow = false
        @State private var failure: String?

        @State private var busy = false
        @State private var confirm: UInt8?

        private func refresh(_ action: UInt8, keepDraft: Bool = false) {
            guard !busy else { return }
            let local = socket.standardizedFileURL == PolarTmuxSocketPath.resolve().standardizedFileURL
            busy = true
            Task {
                defer { busy = false }
                let payload = await Task.detached {
                    guard let raw = polar_station_host_lifetime(local, action) else { return Data() }
                    defer { polar_station_desktop_string_free(raw) }
                    return Data(String(cString: raw).utf8)
                }.value
                do {
                    let result = try JSONDecoder().decode(Projection.self, from: payload)
                    failure = result.error.isEmpty ? nil : result.error
                    if result.error.isEmpty {
                        let editing = view.map { $0.follow != follow } ?? false
                        view = result
                        if action < 3 && !(keepDraft && editing) { follow = result.follow }
                        if action >= 3 && result.running { PolarStationRuntime.shared.reconnectLocalHost() }
                    }
                } catch { failure = error.localizedDescription }
            }
        }

        var body: some View {
            ScrollView {
                VStack(alignment: .leading, spacing: 16) {
                    if let v = view {
                        // A managed process can hold its lease while still waiting for Keychain access.
                        let waiting = v.enabled && v.running && !connected
                        HStack {
                            Circle().fill(waiting ? Color.orange : (v.enabled && v.running ? Color.green : Color.secondary))
                                .frame(width: 8, height: 8)
                            Text(waiting ? "Waiting for connection" : v.status).bold()
                            if v.enabled, let version = Bundle.main.object(forInfoDictionaryKey: "CFBundleShortVersionString") as? String {
                                Text("v" + version).font(.caption).foregroundStyle(.secondary)
                            }
                            Spacer()
                            Text(v.scope).font(.caption).foregroundStyle(.secondary)
                            if v.enabled {
                                Button { refresh(0, keepDraft: true) } label: { Image(systemName: "arrow.clockwise") }
                                    .buttonStyle(.plain).help("Refresh Host status").accessibilityLabel("Refresh Host status")
                            }
                        }
                        if v.enabled {
                            if waiting {
                                if let message = model.backendAvailability.failureMessage,
                                   (model.selectedBackendSocket ?? PolarTmuxSocketPath.resolve()).standardizedFileURL == socket.standardizedFileURL {
                                    Text(message).font(.callout).textSelection(.enabled)
                                }
                                Text("If macOS is asking for Keychain access, respond to that prompt before retrying.")
                                    .font(.callout).foregroundStyle(.secondary)
                                Button("Retry Connection") { model.retryBackend() }
                            } else if v.running {
                                Text("Desktop connected").font(.callout).foregroundStyle(.secondary)
                            }
                            if !v.detail.isEmpty {
                                Text(v.detail).font(.callout).foregroundStyle(.secondary)
                            }
                            HStack {
                                if v.running {
                                    Button("Restart Host…") { confirm = 5 }
                                    Button("Stop Host…", role: .destructive) { confirm = 4 }
                                } else {
                                    Button("Start Host") { refresh(3) }.buttonStyle(.borderedProminent)
                                }
                                if busy { ProgressView().controlSize(.small) }
                            }
                            Divider()
                        }
                        Text(v.heading).font(.headline)
                        VStack(spacing: 10) {
                            option(false, v.background, v.background_detail, v.default_label)
                            option(true, v.app, v.app_detail, nil)
                        }.disabled(!v.enabled)
                        Text(v.note).font(.callout).foregroundStyle(.secondary)
                        if v.enabled && follow != v.follow {
                            Text("Current: " + (v.follow ? v.app : v.background)).font(.callout).foregroundStyle(.secondary)
                            if follow { Text(v.warning).foregroundStyle(.orange) }
                            HStack {
                                Spacer()
                                Button(v.cancel) { refresh(0) }.keyboardShortcut(.cancelAction)
                                Button(v.apply) { refresh(follow ? 2 : 1) }.buttonStyle(.borderedProminent)
                            }
                        }
                        Divider()
                        Text(v.advanced.uppercased()).font(.caption).foregroundStyle(.secondary)
                        Button {
                            PolarStationRuntime.shared.openBackendSettings()
                        } label: {
                            HStack { Text(v.switch); Spacer(); Image(systemName: "chevron.right") }
                                .contentShape(Rectangle())
                        }.buttonStyle(.plain)
                    }
                    if let failure {
                        Text(failure).foregroundStyle(.red)
                        Button("Retry") { refresh(0) }
                    }
                }.padding(16).frame(maxWidth: .infinity, alignment: .leading)
            }.disabled(busy)
            .onAppear { refresh(0) }
            .onChange(of: connected) { _ in refresh(0, keepDraft: true) }
            .onReceive(NotificationCenter.default.publisher(for: NSWindow.didBecomeKeyNotification)) { _ in
                if confirm == nil { refresh(0, keepDraft: true) }
            }
            .alert(isPresented: Binding(get: { confirm != nil }, set: { if !$0 { confirm = nil } })) {
                let action = confirm ?? 4
                let title = action == 4 ? "Stop Host" : "Restart Host"
                let effect = action == 4 ? " Select Start Host to resume service." : " The Host will start again automatically."
                let button: Alert.Button = action == 4
                    ? .destructive(Text(title)) { refresh(action) }
                    : .default(Text(title)) { refresh(action) }
                return Alert(title: Text(title + "?"), message: Text((view?.impact ?? "") + effect),
                             primaryButton: .cancel(), secondaryButton: button)
            }
        }

        private func option(_ value: Bool, _ title: String, _ detail: String, _ badge: String?) -> some View {
            let selected = follow == value
            return Button { follow = value } label: {
                HStack(alignment: .top, spacing: 10) {
                    Image(systemName: selected ? "largecircle.fill.circle" : "circle")
                        .foregroundStyle(selected ? Color.accentColor : Color.secondary)
                    VStack(alignment: .leading, spacing: 6) {
                        Text(title).bold()
                        Text(detail).font(.callout).foregroundStyle(.secondary)
                        if let badge { Text(badge).font(.caption).foregroundStyle(Color.accentColor) }
                    }.fixedSize(horizontal: false, vertical: true)
                    Spacer(minLength: 0)
                }.padding(12).frame(maxWidth: .infinity, alignment: .leading)
                    .background(selected ? Color.accentColor.opacity(0.12) : Color.secondary.opacity(0.06))
                    .clipShape(RoundedRectangle(cornerRadius: 10))
                    .overlay(RoundedRectangle(cornerRadius: 10).stroke(selected ? Color.accentColor : Color.secondary.opacity(0.3)))
                    .contentShape(Rectangle())
            }.buttonStyle(.plain).accessibilityAddTraits(selected ? .isSelected : [])
                .onMoveCommand { direction in
                    switch direction {
                    case .up, .left: follow = false
                    case .down, .right: follow = true
                    default: break
                    }
                }
        }
    }
#endif
