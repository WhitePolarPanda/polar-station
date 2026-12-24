import CoreTransferable
import PolarTmuxHostClient
import SwiftUI
import UniformTypeIdentifiers

extension StationPaneChoice {
    @MainActor private static var images: [String: NSImage] = [:]
    @MainActor public var image: NSImage? {
        if let image = Self.images[iconPath] { return image }
        let svg = """
        <svg xmlns="http://www.w3.org/2000/svg" width="18" height="18" viewBox="0 0 20 20">
        <path d="\(iconPath)" fill="none" stroke="black" stroke-width="1.7" stroke-linecap="round" stroke-linejoin="round"/>
        </svg>
        """
        guard let image = NSImage(data: Data(svg.utf8)) else { return nil }
        image.isTemplate = true
        Self.images[iconPath] = image
        return image
    }
}

public struct WorkspaceTabDragPayload: Codable, Hashable {
    let workspaceID: String
    let tabID: String
    let mapID: UUID

}

public struct PaneTabMoveDragPayload:
    Codable,
    Hashable,
    Sendable,
    Transferable
{
    public let sourceTabID: String
    public let paneID: String
    let mapID: UUID?

    public init(sourceTabID: String, paneID: String, mapID: UUID? = nil) {
        self.sourceTabID = sourceTabID
        self.paneID = paneID
        self.mapID = mapID
    }

    public static var transferRepresentation: some TransferRepresentation {
        CodableRepresentation(contentType: .polarStationPaneMove)
    }
}

extension UTType {
    static let polarStationTabMove = UTType(exportedAs: "com.polarealm.polar-station.tab-move", conformingTo: .json)
    static let polarStationPaneMove = UTType(
        exportedAs: "com.polarealm.polar-station.pane-move", conformingTo: .json
    )
}

public struct TabPanePlacement: Equatable, Sendable {
    public let column: Int
    public let row: Int
    public let columnSpan: Int
    public let rowSpan: Int

    public init(
        column: Int,
        row: Int,
        columnSpan: Int,
        rowSpan: Int
    ) {
        self.column = column
        self.row = row
        self.columnSpan = columnSpan
        self.rowSpan = rowSpan
    }
}

/// Local native presentation facts supplied by the macOS executor. This is
/// deliberately separate from the Rust projection: it contains only the
/// visual order needed to make the Layout Map match Ghostty.
public struct NativePaneLayoutView: Equatable, Sendable {
    public let paneID: String
    public let executionTargetID: String?
    public let tmuxSessionID: String?
    public let content: StationPaneContentV1?
    public let hidden: Bool
    public let originalAgentID: String?
    public let placement: TabPanePlacement

    public init(
        paneID: String,
        executionTargetID: String?,
        tmuxSessionID: String?,
        content: StationPaneContentV1? = nil,
        originalAgentID: String? = nil,
        hidden: Bool = false,
        placement: TabPanePlacement
    ) {
        self.paneID = paneID
        self.executionTargetID = executionTargetID
        self.tmuxSessionID = tmuxSessionID
        self.content = content
        self.hidden = hidden
        self.originalAgentID = originalAgentID
        self.placement = placement
    }
}

public struct NativeTabLayoutView: Equatable, Sendable {
    public let tabID: String
    public let title: String
    public let displayMode: WorkspaceDisplayModeV1
    public let visualPaneIDs: [String]
    public let mainPaneID: String?
    public let panes: [NativePaneLayoutView]
    public let folded: Bool

    public init(
        tabID: String,
        title: String,
        displayMode: WorkspaceDisplayModeV1,
        visualPaneIDs: [String],
        mainPaneID: String?,
        panes: [NativePaneLayoutView],
        folded: Bool = false
    ) {
        self.tabID = tabID
        self.title = title
        self.displayMode = displayMode
        self.visualPaneIDs = visualPaneIDs
        self.mainPaneID = mainPaneID
        self.panes = panes
        self.folded = folded
    }

    // visualPaneIDs only describes the tiles that Ghostty lays out.
    // Restore controls need the saved placements, in their original order.
    func hiddenChoices(in rows: [String: StationPaneChoice]?) -> [StationPaneChoice] {
        guard let rows else { return [] }
        return panes.compactMap { $0.hidden ? rows[$0.paneID] : nil }
    }
}

public struct NativeWorkspaceChoiceView: Equatable, Sendable {
    public let workspaceID: String
    public let name: String
    public let selected: Bool
    public let archived: Bool

    public init(workspaceID: String, name: String, selected: Bool, archived: Bool = false) {
        self.workspaceID = workspaceID
        self.name = name
        self.selected = selected
        self.archived = archived
    }
}

public struct NativeSessionLocation: Equatable, Sendable {
    public let workspaceName: String
    public let tabTitle: String
    public let tabNumber: Int?
    public let paneID: String

    public init(workspaceName: String, tabTitle: String, tabNumber: Int?, paneID: String) {
        self.workspaceName = workspaceName
        self.tabTitle = tabTitle
        self.tabNumber = tabNumber
        self.paneID = paneID
    }
}

public struct NativeWorkspaceLayoutView: Equatable, Sendable {
    public let workspaceID: String
    public let workspaceName: String
    public let managedTerminalFontSizePoints: Int
    public let selectedTabID: String
    public let selectedPaneID: String?
    public let workspaceChoices: [NativeWorkspaceChoiceView]
    public let otherOpenSessionLocations: [SessionRowProjectionV1.Identity: [NativeSessionLocation]]
    public let otherOpenSessionTabs: [SessionRowProjectionV1.Identity: String]
    public let tabs: [NativeTabLayoutView]
    public let foldedTabsExpanded: Bool
    fileprivate let tabIndices: [String: Int]
    public let tabNumbers: [String: Int]

    public var showsFoldedTabs: Bool {
        foldedTabsExpanded
    }

    public init(
        workspaceID: String,
        workspaceName: String,
        managedTerminalFontSizePoints: Int,
        selectedTabID: String,
        selectedPaneID: String?,
        workspaceChoices: [NativeWorkspaceChoiceView] = [],
        otherOpenSessionTabs: [SessionRowProjectionV1.Identity: String] = [:],
        otherOpenSessionLocations: [SessionRowProjectionV1.Identity: [NativeSessionLocation]] = [:],
        tabs: [NativeTabLayoutView],
        foldedTabsExpanded: Bool = false
    ) {
        self.workspaceID = workspaceID
        self.workspaceName = workspaceName
        self.managedTerminalFontSizePoints =
            managedTerminalFontSizePoints
        self.selectedTabID = selectedTabID
        self.selectedPaneID = selectedPaneID
        self.workspaceChoices = workspaceChoices
        self.otherOpenSessionTabs = otherOpenSessionTabs
        self.otherOpenSessionLocations = otherOpenSessionLocations
        self.tabs = tabs
        self.tabIndices = Dictionary(uniqueKeysWithValues: tabs.indices.map { (tabs[$0].tabID, $0) })
        self.foldedTabsExpanded = foldedTabsExpanded
        let numbers = nativeTabNumbers(folded: tabs.map(\.folded),
            expanded: foldedTabsExpanded, selected: tabs.firstIndex { $0.tabID == selectedTabID })
        self.tabNumbers = Dictionary(uniqueKeysWithValues: zip(tabs, numbers).compactMap { tab, number in
            number.map { (tab.tabID, $0) }
        })
    }

    public func tab(_ tabID: String) -> NativeTabLayoutView? {
        tabIndices[tabID].map { tabs[$0] }
    }
}

/// One consumer per mounted map. Cached tabs contain presentation values only.
public final class WorkspaceMapRows {
    let reader = StationWorkspaceRows()
    var layout: NativeWorkspaceLayoutView?
    var bindings = [(String, [StationPaneChoice.Binding])]()
    var projected = [String: WorkspaceTabProjectionV1]()
    public init() {}
    public func close() {
        reader.close()
        layout = nil
        bindings = []
        projected = [:]
    }
    func choices(_ native: NativeWorkspaceLayoutView?, source: StationWorkspaceSource?)
        -> [String: [String: StationPaneChoice]] {
        if layout != native {
            let previous = layout
            layout = native
            if let native, let previous, native.workspaceID == previous.workspaceID {
                // A fold, rename or focus change does not invalidate sibling cards.
                let selectedPaneChanged = previous.selectedPaneID != native.selectedPaneID
                projected = projected.filter { id, _ in
                    guard let tab = native.tab(id), previous.tab(id) == tab else { return false }
                    if tab.folded && previous.showsFoldedTabs != native.showsFoldedTabs { return false }
                    if (previous.selectedTabID == id) != (native.selectedTabID == id) { return false }
                    if selectedPaneChanged && tab.panes.contains(where: {
                        $0.paneID == previous.selectedPaneID || $0.paneID == native.selectedPaneID
                    }) { return false }
                    return true
                }
            } else {
                projected.removeAll()
            }
            if previous?.tabs != native?.tabs || previous?.tabNumbers != native?.tabNumbers {
                bindings = (native?.tabs ?? []).compactMap { tab in
                    guard !tab.folded || native?.tabNumbers[tab.tabID] != nil else { return nil }
                    return (tab.tabID, tab.panes.map {
                        StationPaneChoice.Binding(id: $0.paneID, target: $0.executionTargetID,
                            session: $0.tmuxSessionID, thread: $0.originalAgentID, content: $0.content, hidden: $0.hidden)
                    })
                }
            }
        }
        let result = reader.read(bindings, source: source)
        for id in reader.changed { projected[id] = nil }
        return result
    }
}

public enum NativeWorkspaceLayoutProjection {
    public static func tabs(
        nativeView: NativeWorkspaceLayoutView?,
        choices: [String: [String: StationPaneChoice]] = [:],
        liveRuntime: [PolarTmuxSessionKey: PolarTmuxSessionProjection] = [:],
        cache: WorkspaceMapRows? = nil
    ) -> [WorkspaceTabProjectionV1] {
        guard let nativeView else { return [] }
        return nativeView.tabs.map { nativeTab in
            if liveRuntime.isEmpty, let existing = cache?.projected[nativeTab.tabID] { return existing }
            let visible = !nativeTab.folded || nativeView.tabNumbers[nativeTab.tabID] != nil
            let panesByID = Dictionary(
                uniqueKeysWithValues: (visible ? nativeTab.panes : []).map {
                    ($0.paneID, $0)
                }
            )
            let panes: [WorkspacePaneProjectionV1] =
                nativeTab.visualPaneIDs.compactMap { paneID in
                    guard let nativePane = panesByID[paneID]
                    else { return nil }
                    if let content = nativePane.content {
                        return WorkspacePaneProjectionV1(id: nativePane.paneID,
                            executionTargetID: nil, tmuxSessionID: nil, content: content,
                            targetLabel: content.kind == .ideaTree ? "Local" : content.targetID,
                            sessionName: content.kind == .ideaTree ? "Idea Tree" : content.thread,
                            transportStatus: .offline, selected: nativeView.selectedPaneID == nativePane.paneID)
                    }
                    guard let target = nativePane.executionTargetID, let session = nativePane.tmuxSessionID else { return nil }
                    let row = choices[nativeTab.tabID]?[paneID]
                    let pane = WorkspacePaneProjectionV1(
                        id: nativePane.paneID, executionTargetID: target, tmuxSessionID: session,
                        targetLabel: row?.host ?? target,
                        targetKind: row?.remote == true ? .ssh : .local,
                        sessionName: row?.sessionName ?? session,
                        transportStatus: row?.status ?? .recovering,
                        selected: nativeView.selectedPaneID == nativePane.paneID,
                        attention: SessionAttentionProjectionV1(executionTargetID: target, tmuxSessionID: session)
                    )
                    return applyingRuntime(to: pane, from: liveRuntime)
                }
            let result = WorkspaceTabProjectionV1(
                id: nativeTab.tabID,
                title: nativeTab.title,
                selected: nativeView.selectedTabID == nativeTab.tabID,
                displayMode: nativeTab.displayMode,
                focusedPaneID: nativeTab.mainPaneID,
                renameAction: nativeRenameAction,
                deleteAction: nativeDeleteAction(tabID: nativeTab.tabID),
                panes: panes
            )
            if liveRuntime.isEmpty { cache?.projected[nativeTab.tabID] = result }
            return result
        }
    }

    // The MainActor can publish a Session update after the Rust reader has already
    // drained its change. Never store this overlay in the structural tab cache.
    static func applyingRuntime(
        to pane: WorkspacePaneProjectionV1,
        from sessions: [PolarTmuxSessionKey: PolarTmuxSessionProjection]
    ) -> WorkspacePaneProjectionV1 {
        guard !sessions.isEmpty, let target = pane.executionTargetID, let session = pane.tmuxSessionID,
              let runtime = sessions[.init(executionTarget: target, tmuxSessionID: session)] else { return pane }
        return WorkspacePaneProjectionV1(
            id: pane.id, executionTargetID: target, tmuxSessionID: session, targetLabel: pane.targetLabel,
            targetKind: pane.targetKind, sessionName: runtime.displayName,
            transportStatus: transportStatus(runtime.lifecycle),
            sessionPresence: runtime.lifecycle == .ended ? .ended : runtime.lifecycle == .ready ? .present : .unknown,
            selected: pane.selected, attention: runtime.attention ?? pane.attention
        )
    }

    public static func transportStatus(
        _ lifecycle: PolarTmuxSessionLifecycle
    ) -> SessionRowProjectionV1.TransportStatus {
        switch lifecycle {
        case .ready: .online
        case .connecting, .recovering, .ending: .recovering
        case .unavailable, .ended: .offline
        }
    }

    private static let nativeRenameAction = ActionProjectionV1(
        id: "workspace.tab.rename",
        label: "Rename Tab",
        role: .secondary,
        enabled: true,
        selected: false,
        disabledReason: nil,
        confirmation: nil,
        accessibilityLabel: "Rename Tab"
    )

    private static func nativeDeleteAction(
        tabID: String
    ) -> ActionProjectionV1 {
        ActionProjectionV1(
            id: "workspace.tab.delete",
            label: "Delete Tab",
            role: .destructive,
            enabled: true,
            selected: false,
            disabledReason: nil,
            confirmation: ConfirmationProjectionV1(
                id: "native-delete-tab:\(tabID)",
                title: "Delete Tab?",
                message: "The tmux Sessions remain available.",
                confirmLabel: "Delete Tab",
                destructive: true
            ),
            accessibilityLabel: "Delete Tab"
        )
    }
}

public enum TabCardLayoutPolicy {
    public static let headerMinimumHeight: CGFloat = 44
    public static let focusRowHeight: CGFloat = 48
    public static let monitorRowHeight: CGFloat = 56
    public static let focusMinimumBodyHeight: CGFloat = 200
    public static let monitorMinimumBodyHeight: CGFloat = 170
    public static let minimumPaneWidth: CGFloat = 96
    public static let gridGap: CGFloat = 7
    /// The body receives the 390-point Map width after the ScrollView and card
    /// keep their fixed horizontal insets: 390 - 24 - 22 = 344.
    public static let referenceBodyWidth: CGFloat = 344

    public static func bodyScale(availableBodyWidth: CGFloat) -> CGFloat {
        min(1, max(1, availableBodyWidth) / referenceBodyWidth)
    }

    public static func scaledBodyHeight(
        displayMode: WorkspaceDisplayModeV1,
        rowSpan: Int,
        availableBodyWidth: CGFloat
    ) -> CGFloat {
        bodyHeight(displayMode: displayMode, rowSpan: rowSpan)
            * bodyScale(availableBodyWidth: availableBodyWidth)
    }

    public static func scaledGridGap(
        availableBodyWidth: CGFloat
    ) -> CGFloat {
        gridGap * bodyScale(availableBodyWidth: availableBodyWidth)
    }

    public static func maximumReadableColumns(
        availableWidth: CGFloat
    ) -> Int {
        max(
            1,
            Int(
                floor(
                    (max(1, availableWidth) + gridGap)
                        / (minimumPaneWidth + gridGap)
                )
            )
        )
    }

    public static func bodyHeight(
        displayMode: WorkspaceDisplayModeV1,
        rowSpan: Int
    ) -> CGFloat {
        let rows = CGFloat(max(1, rowSpan))
        switch displayMode {
        case .focus:
            return max(
                focusMinimumBodyHeight,
                rows * focusRowHeight
            )
        case .monitor:
            return max(
                monitorMinimumBodyHeight,
                rows * monitorRowHeight
            )
        }
    }

    public static func placements(
        for tab: WorkspaceTabProjectionV1
    ) -> [String: TabPanePlacement] {
        placements(for: tab, nativeView: nil)
    }

    public static func placements(
        for tab: WorkspaceTabProjectionV1,
        nativeView: NativeTabLayoutView?
    ) -> [String: TabPanePlacement] {
        guard !tab.panes.isEmpty else { return [:] }
        if let nativeView {
            let paneIDs = Set(tab.panes.map(\.id))
            let visible = nativeView.panes.filter { !$0.hidden }
            let nativeIDs = Set(visible.map(\.paneID))
            if paneIDs == nativeIDs,
               visible.count == tab.panes.count
            {
                return Dictionary(
                    uniqueKeysWithValues: visible.map {
                        ($0.paneID, $0.placement)
                    }
                )
            }
        }
        let displayMode = nativeView?.displayMode ?? tab.displayMode
        let populations = populations(
            paneCount: tab.panes.count,
            displayMode: displayMode
        )
        let panesByID = Dictionary(
            uniqueKeysWithValues: tab.panes.map { ($0.id, $0) }
        )
        let projectedVisualIDs: [String]
        if displayMode == .focus,
           let main = tab.panes.first(where: {
               $0.id == tab.focusedPaneID
           })
        {
            projectedVisualIDs = [main.id]
                + tab.panes.map(\.id).filter { $0 != main.id }
        } else {
            projectedVisualIDs = tab.panes.map(\.id)
        }
        let candidateVisualIDs = nativeView?.visualPaneIDs ?? projectedVisualIDs
        let visualIDs = candidateVisualIDs.count == tab.panes.count
            && Set(candidateVisualIDs) == Set(tab.panes.map(\.id))
            ? candidateVisualIDs
            : projectedVisualIDs
        let visualPanes = visualIDs.compactMap { panesByID[$0] }
        guard visualPanes.count == tab.panes.count else { return [:] }
        let columnWeights: [Int]
        switch displayMode {
        case .monitor:
            columnWeights = Array(repeating: 1, count: populations.count)
        case .focus where tab.panes.count <= 3:
            columnWeights = tab.panes.count == 1 ? [1] : [4, 1]
        case .focus:
            columnWeights = [3, 1, 1]
        }
        let rowUnits = populations.reduce(1, leastCommonMultiple)
        var result: [String: TabPanePlacement] = [:]
        var paneIndex = 0
        var columnOrigin = 0
        for (column, population) in populations.enumerated() {
            let rowSpan = rowUnits / population
            for row in 0 ..< population {
                let pane = visualPanes[paneIndex]
                result[pane.id] = .init(
                    column: columnOrigin,
                    row: row * rowSpan,
                    columnSpan: columnWeights[column],
                    rowSpan: rowSpan
                )
                paneIndex += 1
            }
            columnOrigin += columnWeights[column]
        }
        return result
    }

    private static func populations(
        paneCount: Int,
        displayMode: WorkspaceDisplayModeV1
    ) -> [Int] {
        let monitor = [
            [1], [1, 1], [1, 2], [1, 2, 1], [1, 2, 2],
            [2, 2, 2], [2, 3, 2], [2, 3, 3], [3, 3, 3],
        ]
        let focus = [
            [1], [1, 1], [1, 2], [1, 2, 1], [1, 2, 2],
            [1, 2, 3], [1, 3, 3], [1, 3, 4], [1, 4, 4],
        ]
        switch displayMode {
        case .monitor:
            return monitor[paneCount - 1]
        case .focus:
            return focus[paneCount - 1]
        }
    }

    private static func leastCommonMultiple(
        _ left: Int,
        _ right: Int
    ) -> Int {
        left / greatestCommonDivisor(left, right) * right
    }

    private static func greatestCommonDivisor(
        _ leftValue: Int,
        _ rightValue: Int
    ) -> Int {
        var left = leftValue
        var right = rightValue
        while right != 0 {
            (left, right) = (right, left % right)
        }
        return max(1, left)
    }
}

// The workspace is bounded. Keep the same card hosts as the viewport moves
// and as a window crosses a column breakpoint.
private struct WorkspaceMapGrid: Layout {
    let columns: Int
    private let gap: CGFloat = 12

    private func arrange(width: CGFloat, views: Subviews, origin: CGPoint?) -> CGFloat {
        let cell = max(0, (width - gap * CGFloat(columns - 1)) / CGFloat(columns))
        let proposal = ProposedViewSize(width: cell, height: nil)
        var y: CGFloat = 0
        for start in stride(from: 0, to: views.count, by: columns) {
            if start > 0 { y += gap }
            var height: CGFloat = 0
            for i in start..<min(start + columns, views.count) {
                if let origin {
                    views[i].place(at: CGPoint(x: origin.x + CGFloat(i - start) * (cell + gap),
                                               y: origin.y + y), anchor: .topLeading, proposal: proposal)
                }
                height = max(height, views[i].sizeThatFits(proposal).height)
            }
            y += height
        }
        return y
    }

    func sizeThatFits(proposal: ProposedViewSize, subviews: Subviews, cache: inout ()) -> CGSize {
        let width = proposal.width.flatMap { $0.isFinite ? $0 : nil } ?? 320
        return CGSize(width: width, height: arrange(width: width, views: subviews, origin: nil))
    }

    func placeSubviews(in bounds: CGRect, proposal: ProposedViewSize, subviews: Subviews, cache: inout ()) {
        _ = arrange(width: bounds.width, views: subviews, origin: bounds.origin)
    }
}

// Scroll offsets and card frames are inputs to explicit fold actions only.
// Publishing them to SwiftUI invalidated the entire map during scrolling.
private final class MapGeometry {
    var rows: Range<CGFloat> = 0..<0
    var frames: [String: CGRect] = [:]
}

private struct TabActionsButton: NSViewRepresentable {
    let rename: () -> Void
    let deleteTitle: String?
    let canDelete: Bool
    let delete: () -> Void

    final class Button: NSButton {
        var actions: TabActionsButton?
        @objc func openMenu() {
            guard let actions else { return }
            let menu = NSMenu()
            menu.autoenablesItems = false
            menu.addItem(withTitle: "Rename…", action: #selector(renameTab), keyEquivalent: "").target = self
            if let title = actions.deleteTitle {
                let item = menu.addItem(withTitle: title, action: #selector(deleteTab), keyEquivalent: "")
                item.target = self
                item.isEnabled = actions.canDelete
            }
            menu.popUp(positioning: nil, at: NSPoint(x: 0, y: bounds.maxY), in: self)
        }
        @objc func renameTab() { actions?.rename() }
        @objc func deleteTab() { actions?.delete() }
    }

    func makeNSView(context: Context) -> Button {
        let button = Button(frame: .zero)
        button.isBordered = false
        button.title = ""
        button.image = NSImage(systemSymbolName: "ellipsis", accessibilityDescription: "Tab actions")
        button.setAccessibilityLabel("Tab actions")
        button.toolTip = "Tab actions"
        button.target = button
        button.action = #selector(Button.openMenu)
        return button
    }

    func updateNSView(_ button: Button, context: Context) {
        button.actions = self
        button.isEnabled = context.environment.isEnabled
    }
}

public struct WorkspaceMapView: View {
    public let controlRevision: UInt64
    public let nativeView: NativeWorkspaceLayoutView?
    public let emitIntent: @MainActor (ControlCenterIntentV1) -> Void

    private let liveRuntime: [PolarTmuxSessionKey: PolarTmuxSessionProjection]
    private let renderedTabs: [WorkspaceTabProjectionV1]
    private let ordinary: [WorkspaceTabProjectionV1]
    private let folded: [WorkspaceTabProjectionV1]
    private let choices: [String: [String: StationPaneChoice]]
    private let expanded: Bool
    private let readOnly: Bool
    private let draftBindings: [String: String]?
    private let restartCodex: (@MainActor (SessionRowProjectionV1.Identity) -> Void)?
    @State private var mapID = UUID()
    @State private var columnsThatFit = 1
    @State private var localScrollPosition = ScrollPosition()
    private let sharedScrollPosition: Binding<ScrollPosition>?
    private var position: Binding<ScrollPosition> { sharedScrollPosition ?? $localScrollPosition }
    @State private var geometry = MapGeometry()
    @State private var foldScrollAnchor: FoldScrollAnchor?

    private struct FoldScrollAnchor {
        let workspaceID: String
        let tabID: String?
        let folded: Bool
        let cardID: String
        let viewportOffset: CGFloat
    }

    // The group heading can also anchor a toggle or a restore near the bottom.
    private var foldedHeadingID: String { mapID.uuidString }
    @State private var renamingTab: WorkspaceTabProjectionV1?
    @State private var tabTitleDraft = ""
    @State private var summaryPane: WorkspacePaneProjectionV1?
    @State private var hoveredPaneID: String?
    @FocusState private var focusedPaneID: String?

    public init(
        controlRevision: UInt64,
        nativeView: NativeWorkspaceLayoutView? = nil,
        source: StationWorkspaceSource? = nil,
        rows: WorkspaceMapRows = .init(),
        liveRuntime: [PolarTmuxSessionKey: PolarTmuxSessionProjection] = [:],
        draftBindings: [String: String]? = nil,
        expanded: Bool = false,
        readOnly: Bool = false,
        scrollPosition: Binding<ScrollPosition>? = nil,
        restartCodex: (@MainActor (SessionRowProjectionV1.Identity) -> Void)? = nil,
        emitIntent: @escaping @MainActor (ControlCenterIntentV1) -> Void
    ) {
        self.controlRevision = controlRevision
        self.nativeView = nativeView
        let choices = rows.choices(nativeView, source: source)
        self.choices = choices
        self.liveRuntime = liveRuntime
        let tabs = NativeWorkspaceLayoutProjection.tabs(nativeView: nativeView, choices: choices, cache: rows)
        self.renderedTabs = tabs
        self.ordinary = tabs.filter { nativeView?.tab($0.id)?.folded != true }
        self.folded = tabs.filter { nativeView?.tab($0.id)?.folded == true }
        self.expanded = expanded
        self.readOnly = readOnly
        self.sharedScrollPosition = scrollPosition
        self.draftBindings = draftBindings
        self.restartCodex = restartCodex
        self.emitIntent = emitIntent
    }

    public var body: some View {
        ScrollView {
            VStack(alignment: .leading, spacing: 12) {
                tabGrid(ordinary)
                if let nativeView {
                    if !folded.isEmpty {
                        Button {
                            changeFoldGroup(tabID: nil)
                        } label: {
                            Label("Folded \(folded.count)", systemImage: nativeView.showsFoldedTabs ? "chevron.down" : "chevron.right")
                                .frame(maxWidth: .infinity, alignment: .leading)
                        }
                        .buttonStyle(.bordered)
                        .disabled(readOnly || draftBindings != nil)
                        .background { measureCard(foldedHeadingID) }
                        let revealed = folded.filter { nativeView.tabNumbers[$0.id] != nil }
                        if !revealed.isEmpty { tabGrid(revealed) }
                    }
                }
            }
            .padding(12)
            .coordinateSpace(name: mapID)
        }
        .scrollPosition(position)
        .onScrollGeometryChange(for: Range<CGFloat>.self) { geometry in
            let top = geometry.contentOffset.y
            return top..<(top + geometry.containerSize.height)
        } action: { _, rows in
            self.geometry.rows = rows
        }
        .onScrollPhaseChange { _, phase in
            if phase == .interacting { foldScrollAnchor = nil }
        }
        .onGeometryChange(for: Int.self) { geometry in
            // The ScrollView content owns two 12-point insets.
            max(1, Int((geometry.size.width - 24 + 12) / (320 + 12)))
        } action: { columnsThatFit = $0 }
        .background(StationTheme.shared.surface)
        .overlay {
            if renderedTabs.isEmpty {
                VStack(spacing: 8) {
                    Image(systemName: "rectangle.split.3x1")
                        .font(.largeTitle)
                        .foregroundStyle(.secondary)
                    Text((nativeView?.workspaceName ?? "Workspace"))
                        .font(.headline)
                    Text("This Workspace has no projected tabs.")
                        .font(.caption)
                        .foregroundStyle(.secondary)
                }
            }
        }
        .accessibilityElement(children: .contain)
        .accessibilityLabel(nativeView?.workspaceName ?? "Workspace")
        .popover(item: $summaryPane) { pane in
            PaneAttentionSummaryView(
                pane: pane,
                controlRevision: controlRevision,
                emitIntent: emitIntent
            )
        }
        .onChange(of: nativeView?.selectedTabID) { _, selectedTabID in
            if let pane = summaryPane,
               !renderedTabs.contains(where: { $0.id == selectedTabID && $0.panes.contains(where: { $0.id == pane.id }) }) {
                summaryPane = nil
            }
        }
        .onChange(of: nativeView) { previous, current in
            if previous?.workspaceID != current?.workspaceID { foldScrollAnchor = nil }
            // A Tab switch can expose a different MAIN without changing it.
            // Preserve the summary just opened in that Tab; an actual MAIN
            // change within the same Tab still dismisses the old summary.
            if previous?.selectedTabID == current?.selectedTabID,
               previous.flatMap({ $0.tab($0.selectedTabID)?.mainPaneID }) != current.flatMap({ $0.tab($0.selectedTabID)?.mainPaneID }) {
                summaryPane = nil
            }
        }
        .alert(
            "Rename Tab",
            isPresented: Binding(
                get: { draftBindings == nil && renamingTab != nil },
                set: { if !$0 { renamingTab = nil } }
            )
        ) {
            TextField("Tab title", text: $tabTitleDraft)
            Button("Cancel", role: .cancel) {
                renamingTab = nil
            }
            Button("Rename") {
                guard let tab = renamingTab else { return }
                emit(.renameTab(
                    tabID: tab.id,
                    title: tabTitleDraft
                ))
                renamingTab = nil
            }
            .disabled(
                tabTitleDraft
                    .trimmingCharacters(
                        in: .whitespacesAndNewlines
                    )
                    .isEmpty
            )
        }
    }

    private func tabGrid(_ tabs: [WorkspaceTabProjectionV1]) -> some View {
        WorkspaceMapGrid(columns: columnCount) {
            ForEach(tabs) { tab in
                tabCard(tab)
                    .disabled(readOnly)
                    .allowsHitTesting(!readOnly)
                    .background { measureCard(tab.id) }
            }
        }
    }

    @ViewBuilder
    private func measureCard(_ id: String) -> some View {
        if !readOnly && draftBindings == nil {
            Color.clear
                .allowsHitTesting(false)
                .onGeometryChange(for: CGRect.self) { $0.frame(in: .named(mapID)) } action: { frame in
                    geometry.frames[id] = frame
                    restoreAnchor(id, frame: frame)
                }
                .onDisappear { geometry.frames.removeValue(forKey: id) }
        }
    }

    private func changeFoldGroup(tabID: String?) {
        guard let nativeView else { return }
        let wasFolded = tabID.flatMap { nativeView.tab($0)?.folded }
        let cardFrames = geometry.frames
        let visibleRows = geometry.rows
        let origin = cardFrames[tabID ?? foldedHeadingID]?.minY ?? visibleRows.lowerBound
        let nearest = nativeView.tabs.compactMap { tab -> (id: String, top: CGFloat)? in
            guard tab.tabID != tabID,
                  !tab.folded || tabID != nil || !nativeView.showsFoldedTabs,
                  let frame = cardFrames[tab.tabID],
                  frame.maxY > visibleRows.lowerBound, frame.minY < visibleRows.upperBound
            else { return nil }
            return (tab.tabID, frame.minY)
        }.min { abs($0.top - origin) < abs($1.top - origin) }
        let anchor = nearest ?? cardFrames[foldedHeadingID].flatMap { frame in
            frame.maxY > visibleRows.lowerBound && frame.minY < visibleRows.upperBound
                ? (id: foldedHeadingID, top: frame.minY) : nil
        }
        foldScrollAnchor = anchor.map {
            FoldScrollAnchor(workspaceID: nativeView.workspaceID, tabID: tabID,
                             folded: !(wasFolded ?? nativeView.showsFoldedTabs),
                             cardID: $0.id, viewportOffset: $0.top - visibleRows.lowerBound)
        }
        let operation: NativeTabGroupOperation = wasFolded.map { $0 ? .restore : .fold } ?? .toggle
        emit(.nativeTabGroup(operation, tabID: tabID))
    }

    private func restoreAnchor(_ id: String, frame: CGRect) {
        guard let anchor = foldScrollAnchor, anchor.cardID == id, let nativeView else { return }
        guard nativeView.workspaceID == anchor.workspaceID else {
            foldScrollAnchor = nil
            return
        }
        let folded = anchor.tabID.flatMap { nativeView.tab($0)?.folded } ?? nativeView.showsFoldedTabs
        guard folded == anchor.folded else { return }
        foldScrollAnchor = nil
        let target = max(0, frame.minY - anchor.viewportOffset)
        guard abs(target - geometry.rows.lowerBound) > 0.5 else { return }
        position.wrappedValue.scrollTo(y: target)
    }

    private var columnCount: Int {
        draftBindings == nil && !expanded ? 1 : min(columnsThatFit, max(1, nativeView?.tabs.count ?? 0))
    }

    private func renderedTab(_ id: String) -> WorkspaceTabProjectionV1? {
        nativeView?.tabIndices[id].map { renderedTabs[$0] }
    }

    private func tabCard(
        _ tab: WorkspaceTabProjectionV1
    ) -> some View {
        let nativeTab = nativeView?.tab(tab.id)
        let hidden = nativeTab?.hiddenChoices(in: choices[tab.id]) ?? []
        let displayMode = nativeTab?.displayMode ?? tab.displayMode
        let acceptsPane: (PaneTabMoveDragPayload) -> Bool = { payload in
            guard payload.mapID == mapID, let source = renderedTab(payload.sourceTabID),
                  source.panes.contains(where: {
                      $0.id == payload.paneID
                  })
            else { return false }
            return true
        }
        let dropPane: (PaneTabMoveDragPayload, Bool) -> Void = { payload, _ in
            if payload.sourceTabID == tab.id {
                emit(.reorderPane(tabID: tab.id, paneID: payload.paneID, toIndex: tab.panes.count - 1))
                return
            }
            emit(.movePane(
                paneID: payload.paneID,
                fromTabID: payload.sourceTabID,
                toTabID: tab.id,
                toIndex: tab.panes.count
            ))
        }
        return VStack(alignment: .leading, spacing: 0) {
            HStack(spacing: 6) {
                HStack {
                    Image(systemName: tab.selected ? "rectangle.inset.filled" : "rectangle")
                    if let number = nativeView?.tabNumbers[tab.id] {
                        SessionLocationBadges(numbers: [number])
                    }
                    Text(tab.title).font(.headline).lineLimit(1)
                }
                .frame(maxWidth: .infinity, alignment: .leading)
                .accessibilityElement(children: .ignore)
                .accessibilityLabel(nativeView?.tabNumbers[tab.id].map { "Tab \($0) \(tab.title)" } ?? tab.title)
                .accessibilityAddTraits(.isButton)
                .accessibilityAddTraits(tab.selected ? .isSelected : [])
                .accessibilityAction { selectOrRename(tab) }
                .overlay {
                    GeometryReader { geometry in
                        TabDragSourceView(
                            visualFrame: geometry.frame(in: .global),
                            payload: WorkspaceTabDragPayload(workspaceID: nativeView?.workspaceID ?? "", tabID: tab.id, mapID: mapID),
                            onSelect: { selectOrRename(tab) }
                        )
                    }
                }

                Text(hidden.isEmpty ? "\(tab.panes.count)" : "\(tab.panes.count) / \(tab.panes.count + hidden.count)").font(.caption.monospacedDigit()).foregroundStyle(.secondary)
                if let index = nativeView?.tabIndices[tab.id] {
                    Button { emit(.reorderTab(tabID: tab.id, toIndex: index - 1)) } label: { Image(systemName: "arrow.up") }
                        .buttonStyle(.borderless).disabled(index == 0).accessibilityLabel("Move Up").help("Move Up")
                    Button { emit(.reorderTab(tabID: tab.id, toIndex: index + 1)) } label: { Image(systemName: "arrow.down") }
                        .buttonStyle(.borderless).disabled(index + 1 == renderedTabs.count).accessibilityLabel("Move Down").help("Move Down")
                }
                if draftBindings == nil, let nativeTab {
                    let label = nativeTab.folded ? "Restore Tab" : "Move to Folded"
                    Button {
                        changeFoldGroup(tabID: tab.id)
                    } label: {
                        Image(systemName: nativeTab.folded ? "tray.and.arrow.up" : "tray.and.arrow.down")
                    }
                    .buttonStyle(.borderless)
                    .disabled(!nativeTab.folded && ordinary.count < 2)
                    .accessibilityLabel(label)
                    .help(label)
                }
                TabActionsButton(rename: { startRename(tab) },
                                 deleteTitle: draftBindings == nil ? tab.deleteAction?.label : nil,
                                 canDelete: tab.deleteAction?.enabled == true) {
                    if let id = tab.deleteAction?.confirmation?.id {
                        emit(.deleteTab(tabID: tab.id, confirmationID: id))
                    }
                }
                .frame(width: 28, height: 28)
            }
            .padding(.horizontal, 1)
            .frame(
                minHeight:
                TabCardLayoutPolicy.headerMinimumHeight
            )

            if draftBindings != nil, renamingTab?.id == tab.id {
                HStack {
                    TextField("Tab title", text: $tabTitleDraft)
                        .onSubmit { submitTabTitle(tab) }
                    Button("Rename") { submitTabTitle(tab) }
                    Button("Cancel") { renamingTab = nil }
                }
                .padding(.bottom, 6)
            }

            Divider()

            if tab.panes.isEmpty {
                ProportionalPaneLayout(displayMode: displayMode) {
                    VStack(spacing: 6) {
                        Image(systemName: "rectangle.dashed")
                            .foregroundStyle(.secondary)
                        Text(draftBindings == nil ? "Add a Session to this Tab" : "Drop a Pane here")
                            .font(.caption)
                            .foregroundStyle(.secondary)
                    }
                    .frame(maxWidth: .infinity, maxHeight: .infinity)
                }
                .clipped()
            } else {
                projectedGeometry(for: tab, nativeView: nativeTab)
                if !hidden.isEmpty {
                    Divider()
                    ForEach(hidden, id: \.id) { choice in
                        HStack(spacing: 6) {
                            Text("Hidden").font(.caption).foregroundStyle(.secondary)
                            Text(String(choice.number)).monospacedDigit()
                            if let image = choice.image { Image(nsImage: image) }
                            Text(choice.title).lineLimit(1).truncationMode(.middle)
                            Spacer(minLength: 0)
                            if let host = choice.host { Text(host).font(.caption).foregroundStyle(.secondary).lineLimit(1) }
                            visibilityButton(choice)
                        }.help(choice.label)
                    }
                }
            }
        }
        .padding(11)
        .background(
            .thinMaterial,
            in: RoundedRectangle(cornerRadius: 12)
        )
        .overlay {
            RoundedRectangle(cornerRadius: 12)
                .stroke(
                    tab.selected
                        ? StationTheme.shared.accent.opacity(0.7)
                        : Color.secondary.opacity(0.18),
                    lineWidth: tab.selected ? 1.5 : 1
                )
        }
        .shadow(
            color: .black.opacity(tab.selected ? 0.10 : 0.04),
            radius: tab.selected ? 5 : 2,
            y: 2
        )
        .overlay {
            GeometryReader { geometry in
                PaneDropDestinationView(
                    visualFrame: geometry.frame(in: .global),
                    canAccept: acceptsPane,
                    onDrop: dropPane
                )
                .frame(maxWidth: .infinity, maxHeight: .infinity)
            }
            .frame(height: tab.panes.isEmpty ? nil : 66)
            .frame(maxHeight: .infinity, alignment: .top)
        }
        .overlay {
            // Separate payload kinds: Tab uses only the fixed header midpoint;
            // Pane uses the destination above, including the full empty card.
            GeometryReader { geometry in
                PaneDropDestinationView(
                    visualFrame: geometry.frame(in: .global),
                    canAccept: { _ in false },
                    onDrop: { _, _ in },
                    horizontalTabOrder: columnCount > 1,
                    canAcceptTab: { payload in
                        payload.mapID == mapID && payload.workspaceID == nativeView?.workspaceID && payload.tabID != tab.id && nativeView?.tabIndices[payload.tabID] != nil
                    },
                    onTabDrop: { payload, after in
                        guard let index = nativeView?.tabIndices[tab.id] else { return }
                        let source = nativeView?.tabIndices[payload.tabID] ?? index
                        let insertion = index + (after ? 1 : 0)
                        emit(.reorderTab(tabID: payload.tabID, toIndex: insertion - (source < insertion ? 1 : 0)))
                    }
                )
                .frame(maxWidth: .infinity, maxHeight: .infinity)
            }
            .frame(height: 66)
            .frame(maxHeight: .infinity, alignment: .top)
        }

        .contextMenu {
            if let renameAction = tab.renameAction {
                Button {
                    startRename(tab)
                } label: {
                    Label(renameAction.label, systemImage: "pencil")
                }
                .disabled(!renameAction.enabled)
            }
            if draftBindings == nil, let deleteAction = tab.deleteAction {
                Button(role: .destructive) {
                    guard let confirmationID = deleteAction.confirmation?.id
                    else { return }
                    emit(.deleteTab(
                        tabID: tab.id,
                        confirmationID: confirmationID
                    ))
                } label: {
                    Label(deleteAction.label, systemImage: "trash")
                }
                .disabled(!deleteAction.enabled)
            }
            Divider()
            if let tabIndex = nativeView?.tabIndices[tab.id] {
                Button("Move Tab Earlier") {
                    emit(.reorderTab(
                        tabID: tab.id,
                        toIndex: tabIndex - 1
                    ))
                }
                .disabled(tabIndex == 0)

                Button("Move Tab Later") {
                    emit(.reorderTab(
                        tabID: tab.id,
                        toIndex: tabIndex + 1
                    ))
                }
                .disabled(tabIndex + 1 >= renderedTabs.count)
            }
        }
    }

    private func visibilityButton(_ choice: StationPaneChoice) -> some View {
        Button {
            emit(.setPaneHidden(tabID: choice.tab, paneID: choice.id, hidden: !choice.hidden))
        } label: {
            Image(systemName: choice.hidden ? "eye.slash" : "eye").frame(width: 24, height: 22)
        }
        .buttonStyle(.borderless).disabled(!choice.canToggle || readOnly || draftBindings != nil)
        .accessibilityLabel(choice.visibilityLabel + " " + choice.label)
        .help(choice.visibilityLabel + " · " + choice.label)
    }

    private func projectedGeometry(
        for tab: WorkspaceTabProjectionV1,
        nativeView: NativeTabLayoutView?
    ) -> some View {
        let placements = TabCardLayoutPolicy.placements(
            for: tab,
            nativeView: nativeView
        )
        return ProportionalPaneLayout(
            displayMode: nativeView?.displayMode ?? tab.displayMode
        ) {
            ForEach(tab.panes) { pane in
                if let placement = placements[pane.id] {
                    paneTile(NativeWorkspaceLayoutProjection.applyingRuntime(to: pane, from: liveRuntime), in: tab)
                        .overlay {
                            if draftBindings == nil, !readOnly, let choice = choices[tab.id]?[pane.id],
                               hoveredPaneID == pane.id || focusedPaneID == pane.id {
                                visibilityButton(choice)
                                    .background(.regularMaterial, in: RoundedRectangle(cornerRadius: 5))
                                    .padding(3).frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .topTrailing)
                                    .onHover { if $0 { hoveredPaneID = pane.id } }
                            }
                        }
                        .layoutValue(
                            key: PanePlacementLayoutValueKey.self,
                            value: placement
                        )
                        .clipped()
                }
            }
        }
        .clipped()
    }

    private func selectOrRename(_ tab: WorkspaceTabProjectionV1) {
        if draftBindings != nil {
            startRename(tab)
        } else {
            emit(.selectTab(tabID: tab.id))
        }
    }

    private func startRename(_ tab: WorkspaceTabProjectionV1) {
        tabTitleDraft = tab.title
        renamingTab = tab
    }

    private func submitTabTitle(_ tab: WorkspaceTabProjectionV1) {
        emit(.renameTab(tabID: tab.id, title: tabTitleDraft))
        renamingTab = nil
    }

    private func paneTile(
        _ pane: WorkspacePaneProjectionV1,
        in tab: WorkspaceTabProjectionV1
    ) -> some View {
        let choice: StationPaneChoice? = choices[tab.id]?[pane.id]
        let details: [String] = choice.map { paneDetails($0, pane: pane, tab: tab) } ?? ["Unavailable"]
        var labelParts = details
        if let preview = choice?.preview {
            labelParts.append("Thread preview")
            labelParts.append(preview)
        }
        let label = labelParts.joined(separator: ", ")
        let face = GeometryReader { proxy in
            if let choice {
                paneFace(choice, pane: pane, size: proxy.size)
            } else {
                Text("Unavailable").lineLimit(1)
            }
        }
        .frame(
            maxWidth: .infinity,
            maxHeight: .infinity,
            alignment: .topLeading
        )
        .background {
            if hoveredPaneID == pane.id, let choice {
                PaneHoverAnchor(details: details, choice: choice)
                    .allowsHitTesting(false)
            }
        }
        .contentShape(Rectangle())
        .focusable()
        .focused($focusedPaneID, equals: pane.id)
        .onHover { hovering in
            if hovering {
                hoveredPaneID = pane.id
            } else if hoveredPaneID == pane.id {
                hoveredPaneID = nil
            }
        }

        let accessibleFace = face.accessibilityLabel(label)
        .accessibilityAddTraits(.isButton)
        .accessibilityAddTraits(pane.selected ? .isSelected : [])
        .accessibilityAction {
            emitIntent(ControlCenterIntentV1(
                controlRevision: controlRevision,
                operation: .selectPane(paneID: pane.id)
            ))
        }
        .accessibilityAction(named: "Focus as main") {
            summaryPane = nil
            emitIntent(ControlCenterIntentV1(
                controlRevision: controlRevision,
                operation: .activatePane(paneID: pane.id)
            ))
        }

        let clickableFace = accessibleFace.background {
            GeometryReader { geometry in
                PaneClickArbitrationView(
                    visualFrame: geometry.frame(in: .global),
                    dragPayload: PaneTabMoveDragPayload(
                        sourceTabID: tab.id,
                        paneID: pane.id,
                        mapID: mapID
                    ),
                    onSelect: {
                        guard draftBindings == nil else { return }
                        summaryPane = pane
                        emitIntent(ControlCenterIntentV1(
                            controlRevision: controlRevision,
                            operation: .selectPane(paneID: pane.id)
                        ))
                        if pane.attention.summaryRevision > 0 {
                            emitIntent(ControlCenterIntentV1(
                                controlRevision: controlRevision,
                                operation: .acknowledgePaneSummary(
                                    paneID: pane.id,
                                    summaryRevision:
                                    pane.attention.summaryRevision
                                )
                            ))
                        }
                    },
                    onActivate: {
                        summaryPane = nil
                        emitIntent(ControlCenterIntentV1(
                            controlRevision: controlRevision,
                            operation: .activatePane(paneID: pane.id)
                        ))
                    }
                )
            }
        }

        let dropTarget = clickableFace.overlay {
            GeometryReader { geometry in
                PaneDropDestinationView(
                    visualFrame: geometry.frame(in: .global),
                    canAccept: { payload in
                        guard payload.mapID == mapID, payload.paneID != pane.id,
                              let source = renderedTab(payload.sourceTabID)
                        else { return false }
                        return source.panes.contains { $0.id == payload.paneID }
                    },
                    onDrop: { payload, after in
                        let visual = nativeView?.tab(tab.id)?.visualPaneIDs ?? tab.panes.map(\.id)
                        let remaining = visual.filter { $0 != payload.paneID }
                        guard let anchor = remaining.firstIndex(of: pane.id) else { return }
                        let destination = anchor + (after ? 1 : 0)
                        guard visual.firstIndex(of: payload.paneID) != destination else { return }
                        if payload.sourceTabID == tab.id {
                            emit(.reorderPane(tabID: tab.id, paneID: payload.paneID, toIndex: destination))
                        } else {
                            emit(.movePane(paneID: payload.paneID, fromTabID: payload.sourceTabID, toTabID: tab.id, toIndex: destination))
                        }
                    }
                )
            }
        }

        let tile = dropTarget.contextMenu {
            if draftBindings == nil {
                if !readOnly, let restartCodex, let clicked = nativeView?.tab(tab.id)?.panes.first(where: { $0.paneID == pane.id }),
                   clicked.content == nil, let target = clicked.executionTargetID, let session = clicked.tmuxSessionID,
                   choices[tab.id]?[pane.id]?.canRestart == true {
                    Button("Restart Codex…") { restartCodex(.init(executionTargetID: target, tmuxSessionID: session)) }
                }
                Button(role: .destructive) {
                    emit(.removePane(paneID: pane.id))
                } label: {
                    Label(
                        tab.panes.count == 1
                            ? "Remove Pane (Keep Empty Tab)"
                            : "Remove from Tab",
                        systemImage: "trash"
                    )
                }
            }
        }

        return tile.background {
            RoundedRectangle(cornerRadius: 8)
                .fill(
                    pane.selected
                        ? StationTheme.shared.accent.opacity(0.16)
                        : Color.secondary.opacity(0.08)
                )
                .overlay {
                    RoundedRectangle(cornerRadius: 8)
                        .fill(attentionColor(for: pane).opacity(0.16))
                }
        }
        .overlay {
            RoundedRectangle(cornerRadius: 8)
                .stroke(pane.selected ? StationTheme.shared.accent : Color.secondary.opacity(0.12),
                        lineWidth: pane.selected ? 2 : 1)
        }
        .overlay(alignment: .leading) {
            Capsule().fill(attentionColor(for: pane)).frame(width: 3).padding(.vertical, 5)
                .allowsHitTesting(false)
        }
    }

    private func paneDetails(_ choice: StationPaneChoice, pane: WorkspacePaneProjectionV1,
                             tab: WorkspaceTabProjectionV1) -> [String] {
        let shortcut = nativeView?.selectedTabID == tab.id && !readOnly && draftBindings == nil
            ? "    ⌘⌥\(choice.number)" : ""
        var lines = ["\(choice.number)  \(choice.kind.capitalized)\(shortcut)", choice.title]
        if let host = choice.host { lines.append("Host    \(host)") }
        if let cwd = choice.cwd { lines.append("Directory    \(cwd)") }
        if let stamp = choice.updatedAt {
            let date = Date(timeIntervalSince1970: TimeInterval(stamp))
            lines.append("Updated    " + date.formatted(date: .abbreviated, time: .shortened))
        }
        if pane.content == nil {
            lines.append(pane.sessionPresence == .ended ? "Session ended" : pane.sourceLabel + " · " + pane.runtimeState)
        }
        if pane.attention.state != .idle && pane.attention.state != .unknown {
            lines.append(pane.attention.state.rawValue.replacingOccurrences(of: "_", with: " ").capitalized)
        }
        if let binding = draftBindings?[pane.id] { lines.append(binding) }
        return lines
    }

    private func paneFace(_ choice: StationPaneChoice, pane: WorkspacePaneProjectionV1, size: CGSize) -> some View {
        let compact = size.width < 79
        let inline = size.width >= 140
        let stacked = size.width < 50
        let identity = stacked ? AnyLayout(VStackLayout(spacing: 1)) : AnyLayout(HStackLayout(spacing: 3))
        return VStack(alignment: .leading, spacing: 3) {
            HStack(spacing: 4) {
                identity {
                    Text(String(choice.number)).monospacedDigit()
                    if let image = choice.image {
                        Image(nsImage: image).resizable().frame(width: 16, height: 16)
                    }
                }
                .fixedSize()
                if inline {
                    Text(verbatim: choice.title).lineLimit(1)
                }
                if !compact && pane.content == nil {
                    Spacer(minLength: 0)
                    if pane.sessionPresence == .ended {
                        Text("Ended").font(.caption.bold()).foregroundStyle(.red).lineLimit(1)
                    }
                    Circle().fill(pane.transportStatus == .online && pane.sessionPresence != .ended ? Color.green : Color.red)
                        .frame(width: 7, height: 7)
                }
            }
            .font(.subheadline.weight(.semibold))
            if !compact && !inline {
                Text(verbatim: choice.title).font(.caption.weight(.semibold)).lineLimit(1)
            }
            if !compact, let host = choice.host, size.height >= (inline ? 43 : 57) {
                Text(verbatim: host + (size.width >= 204 ? choice.project.map { "  ·  " + $0 } ?? "" : ""))
                    .font(.caption).foregroundStyle(.secondary).lineLimit(1)
            }
            if inline && size.height >= 67 && pane.attention.state != .idle && pane.attention.state != .unknown {
                Text(pane.attention.state.rawValue.replacingOccurrences(of: "_", with: " ").capitalized)
                    .font(.caption2.weight(.semibold)).foregroundStyle(attentionColor(for: pane)).lineLimit(1)
            }
        }
        .padding(compact ? 2 : 6)
        .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: compact ? .center : .topLeading)
    }

    // Present inside the existing window. Leave key status, clicks and drag targets untouched.
    private struct PaneHoverAnchor: NSViewRepresentable {
        let details: [String]
        let choice: StationPaneChoice

        final class Bubble: NSHostingView<AnyView> {
            override func hitTest(_ point: NSPoint) -> NSView? { nil }
        }

        final class Anchor: NSView {
            var bubble: Bubble?
            var pending: Task<Void, Never>?
            var monitor: Any?
            override func hitTest(_ point: NSPoint) -> NSView? { nil }

            func dismiss() {
                pending?.cancel()
                pending = nil
                bubble?.removeFromSuperview()
                bubble = nil
                if let monitor { NSEvent.removeMonitor(monitor) }
                monitor = nil
            }

            func show() {
                guard let window, let host = window.contentView, let bubble, NSEvent.pressedMouseButtons == 0 else { return }
                let mouse = host.convert(window.mouseLocationOutsideOfEventStream, from: nil)
                let size = bubble.fittingSize
                let below = host.isFlipped ? mouse.y + 16 : mouse.y - size.height - 16
                let above = host.isFlipped ? mouse.y - size.height - 16 : mouse.y + 16
                let y = below >= 0 && below + size.height <= host.bounds.height ? below : above
                let x = max(4, min(mouse.x + 8, host.bounds.width - size.width - 4))
                bubble.frame = NSRect(origin: NSPoint(x: x, y: max(4, y)), size: size)
                host.addSubview(bubble)
                monitor = NSEvent.addLocalMonitorForEvents(matching: [.leftMouseDown, .rightMouseDown, .leftMouseDragged, .scrollWheel, .keyDown]) { [weak self] event in
                    self?.dismiss()
                    return event
                }
            }
        }

        func makeNSView(context: Context) -> Anchor {
            let anchor = Anchor()
            anchor.pending = Task { @MainActor [weak anchor] in
                try? await Task.sleep(nanoseconds: 450_000_000)
                guard !Task.isCancelled else { return }
                anchor?.show()
            }
            return anchor
        }

        func updateNSView(_ anchor: Anchor, context: Context) {
            let view = AnyView(VStack(alignment: .leading, spacing: 5) {
                ForEach(details.indices, id: \.self) { index in
                    HStack {
                        if index == 0, let image = choice.image { Image(nsImage: image) }
                        Text(verbatim: details[index]).font(index == 1 ? .headline : .body)
                    }
                }
                if let preview = choice.preview {
                    Divider()
                    Text("Thread preview").font(.caption.bold())
                    Text(verbatim: preview).lineLimit(2).truncationMode(.tail)
                }
            }.padding(12).frame(width: 328, alignment: .leading)
             .background(.regularMaterial, in: RoundedRectangle(cornerRadius: 10)))
            if let bubble = anchor.bubble { bubble.rootView = view }
            else if anchor.pending != nil { anchor.bubble = Bubble(rootView: view) }
        }

        static func dismantleNSView(_ view: Anchor, coordinator: ()) { view.dismiss() }
    }

    private func attentionColor(
        for pane: WorkspacePaneProjectionV1
    ) -> Color {
        if pane.attention.state.isRed { return .red }
        if pane.attention.state.isOrange { return .orange }
        if pane.attention.state == .working { return .blue }
        return .clear
    }

    private func emit(
        _ operation: ControlCenterIntentOperationV1
    ) {
        emitIntent(ControlCenterIntentV1(
            controlRevision: controlRevision,
            operation: operation
        ))
    }
}

private struct PaneAttentionSummaryView: View {
    let pane: WorkspacePaneProjectionV1
    let controlRevision: UInt64
    let emitIntent: @MainActor (ControlCenterIntentV1) -> Void

    var body: some View {
        VStack(alignment: .leading, spacing: 8) {
            Text(pane.title)
                .font(.headline)
            Text(pane.sourceLabel)
                .font(.caption)
                .foregroundStyle(.secondary)
            if pane.attention.summarySections.isEmpty {
                Text("No summary is available yet.")
                    .font(.body)
                    .foregroundStyle(.secondary)
            } else {
                ForEach(pane.attention.summarySections, id: \.self) { section in
                    Text(section)
                        .font(.body)
                }
            }
        }
        .padding(14)
        .frame(minWidth: 240, maxWidth: 340, alignment: .leading)
        .onAppear {
            guard pane.attention.summaryRevision > 0 else { return }
            emitIntent(ControlCenterIntentV1(
                controlRevision: controlRevision,
                operation: .markAttentionNotificationHandled(
                    paneID: pane.id,
                    summaryRevision: pane.attention.summaryRevision
                )
            ))
        }
    }
}

private struct GeometryExtents {
    let columns: Int
    let rows: Int

    init(placements: [TabPanePlacement]) {
        columns = max(
            1,
            placements.map {
                max(0, $0.column)
                    + max(1, $0.columnSpan)
            }.max() ?? 1
        )
        rows = max(
            1,
            placements.map {
                max(0, $0.row)
                    + max(1, $0.rowSpan)
            }.max() ?? 1
        )
    }
}

private struct PanePlacementLayoutValueKey: LayoutValueKey {
    static let defaultValue = TabPanePlacement(
        column: 0,
        row: 0,
        columnSpan: 1,
        rowSpan: 1
    )
}

/// Measures and places one native Pane topology as a single proportional body.
/// `sizeThatFits` is the important ownership boundary: the enclosing Tab card
/// receives the scaled height before SwiftUI lays out the next sibling card.
private struct ProportionalPaneLayout: Layout {
    let displayMode: WorkspaceDisplayModeV1

    func sizeThatFits(
        proposal: ProposedViewSize,
        subviews: Subviews,
        cache _: inout Void
    ) -> CGSize {
        let width = max(
            1,
            proposal.width ?? TabCardLayoutPolicy.referenceBodyWidth
        )
        let extents = GeometryExtents(
            placements: subviews.map {
                $0[PanePlacementLayoutValueKey.self]
            }
        )
        return CGSize(
            width: width,
            height: TabCardLayoutPolicy.scaledBodyHeight(
                displayMode: displayMode,
                rowSpan: extents.rows,
                availableBodyWidth: width
            )
        )
    }

    func placeSubviews(
        in bounds: CGRect,
        proposal _: ProposedViewSize,
        subviews: Subviews,
        cache _: inout Void
    ) {
        let placements = subviews.map {
            $0[PanePlacementLayoutValueKey.self]
        }
        let extents = GeometryExtents(placements: placements)
        let gap = TabCardLayoutPolicy.scaledGridGap(
            availableBodyWidth: bounds.width
        )
        let columnWidth = max(
            1,
            (
                bounds.width
                    - CGFloat(max(0, extents.columns - 1)) * gap
            ) / CGFloat(extents.columns)
        )
        let rowHeight = max(
            1,
            (
                bounds.height
                    - CGFloat(max(0, extents.rows - 1)) * gap
            ) / CGFloat(extents.rows)
        )

        for (subview, placement) in zip(subviews, placements) {
            let width =
                columnWidth * CGFloat(max(1, placement.columnSpan))
                    + gap * CGFloat(max(0, placement.columnSpan - 1))
            let height =
                rowHeight * CGFloat(max(1, placement.rowSpan))
                    + gap * CGFloat(max(0, placement.rowSpan - 1))
            subview.place(
                at: CGPoint(
                    x: bounds.minX
                        + CGFloat(max(0, placement.column))
                        * (columnWidth + gap),
                    y: bounds.minY
                        + CGFloat(max(0, placement.row))
                        * (rowHeight + gap)
                ),
                anchor: .topLeading,
                proposal: ProposedViewSize(width: width, height: height)
            )
        }
    }
}
