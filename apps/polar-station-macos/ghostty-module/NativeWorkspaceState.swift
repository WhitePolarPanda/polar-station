import CryptoKit
import Foundation
import PolarTmuxHostClient

/// The one logical Workspace table owned by the macOS adapter.
///
/// Rust supplies stable backend identity and display facts. This table owns
/// Tab/Pane order, Monitor/Focus state, the Focus main Pane, and the desired
/// Pane-to-Session binding used by the physical Ghostty executor.
struct PolarStationNativePane: Codable, Equatable, Sendable {
    let id: String
    let executionTargetID: String?
    var tmuxSessionID: String?
    var content: StationPaneContentV1? = nil
    var source: TerminalSourceV1? = nil
    var transportStatus: SessionRowProjectionV1.TransportStatus = .offline

    // A live File toggle owns its return address. Keep it out of CodingKeys.
    struct FileOrigin: Equatable, Sendable {
        let tabID: String
        let paneID: String
    }
    var fileOrigin: FileOrigin? = nil
    var hidden: Bool? = nil

    enum CodingKeys: String, CodingKey {
        case id, content, source, hidden
        case executionTargetID = "execution_target_id"
        case tmuxSessionID = "tmux_session_id"
    }
}

struct PolarStationNativeTab: Codable, Equatable, Sendable {
    let id: String
    var title: String
    var mode: PolarStationNativeDisplayMode
    var mainPaneID: String?
    var panes: [PolarStationNativePane]
    var visualPaneIDs: [String]
    var splitRatios: [Double]? = nil
    var folded: Bool? = nil

    var visibleOrder: [String] {
        visualPaneIDs.filter { id in panes.contains { $0.id == id && $0.hidden != true } }
    }

    func cycleTarget(_ direction: PolarTmuxFocusCycleDirection) -> String? {
        let visible = panes.filter { $0.hidden != true }
        guard mode == .focus, visible.count > 1,
              let index = visible.firstIndex(where: { $0.id == mainPaneID }) else { return nil }
        let step = direction == .previous ? visible.count - 1 : 1
        return visible[(index + step) % visible.count].id
    }

    /// Stable shortcut numbering follows canonical Pane order, not the
    /// Focus-only visual slot order that changes when MAIN is promoted.
    func paneID(number: Int) -> String? {
        guard (1 ... 9).contains(number), panes.indices.contains(number - 1)
        else { return nil }
        return panes[number - 1].id
    }

    init(
        id: String,
        title: String,
        mode: PolarStationNativeDisplayMode,
        mainPaneID: String?,
        panes: [PolarStationNativePane],
        visualPaneIDs: [String]? = nil
    ) {
        self.id = id
        self.title = title
        self.mode = mode
        self.mainPaneID = mainPaneID
        self.panes = panes
        let canonical = panes.map(\.id)
        if let visualPaneIDs {
            self.visualPaneIDs = visualPaneIDs
        } else if mode == .focus, let mainPaneID {
            self.visualPaneIDs = [mainPaneID]
                + canonical.filter { $0 != mainPaneID }
        } else {
            self.visualPaneIDs = canonical
        }
    }

    enum CodingKeys: String, CodingKey {
        case id
        case title
        case mode
        case mainPaneID = "main_pane_id"
        case panes
        case visualPaneIDs = "visual_pane_ids"
        case splitRatios = "split_ratios"
        case folded
    }
}

public enum PolarTmuxFocusCycleDirection: Equatable, Sendable {
    case previous
    case next
}

/// Identity of the physical Ghostty Surface tree, deliberately excluding
/// projection fields that must not rebuild or rebind running TUI content.
struct PolarStationNativePhysicalTreeSignature: Equatable {
    struct Pane: Equatable {
        let hidden: Bool
        let id: String
        let executionTargetID: String?
        let tmuxSessionID: String?
        let source: TerminalSourceV1?
        let content: StationPaneContentV1?
    }

    struct Tab: Equatable {
        let id: String
        let mode: PolarStationNativeDisplayMode
        let mainPaneID: String?
        let canonicalPaneIDs: [String]
        let visualPaneIDs: [String]
        let panes: [Pane]
    }

    let workspaceID: String
    let tabs: [Tab]
}

/// The exact native effects allowed when an authoritative projection arrives.
///
/// Revision-only changes are deliberately absent: a newer Host revision is not
/// permission to activate a window, replay focus, or invalidate Surface layout.
struct PolarStationNativeProjectionDelta: Equatable {
    static let none = Self()

    let physicalTreeChanged: Bool
    let metadataChanged: Bool
    let selectionChanged: Bool
    let fontSizeChanged: Bool

    init(
        physicalTreeChanged: Bool = false,
        metadataChanged: Bool = false,
        selectionChanged: Bool = false,
        fontSizeChanged: Bool = false
    ) {
        self.physicalTreeChanged = physicalTreeChanged
        self.metadataChanged = metadataChanged
        self.selectionChanged = selectionChanged
        self.fontSizeChanged = fontSizeChanged
    }

    init(
        previous: PolarStationNativeWorkspace?,
        candidate: PolarStationNativeWorkspace
    ) {
        guard let previous else {
            self.init(
                physicalTreeChanged: true,
                metadataChanged: true,
                selectionChanged: true,
                fontSizeChanged: true
            )
            return
        }
        let physicalTreeChanged = previous.physicalTreeSignature()
            != candidate.physicalTreeSignature()
        let metadataChanged = previous.name != candidate.name
            || previous.tabs.count != candidate.tabs.count
            || !zip(previous.tabs, candidate.tabs).allSatisfy { pair in
                pair.0.id == pair.1.id && pair.0.title == pair.1.title
            }
        let selectionChanged = previous.selectedTabID != candidate.selectedTabID
            || previous.selectedPaneID != candidate.selectedPaneID
        let fontSizeChanged = previous.managedTerminalFontSizePoints
            != candidate.managedTerminalFontSizePoints
        self.init(
            physicalTreeChanged: physicalTreeChanged,
            metadataChanged: metadataChanged,
            selectionChanged: selectionChanged,
            fontSizeChanged: fontSizeChanged
        )
    }
}

struct PolarStationNativeWorkspace: Codable, Equatable, Sendable {
    var portableHosts: [PortableHostV1]? = nil
    var portableSourceWorkspaceID: String? = nil
    let id: String
    var name: String
    var revision: UInt64
    var structureFingerprint: String
    var selectedTabID: String
    var selectedPaneID: String?
    var managedTerminalFontSizePoints: UInt8
    var layoutMapVisible: Bool? = nil
    var inboxVisible: Bool? = nil
    var foldedTabsExpanded: Bool? = nil
    var tabs: [PolarStationNativeTab]

    init(
        id: String,
        name: String,
        revision: UInt64,
        structureFingerprint: String = "",
        selectedTabID: String,
        selectedPaneID: String?,
        managedTerminalFontSizePoints: UInt8,
        tabs: [PolarStationNativeTab]
    ) {
        self.id = id
        self.name = name
        self.revision = revision
        self.structureFingerprint = structureFingerprint
        self.selectedTabID = selectedTabID
        self.selectedPaneID = selectedPaneID
        self.managedTerminalFontSizePoints =
            managedTerminalFontSizePoints
        self.tabs = tabs
    }

    enum CodingKeys: String, CodingKey {
        case portableHosts = "portable_hosts", portableSourceWorkspaceID = "portable_source_workspace_id"
        case id
        case name
        case revision
        case layoutMapVisible = "layout_map_visible"
        case inboxVisible = "inbox_visible"
        case foldedTabsExpanded = "folded_tabs_expanded"
        case structureFingerprint = "structure_fingerprint"
        case selectedTabID = "selected_tab_id"
        case selectedPaneID = "selected_pane_id"
        case managedTerminalFontSizePoints =
            "managed_terminal_font_size_points"
        case tabs
    }

    init(
        map: WorkspaceMapProjectionV1,
        managedTerminalFontSizePoints: UInt8
    ) throws {
        guard !map.workspaceID.isEmpty,
              !map.tabs.isEmpty,
              map.tabs.contains(where: { $0.id == map.selectedTabID }),
              Set(map.tabs.map(\.id)).count == map.tabs.count
        else {
            throw PolarStationNativeWorkspaceError.invalidStructure
        }
        var allPaneIDs = Set<String>()
        let tabs = try map.tabs.map { source in
            let panes = try source.panes.map { pane in
                guard !pane.id.isEmpty,
                      (pane.content?.isValid == true || (pane.executionTargetID?.isEmpty == false && pane.tmuxSessionID?.isEmpty == false)),
                      allPaneIDs.insert(pane.id).inserted
                else {
                    throw PolarStationNativeWorkspaceError.invalidBinding
                }
                return PolarStationNativePane(
                    id: pane.id,
                    executionTargetID: pane.executionTargetID,
                    tmuxSessionID: pane.tmuxSessionID,
                    content: pane.content,
                    transportStatus: pane.transportStatus
                )
            }
            let mode: PolarStationNativeDisplayMode =
                source.displayMode == .focus ? .focus : .monitor
            let mainPaneID: String?
            switch mode {
            case .monitor:
                mainPaneID = nil
            case .focus where panes.isEmpty:
                mainPaneID = nil
            case .focus:
                guard let focusedPaneID = source.focusedPaneID,
                      panes.contains(where: { $0.id == focusedPaneID })
                else {
                    throw PolarStationNativeWorkspaceError.invalidFocusMain
                }
                mainPaneID = focusedPaneID
            }
            if !panes.isEmpty {
                _ = try PolarStationNativeLayoutFamily.layout(
                    orderedPaneIDs: source.visualPaneIDs,
                    mode: mode,
                    mainPaneID: mainPaneID
                )
            }
            return PolarStationNativeTab(
                id: source.id,
                title: source.title,
                mode: mode,
                mainPaneID: mainPaneID,
                panes: panes,
                visualPaneIDs: source.visualPaneIDs
            )
        }
        id = map.workspaceID
        name = map.workspaceName
        // Revision zero is the valid Host-owned initial Workspace state.
        // Native mutation advances it to one in the candidate; clamping here
        // would make the first CAS candidate stale before it reaches Rust.
        revision = map.structureRevision
        structureFingerprint = map.structureFingerprint
        selectedTabID = map.selectedTabID
        selectedPaneID = map.selectedPaneID ?? map.tabs
            .flatMap(\.panes)
            .first(where: \.selected)?
            .id
        self.managedTerminalFontSizePoints =
            managedTerminalFontSizePoints
        self.tabs = tabs
    }

    /// Merge Host runtime facts without accepting any Host copy of native
    /// Workspace structure or selection.
    mutating func mergeSessionRuntime(
        _ sessions: [PolarTmuxSessionProjection]
    ) {
        let statuses = Dictionary(
            sessions.map { session in
                let status: SessionRowProjectionV1.TransportStatus
                switch session.lifecycle {
                case .ready:
                    status = .online
                case .connecting, .recovering, .ending:
                    status = .recovering
                case .unavailable, .ended:
                    status = .offline
                }
                return (RuntimeSessionKey(
                    executionTargetID: session.key.executionTarget,
                    tmuxSessionID: session.key.tmuxSessionID
                ), status)
            },
            uniquingKeysWith: { _, latest in latest }
        )
        for tabIndex in tabs.indices {
            for paneIndex in tabs[tabIndex].panes.indices {
                let pane = tabs[tabIndex].panes[paneIndex]
                guard pane.content == nil, let target = pane.executionTargetID,
                      let session = pane.tmuxSessionID else { continue }
                let key = RuntimeSessionKey(executionTargetID: target, tmuxSessionID: session)
                if let status = statuses[key] {
                    tabs[tabIndex].panes[paneIndex].transportStatus = status
                }
            }
        }
    }

    func structureSnapshot() -> WorkspaceStructureSnapshotV1 {
        let structureTabs = tabs.map { tab in
            WorkspaceStructureTabV1(
                id: tab.id,
                title: tab.title,
                displayMode: tab.mode == .focus ? .focus : .monitor,
                mainPaneID: tab.mainPaneID,
                canonicalPaneIDs: tab.panes.map(\.id),
                visualPaneIDs: tab.visualPaneIDs,
                panes: tab.panes.map { pane in
                    WorkspaceStructurePaneV1(
                        id: pane.id,
                        executionTargetID: pane.executionTargetID,
                        tmuxSessionID: pane.tmuxSessionID,
                        content: pane.content
                    )
                }
            )
        }
        let unhashed = WorkspaceStructureSnapshotV1(
            workspaceID: id,
            workspaceName: name,
            structureRevision: revision,
            structureFingerprint: "",
            selectedTabID: selectedTabID,
            selectedPaneID: selectedPaneID,
            tabs: structureTabs
        )
        return WorkspaceStructureSnapshotV1(
            workspaceID: id,
            workspaceName: name,
            structureRevision: revision,
            structureFingerprint:
            PolarStationStructureFingerprint.compute(unhashed),
            selectedTabID: selectedTabID,
            selectedPaneID: selectedPaneID,
            tabs: structureTabs
        )
    }

    /// Returns only the identity that requires a Surface-tree operation.
    /// Selection, revision, font size, transport status, and display copy are
    /// intentionally absent so projection refresh cannot disturb a live TUI.
    func physicalTreeSignature() -> PolarStationNativePhysicalTreeSignature {
        PolarStationNativePhysicalTreeSignature(
            workspaceID: id,
            tabs: tabs.map { tab in
                PolarStationNativePhysicalTreeSignature.Tab(
                    id: tab.id,
                    mode: tab.mode,
                    mainPaneID: tab.mainPaneID,
                    canonicalPaneIDs: tab.panes.map(\.id),
                    visualPaneIDs: tab.visualPaneIDs,
                    panes: tab.panes.map { pane in
                        PolarStationNativePhysicalTreeSignature.Pane(
                            hidden: pane.hidden == true, id: pane.id,
                            executionTargetID: pane.executionTargetID,
                            tmuxSessionID: pane.tmuxSessionID,
                            source: pane.source,
                            content: pane.content
                        )
                    }
                )
            }
        )
    }

    func candidate(
        replacing base: PolarStationNativeWorkspace
    ) -> WorkspaceStructureCandidateV1 {
        WorkspaceStructureCandidateV1(
            baseStructureRevision: base.revision,
            baseStructureFingerprint: base.structureFingerprint,
            structure: structureSnapshot()
        )
    }

    struct ColumbusFocus {
        let workspaceID: String
        let tabID: String
        let originalMode: PolarStationNativeDisplayMode
        let originalFocus: String?
        let originalOrder: [String]
        let originalRatios: [Double]?
        var addedPaneID: String?
        var focusedPaneID: String?
    }

    mutating func focusColumbusResult(_ identity: SessionRowProjectionV1.Identity,
                                      replacing previous: ColumbusFocus?, reserved: Int) throws -> ColumbusFocus {
        guard let index = tabIndex(selectedTabID) else { throw PolarStationNativeWorkspaceError.invalidBinding }
        let tab = tabs[index]
        var focus = previous ?? .init(workspaceID: id, tabID: tab.id, originalMode: tab.mode,
            originalFocus: terminalFocusPaneID, originalOrder: tab.visualPaneIDs, originalRatios: tab.splitRatios)
        guard focus.workspaceID == id, focus.tabID == tab.id else { throw PolarStationNativeWorkspaceError.workspaceChanged }
        var candidate = self
        if previous != nil { try candidate.endColumbusFocus(focus) }
        let placement = try candidate.panePlacement([identity], in: candidate.tabs[index], reserved: reserved)
        if let existing = placement.existing.first {
            focus.addedPaneID = nil
            try candidate.apply(.activatePane(existing))
        } else {
            guard !placement.full else { throw PolarStationNativeWorkspaceError.columbusTabFull }
            try candidate.apply(.addSessions(tabID: tab.id, sessions: placement.additions))
            guard let added = candidate.tabs[index].panes.last?.id else { throw PolarStationNativeWorkspaceError.invalidBinding }
            focus.addedPaneID = added
            try candidate.apply(.activatePane(added))
        }
        focus.focusedPaneID = candidate.terminalFocusPaneID
        self = candidate
        return focus
    }

    mutating func endColumbusFocus(_ focus: ColumbusFocus) throws {
        guard id == focus.workspaceID, let index = tabIndex(focus.tabID) else { return }
        if let added = focus.addedPaneID, tabs[index].panes.contains(where: { $0.id == added }) {
            try apply(.removePane(added))
        }
        let live = tabs[index].panes.map(\.id)
        let order = focus.originalOrder.filter(live.contains) + live.filter { !focus.originalOrder.contains($0) }
        tabs[index].mode = focus.originalMode
        tabs[index].visualPaneIDs = order
        tabs[index].mainPaneID = focus.originalMode == .focus ? order.first : nil
        if Set(live) == Set(focus.originalOrder) { tabs[index].splitRatios = focus.originalRatios }
        if selectedTabID == focus.tabID { selectedPaneID = focus.originalFocus.flatMap { live.contains($0) ? $0 : nil } ?? order.first }
        normalizeVisualBindings()
        revision &+= 1
        if revision == 0 { revision = 1 }
        try validateNativeLayout()
    }

    mutating func placeColumbus(_ sessions: [SessionRowProjectionV1.Identity], original: PolarStationNativeTab,
                                batch: Bool, reserved: Int) throws {
        guard !sessions.isEmpty else { return }
        if !batch {
            guard sessions.count == 1, selectedTabID == original.id else {
                throw PolarStationNativeWorkspaceError.workspaceChanged
            }
            // Direct open and preview have exactly the same Tab-local admission.
            _ = try focusColumbusResult(sessions[0], replacing: nil, reserved: reserved)
        } else {
            var first: String?
            for start in stride(from: 0, to: sessions.count, by: 9) {
                let id = UUID().uuidString.lowercased()
                try self.apply(.addTab(id: id, title: "Columbus"))
                try self.apply(.addSessions(tabID: id, sessions: Array(sessions[start..<min(start + 9, sessions.count)])))
                if first == nil { first = id }
            }
            if let first { try self.apply(.selectTab(first)) }
        }
    }

    // Stage the ordinary transfer and its source selection in a single edit.
    mutating func moveFromPaneMenu(_ paneID: String, from source: String, to target: String,
                                   active: String?, replacement: String?) throws {
        guard source != target, let destination = tabs.first(where: { $0.id == target })
        else { throw PolarStationNativeWorkspaceError.invalidBinding }
        try apply(.movePane(paneID: paneID, fromTabID: source, toTabID: target, toIndex: destination.panes.count))
        selectedTabID = source
        let preferred = active == paneID ? replacement : active
        let visible = selectedTab?.panes.filter { $0.hidden != true } ?? []
        selectedPaneID = visible.first { $0.id == preferred }?.id ?? visible.first?.id
        if let i = tabIndex(source), tabs[i].mode == .focus, let selectedPaneID,
           active == paneID, selectedPaneID == replacement {
            try promoteFocusPane(selectedPaneID, in: i)
        }
        try validateNativeLayout()
    }

    mutating func apply(
        _ mutation: PolarStationNativeWorkspaceMutation
    ) throws {
        switch mutation {
        case let .replaceLostSession(selection):
            guard id == selection.workspaceID else { throw PolarStationNativeWorkspaceError.workspaceChanged }
            guard sessionPaneID(execution: selection.identity.executionTargetID, session: selection.identity.tmuxSessionID) != nil else { return }
            if let existing = openReplacementPaneID(selection) {
                try apply(.activatePane(existing))
                return
            }
            for tab in tabs.indices {
                for pane in tabs[tab].panes.indices where tabs[tab].panes[pane].runtimeSessionIdentity == selection.identity {
                    tabs[tab].panes[pane] = .init(id: tabs[tab].panes[pane].id,
                        executionTargetID: selection.replacement.executionTargetID,
                        tmuxSessionID: selection.replacement.tmuxSessionID, transportStatus: .recovering)
                }
            }
        case let .renameWorkspace(nextName):
            guard !nextName.trimmingCharacters(
                in: .whitespacesAndNewlines
            ).isEmpty
            else { throw PolarStationNativeWorkspaceError.invalidStructure }
            name = nextName
        case let .setManagedTerminalFontSize(points):
            guard (10 ... 32).contains(points)
            else { throw PolarStationNativeWorkspaceError.invalidStructure }
            managedTerminalFontSizePoints = points
        case let .addTab(id, title):
            guard !id.isEmpty,
                  !title.isEmpty,
                  !tabs.contains(where: { $0.id == id })
            else { throw PolarStationNativeWorkspaceError.invalidStructure }
            tabs.append(.init(
                id: id,
                title: title,
                mode: .monitor,
                mainPaneID: nil,
                panes: []
            ))
            selectedTabID = id
            selectedPaneID = nil
        case let .selectTab(id):
            guard tabs.contains(where: { $0.id == id })
            else { throw PolarStationNativeWorkspaceError.invalidStructure }
            selectedTabID = id
            selectedPaneID = selectedTab?.panes.first?.id
        case let .renameTab(id, title):
            guard !title.isEmpty, let index = tabIndex(id)
            else { throw PolarStationNativeWorkspaceError.invalidStructure }
            tabs[index].title = title
        case let .deleteTab(id, replacementTabID):
            guard let index = tabIndex(id)
            else { throw PolarStationNativeWorkspaceError.invalidStructure }
            if tabs.count == 1 {
                guard let replacementTabID,
                      !replacementTabID.isEmpty,
                      replacementTabID != id
                else { throw PolarStationNativeWorkspaceError.missingNativeID }
                tabs = [.init(
                    id: replacementTabID,
                    title: "Main",
                    mode: .monitor,
                    mainPaneID: nil,
                    panes: []
                )]
                selectedTabID = replacementTabID
                selectedPaneID = nil
            } else {
                guard replacementTabID == nil
                else { throw PolarStationNativeWorkspaceError.invalidStructure }
                tabs.remove(at: index)
                if tabs.allSatisfy({ $0.folded == true }) { tabs[0].folded = false }
                if !tabs.contains(where: { $0.folded == true }) { foldedTabsExpanded = false }
                if selectedTabID == id {
                    let selectedIndex = min(index, tabs.count - 1)
                    selectedTabID = tabs[selectedIndex].id
                    selectedPaneID = tabs[selectedIndex].panes.first?.id
                }
            }
        case let .tabGroup(operation, tabID, placement):
            guard let selected = tabIndex(selectedTabID) else {
                throw PolarStationNativeWorkspaceError.invalidStructure
            }
            let index = tabID.flatMap { tabIndex($0) }
            if tabID != nil, index == nil {
                throw PolarStationNativeWorkspaceError.invalidStructure
            }
            let destination = try placement.map { target in
                guard let index = tabIndex(target.neighbor) else {
                    throw PolarStationNativeWorkspaceError.invalidStructure
                }
                return (neighbor: index, after: target.after)
            }
            let result = try decideNativeTabGroup(operation: operation, index: index,
                folded: tabs.map { $0.folded == true }, selected: selected,
                expanded: foldedTabsExpanded == true || tabs[selected].folded == true,
                placement: destination)
            let next = result.selected
            guard tabs.indices.contains(next) else {
                throw PolarStationNativeWorkspaceError.invalidStructure
            }
            if next == selected, result.folded == nil,
               result.expanded == (foldedTabsExpanded == true) { return }
            if let index, let folded = result.folded {
                tabs[index].folded = folded ? true : nil
            }
            foldedTabsExpanded = result.expanded ? true : nil
            if selected != next {
                selectedTabID = tabs[next].id
                selectedPaneID = tabs[next].mainPaneID ?? tabs[next].panes.first?.id
            }
            if let to = result.insertIndex {
                guard let from = index, tabs.indices.contains(to) else {
                    throw PolarStationNativeWorkspaceError.invalidStructure
                }
                let tab = tabs.remove(at: from)
                tabs.insert(tab, at: to)
            }
        case let .reorderTab(id, toIndex):
            guard let fromIndex = tabIndex(id), tabs.indices.contains(toIndex)
            else { throw PolarStationNativeWorkspaceError.invalidStructure }
            let tab = tabs.remove(at: fromIndex)
            tabs.insert(tab, at: toIndex)
        case let .setPaneHidden(tabID, paneID, hidden):
            guard let location = paneLocation(paneID), tabs[location.tab].id == tabID else {
                throw PolarStationNativeWorkspaceError.invalidBinding
            }
            let index = location.tab
            guard (tabs[index].panes[location.pane].hidden == true) != hidden else { return }
            let rows = StationPaneChoice.project(tab: tabID, panes: tabs[index].panes.map {
                .init(id: $0.id, target: $0.executionTargetID, session: $0.tmuxSessionID,
                      thread: nil, content: $0.content, hidden: $0.hidden == true)
            })
            guard let row = rows.first(where: { $0.id == paneID }), row.canToggle else {
                throw PolarStationNativeWorkspaceError.invalidBinding
            }
            tabs[index].panes[location.pane].hidden = hidden ? true : nil
            tabs[index].splitRatios = nil
            if hidden {
                if selectedTabID == tabID && selectedPaneID == paneID { selectedPaneID = row.replacement }
                if tabs[index].mainPaneID == paneID { tabs[index].mainPaneID = row.replacement }
            }
        case let .reorderPane(tabID, paneID, toIndex):
            guard let tabIndex = tabIndex(tabID),
                  let fromIndex = tabs[tabIndex].panes.firstIndex(
                      where: { $0.id == paneID }
                  ),
                  tabs[tabIndex].panes.indices.contains(toIndex)
            else { throw PolarStationNativeWorkspaceError.invalidBinding }
            let pane = tabs[tabIndex].panes.remove(at: fromIndex)
            tabs[tabIndex].panes.insert(pane, at: toIndex)
            if let fromVisual = tabs[tabIndex].visualPaneIDs.firstIndex(of: paneID) {
                tabs[tabIndex].visualPaneIDs.remove(at: fromVisual)
                tabs[tabIndex].visualPaneIDs.insert(paneID, at: toIndex)
            }
            if tabs[tabIndex].mode == .focus {
                tabs[tabIndex].mainPaneID = tabs[tabIndex].visualPaneIDs.first
            }
        case let .movePane(paneID, fromTabID, toTabID, toIndex):
            guard fromTabID != toTabID,
                  let sourceIndex = tabIndex(fromTabID),
                  let targetIndex = tabIndex(toTabID),
                  let paneIndex = tabs[sourceIndex].panes.firstIndex(
                      where: { $0.id == paneID }
                  ),
                  (0 ... tabs[targetIndex].panes.count).contains(toIndex)
            else { throw PolarStationNativeWorkspaceError.invalidBinding }
            if tabs[sourceIndex].panes[paneIndex].content?.kind == .ideaTree,
               tabs[targetIndex].panes.contains(where: { $0.content?.kind == .ideaTree }) {
                throw PolarStationNativeWorkspaceError.invalidBinding
            }
            let incoming = tabs[sourceIndex].panes[paneIndex]
            let existing: String?
            if let session = incoming.runtimeSessionIdentity {
                let placement = try panePlacement([session], in: tabs[targetIndex])
                guard !placement.full else { throw PolarStationNativeWorkspaceError.invalidBinding }
                existing = placement.existing.first
            } else {
                guard try !panePlacement([], in: tabs[targetIndex], unbound: 1).full else { throw PolarStationNativeWorkspaceError.invalidBinding }
                existing = nil
            }
            var pane = tabs[sourceIndex].panes.remove(at: paneIndex)
            pane.hidden = nil
            repairSelectionAfterRemoval(
                removedPaneID: paneID,
                tabIndex: sourceIndex,
                removedIndex: paneIndex
            )
            tabs[sourceIndex].visualPaneIDs.removeAll { $0 == paneID }
            if tabs[sourceIndex].mode == .focus { tabs[sourceIndex].mainPaneID = tabs[sourceIndex].visualPaneIDs.first }
            if let existing {
                selectedTabID = toTabID
                selectedPaneID = existing
                if let i = tabs[targetIndex].panes.firstIndex(where: { $0.id == existing }) {
                    tabs[targetIndex].panes[i].hidden = nil
                }
                break
            }
            tabs[targetIndex].panes.insert(pane, at: toIndex)
            tabs[targetIndex].visualPaneIDs.insert(paneID, at: toIndex)
            selectedTabID = toTabID
            selectedPaneID = paneID
            if tabs[targetIndex].mode == .focus {
                tabs[targetIndex].mainPaneID = tabs[targetIndex].visualPaneIDs.first
            }
        case let .toggleMode(id):
            guard let index = tabIndex(id)
            else { throw PolarStationNativeWorkspaceError.invalidStructure }
            tabs[index].splitRatios = nil
            switch tabs[index].mode {
            case .monitor:
                let mainPaneID = selectedPane(in: tabs[index])
                    ?? tabs[index].panes.first?.id
                tabs[index].mode = .focus
                tabs[index].mainPaneID = mainPaneID
                if selectedTabID == id {
                    selectedPaneID = mainPaneID
                }
            case .focus:
                let formerMainPaneID = tabs[index].mainPaneID
                tabs[index].mode = .monitor
                tabs[index].mainPaneID = nil
                if selectedTabID == id {
                    selectedPaneID = formerMainPaneID
                }
            }
        case let .selectPane(id):
            guard let location = paneLocation(id)
            else { throw PolarStationNativeWorkspaceError.invalidBinding }
            tabs[location.tab].panes[location.pane].hidden = nil
            selectedTabID = tabs[location.tab].id
            selectedPaneID = id
        case let .activatePane(id):
            guard let location = paneLocation(id)
            else { throw PolarStationNativeWorkspaceError.invalidBinding }
            tabs[location.tab].panes[location.pane].hidden = nil
            selectedTabID = tabs[location.tab].id
            selectedPaneID = id
            tabs[location.tab].mode = .focus
            try promoteFocusPane(id, in: location.tab)
        case let .cycleFocus(direction):
            guard let index = tabIndex(selectedTabID),
                  let targetPaneID = tabs[index].cycleTarget(direction) else { return }
            try promoteFocusPane(targetPaneID, in: index)
            selectedPaneID = targetPaneID
        case let .replaceContent(paneID, content):
            guard let location = paneLocation(paneID), tabs[location.tab].id == selectedTabID,
                  tabs[location.tab].panes[location.pane].content != nil, content.isValid
            else { throw PolarStationNativeWorkspaceError.invalidBinding }
            if content.kind == .ideaTree,
               tabs[location.tab].panes.contains(where: { $0.id != paneID && $0.content?.kind == .ideaTree }) {
                throw PolarStationNativeWorkspaceError.invalidBinding
            }
            tabs[location.tab].panes[location.pane].content = content
            selectedPaneID = paneID
        case .openDiagnostics:
            throw PolarStationNativeWorkspaceError.invalidBinding
        case let .openContent(tabID, paneID, content):
            guard content.kind != .localDiagnostics,content.kind != .remoteHosts,
                  let index = tabIndex(tabID), !paneID.isEmpty, content.isValid
            else { throw PolarStationNativeWorkspaceError.invalidBinding }
            if content.kind == .settingsPane {
                tabs[index].mode = .focus
                if let existing = tabs[index].panes.first(where: { $0.content?.kind == .settingsPane }) {
                    selectedTabID = tabID; selectedPaneID = existing.id
                    tabs[index].mainPaneID = existing.id
                    break
                }
            }
            if content.kind == .ideaTree,
               let existing = tabs[index].panes.first(where: { $0.content?.kind == .ideaTree }) {
                selectedTabID = tabID; selectedPaneID = existing.id
                if tabs[index].mode == .focus { tabs[index].mainPaneID = existing.id }
                break
            }
            guard paneLocation(paneID) == nil, try !panePlacement([], in: tabs[index], unbound: 1).full
            else { throw PolarStationNativeWorkspaceError.invalidBinding }
            if content.kind == .toolSetup {
                tabs[index].mode = .focus
                tabs[index].visualPaneIDs.insert(paneID,at:0)
            }
            var opened = PolarStationNativePane(id: paneID,
                executionTargetID: nil, tmuxSessionID: nil, content: content)
            if content.kind == .fileBrowser, selectedTabID == tabID, let source = terminalFocusPaneID {
                opened.fileOrigin = .init(tabID: tabID, paneID: source)
            }
            tabs[index].panes.append(opened)
            selectedTabID = tabID; selectedPaneID = paneID
            if tabs[index].mode == .focus { tabs[index].mainPaneID = paneID }
        case let .removePane(id):
            guard let location = paneLocation(id)
            else { throw PolarStationNativeWorkspaceError.invalidBinding }
            let closing = tabs[location.tab].panes[location.pane]
            if closing.content?.kind == .fileBrowser, let origin = closing.fileOrigin,
               origin.tabID == selectedTabID, tabs[location.tab].id == origin.tabID,
               tabs[location.tab].panes.contains(where: { $0.id == origin.paneID }) {
                // Undo the MAIN swap before filtering the File slot out of the visual order.
                if tabs[location.tab].mode == .focus {
                    try promoteFocusPane(origin.paneID, in: location.tab)
                }
                selectedPaneID = origin.paneID
            }
            let wasSetup = closing.content?.kind == .toolSetup
            let wasMain = tabs[location.tab].mainPaneID == id
            tabs[location.tab].panes.remove(at: location.pane)
            repairSelectionAfterRemoval(
                removedPaneID: id,
                tabIndex: location.tab,
                removedIndex: location.pane
            )
            if wasSetup && wasMain {
                let next = tabs[location.tab].visualPaneIDs.first { $0 != id }
                tabs[location.tab].mainPaneID = next
                if next == nil {tabs[location.tab].mode = .monitor}
                if tabs[location.tab].id == selectedTabID { selectedPaneID = next }
            }
        case let .addSessions(tabID, sessions):
            guard let index = tabIndex(tabID) else { throw PolarStationNativeWorkspaceError.invalidBinding }
            let tab = tabs[index]
            let placement = try panePlacement(sessions, in: tab)
            guard !placement.full else { throw PolarStationNativeWorkspaceError.invalidBinding }
            let additions = placement.additions
            guard !additions.isEmpty else { return }
            let previousFocus = selectedPaneID
            for session in additions {
                let paneID = UUID().uuidString.lowercased()
                try appendSession(session, to: index, paneID: paneID, focusCreated: tabs[index].panes.isEmpty)
            }
            if selectedTabID == tabID { selectedPaneID = tab.panes.isEmpty ? tabs[index].panes.first?.id : previousFocus }
        case let .toggleSessionAssignment(
            tabID,
            executionTargetID,
            tmuxSessionID,
            paneID,
            focusCreated
        ):
            guard let tab = tabIndex(tabID)
            else { throw PolarStationNativeWorkspaceError.invalidStructure }
            let placement = try panePlacement([.init(executionTargetID: executionTargetID, tmuxSessionID: tmuxSessionID)], in: tabs[tab])
            if let removed = placement.existing.first,
               let existing = tabs[tab].panes.firstIndex(where: { $0.id == removed }) {
                tabs[tab].panes.remove(at: existing)
                repairSelectionAfterRemoval(
                    removedPaneID: removed,
                    tabIndex: tab,
                    removedIndex: existing
                )
            } else {
                guard !placement.full else { throw PolarStationNativeWorkspaceError.invalidBinding }
                try appendSession(.init(executionTargetID: executionTargetID, tmuxSessionID: tmuxSessionID),
                                  to: tab, paneID: paneID, focusCreated: focusCreated)
            }
        }
        normalizeVisualBindings()
        revision &+= 1
        if revision == 0 { revision = 1 }
        try validateNativeLayout()
    }

    private mutating func appendSession(_ session: SessionRowProjectionV1.Identity, to tab: Int,
                                        paneID: String, focusCreated: Bool) throws {
        guard !paneID.isEmpty, paneLocation(paneID) == nil
        else { throw PolarStationNativeWorkspaceError.invalidBinding }
        let existing = tabs.lazy.flatMap(\.panes).first { $0.runtimeSessionIdentity == session }
        tabs[tab].panes.append(.init(id: paneID, executionTargetID: session.executionTargetID,
            tmuxSessionID: session.tmuxSessionID, source: existing?.source,
            transportStatus: existing?.transportStatus ?? .recovering))
        if selectedTabID == tabs[tab].id { selectedPaneID = paneID }
        if tabs[tab].mode == .focus && (focusCreated || tabs[tab].mainPaneID == nil) {
            tabs[tab].mainPaneID = paneID
        }
    }

    // Selecting a compact File Pane changes the bar without promoting it.
    var inputPaneID: String? {
        if let selectedPaneID, selectedTab?.panes.contains(where: {
            $0.id == selectedPaneID && $0.content?.kind == .fileBrowser
        }) == true { return selectedPaneID }
        return terminalFocusPaneID
    }

    var terminalFocusPaneID: String? {
        guard let tab = tabs.first(where: { $0.id == selectedTabID })
        else { return nil }
        switch tab.mode {
        case .monitor:
            return selectedPane(in: tab)
        case .focus:
            return tab.mainPaneID
        }
    }

    func openReplacementPaneID(_ selection: SessionReplacementSelectionV1) -> String? {
        let key = RuntimeSessionKey(executionTargetID: selection.replacement.executionTargetID,
                                    tmuxSessionID: selection.replacement.tmuxSessionID)
        return selectedTab?.panes.first { $0.runtimeSessionKey == key }?.id
            ?? sessionPaneID(execution: selection.replacement.executionTargetID, session: selection.replacement.tmuxSessionID)
    }

    func sessionPaneID(execution: String, session: String) -> String? {
        let key = RuntimeSessionKey(executionTargetID: execution, tmuxSessionID: session)
        return tabs.lazy.flatMap(\.panes).first { $0.runtimeSessionKey == key }?.id
    }

    func panePlacement(_ sessions: [SessionRowProjectionV1.Identity], in tab: PolarStationNativeTab, reserved: Int = 0, unbound: Int = 0) throws -> PanePlacementDecision {
        try planPanePlacement(panes: tab.panes.map { .init(id: $0.id, session: $0.runtimeSessionIdentity) },
                              sessions: sessions, reserved: reserved, unbound: unbound)
    }

    private struct TerminalPlacement {
        let tabID: String
        let pane: PolarStationNativePane
    }

    /// One group has exactly one compatible placement per Tab. Saved layouts
    /// with legacy duplicates in a single Tab keep their existing bindings.
    private var sharedTerminalPlacements: [[TerminalPlacement]] {
        var bySession: [RuntimeSessionKey: [TerminalPlacement]] = [:]
        for tab in tabs {
            for pane in tab.panes {
                guard let key = pane.runtimeSessionKey else { continue }
                bySession[key, default: []].append(.init(tabID: tab.id, pane: pane))
            }
        }
        return bySession.values.flatMap { placements -> [[TerminalPlacement]] in
            var bySource: [[TerminalPlacement]] = []
            for placement in placements {
                if let group = bySource.firstIndex(where: { $0.first?.pane.source == placement.pane.source }) {
                    bySource[group].append(placement)
                } else {
                    bySource.append([placement])
                }
            }
            return bySource.filter { $0.count > 1 && Set($0.map(\.tabID)).count == $0.count }
        }
    }

    var secondaryTerminalPlacementIDs: Set<String> {
        Set(sharedTerminalPlacements.flatMap { $0.dropFirst().map(\.pane.id) })
    }

    func singleWindowTerminalPresentation(
        residentPaneIDs: Set<String>, selectedTabID: String? = nil, terminalsAvailable: Bool = true
    ) -> Self {
        var presentation = self
        if let selectedTabID, tabs.contains(where: { $0.id == selectedTabID }) {
            if selectedTabID != self.selectedTabID { presentation.selectedPaneID = nil }
            presentation.selectedTabID = selectedTabID
        }
        var hidden = Set(tabs.flatMap(\.panes).filter { $0.hidden == true }.map(\.id))
        // Without a selected backend, terminal views cannot be created yet.
        // Reuse the processless placeholder for empty projections. Content
        // views remain available and no tab membership changes on disk.
        if !terminalsAvailable {
            hidden.formUnion(tabs.flatMap(\.panes).filter { $0.content == nil }.map(\.id))
        }
        for group in sharedTerminalPlacements {
            let placements = group.filter { !hidden.contains($0.pane.id) }
            guard !placements.isEmpty else { continue }
            let owner = placements.first { $0.tabID == presentation.selectedTabID }
                ?? placements.first { residentPaneIDs.contains($0.pane.id) }
                ?? placements[0]
            hidden.formUnion(placements.lazy.map(\.pane.id).filter { $0 != owner.pane.id })
        }
        for index in presentation.tabs.indices {
            var tab = presentation.tabs[index]
            guard tab.panes.contains(where: { hidden.contains($0.id) }) else { continue }
            tab.panes.removeAll { hidden.contains($0.id) }
            tab.visualPaneIDs.removeAll { hidden.contains($0) }
            tab.splitRatios = nil
            if let main = tab.mainPaneID, hidden.contains(main) {
                tab.mainPaneID = tab.visualPaneIDs.first
            }
            presentation.tabs[index] = tab
        }
        return presentation
    }

    private var selectedTab: PolarStationNativeTab? {
        tabs.first(where: { $0.id == selectedTabID })
    }

    private func tabIndex(_ id: String) -> Int? {
        tabs.firstIndex(where: { $0.id == id })
    }

    private func paneLocation(
        _ id: String
    ) -> (tab: Int, pane: Int)? {
        for tab in tabs.indices {
            if let pane = tabs[tab].panes.firstIndex(
                where: { $0.id == id }
            ) {
                return (tab, pane)
            }
        }
        return nil
    }

    private func selectedPane(
        in tab: PolarStationNativeTab
    ) -> String? {
        guard let selectedPaneID,
              tab.panes.contains(where: { $0.id == selectedPaneID })
        else { return nil }
        return selectedPaneID
    }

    private mutating func repairSelectionAfterRemoval(
        removedPaneID: String,
        tabIndex: Int,
        removedIndex: Int
    ) {
        let panes = tabs[tabIndex].panes
        let replacement = panes.isEmpty
            ? nil
            : panes[min(removedIndex, panes.count - 1)].id
        if selectedPaneID == removedPaneID {
            selectedPaneID = replacement
        }
        if tabs[tabIndex].mainPaneID == removedPaneID {
            tabs[tabIndex].mainPaneID = replacement
        }
    }

    private mutating func promoteFocusPane(
        _ paneID: String,
        in tabIndex: Int
    ) throws {
        guard tabs[tabIndex].mode == .focus,
              tabs[tabIndex].panes.contains(where: { $0.id == paneID }),
              let targetSlot = tabs[tabIndex].visualPaneIDs.firstIndex(of: paneID),
              !tabs[tabIndex].visualPaneIDs.isEmpty
        else { throw PolarStationNativeWorkspaceError.invalidFocusMain }
        tabs[tabIndex].visualPaneIDs.swapAt(0, targetSlot)
        tabs[tabIndex].mainPaneID = paneID
    }

    private mutating func normalizeVisualBindings() {
        for index in tabs.indices {
            let canonical = tabs[index].panes.map(\.id)
            // A removal or a move may leave only hidden siblings behind.
            if !canonical.isEmpty && tabs[index].panes.allSatisfy({ $0.hidden == true }) {
                tabs[index].panes[0].hidden = nil
            }
            let visible = tabs[index].panes.filter { $0.hidden != true }.map(\.id)
            if tabs[index].id == selectedTabID, let selectedPaneID, !visible.contains(selectedPaneID) {
                self.selectedPaneID = visible.first
            }
            if let main = tabs[index].mainPaneID, !visible.contains(main) {
                tabs[index].mainPaneID = visible.first
            }
            switch tabs[index].mode {
            case .monitor:
                tabs[index].mainPaneID = nil
                tabs[index].visualPaneIDs = canonical
            case .focus:
                var visual = tabs[index].visualPaneIDs.filter {
                    canonical.contains($0)
                }
                visual.append(contentsOf: canonical.filter { !visual.contains($0) })
                tabs[index].visualPaneIDs = visual
                guard let main = tabs[index].mainPaneID,
                      let mainSlot = visual.firstIndex(of: main),
                      !visual.isEmpty
                else { continue }
                tabs[index].visualPaneIDs.swapAt(0, mainSlot)
            }
        }
    }

    mutating func preserveNativePresentation(
        from previous: PolarStationNativeWorkspace
    ) {
        for index in tabs.indices {
            guard let prior = previous.tabs.first(where: { $0.id == tabs[index].id }),
                  prior.mode == tabs[index].mode,
                  Set(prior.panes.map(\.id)) == Set(tabs[index].panes.map(\.id))
            else { continue }
            tabs[index].visualPaneIDs = prior.visualPaneIDs
            if tabs[index].mode == .focus {
                tabs[index].mainPaneID = prior.mainPaneID
            }
        }
        if previous.selectedTabID == selectedTabID,
           let previousSelection = previous.selectedPaneID,
           selectedTab?.panes.contains(where: { $0.id == previousSelection }) == true
        {
            selectedPaneID = previousSelection
        }
        normalizeVisualBindings()
    }

    var canCycleFocus: Bool {
        guard let selectedTab else { return false }
        return selectedTab.mode == .focus && selectedTab.panes.count > 1
    }

    @discardableResult
    mutating func normalizeSessionPanes() throws -> Bool {
        var removals: [String] = []
        for tab in tabs {
            let selected = tab.id == selectedTabID ? selectedPaneID : nil
            let ordered = [selected, tab.mainPaneID].compactMap { id in
                tab.panes.first { $0.id == id }
            } + tab.panes
            var kept: [PolarStationNativePane] = []
            for pane in ordered {
                guard let key = pane.runtimeSessionKey else { continue }
                if let existing = kept.first(where: { $0.runtimeSessionKey == key && $0.source == pane.source }) {
                    if existing.id != pane.id { removals.append(pane.id) }
                } else {
                    kept.append(pane)
                }
            }
        }
        var seen = Set<String>()
        for id in removals where seen.insert(id).inserted { try apply(.removePane(id)) }
        if !removals.isEmpty { structureFingerprint = structureSnapshot().structureFingerprint }
        return !removals.isEmpty
    }

    func validateNativeLayout() throws {
        guard !id.isEmpty,
              !name.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty,
              (10 ... 32).contains(managedTerminalFontSizePoints),
              !tabs.isEmpty,
              tabs.contains(where: { $0.id == selectedTabID }),
              Set(tabs.map(\.id)).count == tabs.count
        else { throw PolarStationNativeWorkspaceError.invalidStructure }
        let panes = tabs.flatMap(\.panes)
        guard Set(panes.map(\.id)).count == panes.count else { throw PolarStationNativeWorkspaceError.invalidBinding }
        for pane in panes {
            if let content = pane.content {
                guard content.isValid, pane.executionTargetID == nil, pane.tmuxSessionID == nil else { throw PolarStationNativeWorkspaceError.invalidBinding }
            } else {
                guard let target = pane.executionTargetID, !target.isEmpty,
                      let session = pane.tmuxSessionID, !session.isEmpty else { throw PolarStationNativeWorkspaceError.invalidBinding }
            }
        }
        if let selectedPaneID {
            guard selectedTab?.panes.contains(where: { $0.id == selectedPaneID }) == true
            else { throw PolarStationNativeWorkspaceError.invalidBinding }
        }
        for tab in tabs {
            if let ratios=tab.splitRatios {
                guard ratios.count<=8,ratios.allSatisfy({$0.isFinite && $0>0 && $0<1}) else {throw PolarStationNativeWorkspaceError.invalidStructure}
            }
        }
        for tab in tabs where !tab.panes.isEmpty {
            let canonical = tab.panes.map(\.id)
            guard tab.visualPaneIDs.count == canonical.count,
                  Set(tab.visualPaneIDs) == Set(canonical),
                  tab.mode == .monitor || tab.visualPaneIDs.first == tab.mainPaneID
            else { throw PolarStationNativeWorkspaceError.invalidFocusMain }
            _ = try PolarStationNativeLayoutFamily.layout(
                orderedPaneIDs: tab.visualPaneIDs,
                mode: tab.mode,
                mainPaneID: tab.mainPaneID
            )
        }
    }
}

private struct RuntimeSessionKey: Hashable {
    let executionTargetID: String
    let tmuxSessionID: String
}

extension PolarStationNativePane {
    func shouldCloseCodexPane(_ runtime: [PolarTmuxSessionKey: PolarTmuxSessionProjection]) -> Bool {
        guard source == nil, let key = runtimeSessionKey,
              key.tmuxSessionID.hasPrefix("station-session-"),
              let session = runtime[.init(executionTarget: key.executionTargetID, tmuxSessionID: key.tmuxSessionID)],
              session.closeCodexPanes == true else { return false }
        return session.lifecycle == .ended || session.lifecycle == .unavailable
    }

    var runtimeSessionIdentity: SessionRowProjectionV1.Identity? {
        guard let key = runtimeSessionKey else { return nil }
        return .init(executionTargetID: key.executionTargetID, tmuxSessionID: key.tmuxSessionID)
    }

    fileprivate var runtimeSessionKey: RuntimeSessionKey? {
        guard content == nil, let executionTargetID, let tmuxSessionID else { return nil }
        return .init(executionTargetID: executionTargetID, tmuxSessionID: tmuxSessionID)
    }
}

/// The complete native-owned Workspace catalog. Exactly one Workspace is
/// selected, and every Workspace carries its own Tab/Pane/Session mapping.
/// Rust never receives or mirrors this table.
struct PolarStationNativeWorkspaceCatalog: Codable, Equatable, Sendable {
    var revision: UInt64
    var selectedWorkspaceID: String
    var workspaces: [PolarStationNativeWorkspace]
    var archivedWorkspaceIDs: [String]? = nil
    var openWorkspaceIDs: [String]? = nil
    // Native startup routing only; never serialized into the layout document.
    var legacySettingsScopes:[String:Bool]=[:]

    enum CodingKeys: String, CodingKey {
        case revision = "catalog_revision"
        case selectedWorkspaceID = "selected_workspace_id"
        case workspaces
        case archivedWorkspaceIDs = "archived_workspace_ids"
        case openWorkspaceIDs = "open_workspace_ids"
    }

    var selectedWorkspace: PolarStationNativeWorkspace {
        workspaces.first { $0.id == selectedWorkspaceID }!
    }

    func rejectNewSessionDuplicates(comparedTo previous: Self) throws {
        let priorCounts = previous.openSessionCounts()
        for (identity, count) in openSessionCounts()
        where count > 1 && count > priorCounts[identity, default: 0] {
            throw PolarStationNativeWorkspaceError.sessionAlreadyOpen
        }
    }

    var openWorkspaces: [PolarStationNativeWorkspace] {
        let open = Set(openWorkspaceIDs ?? [selectedWorkspaceID])
        let archived = Set(archivedWorkspaceIDs ?? [])
        return workspaces.filter { open.contains($0.id) && !archived.contains($0.id) }
    }

    func sessionTabsOutside(_ workspaceID: String) -> [SessionRowProjectionV1.Identity: String] {
        var tabs: [SessionRowProjectionV1.Identity: String] = [:]
        for workspace in openWorkspaces where workspace.id != workspaceID {
            for tab in workspace.tabs {
                for pane in tab.panes {
                    guard let key = pane.runtimeSessionKey else { continue }
                    let identity = SessionRowProjectionV1.Identity(executionTargetID: key.executionTargetID,
                        tmuxSessionID: key.tmuxSessionID)
                    if tabs[identity] == nil { tabs[identity] = tab.id }
                }
            }
        }
        return tabs
    }

    private struct TabSession: Hashable {
        let workspace: String
        let tab: String
        let session: RuntimeSessionKey
    }

    private func openSessionCounts() -> [TabSession: Int] {
        var counts: [TabSession: Int] = [:]
        for workspace in openWorkspaces {
            for tab in workspace.tabs {
                for pane in tab.panes {
                    guard let identity = pane.runtimeSessionKey else { continue }
                    counts[TabSession(workspace: workspace.id, tab: tab.id, session: identity), default: 0] += 1
                }
            }
        }
        return counts
    }

    mutating func replaceSelected(
        with workspace: PolarStationNativeWorkspace,
        advanceRevision: Bool = true
    ) throws {
        try requireRevisionCapacity(if: advanceRevision)
        guard workspace.id == selectedWorkspaceID,
              let index = workspaces.firstIndex(where: {
                  $0.id == selectedWorkspaceID
              })
        else { throw PolarStationNativeWorkspaceError.invalidStructure }
        workspaces[index] = workspace
        try validate()
        if advanceRevision { revision += 1 }
    }

    mutating func createAndSelect(
        id: String,
        name: String,
        tabID: String,
        managedTerminalFontSizePoints: UInt8,
        advanceRevision: Bool = true
    ) throws {
        try requireRevisionCapacity(if: advanceRevision)
        let trimmed = name.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !id.isEmpty,
              !tabID.isEmpty,
              !trimmed.isEmpty,
              !workspaces.contains(where: { $0.id == id })
        else { throw PolarStationNativeWorkspaceError.invalidStructure }
        var resolvedName = trimmed
        if trimmed == "Workspace" {
            var suffix = 2
            while workspaces.contains(where: { $0.name == resolvedName }) {
                resolvedName = "Workspace \(suffix)"
                suffix += 1
            }
        }
        let workspace = PolarStationNativeWorkspace(
            id: id,
            name: resolvedName,
            revision: 1,
            selectedTabID: tabID,
            selectedPaneID: nil,
            managedTerminalFontSizePoints: managedTerminalFontSizePoints,
            tabs: [.init(
                id: tabID,
                title: "Main",
                mode: .monitor,
                mainPaneID: nil,
                panes: []
            )]
        )
        workspaces.append(workspace)
        selectedWorkspaceID = id
        try validate()
        if advanceRevision { revision += 1 }
    }

    mutating func select(_ workspaceID: String, openingUnboundWindow: Bool = false) throws {
        guard !(archivedWorkspaceIDs ?? []).contains(workspaceID), workspaces.contains(where: { $0.id == workspaceID })
        else { throw PolarStationNativeWorkspaceError.invalidStructure }
        guard workspaceID != selectedWorkspaceID || openingUnboundWindow else { return }
        try requireRevisionCapacity(if: true)
        selectedWorkspaceID = workspaceID
        revision += 1
    }

    func lifecycle(_ action: String, bound: String?, target: String? = nil) throws -> WorkspaceLifecycleDecision {
        try decideWorkspaceLifecycle(action: action, ids: workspaces.map(\.id),
            archived: archivedWorkspaceIDs ?? [], open: openWorkspaceIDs ?? [],
            selected: selectedWorkspaceID, bound: bound, target: target)
    }

    /// One candidate owns both sides; a rejected transfer leaves the receiver unchanged.
    mutating func moveTab(_ tabID: String, from sourceID: String, to targetID: String, replacementTabID: String) throws {
        var next = self
        guard sourceID != targetID,
              !(archivedWorkspaceIDs ?? []).contains(targetID),
              let source = next.workspaces.firstIndex(where: { $0.id == sourceID }),
              let target = next.workspaces.firstIndex(where: { $0.id == targetID }),
              let tab = next.workspaces[source].tabs.first(where: { $0.id == tabID }),
              !next.workspaces[target].tabs.contains(where: { $0.id == tabID }),
              next.revision < UInt64.max, next.workspaces[target].revision < UInt64.max else {
            throw PolarStationNativeWorkspaceError.invalidStructure
        }
        try next.workspaces[source].apply(.deleteTab(tabID: tabID,
            replacementTabID: next.workspaces[source].tabs.count == 1 ? replacementTabID : nil))
        next.workspaces[target].tabs.append(tab)
        next.workspaces[target].selectedTabID = tabID
        next.workspaces[target].selectedPaneID = tab.mainPaneID ?? tab.panes.first?.id
        next.workspaces[target].revision += 1
        for index in [source, target] {
            next.workspaces[index].structureFingerprint = next.workspaces[index].structureSnapshot().structureFingerprint
        }
        next.revision += 1
        try next.validate()
        self = next
    }

    mutating func archive(_ workspaceID: String, management: Bool = false) throws {
        let decision = try lifecycle(management ? "manage_archive" : "archive", bound: management ? nil : workspaceID, target: workspaceID)
        try requireRevisionCapacity(if: true)
        archivedWorkspaceIDs = (archivedWorkspaceIDs ?? []) + [workspaceID]
        openWorkspaceIDs?.removeAll { $0 == workspaceID }
        selectedWorkspaceID = decision.selected
        revision += 1
        try validate()
    }

    mutating func restore(_ workspaceID: String) throws {
        _ = try lifecycle("restore", bound: nil, target: workspaceID)
        try requireRevisionCapacity(if: true)
        archivedWorkspaceIDs?.removeAll { $0 == workspaceID }
        revision += 1
        try validate()
    }

    // Old callers must fail rather than destroy a retained definition.
    mutating func deleteSelected(replacementWorkspaceID: String, replacementTabID: String) throws {
        _ = try lifecycle("delete", bound: selectedWorkspaceID)
    }

    func validate() throws {
        guard revision > 0,
              !workspaces.isEmpty,
              Set(workspaces.map(\.id)).count == workspaces.count,
              workspaces.contains(where: { $0.id == selectedWorkspaceID })
        else { throw PolarStationNativeWorkspaceError.invalidStructure }
        _ = try lifecycle("inspect", bound: nil)
        let open = openWorkspaceIDs ?? []
        guard Set(open).count == open.count, open.allSatisfy({ id in workspaces.contains { $0.id == id } && !(archivedWorkspaceIDs ?? []).contains(id) }) else {
            throw PolarStationNativeWorkspaceError.invalidStructure
        }
        try workspaces.forEach { try $0.validateNativeLayout() }
    }

    private func requireRevisionCapacity(if advancing: Bool) throws {
        if advancing, revision == UInt64.max {
            throw PolarStationNativeWorkspaceError.invalidStructure
        }
    }
}

struct PolarStationNativeWorkspacePersistence {
    private struct VersionEnvelope: Decodable {
        let schemaVersion: UInt32

        enum CodingKeys: String, CodingKey {
            case schemaVersion = "schema_version"
        }
    }

    private struct StartupHints: Decodable {
        struct Scope: Decodable {
            let workspace_id: String
            let remote: Bool
        }
        let legacy_settings: [Scope]?
    }

    static let schemaVersion: UInt32 = 2
    let url: URL
    private let file = StationLayoutFile()

    static func applicationDefault() throws -> Self {
        guard let root = FileManager.default.urls(
            for: .applicationSupportDirectory,
            in: .userDomainMask
        ).first else {
            throw PolarStationNativeWorkspacePersistenceError
                .applicationSupportUnavailable
        }
        let canonicalURL = root.appendingPathComponent("com.polarealm.PolarStation", isDirectory: true)
            .appendingPathComponent("native-layout.json")
        return Self(url: canonicalURL)
    }

    func load() throws -> PolarStationNativeWorkspaceCatalog? {
        guard let data = try file.read(at: url) else { return nil }
        let decoder = JSONDecoder()
        let version = try decoder.decode(VersionEnvelope.self, from: data).schemaVersion
        guard version == 1 || version == Self.schemaVersion else {
            throw PolarStationNativeWorkspacePersistenceError.unsupportedSchema(version)
        }
        var catalog = try decoder.decode(PolarStationNativeWorkspaceCatalog.self, from: data)
        for scope in try decoder.decode(StartupHints.self, from: data).legacy_settings ?? [] {
            catalog.legacySettingsScopes[scope.workspace_id] = scope.remote
        }
        try catalog.validate()
        return catalog
    }

    // A receipt contains only the changed Workspaces. It is never decoded as
    // a complete on-disk catalog or run through cold-start migration.
    func edit(_ request: Data) throws -> PolarStationNativeWorkspaceCatalog {
        let response = try file.edit(request, at: url)
        do {
            return try JSONDecoder().decode(PolarStationNativeWorkspaceCatalog.self, from: response)
        } catch {
            throw PolarStationNativeWorkspacePersistenceError.readBackMismatch
        }
    }


}

enum PolarStationNativeWorkspacePersistenceError: LocalizedError, Equatable {
    case applicationSupportUnavailable
    case readBackMismatch
    case unsupportedSchema(UInt32)

    var errorDescription: String? {
        switch self {
        case .readBackMismatch:
            return "The saved workspace layout did not match the requested change. Polar Station kept the current window layout."
        case .applicationSupportUnavailable:
            return "Polar Station could not locate the Application Support folder for the workspace layout."
        case .unsupportedSchema(let version):
            return "Polar Station cannot read workspace layout version \(version)."
        }
    }
}

enum PolarStationNativeWorkspaceMutation: Equatable {
    case replaceLostSession(SessionReplacementSelectionV1)
    case renameWorkspace(String)
    case setManagedTerminalFontSize(UInt8)
    case addTab(id: String, title: String)
    case selectTab(String)
    case renameTab(id: String, title: String)
    case deleteTab(tabID: String, replacementTabID: String?)
    case reorderTab(tabID: String, toIndex: Int)
    case tabGroup(NativeTabGroupOperation, tabID: String?, placement: NativeTabGroupPlacement? = nil)
    case setPaneHidden(tabID: String, paneID: String, hidden: Bool)
    case reorderPane(tabID: String, paneID: String, toIndex: Int)
    case movePane(
        paneID: String,
        fromTabID: String,
        toTabID: String,
        toIndex: Int
    )
    case toggleMode(String)
    case selectPane(String)
    case activatePane(String)
    case cycleFocus(PolarTmuxFocusCycleDirection)
    case removePane(String)
    case openContent(tabID: String, paneID: String, content: StationPaneContentV1)
    case openDiagnostics(tabID: String, paneID: String, content: StationPaneContentV1)
    case replaceContent(paneID: String, content: StationPaneContentV1)
    case addSessions(tabID: String, sessions: [SessionRowProjectionV1.Identity])
    case toggleSessionAssignment(
        tabID: String,
        executionTargetID: String,
        tmuxSessionID: String,
        paneID: String,
        focusCreated: Bool = false
    )
}

extension ControlCenterIntentOperationV1 {
    var requiresNativeWorkspaceMutation: Bool {
        nativeWorkspaceArgumentBytes != nil
    }

    // Queue entries already include the enum's fixed storage. Count its variable
    // arguments here, including local operations forbidden on the Host wire.
    var nativeWorkspaceArgumentBytes: Int? {
        switch self {
        case let .invokeConfirmedAction(actionID, confirmationID)
            where ["workspace.restore", "workspace.archive", "workspace.unarchive"].contains(actionID):
            return actionID.utf8.count + confirmationID.utf8.count
        case .setManagedTerminalFontSize:
            return 0
        case let .createWorkspace(value), let .selectWorkspace(value),
             let .renameWorkspace(value), let .deleteWorkspace(value),
             let .selectTab(value), let .reorderTab(value, _), let .toggleDisplayMode(value),
             let .selectPane(value), let .activatePane(value), let .removePane(value):
            return value.utf8.count
        case let .addTab(title, tabID):
            return title.utf8.count + (tabID?.utf8.count ?? 0)
        case let .renameTab(tabID, value), let .reorderPane(tabID, value, _),
             let .setPaneHidden(tabID, value, _):
            return tabID.utf8.count + value.utf8.count
        case let .deleteTab(tabID, confirmationID, replacement):
            return tabID.utf8.count + confirmationID.utf8.count + (replacement?.utf8.count ?? 0)
        case let .nativeTabGroup(_, tabID, placement):
            return (tabID?.utf8.count ?? 0) + (placement?.neighbor.utf8.count ?? 0)
        case let .movePane(paneID, from, to, _):
            return paneID.utf8.count + from.utf8.count + to.utf8.count
        case let .toggleSessionAssignment(identity, tabID, paneID):
            let session = identity.executionTargetID.utf8.count + identity.tmuxSessionID.utf8.count
            return session + (tabID?.utf8.count ?? 0) + (paneID?.utf8.count ?? 0)
        case let .addSessionAssignments(tabID, sessions):
            return sessions.reduce(tabID.utf8.count) { bytes, identity in
                bytes + MemoryLayout<SessionRowProjectionV1.Identity>.stride
                    + identity.executionTargetID.utf8.count + identity.tmuxSessionID.utf8.count
            }
        default:
            return nil
        }
    }
}

extension PolarStationNativeWorkspace {
    func mutation(
        for operation: ControlCenterIntentOperationV1
    ) throws -> PolarStationNativeWorkspaceMutation? {
        switch operation {
        case let .useExistingSession(selection):
            return .replaceLostSession(selection)
        case let .renameWorkspace(name):
            return .renameWorkspace(name)
        case let .setManagedTerminalFontSize(points):
            guard let points = UInt8(exactly: points),
                  (10 ... 32).contains(points)
            else { throw PolarStationNativeWorkspaceError.invalidStructure }
            return .setManagedTerminalFontSize(points)
        case let .addTab(title, tabID):
            guard let tabID
            else { throw PolarStationNativeWorkspaceError.missingNativeID }
            return .addTab(id: tabID, title: title)
        case let .selectTab(tabID):
            return .selectTab(tabID)
        case let .renameTab(tabID, title):
            return .renameTab(id: tabID, title: title)
        case let .deleteTab(tabID, _, replacementTabID):
            return .deleteTab(
                tabID: tabID,
                replacementTabID: replacementTabID
            )
        case let .setPaneHidden(tabID, paneID, hidden):
            return .setPaneHidden(tabID: tabID, paneID: paneID, hidden: hidden)
        case let .nativeTabGroup(operation, tabID, placement):
            return .tabGroup(operation, tabID: tabID, placement: placement)
        case let .reorderTab(tabID, toIndex):
            return .reorderTab(tabID: tabID, toIndex: toIndex)
        case let .reorderPane(tabID, paneID, toIndex):
            return .reorderPane(
                tabID: tabID,
                paneID: paneID,
                toIndex: toIndex
            )
        case let .movePane(
            paneID,
            fromTabID,
            toTabID,
            toIndex
        ):
            return .movePane(
                paneID: paneID,
                fromTabID: fromTabID,
                toTabID: toTabID,
                toIndex: toIndex
            )
        case let .toggleDisplayMode(tabID):
            return .toggleMode(tabID)
        case let .addSessionAssignments(tabID, sessions):
            return .addSessions(tabID: tabID, sessions: sessions)
        case let .toggleSessionAssignment(identity, tabID, paneID):
            guard let tabID, !tabID.isEmpty, let paneID
            else { throw PolarStationNativeWorkspaceError.missingNativeID }
            return .toggleSessionAssignment(
                tabID: tabID,
                executionTargetID: identity.executionTargetID,
                tmuxSessionID: identity.tmuxSessionID,
                paneID: paneID
            )
        case let .selectPane(paneID):
            return .selectPane(paneID)
        case let .activatePane(paneID):
            return .activatePane(paneID)
        case let .removePane(paneID):
            return .removePane(paneID)
        case let .invokeProjectedAction(actionID)
            where actionID == "workspace.mode.toggle":
            return .toggleMode(selectedTabID)
        default:
            return nil
        }
    }
}

enum PolarStationNativeWorkspaceError: Error, Equatable, LocalizedError {
    case workspaceChanged
    case columbusTabFull
    case sessionDestinationUnavailable
    case sessionDestinationFull
    var errorDescription: String? {
        switch self {
        case .columbusTabFull: "This Tab is full. Free a Pane or choose another Tab."
        case .workspaceChanged: "The selected Workspace changed. Choose the Session again."
        case .sessionDestinationUnavailable: "The Tab that opened Add Session is unavailable."
        case .sessionDestinationFull: "The original Tab has insufficient room for the selected Sessions."
        case .sessionAlreadyOpen: "This Session is already open in this Tab."
        default: nil
        }
    }
    case sessionAlreadyOpen
    case invalidStructure
    case invalidBinding
    case invalidFocusMain
    case missingNativeID
}

struct NativeWorkspaceOperationLog {
    // Admission metadata only. Operation messages never include the payload.
    var payloadBytes = 0
    let operation: String
    let workspaceID: String?
    var tabID: String? = nil
    var paneID: String? = nil
    var fromTabID: String? = nil

    init(operation: String, workspaceID: String?, tabID: String? = nil, paneID: String? = nil) {
        self.operation = operation
        self.workspaceID = workspaceID
        self.tabID = tabID
        self.paneID = paneID
    }

    init(intent: ControlCenterIntentOperationV1, workspaceID: String?) {
        // Project only identifiers and the operation tag from the existing wire type.
        let fields = (try? JSONEncoder().encode(intent))
            .flatMap { try? JSONDecoder().decode(IntentFields.self, from: $0) }
        self.init(operation: fields?.type ?? "workspace_intent", workspaceID: fields?.workspace_id ?? workspaceID,
                  tabID: fields?.tab_id ?? fields?.to_tab_id, paneID: fields?.pane_id)
        fromTabID = fields?.from_tab_id
    }

    func message(code: String) -> String {
        let ids = [("workspace", workspaceID), ("tab", tabID), ("pane", paneID), ("from_tab", fromTabID)]
            .compactMap { key, value in value.map { "\(key)=\(String(reflecting: $0))" } }
        return (["Polar Station Workspace operation failed", "operation=\(operation)", "code=\(code)"] + ids)
            .joined(separator: " ")
    }

    private struct IntentFields: Decodable {
        let type: String
        let workspace_id: String?
        let tab_id: String?
        let pane_id: String?
        let from_tab_id: String?
        let to_tab_id: String?
    }
}

private enum PolarStationStructureFingerprint {
    static func compute(
        _ structure: WorkspaceStructureSnapshotV1
    ) -> String {
        var bytes = [UInt8]()
        append("polar-station-workspace-structure-v1", to: &bytes)
        append(structure.workspaceID, to: &bytes)
        append(structure.workspaceName, to: &bytes)
        append(structure.selectedTabID, to: &bytes)
        append(structure.selectedPaneID, to: &bytes)
        append(UInt64(structure.tabs.count), to: &bytes)
        for tab in structure.tabs {
            append(tab.id, to: &bytes)
            append(tab.title, to: &bytes)
            append(tab.displayMode == .focus ? "focus" : "monitor", to: &bytes)
            append(tab.mainPaneID, to: &bytes)
            append(tab.canonicalPaneIDs, to: &bytes)
            append(tab.visualPaneIDs, to: &bytes)
            append(UInt64(tab.panes.count), to: &bytes)
            for pane in tab.panes {
                append(pane.id, to: &bytes)
                if let content = pane.content {
                    for component in content.fingerprintComponents { append(component, to: &bytes) }
                } else {
                    append(pane.executionTargetID ?? "", to: &bytes)
                    append(pane.tmuxSessionID ?? "", to: &bytes)
                }
            }
        }
        return SHA256.hash(data: Data(bytes))
            .map { String(format: "%02x", $0) }
            .joined()
    }

    private static func append(_ value: UInt64, to bytes: inout [UInt8]) {
        withUnsafeBytes(of: value.bigEndian) {
            bytes.append(contentsOf: $0)
        }
    }

    private static func append(_ value: String, to bytes: inout [UInt8]) {
        let encoded = Array(value.utf8)
        append(UInt64(encoded.count), to: &bytes)
        bytes.append(contentsOf: encoded)
    }

    private static func append(_ value: String?, to bytes: inout [UInt8]) {
        guard let value else {
            bytes.append(0)
            return
        }
        bytes.append(1)
        append(value, to: &bytes)
    }

    private static func append(_ values: [String], to bytes: inout [UInt8]) {
        append(UInt64(values.count), to: &bytes)
        for value in values {
            append(value, to: &bytes)
        }
    }
}
