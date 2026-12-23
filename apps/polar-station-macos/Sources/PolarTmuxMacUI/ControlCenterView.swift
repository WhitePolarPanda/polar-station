import AppKit
import Foundation
import PolarTmuxHostClient
import SwiftUI

public enum ControlCenterRegion: Equatable, Sendable {
    case header, sessions, workspaceMap, bottomBar
}

public enum ControlCenterWidthRequestDelivery: Equatable {
    case nextMainActorTurn
}

public enum ControlCenterInitialPresentationPolicy {
    public static func preferredWidth(
        sessionsVisible: Bool
    ) -> CGFloat {
        sessionsVisible
            ? ControlCenterPresentation.sessionsWidth
            : ControlCenterPresentation.compactWidth
    }
}

/// A deterministic description of the native shell.
///
/// Keeping these properties independent of SwiftUI lets fixture tests verify
/// region identity and ordering without rebuilding the Rust-owned semantics.
public struct ControlCenterPresentation {
    public static let compactWidth: CGFloat =
        ControlCenterWidthPolicy.maximumMapWidth
    public static let sessionsWidth: CGFloat =
        ControlCenterWidthPolicy.sessionsWidth +
        ControlCenterWidthPolicy.dividerWidth +
        ControlCenterWidthPolicy.maximumMapWidth

    public let projection: ControlCenterProjectionV1
    public let sessionsVisible: Bool

    public init(
        projection: ControlCenterProjectionV1,
        sessionsVisible: Bool = false
    ) {
        self.projection = projection
        self.sessionsVisible = sessionsVisible
    }

    public var componentOrder: [ControlCenterRegion] {
        [.header, .sessions, .workspaceMap, .bottomBar]
    }

    public var visibleRegions: [ControlCenterRegion] {
        componentOrder.filter {
            $0 != .sessions || sessionsVisible
        }
    }

    public var preferredWidth: CGFloat {
        sessionsVisible
            ? Self.sessionsWidth
            : Self.compactWidth
    }

    public var widthRequestDelivery: ControlCenterWidthRequestDelivery {
        .nextMainActorTurn
    }

    @MainActor
    public func deliverPreferredWidth(
        to request: @escaping @MainActor (CGFloat) -> Void
    ) {
        let width = preferredWidth
        DispatchQueue.main.async {
            request(width)
        }
    }

    public var workspaceMapIdentity: String {
        "" // Workspace identity is supplied by the native layout, never Host facts.
    }

    public var bottomActions: [ActionProjectionV1] {
        ControlBottomActionPolicy.visibleActions(
            in: projection.bottomBar
        )
    }

    public var auxiliaryDestinations: [AuxiliarySurfaceIDV1] {
        [
            projection.auxiliarySurfaces.resources.id,
            projection.auxiliarySurfaces.iphone.id,
        ]
    }

    public var accessibilityLabels: [String] {
        [
            projection.header.renameAction,
            projection.header.addTab,
            projection.header.refresh,
            projection.header.lifecycleAction,
        ]
        .compactMap { $0 }
        .map(\.accessibilityLabel)
        + bottomActions.map(\.accessibilityLabel)
    }

    public func intent(
        for action: ActionProjectionV1
    ) -> ControlCenterIntentV1 {
        ControlCenterIntentV1(
            controlRevision: projection.controlRevision,
            operation: action.intentOperation
        )
    }

    public func openAuxiliaryIntent(
        for surface: AuxiliarySurfaceIDV1
    ) -> ControlCenterIntentV1 {
        ControlCenterIntentV1(
            controlRevision: projection.controlRevision,
            operation: .openAuxiliary(surface: surface)
        )
    }
}

public struct ControlCenterView: View {
    private let hideControlCenter: @MainActor () -> Void
    private let previewWorkspace: (@MainActor (String) -> Void)?
    private let workspacePreviewOnly: Bool
    public let projection: ControlCenterProjectionV1
    public let nativeLayoutView: NativeWorkspaceLayoutView?
    public let presentation: ControlCenterBodyPresentation
    public let backendAvailability: PolarStationBackendAvailability
    public let liveSessions: [PolarTmuxSessionKey: PolarTmuxSessionProjection]
    public let inboxMessages: [InboxMessageProjectionV1]?
    private let inboxLoading: Bool
    private let inboxError: String?
    public let submitInboxReply: @MainActor (InboxMessageProjectionV1, String) -> Void
    public let editInboxDraft: @MainActor (InboxMessageProjectionV1, String) -> Void
    public let approveInboxDraft: @MainActor (InboxMessageProjectionV1) -> Void
    public let emitPresentationAction:
        @MainActor (ControlCenterPresentationAction) -> Void
    public let emitWorkspaceOperation:
        @MainActor (ControlCenterIntentOperationV1) -> Void
    public let emitIntent: @MainActor (ControlCenterIntentV1) -> Void
    public let navigateToSessionPane: @MainActor (String) -> Void
    public let prepareSessionEditor: SessionEditorPrepare?
    public let sessionCreationRecovery: AgentSessionResumeV1?
    public let readSessionEditor: SessionEditorReader?
    public let setColumbusExplorerVisible: @MainActor (Bool, String?) throws -> Void
    public let columbusExplorerVisible: Bool
    public let showColumbusEditor: @MainActor (AnyView?) -> Void
    public let openColumbusExplorer: ColumbusExplorer?
    public let columbusActions: ColumbusResultActions?
    public let searchColumbus: ColumbusSearch?
    public let newChat: (() -> Void)?
    public let requestCodex: CodexRequestHandler?
    public let columbusRevision: UInt64
    public let codexStateRevision: UInt64
    @ObservedObject private var settingsNavigation: SettingsNavigation
    private let settingsContent: (SettingsNavigation.Route) -> AnyView
    @State private var codexSession: PolarTmuxSessionKey?
    @State private var codexBrowserOpen = false
    @State private var mapRows = WorkspaceMapRows()
    @State private var mapScrollPosition = ScrollPosition()
    public let submitSSHTarget:
        @MainActor (
            ControlCenterIntentV1,
            @escaping @MainActor (String?) -> Void
        ) -> Void
    @ObservedObject private var applicationShortcuts:
        ApplicationShortcutCommandState
    @State private var widthDragStart: CGFloat?

    public init(
        hideControlCenter: @escaping @MainActor () -> Void = {},
        previewWorkspace: (@MainActor (String) -> Void)? = nil,
        workspacePreviewOnly: Bool = false,
        projection: ControlCenterProjectionV1,
        nativeLayoutView: NativeWorkspaceLayoutView? = nil,
        presentation: ControlCenterBodyPresentation,
        backendAvailability: PolarStationBackendAvailability = .starting,
        liveSessions: [PolarTmuxSessionKey: PolarTmuxSessionProjection] = [:],
        inboxMessages: [InboxMessageProjectionV1]? = nil,
        inboxLoading: Bool = false,
        inboxError: String? = nil,
        submitInboxReply: @escaping @MainActor (InboxMessageProjectionV1, String) -> Void = { _, _ in },
        editInboxDraft: @escaping @MainActor (InboxMessageProjectionV1, String) -> Void = { _, _ in },
        approveInboxDraft: @escaping @MainActor (InboxMessageProjectionV1) -> Void = { _ in },
        emitPresentationAction:
        @escaping @MainActor (ControlCenterPresentationAction) -> Void,
        emitWorkspaceOperation:
        @escaping @MainActor (ControlCenterIntentOperationV1) -> Void,
        emitIntent: @escaping @MainActor (ControlCenterIntentV1) -> Void,
        navigateToSessionPane: @escaping @MainActor (String) -> Void,
        submitSSHTarget:
        (@MainActor (
            ControlCenterIntentV1,
            @escaping @MainActor (String?) -> Void
        ) -> Void)? = nil,
        applicationShortcuts: ApplicationShortcutCommandState = .init(),
        newChat: (() -> Void)? = nil,
        requestCodex: CodexRequestHandler? = nil,
        searchColumbus: ColumbusSearch? = nil,
        columbusActions: ColumbusResultActions? = nil,
        openColumbusExplorer: ColumbusExplorer? = nil,
        showColumbusEditor: @escaping @MainActor (AnyView?) -> Void = { _ in },
        columbusExplorerVisible: Bool = false,
        setColumbusExplorerVisible: @escaping @MainActor (Bool, String?) throws -> Void = { _, _ in },
        columbusRevision: UInt64 = 0,
        codexStateRevision: UInt64 = 0,
        readSessionEditor: SessionEditorReader? = nil,
        prepareSessionEditor: SessionEditorPrepare? = nil,
        sessionCreationRecovery: AgentSessionResumeV1? = nil,
        settingsNavigation: SettingsNavigation = .init(),
        settingsContent: @escaping (SettingsNavigation.Route) -> AnyView = { _ in AnyView(EmptyView()) }
    ) {
        self.settingsNavigation = settingsNavigation
        self.settingsContent = settingsContent
        self.prepareSessionEditor = prepareSessionEditor
        self.sessionCreationRecovery = sessionCreationRecovery
        self.readSessionEditor = readSessionEditor
        self.hideControlCenter = hideControlCenter
        self.previewWorkspace = previewWorkspace
        self.workspacePreviewOnly = workspacePreviewOnly
        self.projection = projection
        self.nativeLayoutView = nativeLayoutView
        self.presentation = presentation
        self.backendAvailability = backendAvailability
        self.liveSessions = liveSessions
        self.inboxMessages = inboxMessages
        self.inboxLoading = inboxLoading
        self.inboxError = inboxError
        self.submitInboxReply = submitInboxReply
        self.editInboxDraft = editInboxDraft
        self.approveInboxDraft = approveInboxDraft
        self.emitPresentationAction = emitPresentationAction
        self.emitWorkspaceOperation = emitWorkspaceOperation
        self.emitIntent = emitIntent
        self.navigateToSessionPane = navigateToSessionPane
        self.submitSSHTarget = submitSSHTarget ?? {
            intent, completion in
            emitIntent(intent)
            completion("The operation result is unavailable. Refresh Sessions before retrying.")
        }
        self.applicationShortcuts = applicationShortcuts
        self.columbusExplorerVisible = columbusExplorerVisible
        self.setColumbusExplorerVisible = setColumbusExplorerVisible
        self.showColumbusEditor = showColumbusEditor
        self.openColumbusExplorer = openColumbusExplorer
        self.columbusActions = columbusActions
        self.searchColumbus = searchColumbus
        self.newChat = newChat
        self.requestCodex = requestCodex
        self.columbusRevision = columbusRevision
        self.codexStateRevision = codexStateRevision
    }

    private var layoutRegion: some View {
        let bodyPresentation = presentation
        return VStack(spacing: 0) {
            HStack {
                Text("Layout").font(.headline).lineLimit(1)
                if let newChat {
                    Button(action: newChat) { Image(systemName: "bubble.left.and.text.bubble.right") }
                        .accessibilityLabel("New Chat")
                        .help("New Chat (⌘⌥P)")
                }
                if requestCodex != nil {
                    Button { codexBrowserOpen = true } label: { Image(systemName: "bubble.left.and.bubble.right") }
                        .accessibilityLabel("Codex sessions")
                        .help("Codex sessions")
                }
                Spacer()

            }
            .padding(8)
            HStack(spacing: 0) {
                    WorkspaceMapView(
                        controlRevision: projection.controlRevision,
                        nativeView: nativeLayoutView,
                        source: projection.workspaceSource,
                        rows: mapRows,
                        liveRuntime: liveSessions,
                        scrollPosition: $mapScrollPosition,
                        restartCodex: workspacePreviewOnly ? nil : applicationShortcuts.openCodexRestart,
                        emitIntent: emitIntent
                    )
                    .onDisappear { mapRows.close() }
                    .frame(width: bodyPresentation.mapWidth)
                    .frame(maxHeight: .infinity)

            }
        }
        .frame(width: bodyPresentation.mapWidth)
    }

    public var body: some View {
        let bodyPresentation = presentation
        let columbusVisible = bodyPresentation.inboxVisible && bodyPresentation.focusedInboxMessageID == nil

        VStack(spacing: 0) {
            ControlHeaderView(
                projection: projection.header,
                nativeWorkspaceView: nativeLayoutView,
                deleteWorkspaceAction: projection.projectedActions.first { $0.id == "workspace.archive" },
                newWorkspaceWindowAction: projection.projectedActions.first { $0.id == "workspace.window.new" },
                attentionBadge: projection.attentionBadge,
                controlRevision: projection.controlRevision,
                backendAvailability: backendAvailability,
                applicationShortcuts: applicationShortcuts,
                emitIntent: emitIntent,
                openConnections: { settingsNavigation.open(.init(page: "setup", remote: true)) },
                submitSSHTarget: submitSSHTarget,
                hideControlCenter: hideControlCenter,
                previewWorkspace: previewWorkspace
            )

            Divider()

            ZStack(alignment: .topLeading) {
              if bodyPresentation.selectedTab == .layout {
                LayoutSidebar(sessionsVisible: bodyPresentation.sessionsVisible) {
                    if bodyPresentation.sessionsVisible {
                        SessionLibraryView(
                            projection: projection.sessions,
                            connections: projection.connections,
                            endpointStates: projection.codexEndpointStates,
                            groups: projection.sessionGroups,
                            agentSessions: projection.agentSessions,
                            nativeLayoutView: nativeLayoutView,
                            controlRevision: projection.controlRevision,
                            dismiss: { emitPresentationAction(.toggleSessions) },
                            emitIntent: emitIntent,
                            navigateToSessionPane: navigateToSessionPane,
                            submitOperation: { intent, completion in
                                guard !workspacePreviewOnly else {
                                    completion("Switch to this Workspace before assigning or editing Sessions.")
                                    return
                                }
                                submitSSHTarget(intent, completion)
                            },
                            readSessionEditor: readSessionEditor,
                            applicationShortcuts: applicationShortcuts,
                            prepareEditor: prepareSessionEditor,
                            creationRecovery: sessionCreationRecovery,
                            readOnly: workspacePreviewOnly
                        )
                        .frame(width: bodyPresentation.mapWidth)
                    } else {
                        layoutRegion
                    }
                }
                .frame(width: bodyPresentation.preferredWidth)
                .frame(maxHeight: .infinity)
              }
              SettingsPane(navigation: settingsNavigation, content: settingsContent)
                .onAppear { settingsNavigation.observe(.init(projection)) }
                .onChange(of: SettingsNavigation.AgentCatalog(projection)) { settingsNavigation.observe($0) }
                .modifier(ControlCenterPageVisibility(active: bodyPresentation.selectedTab == .settings, width: bodyPresentation.preferredWidth))
              ColumbusView(shortcuts: applicationShortcuts, search: searchColumbus, explorer: openColumbusExplorer,
                           showEditor: showColumbusEditor, explorerVisible: columbusExplorerVisible, hostRevision: columbusRevision, setExplorerVisible: setColumbusExplorerVisible,
                           active: columbusVisible,
                           actions: columbusActions)
                    .modifier(ControlCenterPageVisibility(active: columbusVisible, width: bodyPresentation.preferredWidth))
              if let messageID = bodyPresentation.focusedInboxMessageID {
                  notificationDetail(messageID)
                      .frame(width: bodyPresentation.preferredWidth)
              }
            }
            .frame(maxWidth: .infinity, maxHeight: .infinity)


            Divider()

            ControlBottomBar(
                projection: projection.bottomBar,
                nativeLayoutView: nativeLayoutView,
                auxiliarySurfaces: projection.auxiliarySurfaces,
                controlRevision: projection.controlRevision,
                layoutVisible: bodyPresentation.layoutMapVisible,
                inboxVisible: bodyPresentation.inboxVisible,
                applicationShortcuts: applicationShortcuts,
                emitPresentationAction: emitPresentationAction,
                emitWorkspaceOperation: emitWorkspaceOperation,
                emitIntent: emitIntent,
                openSettings: settingsNavigation.show,
                openWorkspacePreferences: {
                    settingsNavigation.open(.init(page: "workspace"))
                    emitPresentationAction(.selectTab(.settings))
                },
                showLayout: settingsNavigation.showLayout,
                settingsVisible: bodyPresentation.selectedTab == .settings
            )
        }
        .frame(
            minWidth: ControlCenterWidthPolicy.minimumMapWidth,
            idealWidth: bodyPresentation.preferredWidth,
            maxWidth: bodyPresentation.preferredWidth,
            minHeight: 440,
            idealHeight: 620
        )
        .background(.regularMaterial)
        .overlay(alignment: .trailing) {
            Rectangle().fill(.clear).frame(width: 8).contentShape(Rectangle())
                .onHover { hovering in
                    if hovering { NSCursor.resizeLeftRight.push() } else { NSCursor.pop() }
                }
                .gesture(DragGesture(minimumDistance: 0, coordinateSpace: .global)
                    .onChanged { value in
                        if widthDragStart == nil { widthDragStart = bodyPresentation.preferredWidth }
                        guard let start = widthDragStart else { return }
                        emitPresentationAction(.resize(width: start + value.translation.width, commit: false))
                    }
                    .onEnded { _ in
                        emitPresentationAction(.resize(width: bodyPresentation.preferredWidth, commit: true))
                        widthDragStart = nil
                    })
                .accessibilityLabel("Resize Control Center")
                .help("Drag left or right to resize Control Center")
        }
        .sheet(isPresented: Binding(get: { codexSession != nil }, set: { if !$0 { codexSession = nil } })) {
            if let session = codexSession, let requestCodex {
                CodexSessionControlView(session: session, stateRevision: codexStateRevision, request: requestCodex, dismiss: { codexSession = nil })
            }
        }
        .sheet(isPresented: $codexBrowserOpen) {
            if let requestCodex { CodexSessionsView(request: requestCodex, revision: codexStateRevision, dismiss: { codexBrowserOpen = false }) }
        }
        .accessibilityIdentifier("polar-station-control-center")
    }

    private func notificationDetail(_ messageID: String) -> some View {
        VStack(alignment: .leading, spacing: 0) {
            Button("Back to Columbus") { emitPresentationAction(.selectTab(.inbox)) }
                .padding(10)
            Divider()
            if let message = inboxMessages?.first(where: { $0.id.rawValue == messageID }) {
                InboxView(
                    liveMessages: [],
                    historyMessages: InboxAttentionMessage.persisted([message]),
                    backendAvailability: backendAvailability,
                    focusedMessageID: messageID,
                    openPane: { navigateToSessionPane($0.paneID) },
                    submitReply: { _, text in submitInboxReply(message, text) },
                    editDraft: editInboxDraft,
                    approveDraft: approveInboxDraft
                )
                .id(messageID)
            } else if inboxLoading {
                ProgressView("Loading message…").padding()
            } else {
                Text(inboxError ?? "This notification is no longer in recent messages.")
                    .foregroundStyle(.secondary)
                    .padding()
            }
            Spacer(minLength: 0)
        }
    }
}

/// Keep native control identity across Layout switches. SwiftUI builds only the
/// selected page and the other host is outside the window and responder chain.
private struct LayoutSidebar<Content: View>: NSViewRepresentable {
    let sessionsVisible: Bool
    @ViewBuilder let content: Content

    final class Container: NSView {
        private var map: NSHostingView<AnyView>?
        private var sessions: NSHostingView<AnyView>?

        func show(_ page: AnyView, sessionsVisible: Bool) {
            let host: NSHostingView<AnyView>
            if let existing = sessionsVisible ? sessions : map {
                host = existing
                host.rootView = page
            } else {
                host = NSHostingView(rootView: page)
                host.sizingOptions = []
                host.autoresizingMask = [.width, .height]
                if sessionsVisible { sessions = host } else { map = host }
            }
            guard host.superview !== self else { return }
            (sessionsVisible ? map : sessions)?.removeFromSuperview()
            host.frame = bounds
            addSubview(host)
        }
    }

    func makeNSView(context: Context) -> Container { Container() }

    func updateNSView(_ view: Container, context: Context) {
        let page = content.stationTheme()
            .environment(\.stationToolSetupPorts, context.environment.stationToolSetupPorts)
        view.show(AnyView(page), sessionsVisible: sessionsVisible)
    }
}

/// Retain original view state without hidden-page width, painting or input.
private struct ControlCenterPageVisibility: ViewModifier {
    let active: Bool
    let width: CGFloat
    func body(content: Content) -> some View {
        content
            .frame(width: active ? width : 0, height: active ? nil : 0)
            .clipped()
            .opacity(active ? 1 : 0)
            .disabled(!active)
            .allowsHitTesting(active)
            .accessibilityHidden(!active)
    }
}
