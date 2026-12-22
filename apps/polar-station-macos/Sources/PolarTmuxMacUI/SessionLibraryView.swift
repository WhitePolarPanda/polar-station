import AppKit
import PolarTmuxHostClient
import SwiftUI

public typealias SessionEditorSubmit = @MainActor (ControlCenterIntentV1, @escaping @MainActor (String?) -> Void) -> Void
public typealias SessionCreationSubmit = @MainActor (ControlCenterIntentV1, @escaping @MainActor (String?, [String]) -> Void) -> Void
public typealias SessionEditorPrepare = @MainActor (_ workspaceID: String?, _ tabID: String?) -> SessionCreationSubmit

public struct SessionLibraryView: View {
    private let readOnly: Bool
    public let endpointStates: [String: String]
    public let connections: ConnectionsProjectionV1?
    @State private var selectedSessions: [SessionRowProjectionV1.Identity] = []
    @State private var sessionSearch = ""
    @State private var sessionFilter = ""
    @State private var targetTabID: String?
    @State private var preparedCatalog: PreparedCatalog?
    @State private var pendingCatalog: CatalogInput?
    @State private var catalogRefresh: Task<Void, Never>?
    @State private var catalogScrollActive = false
    @State private var selectionAnchor: String?
    @State private var detailsRow: String?
    @State private var hostFilter = ""
    @State private var projectFilter = ""
    @State private var groupMode = "By Host"
    @State private var sortMode = "Default order"
    public let prepareEditor: SessionEditorPrepare?
    public let creationRecovery: AgentSessionResumeV1?
    public let agentSessions: [AgentSessionCatalogRowV1]
    public let groups: [SessionTargetGroupV1]
    public let projection: SessionLibraryProjectionV1
    public let nativeLayoutView: NativeWorkspaceLayoutView?
    public let controlRevision: UInt64
    public let dismiss: @MainActor () -> Void
    public let submitOperation: @MainActor (ControlCenterIntentV1, @escaping @MainActor (String?) -> Void) -> Void
    public let emitIntent: @MainActor (ControlCenterIntentV1) -> Void
    public let navigateToSessionPane: @MainActor (String) -> Void
    public let readSessionEditor: SessionEditorReader?

    @ObservedObject private var applicationShortcuts: ApplicationShortcutCommandState
    private var editor: SessionEditorRequest? {
        get { applicationShortcuts.sessionEditor }
        nonmutating set { applicationShortcuts.sessionEditor = newValue }
    }
    @State private var pendingKill: SessionEndDraft?
    @State private var pendingReplacement: SessionRowProjectionV1?
    @State private var codexError: String?
    @State private var expandedCatalogGroups: Set<String> = []
    @State private var renameAgent: AgentSessionCatalogRowV1?
    @State private var expandedAgents: Set<String> = []

    public init(
        projection: SessionLibraryProjectionV1,
        connections: ConnectionsProjectionV1? = nil,
        endpointStates: [String: String] = [:],
        groups: [SessionTargetGroupV1] = [],
        agentSessions: [AgentSessionCatalogRowV1] = [],
        nativeLayoutView: NativeWorkspaceLayoutView? = nil,
        controlRevision: UInt64,
        dismiss: @escaping @MainActor () -> Void,
        emitIntent: @escaping @MainActor (ControlCenterIntentV1) -> Void,
        navigateToSessionPane: @escaping @MainActor (String) -> Void,
        submitOperation: @escaping @MainActor (ControlCenterIntentV1, @escaping @MainActor (String?) -> Void) -> Void,
        readSessionEditor: SessionEditorReader? = nil,
        applicationShortcuts: ApplicationShortcutCommandState = .init(),
        prepareEditor: SessionEditorPrepare? = nil,
        creationRecovery: AgentSessionResumeV1? = nil,
        readOnly: Bool = false
    ) {
        self.readOnly = readOnly
        self.endpointStates = endpointStates
        self.connections = connections
        self.prepareEditor = prepareEditor
        self.creationRecovery = creationRecovery
        self.applicationShortcuts = applicationShortcuts
        self.agentSessions = agentSessions
        self.groups = groups
        self.projection = projection
        self.nativeLayoutView = nativeLayoutView
        self.controlRevision = controlRevision
        self.dismiss = dismiss
        self.emitIntent = emitIntent
        self.navigateToSessionPane = navigateToSessionPane
        self.submitOperation = submitOperation
        self.readSessionEditor = readSessionEditor
    }

    public var body: some View {
        let input = catalogInput
        let prepared = preparedCatalog ?? prepareCatalog(input)
        VStack(alignment: .leading, spacing: 0) {
            HStack(spacing: 6) {
                Text(projection.title)
                    .font(.headline)

                Spacer(minLength: 4)

                if !readOnly {
                Button { editor = .createShell } label: { Image(systemName: "plus") }
                    .buttonStyle(.bordered)
                    .accessibilityLabel("New Session")
                    .help("New Session")
                }
                ProjectedActionButton(
                    action: projection.refreshAction,
                    systemImage: "arrow.clockwise",
                    showsLabel: false,
                    emitIntent: invoke
                )

                Button(action: dismiss) {
                    Image(systemName: "xmark")
                }
                .buttonStyle(.plain)
                .accessibilityLabel(projection.closeAction.accessibilityLabel)
                .help(projection.closeAction.accessibilityLabel)
            }
            .padding(.horizontal, 10)
            .padding(.vertical, 8)

            Text(readOnly ? "Previewing another Workspace" : projection.interactionHint)
                .font(.caption.weight(.medium))
                .foregroundStyle(.secondary)
                .padding(.horizontal, 10)
                .padding(.bottom, 8)

            HStack {
                TextField("Search sessions", text: $sessionSearch)
                Menu(filters.isEmpty ? "Filter" : "Filter \(filters.count)") {
                    Picker("Type", selection: $sessionFilter) {
                        Text("All types").tag(""); Text("Codex").tag("codex")
                        Text("Claude").tag("claude"); Text("Shell").tag("terminal"); Text("Command").tag("command")
                    }
                    Picker("Host", selection: $hostFilter) {
                        Text("All Hosts").tag("")
                        ForEach(groups) { Text($0.title).tag($0.id) }
                    }
                    Picker("Project", selection: $projectFilter) {
                        Text("All projects").tag("")
                        Text("No project").tag(Self.noProject)
                        ForEach(prepared.projectPaths, id: \.self) { project in
                            Text(URL(fileURLWithPath: project).lastPathComponent).tag(project)
                        }
                    }
                    Button("Clear filters") {
                        sessionFilter = ""
                        hostFilter = ""
                        projectFilter = ""
                    }
                }.fixedSize()
            }.padding(.horizontal, 10)
            HStack {
                Picker("Group", selection: $groupMode) {
                    ForEach(["By Host", "By Tab", "No grouping"], id: \.self) { Text($0) }
                }.labelsHidden()
                Picker("Sort", selection: $sortMode) {
                    ForEach(["Default order", "Name A–Z", "Name Z–A", "Recent activity"], id: \.self) { Text($0) }
                }.labelsHidden()
            }.padding(10)
            if !filters.isEmpty {
                VStack(alignment: .leading, spacing: 4) {
                    ForEach(filters.indices, id: \.self) { index in
                        let (field, value) = filters[index]
                        Button {
                            switch field {
                            case "Type": sessionFilter = ""
                            case "Host": hostFilter = ""
                            default: projectFilter = ""
                            }
                        } label: { Label(value, systemImage: "xmark.circle") }
                        .controlSize(.small)
                        .accessibilityLabel("Clear \(field) filter \(value)")
                    }
                }.padding(.horizontal, 10).padding(.bottom, 6)
            }
            if groupMode != "By Tab", let layout = nativeLayoutView {
                Picker("Target Tab", selection: Binding(
                    get: { targetTabID ?? layout.selectedTabID },
                    set: { targetTabID = $0 }
                )) {
                    if let targetTabID, layout.tab(targetTabID) == nil {
                        Text("Target Tab closed").tag(targetTabID)
                    }
                    ForEach(Array(layout.tabs.enumerated()), id: \.element.tabID) { index, tab in
                        Text("\(index + 1) \(tab.title)").tag(tab.tabID)
                    }
                }.disabled(readOnly).padding(.horizontal, 10).padding(.bottom, 8)
            }
            if let codexError {
                Text(codexError).font(.caption).foregroundStyle(.secondary)
                    .padding(.horizontal, 10).padding(.bottom, 6)
            }
            Divider()

            ScrollView {
                catalogList(prepared)
                .padding(10)
            }
            .onScrollPhaseChange { _, phase in
                catalogScrollActive = phase != .idle
                if !catalogScrollActive, let pendingCatalog, catalogRefresh == nil {
                    applyCatalog(pendingCatalog)
                }
            }
        }
        .onAppear { applyCatalog(input) }
        .onChange(of: nativeLayoutView?.workspaceID) { _, _ in
            selectionAnchor = nil
            selectedSessions = []
            detailsRow = nil
        }
        .onChange(of: input.controls) { _, _ in applyCatalog(input) }
        .onChange(of: input.layout) { _, _ in applyCatalog(input) }
        .onChange(of: input) { previous, current in
            if previous.controls == current.controls && previous.layout == current.layout {
                enqueueCatalog(current)
            }
        }
        .onDisappear {
            catalogRefresh?.cancel()
            catalogRefresh = nil
            pendingCatalog = nil
            catalogScrollActive = false
        }
        .frame(maxHeight: .infinity)
        .background(StationTheme.shared.background)
        .background {
            if SessionListPaintProbe.enabled { SessionListPaintProbe(revision: controlRevision) }
        }
        .sheet(item: $renameAgent) { agent in
            AgentRenameSheet(agent: agent, close: { renameAgent = nil }) { name, completion in
                submitOperation(.init(controlRevision: controlRevision, operation: .renameAgentSession(ownerHostID: agent.owner_host_id, endpointID: agent.endpoint_id, threadID: agent.thread_id, name: name)), completion)
            }
        }
        .confirmationDialog(
            pendingReplacement?.replacementAction?.confirmation?.title ?? "Use existing Session?",
            isPresented: Binding(get: { pendingReplacement != nil }, set: { if !$0 { pendingReplacement = nil } }),
            titleVisibility: .visible
        ) {
            if let row = pendingReplacement, let replacement = row.replacement,
               let confirmation = row.replacementAction?.confirmation, let view = nativeLayoutView {
                Button(confirmation.confirmLabel) {
                    let selection = SessionReplacementSelectionV1(identity: row.identity, replacement: replacement, workspaceID: view.workspaceID, confirmationID: confirmation.id)
                    pendingReplacement = nil
                    submitOperation(.init(controlRevision: controlRevision, operation: .useExistingSession(selection: selection))) { _ in }
                }
                Button("Cancel", role: .cancel) { pendingReplacement = nil }
            }
        } message: {
            if let message = pendingReplacement?.replacementAction?.confirmation?.message { Text(message) }
        }
        .background(SessionEndWindowHost(draft: pendingKill, close: { pendingKill = nil }).frame(width: 0, height: 0))
    }

    private func catalogList(_ prepared: PreparedCatalog) -> some View {
        LazyVStack(alignment: .leading, spacing: 8) {
            if prepared.input.controls.grouping == "By Tab", let layout = prepared.input.layout {
                ForEach(layout.locationTabs, id: \.tabID) { tab in
                    let key = "tab:" + tab.tabID
                    let rows = prepared.tabRows[tab.tabID] ?? []
                    let expanded = filteringSessions || !expandedCatalogGroups.contains(key)
                    groupPanel(title: layout.tabLocationTitle(tab), count: rows.count,
                               expanded: expanded, note: tab.tabID == layout.selectedTabID ? "Current" : nil,
                               toggle: { toggleCatalogGroup(key) }) {
                        listedSessions(rows, catalog: prepared.index, tabID: tab.tabID, showLocations: false)
                    }
                }
                let rows = prepared.otherTabRows
                let key = "tab:other"
                groupPanel(title: "Other sessions", count: rows.count, expanded: filteringSessions || !expandedCatalogGroups.contains(key),
                           note: targetName.map { "Add to " + $0 }, toggle: { toggleCatalogGroup(key) }) {
                    listedSessions(rows, catalog: prepared.index, tabID: nil, showLocations: false)
                }
            } else if prepared.input.controls.grouping == "No grouping" {
                listedSessions(prepared.rows, catalog: prepared.index, tabID: nil, showLocations: true)
            } else {
                ForEach(prepared.hosts, id: \.id) { host in
                    let key = "host:" + host.id
                    let expanded = filteringSessions || !expandedCatalogGroups.contains(key)
                    groupHeader(title: host.title, count: host.projects.reduce(0) { $0 + $1.count },
                                expanded: expanded, note: nil, host: true) { toggleCatalogGroup(key) }
                    if expanded {
                        ForEach(host.projects) { project in
                            let show = filteringSessions || (project.expandedByDefault != expandedCatalogGroups.contains(project.id))
                            groupPanel(title: project.title, count: project.count, expanded: show, note: nil,
                                       toggle: { toggleCatalogGroup(project.id) }) {
                                ForEach(project.rows) { entry in
                                    switch entry {
                                    case .agent(let agent):
                                        agentTree(agent, catalog: prepared.index, visited: [], grouped: true)
                                    case .terminal(let row):
                                        sessionRow(row, grouped: true)
                                    }
                                }
                            }
                        }
                        if let message = host.message {
                            Text(message).font(.caption).foregroundStyle(.secondary)
                        }
                    }
                }
            }
            if prepared.isEmpty && (filteringSessions || prepared.input.controls.grouping == "No grouping") {
                Text("No matching Sessions").font(.caption).foregroundStyle(.secondary)
            }
        }
    }

    private static let noProject = ":no-project"

    private struct CatalogControls: Equatable {
        let query, kind, host, project, grouping, sort: String

        var filtering: Bool { [query, kind, host, project].contains { !$0.isEmpty } }
    }

    private struct CatalogInput: Equatable {
        let controls: CatalogControls
        let groups: [SessionTargetGroupV1]
        let agents: [AgentSessionCatalogRowV1]
        let sessions: [SessionRowProjectionV1]
        let layout: NativeWorkspaceLayoutView?
    }

    private struct ProjectGroup: Identifiable {
        let id, title: String
        let count: Int
        let expandedByDefault: Bool
        let rows: [Entry]
    }

    private struct HostGroup {
        let id, title: String
        let message: String?
        let projects: [ProjectGroup]
    }

    private struct PreparedCatalog {
        let input: CatalogInput
        let index: AgentCatalogIndex
        let rows: [Entry]
        let tabRows: [String: [Entry]]
        let otherTabRows: [Entry]
        let hosts: [HostGroup]
        let projectPaths: [String]
        let liveTerminals: [SessionRowProjectionV1.Identity: SessionRowProjectionV1]

        var isEmpty: Bool {
            input.controls.grouping == "By Host" ? hosts.allSatisfy { $0.projects.isEmpty } : rows.isEmpty
        }
    }

    private var catalogInput: CatalogInput {
        CatalogInput(controls: .init(query: sessionSearch, kind: sessionFilter, host: hostFilter,
            project: projectFilter, grouping: groupMode, sort: sortMode), groups: groups,
            agents: agentSessions, sessions: projection.rows, layout: nativeLayoutView)
    }

    private var filteringSessions: Bool {
        !sessionSearch.isEmpty || !sessionFilter.isEmpty || !hostFilter.isEmpty || !projectFilter.isEmpty
    }

    private func applyCatalog(_ input: CatalogInput) {
        catalogRefresh?.cancel()
        catalogRefresh = nil
        pendingCatalog = nil
        if preparedCatalog?.input != input {
            preparedCatalog = prepareCatalog(input)
        }
    }

    private func enqueueCatalog(_ input: CatalogInput) {
        pendingCatalog = input
        guard catalogRefresh == nil else { return }
        catalogRefresh = Task { @MainActor in
            try? await Task.sleep(for: .milliseconds(200))
            guard !Task.isCancelled else { return }
            catalogRefresh = nil
            if let pendingCatalog, !catalogScrollActive {
                applyCatalog(pendingCatalog)
            }
        }
    }

    private func toggleCatalogGroup(_ key: String) {
        if !expandedCatalogGroups.insert(key).inserted { expandedCatalogGroups.remove(key) }
    }

    private func groupHeader(title: String, count: Int, expanded: Bool, note: String?,
                             host: Bool, toggle: @escaping () -> Void) -> some View {
        Button(action: toggle) {
            HStack(spacing: 7) {
                Image(systemName: expanded ? "chevron.down" : "chevron.right").imageScale(.small)
                Text(title).fontWeight(.semibold).lineLimit(1)
                Spacer(minLength: 4)
                if let note { Text(note).lineLimit(1).foregroundStyle(.secondary) }
                Text(count.formatted()).monospacedDigit().foregroundStyle(.secondary)
            }.font(host ? .callout : .caption)
                .padding(.horizontal, 8)
                .frame(minHeight: 26)
                .contentShape(Rectangle())
                .background(host ? StationTheme.shared.accent.opacity(0.14) : Color.primary.opacity(0.055))
        }.buttonStyle(.plain)
            .accessibilityLabel(title + ", " + count.formatted() + " sessions")
            .accessibilityValue(expanded ? "Expanded" : "Collapsed")
    }

    private func groupPanel<Rows: View>(title: String, count: Int, expanded: Bool, note: String?,
                                       toggle: @escaping () -> Void, @ViewBuilder rows: () -> Rows) -> some View {
        VStack(alignment: .leading, spacing: 1) {
            groupHeader(title: title, count: count, expanded: expanded, note: note, host: false, toggle: toggle)
            if expanded { rows() }
        }
        .background(Color.primary.opacity(0.025))
        .clipShape(RoundedRectangle(cornerRadius: 6))
        .overlay { RoundedRectangle(cornerRadius: 6).strokeBorder(Color.primary.opacity(0.13)).allowsHitTesting(false) }
    }

    private var filters: [(String, String)] {
        var result: [(String, String)] = []
        if !sessionFilter.isEmpty {
            let names = ["codex": "Codex", "claude": "Claude", "terminal": "Shell", "command": "Command"]
            result.append(("Type", names[sessionFilter] ?? sessionFilter))
        }
        if !hostFilter.isEmpty { result.append(("Host", groups.first { $0.id == hostFilter }?.title ?? hostFilter)) }
        if !projectFilter.isEmpty { result.append(("Project", projectFilter == Self.noProject ? "No project" : URL(fileURLWithPath: projectFilter).lastPathComponent)) }
        return result
    }

    private var targetName: String? {
        guard let layout = nativeLayoutView,
              let index = layout.tabs.firstIndex(where: { $0.tabID == (targetTabID ?? layout.selectedTabID) }) else { return nil }
        return "\(index + 1) \(layout.tabs[index].title)"
    }

    private enum Entry: Identifiable {
        case agent(AgentSessionCatalogRowV1)
        case terminal(SessionRowProjectionV1)

        var id: String {
            switch self {
            case .agent(let row): "agent:" + row.id
            case .terminal(let row): "terminal:" + row.identity.executionTargetID + "/" + row.identity.tmuxSessionID
            }
        }

        var identities: [SessionRowProjectionV1.Identity] {
            switch self {
            case .agent(let row): row.terminalLocations
            case .terminal(let row): [row.identity]
            }
        }

        func descriptor(paneOrder: Int?) -> SessionListEntry {
            switch self {
            case .agent(let row):
                SessionListEntry(title: row.display_name, identity: row.thread_id, summary: row.metadata?.preview,
                    kind: "codex", host: row.execution_target_id, project: row.metadata?.cwd,
                    activity: row.metadata?.updated_at, paneOrder: paneOrder)
            case .terminal(let row):
                SessionListEntry(title: row.displayName, identity: row.identity.tmuxSessionID, summary: row.detailLabel,
                    kind: (row.sessionKind?.rawValue ?? "terminal").replacingOccurrences(of: "_plane", with: ""),
                    host: row.identity.executionTargetID, paneOrder: paneOrder)
            }
        }
    }

    private func order(_ entries: [Entry], controls: CatalogControls, tab: NativeTabLayoutView? = nil, filter: Bool = true) -> [Entry] {
        let sort = ["Default order": "default", "Name A–Z": "ascending", "Name Z–A": "descending", "Recent activity": "recent"]
        let descriptors = entries.map { entry in
            entry.descriptor(paneOrder: tab?.panes.firstIndex { matchesPane($0, identities: entry.identities) })
        }
        return projectSessionList(rows: descriptors, query: filter ? controls.query : "",
            kind: filter ? controls.kind : "", host: filter ? controls.host : "",
            project: filter ? controls.project : "", sort: sort[controls.sort] ?? "default").map { entries[$0] }
    }

    private func prepareCatalog(_ input: CatalogInput) -> PreparedCatalog {
        let controls = input.controls
        let scopedAgents = input.agents.filter { agent in
            let project = agent.metadata?.cwd ?? ""
            return (controls.host.isEmpty || agent.execution_target_id == controls.host) &&
                (controls.project.isEmpty || (controls.project == Self.noProject ? project.isEmpty : project == controls.project))
        }
        var catalog = AgentCatalogIndex(agents: scopedAgents, groups: input.groups, layout: input.layout,
            query: controls.query, filter: controls.kind.isEmpty ? "all" : controls.kind)
        let bindings = Set(input.agents.flatMap { $0.terminals ?? [] })
        let entries = input.agents.map(Entry.agent) + input.sessions.filter { !bindings.contains($0.identity) }.map(Entry.terminal)
        let rows = order(entries, controls: controls)
        let sortedAgents = order(scopedAgents.map(Entry.agent), controls: controls, filter: false)
        let indices = Dictionary(sortedAgents.enumerated().map { ($0.element.id, $0.offset) }, uniquingKeysWith: min)
        catalog.children = catalog.children.mapValues { children in
            children.sorted { indices[Entry.agent($0).id, default: Int.max] < indices[Entry.agent($1).id, default: Int.max] }
        }
        var byTab: [String: [Entry]] = [:]
        var otherTabRows: [Entry] = []
        if controls.grouping == "By Tab", let layout = input.layout {
            for entry in entries {
                let locations = layout.sessionTabs(entry.identities)
                if locations.isEmpty { otherTabRows.append(entry) }
                for tab in locations { byTab[tab.tabID, default: []].append(entry) }
            }
            byTab = Dictionary(uniqueKeysWithValues: byTab.map { key, values in
                (key, order(values, controls: controls, tab: layout.tab(key)))
            })
            otherTabRows = order(otherTabRows, controls: controls)
        }
        var terminalByHost: [String: [Entry]] = [:]
        for entry in rows {
            if case .terminal(let terminal) = entry {
                terminalByHost[terminal.identity.executionTargetID, default: []].append(entry)
            }
        }
        let hosts = input.groups.compactMap { group -> HostGroup? in
            guard controls.host.isEmpty || group.id == controls.host else { return nil }
            var projects: [ProjectGroup] = []
            var missing: [AgentSessionCatalogRowV1] = []
            var missingCount = 0
            for key in catalog.groups {
                guard let roots = catalog.roots[key], let first = roots.first,
                      first.execution_target_id == group.id else { continue }
                let ordered = roots.sorted { indices[Entry.agent($0).id, default: Int.max] < indices[Entry.agent($1).id, default: Int.max] }
                let count = catalog.counts[key, default: roots.count]
                if (first.metadata?.cwd ?? "").isEmpty {
                    missing.append(contentsOf: ordered)
                    missingCount += count
                } else {
                    projects.append(.init(id: key, title: catalogGroupTitle(key), count: count,
                        expandedByDefault: roots.contains { catalog.ranks[$0.id, default: Int.max] != Int.max },
                        rows: ordered.map(Entry.agent)))
                }
            }
            let terminals = terminalByHost[group.id, default: []]
            if missingCount + terminals.count > 0 {
                let projectRows = missing.map(Entry.agent) + terminals
                let ordered = missing.isEmpty || terminals.isEmpty ? projectRows : order(projectRows, controls: controls, filter: false)
                projects.append(.init(id: group.id + "/" + Self.noProject, title: "No project", count: missingCount + terminals.count,
                    expandedByDefault: true, rows: ordered))
            }
            let message = group.state == "empty" && !projects.isEmpty ? nil : group.message
            guard !controls.filtering || !projects.isEmpty || message != nil else { return nil }
            return .init(id: group.id, title: group.title, message: message, projects: projects)
        }
        let paths = Set(input.agents.compactMap { $0.metadata?.cwd }.filter { !$0.isEmpty }).sorted()
        let live = Dictionary(input.sessions.filter { $0.transportStatus == .online }.map { ($0.identity, $0) }, uniquingKeysWith: { row, _ in row })
        return .init(input: input, index: catalog, rows: rows, tabRows: byTab, otherTabRows: otherTabRows, hosts: hosts, projectPaths: paths, liveTerminals: live)
    }

    private func matchesPane(_ pane: NativePaneLayoutView, identities: [SessionRowProjectionV1.Identity]) -> Bool {
        identities.contains { $0.executionTargetID == pane.executionTargetID && $0.tmuxSessionID == pane.tmuxSessionID }
    }

    @ViewBuilder
    private func listedSessions(_ rows: [Entry], catalog: AgentCatalogIndex, tabID: String?, showLocations: Bool) -> some View {
        SessionListRows(spacing: showLocations ? 3 : 1) {
            ForEach(rows) { entry in
                switch entry {
                case .agent(let agent):
                    agentTree(agent, catalog: catalog, visited: [], showLocations: showLocations, includeChildren: false,
                              groupTabID: tabID, grouped: !showLocations)
                case .terminal(let row):
                    sessionRow(row, showLocations: showLocations, groupTabID: tabID, grouped: !showLocations)
                }
            }
        }
    }

    @ViewBuilder
    private func sessionSection(
        _ section: SessionSectionProjectionV1
    ) -> some View {
        if section.section == .remote {
            Divider()
                .padding(.vertical, 4)
        }

        sectionTitle(section.title)

        if section.section == .local {
            localCreationControls
        } else {
            remoteCreationControls
        }

        if let message = section.message {
            Text(message)
                .font(.caption)
                .foregroundStyle(
                    section.state == .error ? .red : .secondary
                )
                .frame(maxWidth: .infinity, alignment: .leading)
                .padding(.vertical, 6)
        }

        ForEach(rows(in: section.section)) { row in
            sessionRow(row)
        }
    }

    private var localCreationControls: some View {
        Menu {
            if let action = projection.localNewShell {
                Button {
                    editor = .createShell
                } label: {
                    Label(action.label, systemImage: "terminal")
                }
                .disabled(!action.enabled)
            }
            if let action = projection.localNewCommand {
                Button {
                    editor = .createCommand
                } label: {
                    Label(action.label, systemImage: "chevron.left.forwardslash.chevron.right")
                }
                .disabled(!action.enabled)
            }
        } label: {
            Label("New Local Session", systemImage: "plus")
                .labelStyle(.iconOnly)
        }
        .menuStyle(.borderlessButton)
        .controlSize(.small)
        .accessibilityLabel("New local session")
    }

    @ViewBuilder
    private var remoteCreationControls: some View {
        if let action = projection.remoteNewSession {
            Menu {
                Button {
                    editor = .createRemote
                } label: {
                    Label(action.label, systemImage: "terminal")
                }
                .disabled(!action.enabled || remoteTargets.isEmpty)
            } label: {
                Label("New Remote Session", systemImage: "plus")
                    .labelStyle(.iconOnly)
            }
            .menuStyle(.borderlessButton)
            .controlSize(.small)
            .disabled(!action.enabled || remoteTargets.isEmpty)
            .help(
                remoteTargets.isEmpty
                    ? "No managed remote target is currently projected."
                    : action.disabledReason ?? action.accessibilityLabel
            )
        }
    }

    private func sessionRow(
        _ row: SessionRowProjectionV1, showLocations: Bool = true, groupTabID: String? = nil, grouped: Bool = false
    ) -> some View {
        let entry = Entry.terminal(row)
        return catalogRow(entry, title: row.displayName, subtitle: row.detailLabel ?? row.targetLabel,
            icon: row.sessionKind?.rawValue == "claude_plane" ? "sparkles" : "terminal",
            showLocations: showLocations, groupTabID: groupTabID, history: nil, grouped: grouped)
            .contextMenu {
                catalogAddMenu(entry)
                if catalogMenuSelection(entry).count < 2 { sessionActions(row) }
            }
    }

    private func catalogRow(_ entry: Entry, title: String, subtitle: String, icon: String,
                            showLocations: Bool, groupTabID: String?, history: AgentSessionCatalogRowV1?, grouped: Bool) -> some View {
        let identities = entry.identities
        let layout = nativeLayoutView
        let tab = (groupTabID ?? targetTabID ?? layout?.selectedTabID).flatMap { layout?.tab($0) }
        let placed = tab?.panes.first { matchesPane($0, identities: identities) }
        let locations = layout?.sessionTabs(identities) ?? []
        let numbers = locations.compactMap { layout?.tabNumbers[$0.tabID] }
        let otherLocations = identities.flatMap { layout?.otherOpenSessionLocations[$0] ?? [] }
        let names = locations.map { location in
            location.folded && layout?.tabNumbers[location.tabID] == nil ? "Folded › " + location.title : location.title
        }.joined(separator: " · ")
        let key = catalogRowKey(entry, tabID: groupTabID)
        let single = TapGesture(count: 1).modifiers([]).onEnded { _ in selectCatalogRow(entry, key: key, toggle: false, range: false) }
        let double = TapGesture(count: 2).modifiers([]).onEnded { _ in activateCatalogRow(entry, history: history) }
        let toggle = TapGesture().modifiers(.command).onEnded { _ in selectCatalogRow(entry, key: key, toggle: true, range: false) }
        let range = TapGesture().modifiers(.shift).onEnded { _ in selectCatalogRow(entry, key: key, toggle: false, range: true) }
        let isSelected = liveTerminal(entry).map { selectedSessions.contains($0.identity) } ?? false
        return VStack(alignment: .leading, spacing: 3) {
            SessionListRow(selected: isSelected || detailsRow == key, grouped: grouped) {
                SessionListLabel(title: title, subtitle: showLocations && !names.isEmpty ? names : subtitle,
                    icon: icon, numbers: showLocations ? numbers : [])
                    .gesture(range.exclusively(before: toggle).exclusively(before: double.exclusively(before: single)))
                    .focusable()
                    .onKeyPress(.space) {
                        selectCatalogRow(entry, key: key, toggle: false, range: false)
                        return .handled
                    }
                    .onKeyPress(.return) {
                        selectCatalogRow(entry, key: key, toggle: false, range: false)
                        return .handled
                    }
                    .accessibilityAddTraits(.isButton)
                    .accessibilityAction { selectCatalogRow(entry, key: key, toggle: false, range: false) }
                Button(placed == nil ? "+" : "−") {
                    if let placed {
                        emit(.removePane(paneID: placed.paneID))
                    } else if let tab, let identity = identities.first {
                        submitOperation(.init(controlRevision: controlRevision, operation: .addSessionAssignments(tabID: tab.tabID, sessions: [identity]))) { codexError = $0 }
                    } else if let history {
                        if editor == nil {
                            editor = .init(kind: .createShell, initialType: "codex", initialMode: "resume",
                                resumeAgent: history, targetWorkspaceID: layout?.workspaceID, targetTabID: tab?.tabID)
                        }
                    }
                }
                .accessibilityLabel(placed == nil ? "Add to " + (tab?.title ?? "Tab") : "Remove from " + (tab?.title ?? "Tab"))
                .disabled(readOnly || tab == nil || (placed == nil && (tab?.panes.count ?? 0) >= 9))
            }
            if detailsRow == key {
                VStack(alignment: .leading, spacing: 5) {
                    Text(subtitle).font(.caption).foregroundStyle(.secondary)
                    Text("Open in").font(.caption.bold())
                    if locations.isEmpty && otherLocations.isEmpty { Text("No open Pane").font(.caption) }
                    if let layout {
                        ForEach(locations, id: \.tabID) { location in
                            ForEach(location.panes.filter { matchesPane($0, identities: identities) }, id: \.paneID) { pane in
                                HStack {
                                    if let number = layout.tabNumbers[location.tabID] {
                                        SessionLocationBadges(numbers: [number])
                                    }
                                    Text(layout.tabLocationTitle(location, includeNumber: false)).lineLimit(1)
                                    Spacer()
                                    Button("Go to Pane ↗") { emit(.activatePane(paneID: pane.paneID)) }
                                }.font(.caption)
                            }
                        }
                    }
                    ForEach(otherLocations, id: \.paneID) { location in
                        HStack {
                            if let number = location.tabNumber { SessionLocationBadges(numbers: [number]) }
                            Text(location.workspaceName + " / " + location.tabTitle).lineLimit(1)
                            Spacer()
                            Button("Go to Pane ↗") { emit(.activatePane(paneID: location.paneID)) }
                        }.font(.caption)
                    }
                    if let history, let preview = history.metadata?.preview {
                        Text(preview).font(.caption).lineLimit(3).textSelection(.enabled)
                    }
                }.padding(7).frame(maxWidth: .infinity, alignment: .leading)
                    .background(Color.secondary.opacity(0.08), in: RoundedRectangle(cornerRadius: 6))
            }
        }
    }

    @ViewBuilder
    private func sessionActions(_ row: SessionRowProjectionV1, includeRename: Bool = true, includeEnd: Bool = true) -> some View {
        if row.canRestartCodex == true {
            Button("Restart Codex…") { applicationShortcuts.openCodexRestart(row.identity) }
                .disabled(readOnly)
        }
        if let agentID = row.originalAgentID {
            Button("Copy original Agent ID") {
                NSPasteboard.general.clearContents()
                NSPasteboard.general.setString(agentID, forType: .string)
            }
        }
        if let action = row.replacementAction {
            if let layout = nativeLayoutView, let replacement = row.replacement,
               let pane = ([layout.tab(layout.selectedTabID)].compactMap { $0 } + layout.tabs.filter { $0.tabID != layout.selectedTabID })
                .lazy.compactMap({ tab in tab.panes.first { $0.executionTargetID == replacement.executionTargetID && $0.tmuxSessionID == replacement.tmuxSessionID } }).first {
                Button("Show existing Session") { navigateToSessionPane(pane.paneID) }
            } else {
                Button(action.label) { pendingReplacement = row }
                    .disabled(!action.enabled)
                    .help(action.accessibilityLabel)
            }
        }
        if includeRename, let renameAction = row.renameAction {
            Button {
                editor = .rename(row)
            } label: {
                Label {
                    Text(renameAction.label)
                } icon: {
                    Image(systemName: "square.and.pencil")
                }
            }
            .disabled(!renameAction.enabled)
        }
        if includeEnd, let killAction = row.killAction {
            Button(role: .destructive) {
                pendingKill = SessionEndDraft(identity: row.identity, read: readSessionEditor) { operation, completion in
                    submitOperation(.init(controlRevision: controlRevision, operation: operation), completion)
                }
            } label: {
                Label(killAction.label, systemImage: "trash")
            }
            .disabled(!killAction.enabled)
        }
    }

    private func catalogGroupTitle(_ key: String) -> String {
        if key == "current" { return "Current Workspace" }
        guard let separator = key.range(of: " / ") else { return key }
        return URL(fileURLWithPath: String(key[separator.upperBound...])).lastPathComponent
    }

    private func agentTree(
        _ agent: AgentSessionCatalogRowV1, catalog: AgentCatalogIndex, visited: Set<String>,
        showLocations: Bool = true, includeChildren: Bool = true, groupTabID: String? = nil, grouped: Bool = false
    ) -> AnyView {
        guard !visited.contains(agent.id) else { return AnyView(EmptyView()) }
        let children = includeChildren ? catalogChildren(agent, catalog: catalog, visited: visited) : []
        let expanded = catalogChildrenExpanded(agent, children: children, catalog: catalog)
        let cwd = agent.metadata?.cwd ?? ""
        let project = cwd.isEmpty ? "No project" : URL(fileURLWithPath: cwd).lastPathComponent
        return AnyView(VStack(alignment: .leading, spacing: 3) {
            HStack(spacing: 3) {
                if !children.isEmpty {
                    Button {
                        if !expandedAgents.insert(agent.id).inserted { expandedAgents.remove(agent.id) }
                    } label: { Image(systemName: expanded ? "chevron.down" : "chevron.right") }.buttonStyle(.plain)
                }
                catalogRow(.agent(agent), title: agent.display_name, subtitle: project + " · " + agent.status,
                    icon: "bubble.left.and.text.bubble.right", showLocations: showLocations, groupTabID: groupTabID, history: agent, grouped: grouped)
                    .contextMenu {
                        catalogAddMenu(.agent(agent))
                        if catalogMenuSelection(.agent(agent)).count < 2 {
                            Button("Rename…") { renameAgent = agent }
                            Button("Copy ID") { NSPasteboard.general.clearContents(); NSPasteboard.general.setString(agent.thread_id, forType: .string) }
                            Button("End Session…", role: .destructive) {
                                pendingKill = SessionEndDraft(agent: agent, read: readSessionEditor) { operation, completion in
                                    submitOperation(.init(controlRevision: controlRevision, operation: operation), completion)
                                }
                            }
                            if let identity = agent.terminals?.first, let row = projection.rows.first(where: { $0.identity == identity }) {
                                sessionActions(row, includeRename: false, includeEnd: false)
                            }
                        }
                    }
            }
            if expanded {
                ForEach(children) { child in
                    agentTree(child, catalog: catalog, visited: visited.union([agent.id]), grouped: grouped)
                }
            }
        })
    }

    private func catalogRowKey(_ entry: Entry, tabID: String?) -> String {
        (tabID ?? "") + ":" + entry.id
    }

    private func liveTerminal(_ entry: Entry) -> SessionRowProjectionV1? {
        let rows = preparedCatalog?.liveTerminals
        return entry.identities.lazy.compactMap { identity in
            rows?[identity] ?? (rows == nil ? projection.rows.first { $0.identity == identity && $0.transportStatus == .online } : nil)
        }.first
    }

    private func selectCatalogRow(_ entry: Entry, key: String, toggle: Bool, range: Bool) {
        guard !readOnly || !(range || toggle) else { return }
        codexError = nil
        if range {
            let rows = visibleCatalogRows()
            guard let end = rows.firstIndex(where: { $0.key == key }) else { return }
            let anchor = rows.firstIndex { $0.key == selectionAnchor }
            let start = anchor ?? end
            let candidates = rows[min(start, end)...max(start, end)].map { liveTerminal($0.entry)?.identity }
            selectedSessions = candidates.compactMap { $0 }.reduce(into: []) { result, identity in
                if !result.contains(identity) { result.append(identity) }
            }
            if anchor == nil, liveTerminal(entry) != nil { selectionAnchor = key }
            if candidates.contains(nil) { codexError = "Double-click to open Resume." }
            return
        }
        if !readOnly, let identity = liveTerminal(entry)?.identity {
            selectionAnchor = key
            if !toggle {
                selectedSessions = [identity]
            } else if let index = selectedSessions.firstIndex(of: identity) {
                selectedSessions.remove(at: index)
            } else {
                selectedSessions.append(identity)
            }
        } else if toggle {
            codexError = "Double-click to open Resume."
            return
        }
        if !toggle { detailsRow = detailsRow == key ? nil : key }
    }

    private func visibleCatalogRows() -> [(key: String, entry: Entry)] {
        guard let prepared = preparedCatalog else { return [] }
        func rows(_ entries: [Entry], tabID: String? = nil) -> [(String, Entry)] {
            entries.map { (catalogRowKey($0, tabID: tabID), $0) }
        }
        if groupMode == "By Tab", let layout = prepared.input.layout {
            let tabs = layout.locationTabs.flatMap { tab in
                filteringSessions || !expandedCatalogGroups.contains("tab:" + tab.tabID)
                    ? rows(prepared.tabRows[tab.tabID] ?? [], tabID: tab.tabID) : []
            }
            return tabs + (filteringSessions || !expandedCatalogGroups.contains("tab:other") ? rows(prepared.otherTabRows) : [])
        }
        if groupMode == "No grouping" { return rows(prepared.rows) }
        func expandedRows(_ entry: Entry, visited: Set<String>) -> [(String, Entry)] {
            guard case .agent(let agent) = entry else { return rows([entry]) }
            guard !visited.contains(agent.id) else { return [] }
            let children = catalogChildren(agent, catalog: prepared.index, visited: visited)
            let own = rows([entry])
            guard catalogChildrenExpanded(agent, children: children, catalog: prepared.index) else { return own }
            return own + children.flatMap { expandedRows(.agent($0), visited: visited.union([agent.id])) }
        }
        return prepared.hosts.flatMap { host -> [(String, Entry)] in
            guard filteringSessions || !expandedCatalogGroups.contains("host:" + host.id) else { return [] }
            return host.projects.flatMap { project -> [(String, Entry)] in
                guard filteringSessions || (project.expandedByDefault != expandedCatalogGroups.contains(project.id)) else { return [] }
                return project.rows.flatMap { expandedRows($0, visited: []) }
            }
        }
    }

    private func activateCatalogRow(_ entry: Entry, history: AgentSessionCatalogRowV1?) {
        guard let layout = nativeLayoutView else { return }
        let identities = entry.identities
        let tabs = [layout.tab(layout.selectedTabID)].compactMap { $0 } + layout.tabs.filter { $0.tabID != layout.selectedTabID }
        if let pane = tabs.lazy.compactMap({ tab in tab.panes.first { matchesPane($0, identities: identities) } }).first {
            navigateToSessionPane(pane.paneID)
            return
        }
        if let location = identities.lazy.compactMap({ layout.otherOpenSessionLocations[$0]?.first }).first {
            navigateToSessionPane(location.paneID)
            return
        }
        guard !readOnly else { return }
        if let editor {
            NSApp.windows.first { $0.identifier?.rawValue == "polar-station-session-editor-" + editor.id.uuidString }?.makeKeyAndOrderFront(nil)
            return
        }
        let terminal: SessionRowProjectionV1?
        if case .terminal(let row) = entry { terminal = row } else { terminal = liveTerminal(entry) }
        if let row = terminal {
            let kind: String
            switch row.sessionKind {
            case .command: kind = "command"
            case .claudePlane: kind = "claude"
            case .codexPlane: kind = "codex"
            default: kind = "shell"
            }
            editor = .init(kind: .createShell, initialType: kind, initialMode: "resume", resumeTerminal: row.identity,
                           targetWorkspaceID: layout.workspaceID, targetTabID: layout.selectedTabID)
        } else if let history {
            editor = .init(kind: .createShell, initialType: "codex", initialMode: "resume", resumeAgent: history,
                           targetWorkspaceID: layout.workspaceID, targetTabID: layout.selectedTabID)
        } else {
            codexError = "This Session is unavailable."
        }
    }

    private func catalogMenuSelection(_ entry: Entry) -> [SessionRowProjectionV1.Identity] {
        guard let identity = liveTerminal(entry)?.identity else { return [] }
        return selectedSessions.contains(identity) ? selectedSessions : [identity]
    }

    @ViewBuilder
    private func catalogAddMenu(_ entry: Entry) -> some View {
        let selection = catalogMenuSelection(entry)
        if !readOnly, selection.count > 1, let layout = nativeLayoutView {
            Menu("Add to Tab…") {
                ForEach(Array(layout.tabs.enumerated()), id: \.element.tabID) { index, tab in
                    Button("\(index + 1) \(tab.title)") {
                        let live = Set(projection.rows.filter { $0.transportStatus == .online }.map(\.identity))
                        guard selection.allSatisfy(live.contains) else {
                            codexError = "A selected Session is unavailable."
                            return
                        }
                        submitOperation(.init(controlRevision: controlRevision,
                            operation: .addSessionAssignments(tabID: tab.tabID, sessions: selection))) { error in
                            codexError = error
                            if error == nil { selectedSessions = []; selectionAnchor = nil }
                        }
                    }
                }
            }
        }
    }

    private func catalogChildren(_ agent: AgentSessionCatalogRowV1, catalog: AgentCatalogIndex, visited: Set<String>) -> [AgentSessionCatalogRowV1] {
        (catalog.children[agent.id] ?? []).filter { catalog.visible.contains($0.id) && !visited.contains($0.id) }
    }

    private func catalogChildrenExpanded(_ agent: AgentSessionCatalogRowV1, children: [AgentSessionCatalogRowV1], catalog: AgentCatalogIndex) -> Bool {
        filteringSessions || (expandedAgents.contains(agent.id) != children.contains { catalog.ranks[$0.id, default: Int.max] != Int.max })
    }


    private func invoke(_ action: ActionProjectionV1) {
        emit(action.intentOperation)
    }

    private func emit(
        _ operation: ControlCenterIntentOperationV1
    ) {
        emitIntent(ControlCenterIntentV1(
            controlRevision: controlRevision,
            operation: operation
        ))
    }

    private var currentTerminal: SessionRowProjectionV1.Identity? {
        guard let view = nativeLayoutView, let tab = view.tab(view.selectedTabID) else { return nil }
        let paneID = tab.displayMode == .focus ? tab.mainPaneID : view.selectedPaneID
        guard let pane = tab.panes.first(where: { $0.paneID == paneID }),
              let target = pane.executionTargetID, let session = pane.tmuxSessionID else { return nil }
        return .init(executionTargetID: target, tmuxSessionID: session)
    }

    private var remoteTargets: [SessionTargetChoice] {
        projection.remoteTargets.map { target in
            return SessionTargetChoice(
                id: target.id,
                label: target.label
            )
        }
    }

    private func rows(
        in section: SessionRowProjectionV1.Section
    ) -> [SessionRowProjectionV1] {
        projection.rows.filter { $0.section == section }
    }

    private func sectionTitle(_ title: String) -> some View {
        Text(title.uppercased())
            .font(.caption2.weight(.semibold))
            .foregroundStyle(.secondary)
            .padding(.horizontal, 3)
            .accessibilityAddTraits(.isHeader)
    }

}


// An opt-in AppKit draw callback for the list revision, not a presentation claim.
private struct SessionListPaintProbe: NSViewRepresentable {
    static let enabled = ProcessInfo.processInfo.environment["POLAR_STATION_TRACE_DIR"] != nil
    let revision: UInt64
    func makeNSView(context: Context) -> PaintView { PaintView() }
    func updateNSView(_ view: PaintView, context: Context) {
        guard view.revision != revision else { return }
        view.revision = revision
        view.pending = true
        view.needsDisplay = true
    }
    final class PaintView: NSView {
        var revision: UInt64 = .max
        var pending = false
        override func hitTest(_ point: NSPoint) -> NSView? { nil }
        override func draw(_ dirtyRect: NSRect) {
            guard pending else { return }
            pending = false
            StationOperationTrace.record(49, generation: revision)
        }
    }
}

/// Window-scoped shortcut presentation stays mounted independently of the panel.
public struct SessionShortcutEditorHost: View {
    @Environment(\.stationToolSetupPorts) private var toolSetup
    @ObservedObject private var shortcuts: ApplicationShortcutCommandState
    private let projection: ControlCenterProjectionV1
    private let layout: NativeWorkspaceLayoutView?
    private let requestCodex: CodexRequestHandler
    private let read: SessionEditorReader
    private let prepare: SessionEditorPrepare
    private let submit: SessionEditorSubmit
    private let recovery: AgentSessionResumeV1?
    private var editor: SessionEditorRequest? {
        get { shortcuts.sessionEditor }
        nonmutating set { shortcuts.sessionEditor = newValue }
    }
    private let codexStateRevision: UInt64
    @State private var editorSubmit: SessionCreationSubmit?
    @State private var attachTarget: AttachTarget?

    private struct AttachTarget {
        let requestID: UUID
        let workspaceID: String
        let tabID: String
    }

    public init(shortcuts: ApplicationShortcutCommandState,
                projection: ControlCenterProjectionV1, layout: NativeWorkspaceLayoutView?,
                requestCodex: @escaping CodexRequestHandler, read: @escaping SessionEditorReader,
                prepare: @escaping SessionEditorPrepare, submit: @escaping SessionEditorSubmit,
                recovery: AgentSessionResumeV1? = nil, codexStateRevision: UInt64 = 0) {
        self.codexStateRevision = codexStateRevision
        self.shortcuts = shortcuts; self.projection = projection; self.layout = layout
        self.requestCodex = requestCodex; self.read = read; self.prepare = prepare; self.submit = submit
        self.recovery = recovery
    }

    public var body: some View {
        Color.clear.frame(width: 0, height: 0)
            .onReceive(shortcuts.$request.compactMap { $0 }) { request in
                let type: String, mode: String
                switch request.command {
                case .newSession(let value): type = value; mode = "new"
                case .resumeCodex, .bindIdeaCodex: type = "codex"; mode = "resume"
                default: return
                }
                var next = SessionEditorRequest(kind: .createShell, initialType: type, initialMode: mode)
                if case .bindIdeaCodex(let pane, let view) = request.command { next.bindPane=pane; next.bindView=view }
                shortcuts.openSessionEditor(next)
            }
            .background(SessionCreationWindowHost(request: editor, close: { editor = nil }) { request in
                SessionEditorSheet(
                    request: request,
                    destination: request.bindPane != nil ? "Binds to the originating Idea Pane; no new Pane" : layout.map { "Opens in \($0.workspaceName) / \($0.tab(request.targetTabID ?? $0.selectedTabID)?.title ?? "Unavailable Tab")" } ?? "Opens in the current Tab",
                    remoteTargets: projection.sessions.remoteTargets.map { .init(id: $0.id, label: $0.label) },
                    localTargetID: projection.sessions.localExecutionTargetID,
                    endpoints: projection.codexEndpoints, sourceSession: currentTerminal,
                    requestCodex: requestCodex, readSessionEditor: read, recovery: recovery,
                    connections: projection.connections, endpointStates: projection.codexEndpointStates,
                    controlRevision: projection.controlRevision, codexStateRevision: codexStateRevision, submitConnections: submit,
                    pick: { owner, endpoint, thread, title in
                        guard let pane=request.bindPane, let view=request.bindView else { return }
                        shortcuts.bindCodexSelection?(pane,view,owner,endpoint,thread,title);editor=nil
                    },
                    knownSessions: projection.sessions.rows.filter { $0.transportStatus == .online }
                        .map(SessionEditorInteraction.Candidate.init),
                    layout: layout, agents: projection.agentSessions,
                    attach: { identities, completion in
                        guard let target = attachTarget, target.requestID == request.id,
                              let layout, layout.workspaceID == target.workspaceID,
                              layout.tab(target.tabID) != nil else {
                            completion("The original Tab is unavailable.")
                            return
                        }
                        submit(.init(controlRevision: projection.controlRevision,
                            operation: .addSessionAssignments(tabID: target.tabID, sessions: identities))) { error in
                            completion(error)
                            if error == nil { editor = nil }
                        }
                    },
                    cancel: { editor = nil },
                    submit: { operation, completion in
                        let finish: @MainActor (String?, [String]) -> Void = { error, completed in
                            completion(error, completed)
                            if error == nil { editor = nil }
                        }
                        let intent = ControlCenterIntentV1(controlRevision: projection.controlRevision, operation: operation)
                        if request.restartTerminal != nil { submit(intent) { finish($0, []) } }
                        else if let editorSubmit { editorSubmit(intent, finish) }
                        else { submit(intent) { finish($0, []) } }
                    }).environment(\.stationToolSetupPorts,toolSetup)
                    .onAppear {
                        if request.bindPane == nil {
                            editorSubmit = prepare(request.targetWorkspaceID, request.targetTabID)
                            attachTarget = layout.map {
                                AttachTarget(requestID: request.id, workspaceID: request.targetWorkspaceID ?? $0.workspaceID, tabID: request.targetTabID ?? $0.selectedTabID)
                            }
                        }
                    }
            })
    }

    private var currentTerminal: SessionRowProjectionV1.Identity? {
        guard let view = layout, let tab = view.tab(view.selectedTabID) else { return nil }
        let paneID = tab.displayMode == .focus ? tab.mainPaneID : view.selectedPaneID
        guard let pane = tab.panes.first(where: { $0.paneID == paneID }),
              let target = pane.executionTargetID, let session = pane.tmuxSessionID else { return nil }
        return .init(executionTargetID: target, tmuxSessionID: session)
    }
}

extension NativeWorkspaceLayoutView {
    var locationTabs: [NativeTabLayoutView] {
        tabs.filter { !$0.folded } + tabs.filter(\.folded)
    }

    func sessionTabs(_ identities: [SessionRowProjectionV1.Identity]) -> [NativeTabLayoutView] {
        let lookup = Set(identities)
        guard !lookup.isEmpty else { return [] }
        return locationTabs.filter { tab in
            tab.panes.contains { pane in
                guard let execution = pane.executionTargetID, let session = pane.tmuxSessionID else { return false }
                return lookup.contains(.init(executionTargetID: execution, tmuxSessionID: session))
            }
        }
    }

    func sessionTabNumbers(_ identities: [SessionRowProjectionV1.Identity]) -> [Int] {
        sessionTabs(identities).compactMap { tabNumbers[$0.tabID] }
    }

    func hiddenSessionTabTitles(_ identities: [SessionRowProjectionV1.Identity]) -> [String] {
        sessionTabs(identities).filter { $0.folded && tabNumbers[$0.tabID] == nil }.map { "Folded › " + $0.title }
    }

    func tabLocationTitle(_ tab: NativeTabLayoutView, includeNumber: Bool = true) -> String {
        if let number = tabNumbers[tab.tabID] { return includeNumber ? "\(number) \(tab.title)" : tab.title }
        return tab.folded ? "Folded › " + tab.title : tab.title
    }
}

struct SessionLocationBadges: View {
    let numbers: [Int]

    var body: some View {
        if !numbers.isEmpty {
            HStack(spacing: 3) {
                ForEach(numbers, id: \.self) { number in
                    Text("\(number)").font(.caption2.monospacedDigit())
                        .padding(.horizontal, 4).padding(.vertical, 2)
                        .background(StationTheme.shared.accent.opacity(0.16), in: RoundedRectangle(cornerRadius: 4))
                        .accessibilityLabel("Open in Tab \(number)")
                }
            }
        }
    }
}

struct SessionListRows<Content: View>: View {
    var spacing: CGFloat = 3
    @ViewBuilder var content: () -> Content

    var body: some View {
        LazyVStack(alignment: .leading, spacing: spacing, content: content)
    }
}

struct SessionListRow<Content: View>: View {
    var selected: Bool
    var grouped = false
    @ViewBuilder var content: () -> Content

    var body: some View {
        HStack(spacing: 5, content: content)
            .padding(.horizontal, 7)
            .frame(minHeight: 44)
            .background(
                selected ? StationTheme.shared.accent.opacity(0.16) : Color.secondary.opacity(grouped ? 0 : 0.08),
                in: RoundedRectangle(cornerRadius: 6)
            )
            .accessibilityElement(children: .contain)
    }
}

struct SessionListLabel: View {
    let title: String
    var subtitle: String? = nil
    var icon: String? = nil
    let numbers: [Int]

    var body: some View {
        HStack(spacing: 6) {
            if let icon { Image(systemName: icon).accessibilityHidden(true) }
            VStack(alignment: .leading, spacing: 2) {
                Text(title).font(.callout.weight(.semibold)).lineLimit(1)
                if subtitle != nil || !numbers.isEmpty {
                    HStack(spacing: 4) {
                        SessionLocationBadges(numbers: numbers)
                        if let subtitle { Text(subtitle).font(.caption).foregroundStyle(.secondary).lineLimit(1) }
                    }
                }
            }
            Spacer(minLength: 0)
        }.contentShape(Rectangle())
    }
}
