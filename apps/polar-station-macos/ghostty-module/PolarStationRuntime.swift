#if POLAR_STATION
    import AppKit
    import Darwin
    import AVFoundation
    import CPolarStationDesktopClient
    import PolarTmuxHostClient
    import PolarTmuxMacUI
    import SwiftUI
    import UserNotifications

    // AppKit retargets native tab menu items to the clicked window on reuse.
    extension TerminalWindow {
        @objc func stationTabCommand(_ sender: NSMenuItem) {
            guard let controller = windowController as? TerminalController else { return }
            PolarStationRuntime.shared.runTabCommand(sender, controller: controller)
        }
    }

    @objc(PolarStationApplication)
    final class PolarStationApplication: NSApplication {
        override func restoreWindow(
            withIdentifier identifier: NSUserInterfaceItemIdentifier,
            state: NSCoder,
            completionHandler: @escaping (NSWindow?, Error?) -> Void
        ) -> Bool {
            if NativeWindowRestorationPolicy.shouldDiscardPersistedWindow(
                identifier: identifier.rawValue
            ) {
                completionHandler(nil, nil)
                return true
            }
            return super.restoreWindow(
                withIdentifier: identifier,
                state: state,
                completionHandler: completionHandler
            )
        }
    }

    private struct QuickCreatedSession: Encodable {
        let workspaceID: String
        let tabID: String
        let paneID: String
        let sessions: [SessionRowProjectionV1.Identity]
        var focusSingle = false
    }

    private final class LayoutAdmissions {
        let pointer = polar_station_layout_admissions_new()
        deinit { polar_station_layout_admissions_free(pointer) }
    }

    private struct PendingLocalWorkspaceOperation {
        var token: UInt64 = 0
        let window: PolarStationWindowContext
        let generation: UInt64
        let operation: ControlCenterIntentOperationV1?
        let log: NativeWorkspaceOperationLog
        var work: (@MainActor () async throws -> Void)? = nil
        var requireWindow = true
        var workCompletion: (@MainActor (Error?) -> Void)? = nil
        var creation: QuickCreatedSession? = nil
        let completion: (@MainActor (String?) -> Void)?
    }

    @MainActor
    final class PolarStationWindowContext: ObservableObject {
        let executor: PolarStationNativeExecutor
        let settingsNavigation = SettingsNavigation()
        let settingsEdits=SettingsEditInteraction()
        let settingsFormBuffer=SettingsFormBuffer()
        let voiceFormBuffer=VoiceFormBuffer()
        let connectorFormBuffer=ConnectorFormBuffer()
        var settingsFormHosts:[String:NSHostingView<PolarStationSettingsRoot>]=[:]
        let connectionForms = SettingsConnectionForms()
        let diagnostics=DiagnosticsInteraction()
        @Published var returnToSessionEditor: (@MainActor () -> Void)?
        var toolSetup:ToolSetupNativePorts {
            ToolSetupNativePorts(launch:{[weak self] setup,replace,started,exited in
                guard let self else {started("The originating workspace is unavailable.");return}
                executor.launchSetup(setup,replacing:replace,started:started,exited:exited)
            },result:{[weak self] status,retry in
                self?.executor.setupResult(status,retry:retry)
            },focus:{[weak self] in self?.executor.focusSetup($0)}, openDiagnostics: { [weak self] target, section, editor, recheck in
                guard let self else { return }
                let original = NSApp.windows.first { $0.identifier?.rawValue == "polar-station-session-editor-" + editor.uuidString }
                returnToSessionEditor = { [weak original] in
                    guard let original else { return }
                    recheck()
                    original.makeKeyAndOrderFront(nil)
                }
                PolarStationRuntime.shared.openSettingsRoute(.init(page:"setup", remote:target != "local", section:section,target:target), in:self)
            })
        }
        let presentation = ControlCenterPresentationState()
        let applicationShortcuts = ApplicationShortcutCommandState()
        let workspaceManager = WorkspaceManagerWindow()
        var expandedLayoutHost: NSHostingView<AnyView>?
        @Published var layout: NativeWorkspaceLayoutView?
        fileprivate var paneHost: NSHostingView<PolarStationPaneRoot>?
        fileprivate var shortcutEditorHost: NSHostingView<PolarStationSessionShortcutRoot>?
        var classificationEditor: NSHostingView<AnyView>?
        @Published var columbusView: PolarStationGraphicsView?
        @Published var previewed: ColumbusHit.Source?
        private var previewTask: Task<Void, Never>?

        @Published var previewStatus: String?
        private var previewRequest = UUID()

        private func cancelPreviewRequest() {
            previewRequest = UUID()
            previewTask?.cancel()
            previewTask = nil
            previewStatus = nil
            previewed = nil
        }

        func closePreview() {
            guard previewed != nil || executor.focusedColumbusSource != nil || previewStatus != nil else { return }
            cancelPreviewRequest()
            executor.enqueueWork({ [executor] in
                _ = try await executor.finishColumbusFocus()
            }, false, { [weak self] error in
                if let error { self?.executor.persistenceFailed?(error.localizedDescription) }
            })
        }

        func finishPreviewBeforeOpening(_ source: ColumbusHit.Source?) async throws -> Bool {
            let retaining = source != nil && previewed == source
            if !retaining { cancelPreviewRequest() }
            let request = previewRequest
            // The preview task queues its mount before returning. Keep must run
            // behind that mount, including when Open is still resolving the hit.
            if retaining { await previewTask?.value }
            guard request == previewRequest else { throw CancellationError() }
            let kept = try await executor.finishColumbusFocus(keeping: source) { [weak self] in
                self?.previewRequest == request
            }
            guard request == previewRequest else { throw CancellationError() }
            if retaining && !kept {
                throw NSError(domain: "Columbus", code: 1, userInfo: [NSLocalizedDescriptionKey:
                    previewStatus ?? PolarStationNativeWorkspaceError.workspaceChanged.localizedDescription])
            }
            cancelPreviewRequest()
            return kept
        }

        func preview(_ hit: ColumbusHit, terminal: SessionRowProjectionV1.Identity?, alreadyPlaced: Bool,
                     resume: @escaping @MainActor () async throws -> SessionRowProjectionV1.Identity) {
            if previewed == hit.id { closePreview(); return }
            cancelPreviewRequest()
            closeExplorer()
            guard let container = activeContainer, let workspaceID = executor.workspaceID,
                  let tabID = layout?.selectedTabID else { return }
            let request = previewRequest
            previewed = hit.id
            func finished(_ error: Error?) {
                guard previewRequest == request else { return }
                previewed = executor.focusedColumbusSource
                previewStatus = error?.localizedDescription
            }
            func mount(_ identity: SessionRowProjectionV1.Identity) {
                executor.enqueueWork({ [weak self, weak container] in
                    guard let self, let container, self.previewRequest == request, self.activeContainer === container else { return }
                    try await self.executor.previewColumbusPane(identity, source: hit.id, workspaceID: workspaceID, tabID: tabID)
                }, true, finished)
            }
            if let terminal { mount(terminal); return }
            if !alreadyPlaced {
                do { try executor.checkColumbusResumeCapacity(tabID: tabID) } catch { finished(error); return }
            }
            previewStatus = "Resuming Session…"
            previewTask = Task { @MainActor in
                do {
                    let identity = try await resume()
                    guard !Task.isCancelled, previewRequest == request, activeContainer === container else { return }
                    mount(identity)
                } catch { finished(error) }
            }
        }
        struct ExplorerReview: Equatable {
            let viewID: String
            let revision: UInt64
            let endpoint: URL?
        }
        var preparingReview: ExplorerReview?
        var projectionTask: Task<(action: String, payload: String, digest: String?), Error>?
        var displayedReview: ExplorerReview?
        var parkedExplorer: PolarStationGraphicsView?
        func hideExplorer(_ review: ExplorerReview?) {
            guard let review, displayedReview == review || preparingReview == review, let view = columbusView else {
                closeColumbus()
                return
            }
            view.setPresentation(scope: columbusViewID, visible: false)
            parkedExplorer = view
            columbusView = nil
            activeContainer?.showExpandedWorkspaceLayout(nil)
        }
        let columbusViewID = "columbus-" + UUID().uuidString.lowercased()
        func showClassificationEditor(_ content: AnyView?) {
            guard let content else { closeClassificationEditor(); return }
            closePreview()
            closeExplorer()
            guard let container = activeContainer else { return }
            let host = NSHostingView(rootView: AnyView(content
                .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .topLeading)
                .background(Color(nsColor: .windowBackgroundColor))))
            classificationEditor = host
            container.showExpandedWorkspaceLayout(host, coverComposer: true)
        }
        private func closeClassificationEditor() {
            if let editor = classificationEditor {
                classificationEditor = nil
                if editor.superview != nil { activeContainer?.showExpandedWorkspaceLayout(nil) }
            }
        }
        private func closeExplorer() {
            projectionTask?.cancel()
            projectionTask = nil
            preparingReview = nil
            parkedExplorer?.retire()
            parkedExplorer = nil
            displayedReview = nil
            closeClassificationEditor()
            guard let view = columbusView else { return }
            view.retire()
            if view.superview != nil { activeContainer?.showExpandedWorkspaceLayout(nil) }
            columbusView = nil
        }
        func closeColumbus() {
            closePreview()
            closeExplorer()
        }
        weak var activeContainer: TerminalViewContainer? {
            willSet {
                guard newValue !== activeContainer else { return }
                if let window = activeContainer?.window, newValue?.window === window { return }
                closeColumbus()
            }
        }
        var widthPreferenceLoaded = false
        init(executor: PolarStationNativeExecutor) {
            self.executor = executor
            layout = executor.layoutView()
        }
    }

    private struct ExpandedWorkspaceLayout: View {
        @ObservedObject var context: PolarStationWindowContext
        @ObservedObject var model: ControlCenterStore
        let emit: @MainActor (ControlCenterIntentV1) -> Void

        var body: some View {
            WorkspaceLayoutDetail(manager: context.workspaceManager, model: model, liveLayout: context.layout, emit: emit)
        }
    }

    private struct PolarStationPaneRoot: View {
        @ObservedObject var windowContext: PolarStationWindowContext
        @ObservedObject var model: ControlCenterStore
        @ObservedObject var workspaceManager: WorkspaceManagerWindow
        @ObservedObject var applicationShortcuts: ApplicationShortcutCommandState
        @ObservedObject var presentation: ControlCenterPresentationState
        let handlePresentationAction:
            @MainActor (ControlCenterPresentationAction) -> Void
        let dispatchIntent: @MainActor (ControlCenterIntentV1) -> Void
        let newChat: () -> Void
        let navigateToSessionPane: @MainActor (String) -> Void
        let performLocalWorkspaceOperation:
            @MainActor (ControlCenterIntentOperationV1) -> Void

        private func columbusAgent(_ hit: ColumbusHit, in projection: ControlCenterProjectionV1) -> AgentSessionCatalogRowV1? {
            projection.agentSessions.first {
                $0.owner_host_id == hit.source.owner && $0.endpoint_id == hit.source.endpoint && $0.thread_id == hit.source.thread
            }
        }

        private func columbusBinding(_ hit: ColumbusHit, in projection: ControlCenterProjectionV1)
            -> (live: SessionRowProjectionV1.Identity?, alreadyPlaced: Bool) {
            let agent = columbusAgent(hit, in: projection)
            let layout = windowContext.layout
            let current = layout?.tabs.first { $0.tabID == layout?.selectedTabID }
            func placed(_ id: SessionRowProjectionV1.Identity) -> Bool {
                current?.panes.contains {
                    $0.executionTargetID == id.executionTargetID && $0.tmuxSessionID == id.tmuxSessionID
                } == true
            }
            // An offline binding may reuse a slot but still needs Host Open.
            return (agent?.live_terminals?.first(where: placed) ?? agent?.live_terminals?.first,
                    agent?.terminals?.contains(where: placed) == true)
        }

        var body: some View {
            VStack(spacing: 0) {
                    if let projection = model.projection {
                        ControlCenterView(
                            hideControlCenter: { PolarStationRuntime.shared.hideControlCenter(in: windowContext) },
                            previewWorkspace: { PolarStationRuntime.shared.previewWorkspace($0, in: windowContext) },
                            workspacePreviewOnly: workspaceManager.isPreview,
                            projection: projection,
                            nativeLayoutView: windowContext.layout,
                            presentation: presentation.body,
                            backendAvailability: model.backendAvailability,
                            liveSessions: model.sessionRuntime,
                            inboxMessages: model.inboxMessages,
                            inboxLoading: model.isInboxLoading,
                            inboxError: model.inboxError,
                            submitInboxReply: model.replyToInboxMessage,
                            editInboxDraft: model.editInboxDraft,
                            approveInboxDraft: model.approveInboxMessage,
                            emitPresentationAction: handlePresentationAction,
                            emitWorkspaceOperation:
                                performLocalWorkspaceOperation,
                            emitIntent: dispatchIntent,
                            navigateToSessionPane: navigateToSessionPane,
                            submitSSHTarget: model.submitSSHTarget,
                            applicationShortcuts: applicationShortcuts,
                            newChat: newChat,
                            requestCodex: model.requestCodex,
                            searchColumbus: model.searchColumbus,
                            columbusActions: .init(previewed: windowContext.previewed, previewStatus: windowContext.previewStatus, location: { hit in
                                let agent = columbusAgent(hit, in: projection)
                                guard let terminals = agent?.live_terminals, !terminals.isEmpty else { return "History" }
                                let tab = windowContext.layout?.tabs.firstIndex { tab in
                                    tab.panes.contains { pane in terminals.contains {
                                        $0.executionTargetID == pane.executionTargetID && $0.tmuxSessionID == pane.tmuxSessionID
                                    } }
                                }
                                return tab.map { "Tab \($0 + 1)" } ?? "Live"
                            }, preview: { hit in
                                guard let hit else { windowContext.closePreview(); return }
                                let binding = columbusBinding(hit, in: projection)
                                windowContext.preview(hit, terminal: binding.live, alreadyPlaced: binding.alreadyPlaced) {
                                    let result = try await model.columbusResult(.init(open: [hit.source]))
                                    guard let opened = result.sessions?.first, opened.source == hit.source,
                                          let identity = opened.terminal else {
                                        throw NSError(domain: "Columbus", code: 1, userInfo: [
                                            NSLocalizedDescriptionKey: result.sessions?.first?.error ?? result.code ?? "Could not resume Session"
                                        ])
                                    }
                                    return identity
                                }
                            }, open: { rows, batch in
                                guard let layout = windowContext.layout else { throw CocoaError(.featureUnsupported) }
                                let workspaceID = layout.workspaceID
                                let tabID = layout.selectedTabID
                                if try await windowContext.finishPreviewBeforeOpening(batch ? nil : rows.first?.id) {
                                    handlePresentationAction(.showCompactLayout)
                                    return [:]
                                }
                                if !batch, let hit = rows.first {
                                    guard let current = windowContext.layout, current.workspaceID == workspaceID,
                                          current.selectedTabID == tabID else { throw PolarStationNativeWorkspaceError.workspaceChanged }
                                    let binding = columbusBinding(hit, in: projection)
                                    if let live = binding.live {
                                        try await windowContext.executor.placeColumbus([live], workspaceID: workspaceID, tabID: tabID, batch: false)
                                        handlePresentationAction(.showCompactLayout)
                                        return [:]
                                    }
                                    if !binding.alreadyPlaced {
                                        try windowContext.executor.checkColumbusResumeCapacity(tabID: tabID)
                                    }
                                }
                                let response = try await model.columbusResult(.init(open: rows.map(\.source)))
                                guard let sessions = response.sessions else { throw CocoaError(.coderInvalidValue) }
                                let terminals = sessions.compactMap(\.terminal)
                                let errors = Dictionary(uniqueKeysWithValues: sessions.compactMap { row in row.error.map { (row.source, $0) } })
                                if !terminals.isEmpty {
                                    try await windowContext.executor.placeColumbus(terminals, workspaceID: workspaceID, tabID: tabID, batch: batch)
                                    if errors.isEmpty { handlePresentationAction(.showCompactLayout) }
                                }
                                return errors
                            }),
                            openColumbusExplorer: { query, sources, viewID, revision, resultPage in
                                let review = revision == nil && resultPage ? viewID.map {
                                    PolarStationWindowContext.ExplorerReview(viewID: $0, revision: model.columbusRevision, endpoint: model.selectedBackendSocket)
                                } : nil
                                if let review, windowContext.displayedReview == review || windowContext.preparingReview == review { return }
                                let view: PolarStationGraphicsView
                                if let shown = windowContext.columbusView {
                                    view = shown
                                } else {
                                    guard review != nil, model.selectedBackendSocket != nil, let container = windowContext.activeContainer,
                                          windowContext.previewed == nil, windowContext.classificationEditor == nil else { return }
                                    windowContext.parkedExplorer?.retire()
                                    guard let next = try PolarStationGraphicsView(viewID: windowContext.columbusViewID) else { return }
                                    view = next
                                    view.prepareSize = (container.bounds.size, container.window?.backingScaleFactor ?? 1)
                                    windowContext.parkedExplorer = view
                                }
                                windowContext.projectionTask?.cancel()
                                windowContext.preparingReview = review
                                windowContext.displayedReview = nil
                                view.hostEvent = nil
                                let fetch = Task { @MainActor in
                                    try await model.columbusProjection(query, sources: sources, viewID: viewID, revision: revision, resultPage: resultPage)
                                }
                                windowContext.projectionTask = fetch
                                let content: (action: String, payload: String, digest: String?)
                                do { content = try await fetch.value }
                                catch {
                                    if !fetch.isCancelled { windowContext.preparingReview = nil }
                                    throw error
                                }
                                guard !fetch.isCancelled, windowContext.columbusView === view || windowContext.parkedExplorer === view else { return }
                                if let digest = content.digest, let review {
                                    view.hostEvent = { [weak windowContext, weak view] event in
                                        guard let windowContext, let view, windowContext.preparingReview == review,
                                              windowContext.columbusView === view || windowContext.parkedExplorer === view,
                                              let state = event["state"] as? [String: Any] else { return }
                                        if state["prepare_result_digest"] as? String == digest {
                                            view.finishResultPreparation()
                                        } else if state["displayed_result_digest"] as? String == digest {
                                            view.confirmPreparedResult()
                                            windowContext.displayedReview = review
                                            windowContext.preparingReview = nil
                                            view.hostEvent = nil
                                        }
                                    }
                                }
                                if content.digest == nil || review == nil {
                                    view.prepareSize = nil
                                    windowContext.preparingReview = nil
                                    if windowContext.parkedExplorer === view {
                                        view.retire()
                                        windowContext.parkedExplorer = nil
                                        return
                                    }
                                }
                                let stage = view.prepareSize != nil && content.action == "open_result_page"
                                view.sendCommand(stage ? "prepare_result_page" : content.action, query: content.payload)
                            },
                            showColumbusEditor: { windowContext.showClassificationEditor($0) },
                            columbusExplorerVisible: windowContext.columbusView != nil,
                            setColumbusExplorerVisible: { visible, viewID in
                                let review = viewID.map { PolarStationWindowContext.ExplorerReview(viewID: $0, revision: model.columbusRevision, endpoint: model.selectedBackendSocket) }
                                if !visible && viewID == nil { windowContext.closeColumbus(); return }
                                guard visible != (windowContext.columbusView != nil) else { return }
                                if !visible { windowContext.hideExplorer(review); return }
                                guard let container = windowContext.activeContainer else { throw CocoaError(.featureUnsupported) }
                                let view: PolarStationGraphicsView
                                if let review, windowContext.displayedReview == review || windowContext.preparingReview == review, let parked = windowContext.parkedExplorer {
                                    view = parked
                                    windowContext.parkedExplorer = nil
                                } else {
                                    windowContext.closeColumbus()
                                    guard let fresh = try PolarStationGraphicsView(viewID: windowContext.columbusViewID) else { throw CocoaError(.featureUnsupported) }
                                    view = fresh
                                }
                                container.showExpandedWorkspaceLayout(view, coverComposer: true)
                                view.setPresentation(scope: windowContext.columbusViewID, visible: true)
                                windowContext.columbusView = view
                            },
                            columbusRevision: model.columbusRevision,
                            codexStateRevision: model.codexStateRevision,
                            readSessionEditor: model.readSessionEditor,
                            prepareSessionEditor: model.prepareSessionEditor,
                            sessionCreationRecovery: model.sessionCreationRecovery,
                            settingsNavigation:windowContext.settingsNavigation,
                            settingsContent: { route in AnyView(PolarStationSettings(route: route, windowContext: windowContext, model: model, navigation: windowContext.settingsNavigation)) }
                        )
                    } else {
                        Color.clear
                            .frame(maxWidth: .infinity, maxHeight: .infinity)
                    }
            }
            .frame(maxWidth: .infinity, maxHeight: .infinity)
            .polarStationInterfaceTextScale(
                percent: model.settingsProjection?.appearance.interfaceTextScalePercent ?? 100
            )
            .stationTheme()
            .environment(\.stationToolSetupPorts,windowContext.toolSetup)
            .accessibilityIdentifier("polar-station-control-center")
        }

    }

    private struct PolarStationSessionShortcutRoot: View {
        @ObservedObject var context: PolarStationWindowContext
        @ObservedObject var model: ControlCenterStore
        var body: some View {
            if let projection = model.projection {
                SessionShortcutEditorHost(shortcuts: context.applicationShortcuts,
                    projection: projection, layout: context.layout,
                    requestCodex: model.requestCodex, read: model.readSessionEditor,
                    prepare: model.prepareSessionEditor, submit: model.submitSSHTarget,
                    recovery: model.sessionCreationRecovery, codexStateRevision: model.codexStateRevision)
                    .environment(\.stationToolSetupPorts,context.toolSetup)
            }
        }
    }

    private struct PolarStationIPhoneRoot: View {
        @ObservedObject var model: ControlCenterStore
        let pairing: StationDesktopPairing
        let dismiss: @MainActor () -> Void

        var body: some View {
            VStack(spacing: 0) {
                BackendStatusBanner(
                    availability: model.backendAvailability,
                    retry: model.retryBackend
                )
                StationPairingContent(pairing: pairing, dismiss: dismiss)
            }
            .polarStationInterfaceTextScale(
                percent: model.settingsProjection?.appearance.interfaceTextScalePercent ?? 100
            )
        }
    }

    @MainActor
    private final class PolarStationAuxiliaryWindowCoordinator:
        NSObject,
        NSWindowDelegate
    {
        private let model: ControlCenterStore
        private let pairing = StationDesktopPairing()
        private var controllers: [String: NSWindowController] = [:]

        init(model: ControlCenterStore) {
            self.model = model
        }

        func show(
            _ descriptor: AuxiliarySurfaceProjectionV1,
            on screen: NSScreen?
        ) {
            guard descriptor.id == .iphone else { return }
            let key = descriptor.id.rawValue
            let controller: NSWindowController
            if let existing = controllers[key],
               let window = existing.window
            {
                window.title = descriptor.title
                controller = existing
            } else {
                let window = makeWindow(descriptor)
                position(window, on: screen)
                controller = NSWindowController(window: window)
                controllers[key] = controller
            }

            if controller.window?.isVisible != true { pairing.open() }
            NSApp.activate(ignoringOtherApps: true)
            controller.showWindow(nil)
            controller.window?.makeKeyAndOrderFront(nil)
        }

        func hide(_ surface: AuxiliarySurfaceIDV1) {
            if surface == .iphone { pairing.close() }
            controllers[surface.rawValue]?.window?.orderOut(nil)
        }

        func hideAll() {
            pairing.close()
            controllers.values.forEach { $0.window?.orderOut(nil) }
        }

        private func makeWindow(
            _ descriptor: AuxiliarySurfaceProjectionV1
        ) -> NSWindow {
            let size=NSSize(width:420,height:529)
            let minimumSize=NSSize(width:390,height:460)
            let window = NSWindow(
                contentRect: NSRect(origin: .zero, size: size),
                styleMask: [
                    .titled,
                    .closable,
                    .miniaturizable,
                    .resizable,
                ],
                backing: .buffered,
                defer: false
            )
            window.identifier = NSUserInterfaceItemIdentifier(
                descriptor.id.rawValue
            )
            window.title = descriptor.title
            window.contentMinSize = minimumSize
            window.isReleasedWhenClosed = false
            window.isRestorable = false
            window.collectionBehavior = [
                .moveToActiveSpace,
                .fullScreenAuxiliary,
            ]
            window.delegate = self
            window.contentViewController = contentController(
                for: descriptor.id
            )
            return window
        }

        private func contentController(for surface:AuxiliarySurfaceIDV1) -> NSViewController {
            NSHostingController(rootView:PolarStationIPhoneRoot(model:model,pairing:pairing,dismiss:{ [weak self] in
                self?.pairing.close()
                self?.model.send(.closeAuxiliary(surface:surface))
            }))
        }

        private func position(_ window: NSWindow, on screen: NSScreen?) {
            guard let visibleFrame = screen?.visibleFrame else {
                window.center()
                return
            }
            var frame = window.frame
            frame.size.width = min(frame.width, visibleFrame.width)
            frame.size.height = min(frame.height, visibleFrame.height)
            frame.origin.x = visibleFrame.midX - frame.width / 2
            frame.origin.y = visibleFrame.midY - frame.height / 2
            window.setFrame(frame, display: false)
        }

        func windowShouldClose(_ sender: NSWindow) -> Bool {
            guard let identifier = sender.identifier?.rawValue,
                  let surface = AuxiliarySurfaceIDV1(rawValue: identifier)
            else {
                sender.orderOut(nil)
                return false
            }
            if surface == .resources { model.cancelResourceFile() }
            if surface == .iphone { pairing.close() }
            model.send(.closeAuxiliary(surface: surface))
            return false
        }
    }

    @MainActor
    final class PolarStationRuntime: NSObject, UNUserNotificationCenterDelegate {
        static let shared = PolarStationRuntime()
        static let compactWidth: CGFloat = ControlCenterWidthPolicy.maximumMapWidth
        static let expandedWidth: CGFloat =
            ControlCenterWidthPolicy.sessionsWidth +
            ControlCenterWidthPolicy.dividerWidth +
            ControlCenterWidthPolicy.maximumMapWidth

        private let model: ControlCenterStore
        private let backendWindow = StationBackendWindow()
        private var backendSwitchInProgress = false
        private let primaryWindow = PolarStationWindowContext(executor: PolarStationNativeExecutor())
        private var additionalWindows: [PolarStationWindowContext] = []
        private weak var lastActiveWindow: PolarStationWindowContext?
        private var windowRestorationStarted = false
        private var allWindows: [PolarStationWindowContext] { [primaryWindow] + additionalWindows }
        private var activeWindow: PolarStationWindowContext {
            if let window = NSApp.keyWindow ?? NSApp.mainWindow,
               let context = allWindows.first(where: { $0.executor.owns(window) }) { return context }
            return lastActiveWindow ?? primaryWindow
        }
        private var executor: PolarStationNativeExecutor { activeWindow.executor }
        private func context(for window: NSWindow) -> PolarStationWindowContext? {
            allWindows.first { $0.executor.owns(window) }
        }
        private func context(workspaceID: String) -> PolarStationWindowContext? {
            allWindows.first { $0.executor.initialControllerIsAttached && $0.executor.workspaceID == workspaceID }
        }
        func reconnectLocalHost() { model.retryBackend() }

        func openBackendSettings() {
            backendWindow.capture = { [weak self] in
                guard let catalog = self?.primaryWindow.executor.managementCatalog else { throw PolarStationNativeExecutorError.workspaceUnavailable }
                return try JSONEncoder().encode(catalog)
            }
            backendWindow.requestHost = { [weak self] request in
                guard let self else { throw PolarStationNativeExecutorError.workspaceUnavailable }
                return try await self.model.requestHostTransfer(request)
            }
            backendWindow.requestBackend = { [weak self] data in
                guard let self else { throw PolarStationNativeExecutorError.workspaceUnavailable }
                return try await self.model.requestBackend(data)
            }
            backendWindow.save = { [weak self] data in
                guard let self else { throw PolarStationNativeExecutorError.workspaceUnavailable }
                guard !self.lgpWorkspace.dictate.backendSwitchBlocked, self.lgpWorkspace.flushDrafts() else {
                    throw NSError(domain:"Backend",code:1,userInfo:[NSLocalizedDescriptionKey:"Finish Dictate and save drafts before switching backends."])
                }
                try await self.primaryWindow.executor.commitBackendReferences(data)
            }
            backendWindow.suspend = { [weak self] in
                guard let self else { throw PolarStationNativeExecutorError.workspaceUnavailable }
                guard await self.settingsText.confirmClose() else { throw CancellationError() }
                for context in self.allWindows { guard await context.executor.confirmSetupTermination() else { throw CancellationError() } }
                self.backendSwitchInProgress = true
                for context in self.allWindows { await context.executor.suspendBackend() }
            }
            backendWindow.restore = { [weak self] in
                guard let self else { return }
                self.backendSwitchInProgress = false
                for context in self.allWindows {
                    context.executor.resumeBackend()
                }
                self.refreshWindowLayouts()
            }
            backendWindow.present(current:model.selectedBackendSocket?.path ?? PolarTmuxSocketPath.resolve().path)
        }

        func previewWorkspace(_ id: String?, in context: PolarStationWindowContext) {
            if context.activeContainer == nil, context === activeWindow { toggleControlCenter(nil) }
            if !context.presentation.body.sessionsVisible { handlePresentationAction(.expandLayout, in: context) }
            if let id { context.workspaceManager.selected = id }
        }

        private func reconcileExpandedLayout(in context: PolarStationWindowContext) {
            guard let container = context.activeContainer else { return }
            if context.parkedExplorer != nil && context.presentation.body.selectedTab != .inbox { context.closeColumbus() }
            if context.classificationEditor != nil || context.columbusView != nil || context.previewed != nil {
                if context.presentation.body.selectedTab == .inbox { return }
                context.closeColumbus()
            }
            guard context.presentation.body.sessionsVisible, let window = container.window else {
                container.showExpandedWorkspaceLayout(nil)
                return
            }
            let manager = context.workspaceManager
            if context.expandedLayoutHost == nil {
                manager.ideaSources = { [weak self] in self?.lgpWorkspace.portableIdeaSources ?? [:] }
                manager.requestHostTransfer = { [weak self] request in
                    guard let self else { throw PolarStationNativeExecutorError.workspaceUnavailable }
                    return try await model.requestHostTransfer(request)
                }
                manager.dispatch = { [weak self, weak context] action, id, name in
                    guard let self, let context, context.activeContainer != nil, !quitRequested
                    else { throw PolarStationNativeExecutorError.workspaceUnavailable }
                    try await performWorkspaceDetailAction(action, id: id, name: name, in: context)
                }
                context.expandedLayoutHost = NSHostingView(rootView: AnyView(
                    ExpandedWorkspaceLayout(context: context, model: model) { [weak self, weak context] intent in
                        guard let context, !context.workspaceManager.isPreview else { return }
                        self?.dispatchControlCenterIntent(intent, in: context)
                    }.stationTheme()
                ))
            }
            if context.expandedLayoutHost?.superview !== container {
                manager.connections = model.projection?.connections
                manager.attach(to: window, current: context.executor.workspaceID, selected: manager.selected,
                    catalog: primaryWindow.executor.managementCatalog,
                    machines: model.projection?.connections.machines, sessions: model.projection?.sessions.rows ?? [])
                container.showExpandedWorkspaceLayout(context.expandedLayoutHost)
            }
        }

        private func performWorkspaceDetailAction(_ action: String, id: String, name: String, in context: PolarStationWindowContext) async throws {
            if action == "open_new", self.context(workspaceID: id) == nil {
                guard let ghostty = startupGhostty else { throw PolarStationNativeExecutorError.workspaceUnavailable }
                try context.executor.authorizeLifecycle("open_new", target: id)
                pendingUnboundWindows += 1
                let controller = TerminalController.newWindow(ghostty)
                guard let destination = ensureContext(for: controller) else { throw PolarStationNativeExecutorError.workspaceUnavailable }
                _ = destination.executor.attach(controller)
                try await openWorkspaceDetail(id, in: destination)
            } else if action == "open" || action == "open_new" {
                try await openWorkspaceDetail(id, in: context)
            } else {
                let owner = self.context(workspaceID: id)?.executor ?? primaryWindow.executor
                try await owner.manageWorkspace(action, id: id, name: name)
            }
            refreshWindowLayouts()
        }

        private func openWorkspaceDetail(_ id: String, in context: PolarStationWindowContext) async throws {
            try await withCheckedThrowingContinuation { (continuation: CheckedContinuation<Void, Error>) in
                performLocalWorkspaceOperation(.selectWorkspace(workspaceID: id), in: context) { message in
                    if let message { continuation.resume(throwing: NSError(domain: "Workspace", code: 1, userInfo: [NSLocalizedDescriptionKey: message])) }
                    else { continuation.resume() }
                }
            }
        }

        private var pendingUnboundWindows = 0
        private var closingGroups = Set<ObjectIdentifier>()
        private let closingWindows = NSHashTable<NSWindow>.weakObjects()
        private func ensureContext(for controller: TerminalController) -> PolarStationWindowContext? {
            if let context = allWindows.first(where: { $0.executor.owns(controller) }) { return context }
            if !primaryWindow.executor.initialControllerIsAttached && additionalWindows.isEmpty {
                primaryWindow.executor.reset()
                if pendingUnboundWindows > 0 { pendingUnboundWindows -= 1; primaryWindow.executor.prepareUnboundWindow() }
                return primaryWindow
            }
            do {
                let context = PolarStationWindowContext(executor: try PolarStationNativeExecutor(shared: primaryWindow.executor))
                if pendingUnboundWindows > 0 { pendingUnboundWindows -= 1 }
                additionalWindows.append(context)
                configureExecutor(context)
                return context
            } catch {
                model.presentLocalError(error)
                return nil
            }
        }
        private func restoreWorkspaceWindowsIfReady() {
            guard !windowRestorationStarted, !stopping,
                  primaryWindow.executor.initialReadFinished,
                  primaryWindow.executor.initialControllerIsAttached,
                  startupGhostty != nil else { return }
            windowRestorationStarted = true
            // Only the selected Workspace is a launch target. Other saved
            // Workspaces are opened by an explicit user window/menu action.
            rememberOpenWorkspaceWindows()
        }

        private func rememberOpenWorkspaceWindows() {
            guard windowRestorationStarted, !stopping else { return }
            let ids = allWindows.filter { $0.executor.initialControllerIsAttached }.compactMap { $0.executor.workspaceID }
            primaryWindow.executor.rememberOpenWindows(ids)
        }
        private func refreshWindowLayouts(rememberWindows: Bool = true) {
            for context in allWindows {
                let nextLayout = context.executor.layoutView()
                if context.layout != nextLayout { context.layout = nextLayout }
                if context.executor.workspaceID != nil {
                    context.presentation.restoreLegacyTab(inboxVisible: context.executor.panelVisibility.inbox)
                }
                if TerminalController.all.contains(where:{context.executor.owns($0) && $0.terminalViewContainer != nil}),
                   let remote=context.executor.consumeLegacySettingsScope() {
                    openSettingsRoute(.init(page:"setup",remote:remote),in:context)
                }
            }
            model.setNativeLayoutView(activeWindow.layout)
            if let id = activeWindow.executor.workspaceID, let revision = activeWindow.executor.managementCatalog?.revision {
                model.publishTabLayout(id: id, revision: revision)
            }
            if rememberWindows { rememberOpenWorkspaceWindows() }
            for context in allWindows {
                context.workspaceManager.refresh(primaryWindow.executor.managementCatalog, current: context.executor.workspaceID,
                    machines: model.projection?.connections.machines, sessions: model.projection?.sessions.rows ?? [])
            }
        }
        func cycleFoldedWorkspaceTab(for window: NSWindow, previous: Bool) -> Bool {
            guard let context = context(for: window),
                  context.executor.layoutView()?.tabs.contains(where: \.folded) == true else { return false }
            performLocalWorkspaceOperation(.nativeTabGroup(previous ? .previous : .next, tabID: nil), in: context)
            return true
        }

        private let lgpWorkspace = PolarStationLgpWorkspace()
        private let widthPreferences = ControlCenterWidthPreferences()
        private var presentation: ControlCenterPresentationState { activeWindow.presentation }
        private var applicationShortcuts: ApplicationShortcutCommandState { activeWindow.applicationShortcuts }
        private var quickCreateTabs: Set<String> = []
        private lazy var auxiliaryWindows =
            PolarStationAuxiliaryWindowCoordinator(model: model)
        lazy var settingsVoiceTools: PolarStationVoiceTools = {
            let tools=PolarStationVoiceTools()
            tools.setShortcut={value,reply in PolarStationRuntime.shared.configureDictateShortcut(value,reply:reply)}
            tools.recoverRecording={id in PolarStationRuntime.shared.recoverDictateRecording(id)}
            return tools
        }()
        let settingsText=SettingsTextInteraction()
        lazy var settingsTextBuffer=SettingsTextBuffer(interaction:settingsText)
        private var settingsTextPaneID:String?
        private lazy var settingsTextConfirmation=SettingsTextConfirmationPresenter(interaction:settingsText) { [weak self] in
            guard let self else {return nil}
            let existing=self.promptPane()
            let context=existing?.context ?? self.activeWindow
            let tab=existing?.tab ?? context.executor.layoutView()?.selectedTabID
            let window=TerminalController.all.first(where:{context.executor.owns($0) && context.executor.nativeTabID($0)==tab})?.window
            if let window,!window.isKeyWindow {self.presentExplicitly(window)}
            return window
        }
        private var hostProcess: Process?
        private var hostLease: FileHandle?
        private var applicationPresentationState =
            ManagedApplicationPresentationState()
        private var bootstrapController: TerminalController?
        private var startupErrorAlert: NSAlert?
        private var startupGhostty: Ghostty.App?
        private var hostRestartAttempt = 0
        private var stopping = false
        private var statusItem: NSStatusItem?
        private var paneHost: NSHostingView<PolarStationPaneRoot>? {
            get { activeWindow.paneHost }
            set { activeWindow.paneHost = newValue }
        }
        private var activeContainer: TerminalViewContainer? {
            get { activeWindow.activeContainer }
            set { activeWindow.activeContainer = newValue }
        }
        private var widthPreferenceLoaded: Bool {
            get { activeWindow.widthPreferenceLoaded }
            set { activeWindow.widthPreferenceLoaded = newValue }
        }
        private var configured = false
        private lazy var shortcuts = PolarStationShortcuts(
            dispatch: { [weak self] action in
                self?.performShortcut(action) ?? false
            },
            setBadges: { [weak self] mode in
                guard let self else { return }
                if mode != .hidden {
                    self.executor.setPaneBadgeMode(mode)
                } else {
                    for context in self.allWindows { context.executor.setPaneBadgeMode(.hidden) }
                }
            },
            context: { [weak self] in
                guard let self, let window = NSApp.keyWindow, let context = self.context(for: window) else {
                    return StationShortcutHintContext(panes: 0, tabs: 0, idea: false, panel_visible: false, compact_layout: false)
                }
                let layout = context.executor.layoutView()
                let tab = layout.flatMap { $0.tab($0.selectedTabID) }
                let idea = tab?.panes.first(where: { $0.paneID == layout?.selectedPaneID })?.content?.kind == .ideaTree
                return StationShortcutHintContext(panes: UInt32(tab?.panes.count ?? 0), tabs: UInt32(layout?.tabs.count ?? 0),
                    idea: idea, panel_visible: context.activeContainer?.isPolarStationPaneVisible == true,
                    compact_layout: context.presentation.body.isCompactLayout)
            }
        )
        private var pendingControllerAttachments: [ObjectIdentifier: Bool] = [:]
        private var initialWindowPresentationCompleted = false
        private var controlCenterTransitionInFlight = false
        private var pendingAuxiliaryPresentation: AuxiliarySurfaceIDV1?
        private var localWorkspaceOperationInFlight = false
        private var nextManagedTabOrdinal = 2
        private var quitRequested = false
        private var quitSaveInFlight = false
        private var quitSaveCompleted = false
        private let layoutAdmissions = LayoutAdmissions()
        private var nextLayoutToken: UInt64 = 0
        private var pendingLocalWorkspaceOperations:
            [PendingLocalWorkspaceOperation] = []

        private static let hostRestartDelays: [TimeInterval] = [
            0.25,
            0.5,
            1.0,
            2.0,
        ]

        override private init() {
            model = ControlCenterStore(awaitsHostReadiness: true)
            super.init()
        }

        func configureDictateShortcut(_ text:String, reply:@escaping @MainActor ([String:Any])->Void) {lgpWorkspace.dictate.configureShortcut(text,reply:reply)}
        var dictateShortcutHint: String {
            lgpWorkspace.dictate.presentation["shortcut_hint"] as? String ?? ""
        }
        func openRecordingHistory() -> Bool { lgpWorkspace.openRecordingHistory(in: NSApp.keyWindow) }
        func stopSetupDictate() { lgpWorkspace.dictate.stopSetupTrial() }
        func retrySetupDictate(_ id: String) -> Bool { lgpWorkspace.dictate.retrySetupTrial(id) }
        func startSetupDictate(progress: @escaping (String, String?, String?) -> Void, insert: @escaping (String) -> StationDictateTarget.Delivery) -> Bool {
            guard lgpWorkspace.dictate.enabled,
                  lgpWorkspace.dictate.presentation["action"] as? String == "start" else { return false }
            let target = StationDictateTarget(kind: "setup_trial", context: "", insert: insert)
            target.setupProgress = progress
            lgpWorkspace.dictate.toggle(targets: [target], setupTrial: true)
            return true
        }
        func recoverDictateRecording(_ id:String) {lgpWorkspace.dictate.recoverRecording(id)}
        func dictateKeyEvent(_ event: NSEvent) -> Bool { !backendSwitchInProgress && lgpWorkspace.dictate.handleShortcut(event) }
        func dictateShortcutStatus(_ status: String) { lgpWorkspace.dictate.shortcutStatus(status) }
        func dictateShortcutLost() { lgpWorkspace.dictate.shortcutCaptureLost() }

        func start(ghostty: Ghostty.App) {
            StationOperationTrace.record(1)
            stopping = false
            hostRestartAttempt = 0
            startupGhostty = ghostty
            UNUserNotificationCenter.current().delegate = self
            configureWorkspaceBridge()
            GlobalDictationAccess.shared.recheckShortcut = { GlobalEventTap.shared.enableStationDictate() }
            GlobalEventTap.shared.enableStationDictate()
            StationTheme.shared.reloadTerminal = { [weak self] in self?.startupGhostty?.reloadConfig(soft: false) }
            model.setSettingsProjectionSink { [weak self] projection, previous in
                self?.applySettingsProjection(projection, previous: previous)
            }
            installNativeEntries()
            shortcuts.install(
                menuTarget: self,
                toggleSelector: #selector(controlCenterMenuActivated(_:))
            )
            NotificationCenter.default.addObserver(
                self,
                selector: #selector(windowBecameKey(_:)),
                name: NSWindow.didBecomeKeyNotification,
                object: nil
            )
            NotificationCenter.default.addObserver(
                self,
                selector: #selector(windowWillClose(_:)),
                name: NSWindow.willCloseNotification,
                object: nil
            )
            NotificationCenter.default.addObserver(
                self,
                selector: #selector(windowEnteredFullScreen(_:)),
                name: NSWindow.didEnterFullScreenNotification,
                object: nil
            )
            NotificationCenter.default.addObserver(
                self,
                selector: #selector(windowExitedFullScreen(_:)),
                name: NSWindow.didExitFullScreenNotification,
                object: nil
            )
            NotificationCenter.default.addObserver(
                self,
                selector: #selector(applicationBecameActive(_:)),
                name: NSApplication.didBecomeActiveNotification,
                object: nil
            )
            let existing = existingManagedController()
            let startupCommands = applicationPresentationState.start(
                hasVisibleWindow: existing?.window != nil
            )
            executeApplicationPresentation(
                startupCommands.filter { $0 != .startAsynchronousRuntime },
                ghostty: ghostty
            )
            model.prepareForPresentation()
            if ProcessInfo.processInfo.environment["POLAR_TMUX_IPC_SOCKET"] != nil {
                // Isolated app instances keep their own exact-child lease.
                if !startHost() { scheduleHostRestart() }
            } else if polar_station_desktop_lease() {
                let bundle = Bundle.main.bundleURL
                Task { [weak self] in
                    do {
                        try await Task.detached { try Self.wakeHostService(bundle) }.value
                    } catch {
                        self?.model.hostStartupFailed(error)
                    }
                }
            } else {
                model.hostStartupFailed(PolarTmuxLocalIPCError.connectionFailed("Unable to open the desktop lease."))
            }
            model.startHostConnection()
        }

        func stop() {
            stopping = true
            lgpWorkspace.dictate.stop()
            if UNUserNotificationCenter.current().delegate === self {
                UNUserNotificationCenter.current().delegate = nil
            }
            applicationPresentationState.stop()
            NotificationCenter.default.removeObserver(self)
            shortcuts.stop()
            pendingControllerAttachments.removeAll()
            initialWindowPresentationCompleted = false
            for context in allWindows { context.executor.reset(); context.paneHost = nil }
            additionalWindows.removeAll()
            lastActiveWindow = nil
            controlCenterTransitionInFlight = false
            pendingAuxiliaryPresentation = nil
            auxiliaryWindows.hideAll()
            paneHost = nil
            hostLease?.closeFile()
            hostLease = nil
            hostProcess?.terminationHandler = nil
            hostProcess = nil
            bootstrapController = nil
            startupErrorAlert = nil
            StationTheme.shared.stop()
            startupGhostty = nil
        }

        func reopen(ghostty: Ghostty.App) {
            startupGhostty = ghostty
            let existing = existingManagedController()
            executeApplicationPresentation(
                applicationPresentationState.reopen(
                    hasVisibleWindow: existing?.window != nil
                ),
                ghostty: ghostty
            )
        }

        /// Routes every Polar Station New Tab entry through the same native
        /// Workspace FIFO used by the Control Center. Ordinary Ghostty builds
        /// do not compile this runtime.
        func requestManagedNewWindow() {
            guard !quitRequested else { return }
            dispatchControlCenterIntent(.init(controlRevision: 0, operation: .invokeProjectedAction(actionID: "workspace.window.new")))
        }
        func closeAllManagedWindows() {
            for context in allWindows {
                if let window = TerminalController.all.first(where: { context.executor.owns($0) })?.window { _ = closeManagedWindow(window) }
            }
        }

        func requestManagedNewTab() {
            addManagedTab(in: activeWindow)
        }

        private func addManagedTab(in context: PolarStationWindowContext) {
            performLocalWorkspaceOperation(.addTab(title: nextManagedTabTitle(in: context)), in: context)
        }

        private func nextManagedTabTitle(in context: PolarStationWindowContext) -> String {
            let tabs = context.executor.layoutView()?.tabs ?? []
            let titles = Set(tabs.map(\.title))
            nextManagedTabOrdinal = max(
                nextManagedTabOrdinal,
                tabs.count + 1
            )
            while titles.contains("Tab \(nextManagedTabOrdinal)") {
                nextManagedTabOrdinal += 1
            }
            defer { nextManagedTabOrdinal += 1 }
            return "Tab \(nextManagedTabOrdinal)"
        }

        @objc func toggleControlCenter(_ sender: Any?) {
            if let event = NSApp.currentEvent,
               event.type == .keyDown,
               event.isARepeat
            {
                return
            }
            if let button = sender as? NSStatusBarButton,
               let event = NSApp.currentEvent,
               event.type == .rightMouseDown
            {
                showStatusContextMenu(event: event, button: button)
                return
            }
            guard let controller = selectedControllerForControlCenter() else { return }
            toggleControlCenter(for: controller)
        }

        @objc private func controlCenterMenuActivated(_ sender: Any?) {
            if let event = NSApp.currentEvent, event.type == .keyDown,
               event.charactersIgnoringModifiers?.lowercased() == "s",
               event.modifierFlags.intersection([.command, .option, .shift, .control]) == [.command, .option] {
                if !event.isARepeat { _ = performControlCenterShortcut() }
                return
            }
            toggleControlCenter(sender)
        }

        fileprivate func hideControlCenter(in context: PolarStationWindowContext) {
            guard let container = context.activeContainer, container.isPolarStationPaneVisible,
                  let window = container.window, context.executor.owns(window),
                  let controller = window.windowController as? TerminalController else { return }
            if context.presentation.body.sessionsVisible {
                _ = context.presentation.send(.pressLayout)
                context.workspaceManager.selected = context.executor.workspaceID
            }
            container.hidePolarStationPane()
            context.activeContainer = nil
            if let focused = controller.focusedSurface, window.firstResponder !== focused {
                Ghostty.moveFocus(to: focused)
            }
        }

        private func toggleControlCenter(for controller: TerminalController) {
            guard let window = controller.window,
                  let container = controller.terminalViewContainer
            else { return }
            guard !controlCenterTransitionInFlight else { return }
            controlCenterTransitionInFlight = true
            defer {
                shortcuts.refreshVisibleHints()
                DispatchQueue.main.async { [weak self] in
                    self?.controlCenterTransitionInFlight = false
                }
            }

            if activeContainer === container, container.isPolarStationPaneVisible {
                hideControlCenter(in: activeWindow)
                return
            }

            for item in TerminalController.all where executor.owns(item) {
                item.terminalViewContainer?.hidePolarStationPane()
            }
            if !NSApp.isActive || !window.isKeyWindow {
                presentExplicitly(window)
            }
            loadMapWidth(for: window)
            let host = controlCenterPaneHost()
            container.showPolarStationPane(
                host,
                width: presentation.body.preferredWidth
            )
            activeContainer = container
            model.prepareForPresentation()
        }

        nonisolated func userNotificationCenter(
            _ center: UNUserNotificationCenter,
            didReceive response: UNNotificationResponse,
            withCompletionHandler completionHandler: @escaping () -> Void
        ) {
            let messageID = response.notification.request.content.userInfo[
                "inbox_message_id"
            ] as? String
            let workspaceID = response.notification.request.content.userInfo["workspace_id"] as? String
            Task { @MainActor [weak self] in
                if let self, let messageID, !messageID.isEmpty {
                    let context = workspaceID.flatMap { self.context(workspaceID: $0) } ?? self.activeWindow
                    self.presentInbox(messageID: messageID, in: context)
                }
                completionHandler()
            }
        }

        private func presentInbox(messageID: String, in context: PolarStationWindowContext) {
            presentControlCenter(in: context) {
                if !context.presentation.body.inboxVisible {
                    handlePresentationAction(.selectTab(.inbox), in: context)
                }
                context.presentation.focusInboxMessage(messageID)
                model.loadInboxMessage(messageID)
            }
        }

        private func showStatusContextMenu(
            event: NSEvent,
            button: NSStatusBarButton
        ) {
            let menu = NSMenu()
            menu.addItem(
                withTitle: activeContainer?.isPolarStationPaneVisible == true
                    ? "Hide Control Center"
                    : "Show Control Center",
                action: #selector(toggleControlCenterFromMenu(_:)),
                keyEquivalent: ""
            )
            menu.addItem(.separator())
            menu.addItem(withTitle:"Open Selected File",action:#selector(openSelectedFileFromMenu(_:)),keyEquivalent:"")
            menu.addItem(withTitle:"Local Diagnostics",action:#selector(openLocalDiagnostics(_:)),keyEquivalent:"")
            menu.addItem(withTitle:"Remote Hosts",action:#selector(openRemoteDiagnostics(_:)),keyEquivalent:"")
            let fileBrowser = menu.addItem(withTitle: "File Browser", action: #selector(toggleFileBrowser(_:)), keyEquivalent: "")
            fileBrowser.representedObject = activeWindow
            menu.addItem(
                withTitle: "Resources…",
                action: #selector(showResourcesFromMenu(_:)),
                keyEquivalent: ""
            )
            menu.addItem(
                withTitle: "iPhone Companion…",
                action: #selector(showIPhoneFromMenu(_:)),
                keyEquivalent: ""
            )
            menu.addItem(
                withTitle: "Settings…",
                action: #selector(showSettingsFromMenu(_:)),
                keyEquivalent: ","
            )
            menu.addItem(.separator())
            menu.addItem(
                withTitle: "Quit Polar Station",
                action: #selector(quitFromMenu(_:)),
                keyEquivalent: "q"
            )
            menu.items.forEach { $0.target = self }
            NSMenu.popUpContextMenu(menu, with: event, for: button)
        }

        @objc private func toggleControlCenterFromMenu(_ sender: Any?) {
            toggleControlCenter(sender)
        }

        @objc private func openLocalDiagnostics(_: Any?) { openDiagnostics(.localDiagnostics) }
        @objc private func openRemoteDiagnostics(_: Any?) { openDiagnostics(.remoteHosts) }
        fileprivate func openDiagnostics(_ content: StationPaneContentV1) {
            openSettingsRoute(.init(page:"setup",remote:content.kind == .remoteHosts))
        }
        func openSettingsRoute(_ route: SettingsNavigation.Route, in windowContext: PolarStationWindowContext? = nil) {
            let context = windowContext ?? activeWindow
            presentControlCenter(in: context) {
                // A deep link can arrive before the sidebar has ever appeared.
                if route.target != nil, let projection = model.projection {
                    context.settingsNavigation.observe(.init(projection))
                }
                context.settingsNavigation.open(route)
                _ = context.presentation.send(.selectTab(.settings))
            }
        }

        private func presentControlCenter(in context: PolarStationWindowContext, selectPage: () -> Void) {
            let selectedTab = context.executor.layoutView()?.selectedTabID
            let controllers = TerminalController.all.filter { context.executor.owns($0) }
            guard let controller = controllers.first(where: { context.executor.nativeTabID($0) == selectedTab }) ?? controllers.first,
                  let window = controller.window, let container = controller.terminalViewContainer else { return }
            if !window.isKeyWindow { presentExplicitly(window) }
            loadMapWidth(for: window)
            selectPage()
            let width = context.presentation.body.preferredWidth
            if !container.isPolarStationPaneVisible {
                context.activeContainer?.hidePolarStationPane()
                container.showPolarStationPane(controlCenterPaneHost(for: context), width: width)
                context.activeContainer = container
                model.prepareForPresentation()
            } else {
                container.updatePolarStationPaneWidth(width)
            }
            reconcileExpandedLayout(in: context)
        }

        private func promptPane()->(context:PolarStationWindowContext,tab:String,pane:String)? {
            for context in allWindows {
                guard let layout=context.executor.layoutView() else {continue}
                for tab in layout.tabs {
                    if let pane=tab.panes.first(where:{$0.content?.kind == .settingsText}) {
                        return (context,tab.tabID,pane.paneID)
                    }
                }
            }
            return nil
        }
        private func expandPrompt(_ field:String) {
            let existing=promptPane()
            let context=existing?.context ?? activeWindow
            let sameField=existing.map { current in context.executor.layoutView()?.tabs.flatMap(\.panes).first(where:{$0.paneID == current.pane})?.content?.settingsField == field } ?? false
            if let existing,sameField,context.executor.layoutView()?.selectedTabID == existing.tab {
                if let window=TerminalController.all.first(where:{context.executor.owns($0) && context.executor.nativeTabID($0)==existing.tab})?.window {
                    settingsTextBuffer.setPresentationWindow(window)
                    if !window.isKeyWindow {presentExplicitly(window)}
                }
                settingsTextBuffer.focus();return
            }
            context.executor.enqueueWork({ [weak self] in
                if let existing {try await context.executor.performImmediate(.selectTab(tabID:existing.tab))}
                if !sameField {try await context.executor.openConversation(.init(settingsField:field),replacing:existing?.pane)}
                if let window=TerminalController.all.first(where:{context.executor.owns($0) && context.executor.nativeTabID($0)==context.executor.layoutView()?.selectedTabID})?.window {
                    self?.settingsTextBuffer.setPresentationWindow(window)
                    if !window.isKeyWindow {self?.presentExplicitly(window)}
                }
                self?.settingsTextBuffer.focus()
            },true,{[weak self] error in if let error {self?.model.presentLocalError(error)}})
        }
        private func returnPromptToSidebar() {
            let existing=promptPane()
            openSettingsRoute(.init(page:"voice",section:"instructions"),in:existing?.context)
            if let existing {
                existing.context.executor.enqueueWork({try await existing.context.executor.closeContentPane(existing.pane)},true,paneID:existing.pane,{[weak self] error in if let error {self?.model.presentLocalError(error)}})
            }
        }
        private func closePromptPane() {
            if let existing=promptPane() {
                existing.context.executor.enqueueWork({try await existing.context.executor.closeContentPane(existing.pane)},true,paneID:existing.pane,{[weak self] error in if let error {self?.model.presentLocalError(error)}})
            }
        }

        @objc private func openSelectedFileFromMenu(_:Any?) {
            guard let context=lastActiveWindow,let selected=context.executor.selectedResourceFile() else{return}
            _=openResourceFile(selected.value,surface:selected.surface)
        }
        func openResourceFile(_ value:String,surface:Ghostty.SurfaceView)->Bool {
            let bytes=Array(value.utf8)
            guard bytes.withUnsafeBufferPointer({polar_station_file_input_valid($0.baseAddress,$0.count)}) else{return false}
            guard let window=surface.window,let context=context(for:window),let source=context.executor.resourceFileSource(surface:surface) else{return false}
            model.bindResourceFileWindow(window)
            model.requestFileMapping={ [weak self, weak window] in
                guard let self, let window, self.context(for:window) != nil else{return}
                self.openSettingsRoute(.init(page:"resources"),in:self.context(for:window))
            }
            model.requestRemoteDirectory = { [weak self, weak window] location in
                guard let self, let window, let origin = self.context(for: window) else { return }
                Task { @MainActor in
                    do { _ = try await origin.executor.openConversation(.init(location: location)) }
                    catch { self.model.presentLocalError(error) }
                }
            }
            model.loadResources()
            model.openResourceFile(target:source.target,path:value,cwd:source.cwd,terminalSessionID:source.session)
            return true
        }

        @objc private func toggleFileBrowser(_ sender: Any?) {
            let context = (sender as? NSMenuItem)?.representedObject as? PolarStationWindowContext ?? activeWindow
            context.executor.toggleFileBrowser(location: lgpWorkspace.browserLocation(context.executor.workspaceID), seed: lgpWorkspace.browserSeed(context.executor.workspaceID)) { [weak self] in self?.model.presentLocalError($0) }
        }

        @objc private func showResourcesFromMenu(_: Any?) {
            openSettingsRoute(.init(page:"resources"))
        }

        @objc private func showIPhoneFromMenu(_: Any?) {
            requestAuxiliaryPresentation(.iphone)
        }

        private var hostControlsWindow: NSWindow?
        @objc private func showHostFromMenu(_: Any?) {
            if let window = hostControlsWindow, window.isVisible {
                window.makeKeyAndOrderFront(nil)
                return
            }
            let controls = StationHostPreferences(socket: PolarTmuxSocketPath.resolve(), model: model)
            let window = NSWindow(contentViewController: NSHostingController(rootView: controls))
            window.title = "Polar Station Host"
            window.isReleasedWhenClosed = false
            window.styleMask = [.titled, .closable, .resizable]
            window.setContentSize(NSSize(width: 430, height: 620))
            window.center()
            hostControlsWindow = window
            window.makeKeyAndOrderFront(nil)
        }

        @objc private func showSettingsFromMenu(_: Any?) {
            guard case .ready = model.backendAvailability else { return showHostFromMenu(nil) }
            openSettingsRoute(.init(page:"home"))
        }

        @objc private func quitFromMenu(_: Any?) {
            NSApp.terminate(nil)
        }

        private func selectedControllerForControlCenter() -> TerminalController? {
            if let preferred = TerminalController.preferredParent,
               preferred.window != nil,
               preferred.terminalViewContainer != nil
            {
                return preferred
            }
            return TerminalController.all.first {
                $0.window != nil && $0.terminalViewContainer != nil
            }
        }

        @objc private func windowBecameKey(_ notification: Notification) {
            guard let window = notification.object as? NSWindow,
                  !closingWindows.contains(window),
                  let controller = window.windowController as? TerminalController
            else { return }
            // Attachment establishes controller ownership before key-window
            // observation; otherwise an unbound context is created twice.
            attachWhenPresented(controller)
            guard let context = context(for: window) else { return }
            lastActiveWindow = context
            if context.activeContainer?.isPolarStationPaneVisible == true,
               context.presentation.body.sessionsVisible { model.sessionsBecameVisible() }
            refreshWindowLayouts()
            recordNativeTabSelection(controller, in: context)
        }

        private func recordNativeTabSelection(_ controller: TerminalController, in context: PolarStationWindowContext) {
            if let selection = context.executor.observeNativeTabSelection(controller) {
                performLocalWorkspaceOperation(.selectTab(tabID: selection.tabID), in: context) { [weak context] _ in
                    // Release this override even when the committed selection did not change.
                    context?.executor.completeNativeTabSelection(selection)
                }
            }
        }

        func closeNativeSurfaces(
            _ surfaces: [Ghostty.SurfaceView], controller: BaseTerminalController, requested: Bool = true
        ) -> Bool {
            guard let window = controller.window, let context = context(for: window) else { return false }
            // Managed PTY exit belongs to Session lifecycle. A missing target
            // (including the empty Tab placeholder) cannot authorize deleting a Tab.
            let executor = context.executor
            guard requested, !executor.isMutatingNativeTabs, surfaces.count == 1,
                  let controller = controller as? TerminalController,
                  let tabID = executor.nativeTabID(controller),
                  let id = executor.nativePaneID(surfaces[0], tabID: tabID) else { return true }
            executor.enqueueWork({
                try await executor.closeContentPane(id)
            }, true, tabID: tabID) { [weak self] error in
                if let error { self?.model.presentLocalError(error) }
            }
            return true
        }

        private final class TabCommand {
            weak var controller: TerminalController?
            let id: String
            let action: String
            init(_ controller: TerminalController, _ id: String, _ action: String) {
                self.controller = controller
                self.id = id
                self.action = action
            }
        }

        func configureStationTabMenu(_ menu: NSMenu, controller: TerminalController, appendModifiers: () -> Void) -> Bool {
            guard let window = controller.window, let context = context(for: window) else { return false }
            // Ghostty finds the clicked window through AppKit's performClose: on
            // every opening. Keep the native selectors available on menu reuse.
            menu.autoenablesItems = false
            for item in menu.items {
                if item.representedObject is TabCommand || item.isSeparatorItem {
                    menu.removeItem(item)
                } else {
                    item.isHidden = true
                }
            }
            appendModifiers()
            guard let id = context.executor.nativeTabID(controller),
                  let layout = context.executor.layoutView(), let tab = layout.tab(id) else { return true }
            func add(_ title: String, _ action: String, enabled: Bool? = nil) {
                let item = menu.addItem(withTitle: title, action: #selector(TerminalWindow.stationTabCommand(_:)), keyEquivalent: "")
                item.representedObject = TabCommand(controller, id, action)
                item.target = window
                item.isEnabled = enabled ?? managedNativeActionEnabled(action, controller: controller) ?? false
            }
            menu.addItem(.separator())
            add(tab.folded ? "Unfold Tab" : "Fold Tab", tab.folded ? "restore" : "fold",
                enabled: tab.folded || layout.tabs.contains { !$0.folded && $0.tabID != id })
            add("Move to Workspace…", "move_tab")
            menu.addItem(.separator())
            add("Close Tab", "close_tab")
            return true
        }

        fileprivate func runTabCommand(_ sender: NSMenuItem, controller: TerminalController) {
            guard let command = sender.representedObject as? TabCommand, command.controller === controller,
                  let window = controller.window, let context = context(for: window),
                  !quitRequested, !context.executor.isMutatingNativeTabs,
                  context.executor.nativeTabID(controller) == command.id,
                  let layout = context.executor.layoutView(), let tab = layout.tab(command.id) else { return }
            switch command.action {
            case "restore", "fold":
                guard tab.folded == (command.action == "restore"),
                      tab.folded || layout.tabs.contains(where: { !$0.folded && $0.tabID != command.id }) else { return }
                performLocalWorkspaceOperation(.nativeTabGroup(tab.folded ? .restore : .fold, tabID: command.id), in: context)
            default:
                guard managedNativeActionEnabled(command.action, controller: controller) == true else { return }
                nativeAction(command.action, controller: controller)
            }
        }

        /// Resolved Ghostty actions enter here regardless of their physical shortcut.
        @discardableResult
        func nativeAction(_ action: String, controller: BaseTerminalController, title: String? = nil) -> Bool {
            guard let controller = controller as? TerminalController, let window = controller.window,
                  let context = context(for: window), !context.executor.isMutatingNativeTabs else { return false }
            guard !quitRequested else { return true }
            let executor = context.executor
            if action == "native_tab_order_changed" { executor.nativeTabOrderChanged(); return true }
            let tabID = executor.nativeTabID(controller)
            do {
                let decision = try executor.nativeActionDecision(action, tabID: tabID)
                if decision.effect == "unhandled" { return false }
                if action == "new_tab" {
                    if decision.effect == "new_tab" { addManagedTab(in: context) }
                    return true
                }
                guard let tabID else { return true }
                if action == "move_tab" {
                    presentTabDestination(tabID, in: context, window: window)
                } else {
                    queueNativeAction(action, tabID: tabID, title: title, in: context)
                }
            } catch { model.presentLocalError(error) }
            return true // Disabled and failed managed actions must never fall through.
        }
        private func presentTabDestination(
            _ tabID: String, in context: PolarStationWindowContext, window: NSWindow
        ) {
            guard window.attachedSheet == nil else { return }
            let sourceID = context.executor.workspaceID
            let choices = context.executor.tabMoveDestinations
            let alert = NSAlert()
            alert.messageText = "Move Tab to Workspace"
            alert.informativeText = "Choose a Workspace, or explicitly create one. Cancel keeps the Tab here."
            let box = NSView(frame: NSRect(x: 0, y: 0, width: 320, height: 64))
            let picker = NSPopUpButton(frame: NSRect(x: 0, y: 34, width: 320, height: 26))
            picker.addItems(withTitles: choices.map(\.name) + ["Create Workspace…"])
            let name = NSTextField(string: "Workspace")
            name.frame = NSRect(x: 0, y: 0, width: 320, height: 24)
            name.placeholderString = "Name for a new Workspace"
            box.addSubview(picker); box.addSubview(name); alert.accessoryView = box
            alert.addButton(withTitle: "Move")
            alert.addButton(withTitle: "Cancel").keyEquivalent = "\u{1b}"
            alert.beginSheetModal(for: window) { [weak self, weak context] response in
                guard response == .alertFirstButtonReturn, let self, let context,
                      context.executor.workspaceID == sourceID else { return }
                let target = picker.indexOfSelectedItem < choices.count ? choices[picker.indexOfSelectedItem].id : nil
                context.executor.enqueueWork({ [self, context] in
                    let id = try await context.executor.moveNativeTab(tabID, to: target, newWorkspaceName: name.stringValue)
                    if let destination = self.context(workspaceID: id) {
                        destination.executor.refreshTransferredWorkspace()
                        if let native = TerminalController.all.first(where: { destination.executor.owns($0) })?.window { self.presentExplicitly(native) }
                    } else if let ghostty = self.startupGhostty {
                        self.pendingUnboundWindows += 1
                        let controller = TerminalController.newWindow(ghostty)
                        if let destination = self.ensureContext(for: controller) {
                            _ = destination.executor.attach(controller)
                            try await destination.executor.performImmediate(.selectWorkspace(workspaceID: id))
                        }
                    }
                }, true) { _ in }
            }
        }

        private func showTabMoveRecoveryFailure(on source: NSWindow) {
            let message = "Couldn’t restore the Tab to its original window. Switch back to the source Workspace and try moving the Tab again."
            guard source.isVisible, source.isOnActiveSpace, source.attachedSheet == nil else {
                model.presentLocalError(NSError(domain: "PolarStation", code: 1, userInfo: [NSLocalizedDescriptionKey: message]))
                return
            }
            let alert = NSAlert()
            alert.messageText = "Couldn’t restore the Tab"
            alert.informativeText = "Try moving the Tab again from this Workspace."
            alert.addButton(withTitle: "OK")
            alert.beginSheetModal(for: source, completionHandler: nil)
        }
        private func queueNativeAction(_ action: String, tabID: String, title: String?, in context: PolarStationWindowContext) {
            context.executor.enqueueWork({ [executor = context.executor] in
                try await executor.performNativeAction(action, tabID: tabID, title: title)
            }, true, tabID: tabID) { [weak self] error in
                if let error { self?.model.presentLocalError(error) }
            }
        }
        func managedMenuValidation(_ item: NSMenuItem, controller: BaseTerminalController) -> Bool? {
            guard let selector = item.action else { return nil }
            let actions = ["closeTab:": "close_tab", "closeOtherTabs:": "close_other_tabs", "closeTabsOnTheRight:": "close_right_tabs",
                "changeTitle:": "rename_tab", "splitRight:": "split", "splitDown:": "split", "splitZoom:": "zoom_split",
                "equalizeSplits:": "equalize_splits", "moveSplitDividerUp:": "resize_split", "moveSplitDividerDown:": "resize_split",
                "moveSplitDividerLeft:": "resize_split", "moveSplitDividerRight:": "resize_split", "mergeAllWindows:": "merge_windows"]
            guard let action = actions[NSStringFromSelector(selector)] else { return nil }
            return managedNativeActionEnabled(action, controller: controller)
        }
        func managedNativeActionEnabled(_ action: String, controller: BaseTerminalController) -> Bool? {
            guard let controller = controller as? TerminalController, let window = controller.window,
                  let context = context(for: window) else { return nil }
            do { return try context.executor.nativeActionDecision(action, tabID: context.executor.nativeTabID(controller)).effect != "disabled" }
            catch { return false }
        }
        func prepareToTerminate() -> NSApplication.TerminateReply {
            if quitSaveCompleted { return .terminateNow }
            quitRequested = true
            sendNextLocalWorkspaceOperation()
            // terminateLater runs a modal loop that cannot drain our MainActor
            // Tasks. Keep the normal loop alive until the existing save finishes.
            return .terminateCancel
        }
        private func finishQuitIfDrained() {
            guard quitRequested, !quitSaveInFlight, !localWorkspaceOperationInFlight,
                  pendingLocalWorkspaceOperations.isEmpty else { return }
            quitSaveInFlight = true
            Task { @MainActor in
                do {
                    guard await settingsText.confirmClose() else {
                        quitRequested=false;quitSaveInFlight=false;return
                    }
                    for context in allWindows {
                        guard await context.executor.confirmSetupTermination() else {
                            quitRequested=false;quitSaveInFlight=false;return
                        }
                    }
                    try await primaryWindow.executor.flushPersistence()
                    quitSaveCompleted = true
                    NSApp.terminate(nil)
                } catch {
                    quitRequested = false
                    quitSaveInFlight = false
                    model.presentLocalError(error)
                }
            }
        }

        @discardableResult
        func closeManagedWindow(_ window: NSWindow) -> Bool {
            if closingWindows.contains(window) { return true }
            guard let context = context(for: window),
                  !context.executor.isMutatingNativeTabs else { return false }
            let group = ObjectIdentifier(context)
            guard closingGroups.insert(group).inserted else { return true }
            NSLog("Station lifecycle: user close for bound=%@", context.executor.workspaceID ?? "unbound")
            performLocalWorkspaceOperation(.invokeProjectedAction(actionID: "window.close"), in: context) { [weak self] _ in
                self?.closingGroups.remove(group)
            }
            return true
        }

        @objc private func windowWillClose(_ notification: Notification) {
            guard let window = notification.object as? NSWindow else { return }
            closingWindows.add(window)
            if let controller = window.windowController as? TerminalController {
                applicationPresentationState.windowClosed()
                pendingControllerAttachments.removeValue(
                    forKey: ObjectIdentifier(controller)
                )
                if let context = context(for: window) {
                    if context.activeContainer === controller.terminalViewContainer {
                        context.activeContainer?.hidePolarStationPane()
                        context.activeContainer = nil
                    }
                    let hasOtherTabs = window.tabbedWindows?.contains(where: { $0 !== window }) ?? false
                    if !hasOtherTabs && !context.executor.isMutatingNativeTabs {
                        context.paneHost = nil
                        context.expandedLayoutHost = nil
                        context.settingsFormHosts.removeAll()
                        context.executor.reset(restoreSelection: false)
                        additionalWindows.removeAll { $0 === context }
                        if lastActiveWindow === context { lastActiveWindow = nil }
                        rememberOpenWorkspaceWindows()
                    }
                }
            }
        }

        @objc private func windowEnteredFullScreen(_ notification: Notification) {
            guard let window = notification.object as? NSWindow else { return }
            context(for: window)?.executor.windowDidEnterFullScreen(window)
        }

        func windowDidFailToEnterFullScreen(_ window: NSWindow) {
            context(for: window)?.executor.windowDidFailToEnterFullScreen(window)
        }

        @objc private func windowExitedFullScreen(_ notification: Notification) {
            guard let window = notification.object as? NSWindow else { return }
            context(for: window)?.executor.windowDidExitFullScreen(window)
        }

        @objc private func applicationBecameActive(_: Notification) {
            guard let controller = TerminalController.preferredParent
                ?? TerminalController.all.first
            else { return }
            attachWhenPresented(controller)
        }

        private func existingManagedController() -> TerminalController? {
            if let preferred = TerminalController.preferredParent,
               let window = preferred.window, !closingWindows.contains(window) { return preferred }
            return TerminalController.all.first { controller in
                controller.window.map { !closingWindows.contains($0) } ?? false
            }
        }

        private func executeApplicationPresentation(
            _ commands: [ManagedApplicationPresentationState.Command],
            ghostty: Ghostty.App
        ) {
            for command in commands {
                switch command {
                case .createAndPresentWindow:
                    materializeManagedWindow(ghostty: ghostty)
                case .presentExistingWindow:
                    guard let controller = existingManagedController(),
                          let window = controller.window
                    else {
                        materializeManagedWindow(ghostty: ghostty)
                        continue
                    }
                    presentExplicitly(window)
                    attachWhenPresented(controller)
                case .startAsynchronousRuntime:
                    break
                }
            }
        }

        private func materializeManagedWindow(ghostty: Ghostty.App) {
            if let controller = existingManagedController(),
               let window = controller.window
            {
                presentExplicitly(window)
                attachWhenPresented(controller)
                return
            }

            let controller = TerminalController(ghostty)
            bootstrapController = controller
            controller.showWindow(nil)
            guard let window = controller.window else {
                applicationPresentationState.windowClosed()
                showStartupWindowError()
                return
            }
            window.isRestorable = false
            initialWindowPresentationCompleted = true
            presentExplicitly(window)
            attachWhenPresented(controller)
            startupErrorAlert?.window.orderOut(nil)
            startupErrorAlert = nil
        }

        private func showStartupWindowError() {
            let alert = startupErrorAlert ?? NSAlert()
            alert.messageText = "Polar Station could not open its terminal window."
            alert.informativeText =
                "The background service is not required to open the interface. Retry the window or quit Polar Station."
            if alert.buttons.isEmpty {
                alert.addButton(withTitle: "Retry")
                alert.addButton(withTitle: "Quit")
                alert.buttons[0].target = self
                alert.buttons[0].action = #selector(retryStartupWindow(_:))
                alert.buttons[1].target = self
                alert.buttons[1].action = #selector(quitFromMenu(_:))
            }
            startupErrorAlert = alert
            NSApp.activate(ignoringOtherApps: true)
            alert.window.makeKeyAndOrderFront(nil)
        }

        @objc private func retryStartupWindow(_: Any?) {
            guard let startupGhostty else { return }
            materializeManagedWindow(ghostty: startupGhostty)
        }

        private func attachWhenPresented(
            _ controller: TerminalController,
            presentOnAttach: Bool = false
        ) {
            StationOperationTrace.record(23)
            let identity = ObjectIdentifier(controller)
            // Existing window/application notifications retry this intent when a
            // window exists. Never schedule a timer for presentation readiness.
            guard let window = controller.window else {
                pendingControllerAttachments[identity] =
                    (pendingControllerAttachments[identity] ?? false) || presentOnAttach
                return
            }

            guard !closingWindows.contains(window) else { return }

            let shouldPresent = pendingControllerAttachments.removeValue(
                forKey: identity
            ) ?? presentOnAttach
            if shouldPresent, !initialWindowPresentationCompleted {
                initialWindowPresentationCompleted = true
                presentExplicitly(window)
            }
            StationOperationTrace.record(24)
            PolarStationGraphicsEngine.shared.prepare()
            let isInitialController = attach(controller, window: window)
            if isInitialController {
                scheduleStartupFullscreenIfReady()
            }
        }

        private func presentExplicitly(_ window: NSWindow) {
            guard !closingWindows.contains(window) else { return }
            window.deminiaturize(nil)
            NSApp.unhide(nil)
            NSApp.activate(ignoringOtherApps: true)
            window.makeKeyAndOrderFront(nil)
            StationOperationTrace.record(2)
        }

        @discardableResult
        private func attach(
            _ controller: TerminalController,
            window: NSWindow
        ) -> Bool {
            guard let context = ensureContext(for: controller) else { return false }
            // AppKit can deliver a single windowShouldClose even for a red
            // button press. Bind the known window action before arbitration.
            if let close = window.standardWindowButton(.closeButton) {
                close.target = controller
                close.action = #selector(TerminalController.closeWindow(_:))
            }
            let isInitialController = context.executor.attach(controller)
            if let content = window.contentView {
                let host = context.shortcutEditorHost ?? NSHostingView(
                    rootView: PolarStationSessionShortcutRoot(context: context, model: model))
                context.shortcutEditorHost = host
                if host.superview !== content {
                    host.removeFromSuperview()
                    host.frame = .zero
                    content.addSubview(host, positioned: .below, relativeTo: nil)
                }
            }
            if window.isKeyWindow { lastActiveWindow = context }
            window.tabbingIdentifier = context.executor.workspaceID ?? "PolarStation"
            lgpWorkspace.attachWindow(window, workspaceID: context.executor.workspaceID)
            context.executor.reconcileInputSelection()
            restoreWorkspaceWindowsIfReady()
            rememberOpenWorkspaceWindows()
            guard context.activeContainer != nil,
                  let destination = controller.terminalViewContainer,
                  destination !== context.activeContainer
            else { return isInitialController }
            context.activeContainer?.hidePolarStationPane()
            loadMapWidth(for: window)
            destination.showPolarStationPane(
                controlCenterPaneHost(for: context),
                width: context.presentation.body.preferredWidth
            )
            context.activeContainer = destination
            reconcileExpandedLayout(in: context)
            return isInitialController
        }

        private func configureExecutor(_ context: PolarStationWindowContext) {
            let executor = context.executor
            executor.badgeProjection = { [weak self] in self?.model.projection }
            executor.backendSocket = { [weak self] in self?.model.selectedBackendSocket }
            executor.sessionSource = model
            executor.enqueueMutation = { [weak self, weak context] work, requireWindow, log, completion in
                guard let self, let context, !self.quitSaveInFlight else { completion(PolarStationNativeExecutorError.workspaceUnavailable); return }
                admitLayoutOperation(.init(window: context, generation: context.executor.windowGeneration,
                    operation: nil, log: log, work: work, requireWindow: requireWindow, workCompletion: completion, completion: nil))
                sendNextLocalWorkspaceOperation()
            }
            executor.confirmContentRetirement = { [weak self] ids in
                guard let self,let pane=self.settingsTextPaneID,ids.contains(pane),self.settingsText.state?.expanded == true else {return true}
                return await self.settingsText.confirmClose()
            }
            executor.lifecycleIntent = { [weak self, weak context] operation in
                guard let self, let context else { return }
                self.performLocalWorkspaceOperation(operation, in: context)
            }
            executor.tabMoveRecoveryFailed = { [weak self] source in
                self?.showTabMoveRecoveryFailure(on: source)
            }
            executor.performTabGroupAction = { [weak self, weak context] operation, completion in
                guard let context else { return }
                self?.performLocalWorkspaceOperation(operation, in: context, completion: completion)
            }
            executor.toggleTabFocus = { [weak self, weak context] tabID in
                guard let context else { return }
                self?.performLocalWorkspaceOperation(.toggleDisplayMode(tabID: tabID), in: context)
            }
            executor.displayCreated = { [weak self, weak context] id, content, display, window in
                if content.kind == .unavailable,let reference=content.reference {
                    if let bytes=try? JSONEncoder().encode(reference),let value=try? JSONSerialization.jsonObject(with:bytes),let view=try? WorkspaceManagerWindow.transfer(["action":"reference_view","reference":value]) {
                        let text=NSTextField(wrappingLabelWithString:(view["title"] as? String ?? "")+"\n\n"+(view["message"] as? String ?? "")+"\n\n"+((view["details"] as? [String]) ?? []).joined(separator:"\n"))
                        text.isSelectable=true;display.mountNativeContent(text)
                    }
                    return
                }
                if content.kind == .toolSetup,let copy=ToolSetupCopy.load() {
                    let text=NSTextField(wrappingLabelWithString:copy.restored_title+"\n\n"+copy.restored_detail)
                    text.isSelectable=true
                    display.mountNativeContent(text)
                    return
                }
                if let self, let context, content.kind == .settingsPane {
                    let openLayout = Button("Open Layout") { [weak self, weak context] in
                        if let context { self?.previewWorkspace(context.executor.workspaceID, in: context) }
                    }
                    display.mountNativeContent(NSHostingView(rootView: openLayout.stationTheme()))
                    context.executor.reconcileInputSelection()
                    return
                }
                if let self, content.kind == .fileBrowser {
                    let bar = FileHistoryBar()
                    self.lgpWorkspace.registerHistory(bar, pane: id)
                    let browser = FileBrowserPane(location: content.location, bar: bar, request: self.model.requestFileBrowser)
                    display.mountNativeContent(NSHostingView(rootView: browser))
                    context?.executor.reconcileInputSelection()
                    return
                }
                if let self,content.kind == .settingsText {
                    self.settingsTextPaneID=id
                    self.settingsTextBuffer.setPresentationWindow(display.view.window ?? window)
                    self.lgpWorkspace.created(id,content:content,display:display,window:window)
                    if self.settingsText.state?.field != content.settingsField {self.settingsText.edit(content.settingsField)}
                    if self.settingsText.state?.expanded != true {self.settingsText.action("expand")}
                    display.mountNativeContent(NSHostingView(rootView:SettingsTextEditor(interaction:self.settingsText,buffer:self.settingsTextBuffer,expanded:true)))
                    context?.executor.reconcileInputSelection()
                    return
                }
                if let self,let context, content.kind == .localDiagnostics || content.kind == .remoteHosts {
                    display.mountNativeContent(NSHostingView(rootView: PolarStationDiagnosticsRoot(
                        model:self.model, route:.init(page:"setup", remote:content.kind == .remoteHosts), context:context)))
                }
                self?.lgpWorkspace.created(id, content: content, display: display, window: window)
                context?.executor.reconcileInputSelection()
            }
            executor.displayRetired = { [weak self] id in
                if let self,id == self.settingsTextPaneID,self.promptPane()==nil {
                    self.settingsTextPaneID=nil
                    if self.settingsText.state?.expanded == true {self.settingsText.action("collapse")}
                }
                self?.lgpWorkspace.retired(id)
            }
            executor.displayInteraction = { [weak self] in self?.lgpWorkspace.refreshRenderGuards() }
            executor.displayActivated = { [weak self] id in
                if let self,id == self.settingsTextPaneID {self.settingsTextBuffer.focus()}
                else {self?.lgpWorkspace.activateComposer(id)}
            }
            executor.inputPanePressed = { [weak executor] window, id in
                executor?.selectInputPane(id, in: window)
            }
            executor.displaySelected = { [weak self] id in
                if let self,id == self.settingsTextPaneID {self.settingsTextBuffer.focus()}
                else {self?.lgpWorkspace.selected(id)}
            }
            executor.setupRetired = { [weak self] id in self?.lgpWorkspace.setupRetired(id) }
            executor.setupSelected = {[weak self] window,id in self?.lgpWorkspace.setupSelected(id,in:window)}
            executor.terminalSelected = { [weak self] window, paneID, targetID, sessionID in self?.lgpWorkspace.terminalSelected(paneID, in: window, targetID:targetID, sessionID:sessionID) }
            executor.displayFailed = { [weak self] id, error in self?.lgpWorkspace.failed(id, error) }
            executor.requestContent = { [weak self] url, request in
                guard let self else { throw PolarTmuxLocalIPCError.connectionClosed }
                return try await self.model.requestPaneContent(socketURL: url, request: request)
            }
            executor.submitRecovery = { [weak self] url, request in
                guard let self else { throw PolarTmuxLocalIPCError.connectionClosed }
                try await self.model.sendPaneRecovery(socketURL: url, request: request)
            }
            executor.persistenceFailed = { [weak self] message in self?.model.reportNativeWorkspaceFailure(message) }
            executor.catalogChanged = { [weak self, weak context] in
                guard let self, let context else { return }
                restoreWorkspaceWindowsIfReady()
                refreshWindowLayouts()
                context.executor.refreshNumberBadges()
                for window in allWindows { window.executor.showWorkspaceChooser() }
            }
        }

        private func configureWorkspaceBridge() {
            _ = settingsTextConfirmation
            settingsText.columbusPrompt = model.columbusPrompt
            settingsText.expand = { [weak self] field in self?.expandPrompt(field) }
            settingsText.collapse = { [weak self] in self?.returnPromptToSidebar() }
            settingsText.close = { [weak self] in self?.closePromptPane() }
            guard !configured else { return }
            configured = true
            model.prepareSessionCreation = { [weak self] workspaceID, tabID in
                guard let self else { return nil }
                let owner = self.executor
                if let workspaceID, owner.layoutView()?.workspaceID != workspaceID { return nil }
                guard let target = owner.quickCreateContext(tabID: tabID) else { return nil }
                let paneID = UUID().uuidString.lowercased()
                return SessionCreationContext(validate: { [weak owner] count in
                    owner?.reserveSessionPanes(id: paneID, workspaceID: target.workspaceID, tabID: target.tabID, count: count)
                        ?? (owner == nil ? "The original window is unavailable." : nil)
                }, complete: { [weak self] sessions, focusSingle in
                    guard let self else { return "The Tab that opened Resume is unavailable." }
                    return await withCheckedContinuation { continuation in
                        self.completeQuickCreateBatch(workspaceID: target.workspaceID, tabID: target.tabID,
                            paneID: paneID, sessions: sessions, focusSingle: focusSingle) { error in
                            continuation.resume(returning: error)
                        }
                    }
                }, release: { [weak owner] in owner?.releaseSessionPanes(id: paneID) }, contains: { [weak owner] identity in
                    guard let view = owner?.layoutView(), view.workspaceID == target.workspaceID,
                          let tab = view.tab(target.tabID) else { return false }
                    return tab.panes.contains { $0.executionTargetID == identity.executionTargetID && $0.tmuxSessionID == identity.tmuxSessionID }
                })
            }
            lgpWorkspace.chooseIdeaSession = { [weak self] workspaceID, pane, view in
                guard let self, let context=self.context(workspaceID:workspaceID) else { return }
                context.applicationShortcuts.bindCodexSelection = { [weak self] pane, view, owner, endpoint, thread, title in
                    self?.lgpWorkspace.bindIdeaSession(pane:pane,view:view,owner:owner,endpoint:endpoint,thread:thread,title:title)
                }
                context.applicationShortcuts.send(.bindIdeaCodex(pane:pane,view:view))
            }
            lgpWorkspace.dictate.showVoiceSettings = { [weak self] in self?.openSettingsRoute(.init(page:"voice")) }
            lgpWorkspace.manageConnections = { [weak self] in self?.openSettingsRoute(.init(page:"connections")) }
            lgpWorkspace.focusInputSource = { [weak self] window,pane in self?.context(for:window)?.executor.focusInputSource(paneID:pane,window:window) }
            lgpWorkspace.terminalSelection = { [weak self] window, pane in
                self?.context(for: window)?.executor.terminalSelection(paneID: pane, window: window)
            }
            lgpWorkspace.retryHost = { [weak self] in self?.model.retryBackend() }
            lgpWorkspace.attachmentRequest = model.requestFileBrowser
            lgpWorkspace.sendSession = { [weak self] data in
                guard let self else {throw PolarTmuxLocalIPCError.connectionClosed}
                try await self.model.sendStationSession(data)
            }
            lgpWorkspace.sendFrame = { [weak self] data in
                guard let self else { throw PolarTmuxLocalIPCError.connectionClosed }
                try await self.model.sendExtensionFrame(data)
            }
            lgpWorkspace.paneChoices = { [weak self] window in
                self?.context(for: window)?.executor.bottomBarPanes(self?.model.projection) ?? []
            }
            lgpWorkspace.selectChoice = { [weak self] window, choice, completion in
                self?.context(for: window)?.executor.chooseBottomPane(choice, in:window, completion:completion)
            }
            lgpWorkspace.workspaceIDForWindow = { [weak self] window in self?.context(for: window)?.executor.workspaceID }
            lgpWorkspace.ensureTerminalVisible = { [weak self] workspaceID, paneID, target in
                guard let self, let context = self.context(workspaceID:workspaceID) else { throw PolarTmuxLocalIPCError.connectionClosed }
                try await context.executor.ensureTerminalVisible(sourcePaneID:paneID,target:target)
            }
            lgpWorkspace.openPane = { [weak self] workspaceID, content, paneID in
                guard let self, let context = self.context(workspaceID: workspaceID) else { throw PolarTmuxLocalIPCError.connectionClosed }
                try await context.executor.openConversation(content, replacing: paneID)
            }
            lgpWorkspace.saveSendMode = { [weak self] mode in
                self?.model.updateAppearanceSettings(.chatSendMode(mode))
            }
            Task { [weak self] in
                guard let self else { return }
                await self.model.setExtensionInputHandler { [weak self] data in
                    await MainActor.run { self?.lgpWorkspace.receive(data) }
                }
            }
            model.setIntentSink { [weak self] intent in
                self?.handlePlatformIntent(intent)
            }
            model.openNoticeIDs = { [weak self] in
                Set(self?.allWindows.compactMap { $0.presentation.body.focusedInboxMessageID } ?? [])
            }
            model.inboxOriginSource = { [weak self] key in self?.allWindows.flatMap { $0.executor.inboxOrigins(for: key) } ?? [] }
            model.visibleLayoutWorkspaces = { [weak self] in
                self?.allWindows.filter { $0.presentation.body.layoutMapVisible && $0.activeContainer?.isPolarStationPaneVisible == true && $0.activeContainer?.window?.isVisible == true }
                    .compactMap { $0.executor.workspaceID } ?? []
            }

            configureExecutor(primaryWindow)
            model.backendUnavailable = { [weak self] message in
                guard let self, self.backendSwitchInProgress else { return }
                self.backendWindow.failed(message)
            }
            model.backendReady = { [weak self] in
                guard let self else { return }
                self.lgpWorkspace.dictate.backendReady()
                if !self.backendSwitchInProgress {
                    for context in self.allWindows { context.executor.resumeBackend() }
                }
            }
            model.setProjectionSink { [weak self] projection in
                guard let self else { return }
                for context in allWindows { context.workspaceManager.connections = projection.connections }
                if backendSwitchInProgress {
                    backendWindow.connected(socket:model.selectedBackendSocket?.path ?? "",connections:projection.connections)
                    return
                }
                for context in allWindows {
                    context.executor.refreshNumberBadges()
                }
                lgpWorkspace.refreshPaneLabels()
                refreshWindowLayouts()
                scheduleStartupFullscreenIfReady()
                releasePendingAuxiliaryPresentationIfReady()
            }
            model.setSessionFeedSink { [weak self] update in
                guard let self else { return }
                // ControlCenterStore already publishes live facts. Only an
                // explicit terminal retirement can require a structural edit.
                let retired: Bool
                switch update {
                case let .snapshot(snapshot):
                    retired = snapshot.sessions.contains { $0.closeCodexPanes == true }
                case let .event(event):
                    retired = event.changes.contains { change in
                        if case let .upsert(session) = change { return session.closeCodexPanes == true }
                        return false
                    }
                }
                if retired {
                    for context in allWindows { context.executor.retireClosedCodexPanes() }
                }
            }
            model.frontendActionSink = { [weak self] dispatch in
                guard let self, case let .unsupported(type, payload) = dispatch.action,
                      type == "show_session", case let .string(session)? = payload["session"] else {
                    return .error(.init(code:"unsupported_action",message:"Unsupported client action",retryable:false))
                }
                let target = ([self.activeWindow] + self.allWindows.filter { $0 !== self.activeWindow }).first {
                    $0.executor.hasSessionView(execution:dispatch.executionTarget,session:session)
                } ?? self.activeWindow
                do {
                    let view = try await target.executor.showSession(execution:dispatch.executionTarget,session:session,present: self.presentExplicitly)
                    refreshWindowLayouts()
                    return .sessionShown(view)
                } catch {
                    return .error(.init(code:"session_view_failed",message:error.localizedDescription,retryable:false))
                }
            }
            model.setWorkspaceRelaySink { [weak self] request in
                guard let self else {
                    return ControlCenterStore
                        .unavailableWorkspaceRelayResponse(request)
                }
                let scopedID: String?
                if case let .object(fields) = request,
                   case let .object(scope)? = fields["scope"],
                   case let .string(id)? = scope["workspace_id"] { scopedID = id } else { scopedID = nil }
                let target = scopedID.flatMap { self.context(workspaceID: $0) } ?? activeWindow
                let response = await target.executor.performWorkspaceRelay(request)
                refreshWindowLayouts()
                return response
            }
            model.replaceLostBindings = { [weak self] selection in
                guard let window = self?.allWindows.first(where: { $0.executor.workspaceID == selection.workspaceID }) else {
                    throw PolarStationNativeWorkspaceError.workspaceChanged
                }
                let mayRetire = try await window.executor.replaceLostBindings(selection)
                if !mayRetire, window.presentation.body.sessionsVisible {
                    self?.handlePresentationAction(.showCompactLayout, in: window)
                }
                return mayRetire
            }
            model.setNativeIntentSink { [weak self] operation, completion in
                self?.performLocalWorkspaceOperation(
                    operation,
                    completion: completion
                )
            }
            model.setInboxDeliverySink { [weak self] origin, text, mode, completion in
                guard let self else {
                    completion("The native Pane runtime is unavailable.")
                    return
                }
                Task { @MainActor in
                    do {
                        guard let context = self.context(workspaceID: origin.workspaceID) else { throw PolarStationNativeExecutorError.workspaceUnavailable }
                        try await context.executor.deliverInboxDraft(origin: origin, text: text, mode: mode)
                        self.refreshWindowLayouts()
                        completion(nil)
                    } catch {
                        completion(error.localizedDescription)
                    }
                }
            }
            model.setInboxPageSink { [weak self] page in
                for context in self?.allWindows ?? [] { context.executor.captureInboxOrigins(page) }
            }
        }

        private func requestAuxiliaryPresentation(
            _ surface: AuxiliarySurfaceIDV1
        ) {
            if surface == .resources { openSettingsRoute(.init(page:"resources")); return }
            showAuxiliary(surface)
            guard model.projection != nil else {
                pendingAuxiliaryPresentation = surface
                model.prepareForPresentation()
                return
            }
            model.send(.openAuxiliary(surface: surface))
        }

        private func releasePendingAuxiliaryPresentationIfReady() {
            guard model.projection != nil,
                  let surface = pendingAuxiliaryPresentation
            else { return }
            pendingAuxiliaryPresentation = nil
            model.send(.openAuxiliary(surface: surface))
        }

        private func handlePlatformIntent(_ intent: ControlCenterIntentV1) {
            switch intent.operation {
            case let .openAuxiliary(surface):
                showAuxiliary(surface)
            case let .closeAuxiliary(surface):
                auxiliaryWindows.hide(surface)
            default:
                break
            }
        }

        private func showAuxiliary(_ surface: AuxiliarySurfaceIDV1, on sourceScreen: NSScreen? = nil) {
            if surface == .resources { openSettingsRoute(.init(page:"resources")); return }
            let projectedDescriptor: AuxiliarySurfaceProjectionV1?
            switch surface {
            case .resources:
                projectedDescriptor =
                    model.projection?.auxiliarySurfaces.resources
                model.loadResources()
            case .iphone:
                projectedDescriptor =
                    model.projection?.auxiliarySurfaces.iphone
            }
            auxiliaryWindows.show(
                projectedDescriptor ?? fallbackAuxiliaryDescriptor(surface),
                on: sourceScreen ?? preferredAuxiliaryScreen()
            )
        }

        private func fallbackAuxiliaryDescriptor(
            _ surface: AuxiliarySurfaceIDV1
        ) -> AuxiliarySurfaceProjectionV1 {
            switch surface {
            case .resources:
                .init(
                    id: .resources,
                    title: "Global Resources",
                    state: "loading",
                    message: "Waiting for the Polar Station backend"
                )
            case .iphone:
                .init(
                    id: .iphone,
                    title: "iPhone Companion",
                    state: "loading",
                    message: "Waiting for the Polar Station backend"
                )
            }
        }

        private func preferredAuxiliaryScreen() -> NSScreen? {
            statusItem?.button?.window?.screen
                ?? selectedControllerForControlCenter()?.window?.screen
                ?? NSScreen.main
        }

        private func scheduleStartupFullscreenIfReady() {
            guard primaryWindow.executor.startupPresentationIsReady else { return }
            primaryWindow.executor.requestStartupFullscreen()
        }

        func nativeSplitResizeEnded() {
            guard let window=NSApp.keyWindow, let context=context(for:window) else{return}
            context.executor.saveSplitRatios()
        }

        private func performControlCenterShortcut() -> Bool {
            guard let window = NSApp.keyWindow, let controller = window.windowController as? TerminalController,
                  let context = context(for: window) else { return false }
            let visible = context.activeContainer?.isPolarStationPaneVisible == true
            switch polar_station_control_center_shortcut(visible, context.presentation.body.isCompactLayout) {
            case 0:
                handlePresentationAction(.showCompactLayout, in: context)
                toggleControlCenter(for: controller)
            case 1:
                handlePresentationAction(.expandLayout, in: context)
            case 2:
                toggleControlCenter(for: controller)
            default:
                return false
            }
            return true
        }

        private func performShortcut(
            _ action: PolarStationShortcutAction
        ) -> Bool {
            switch action {
            case .newChat:
                openLgpConversation(nil)
                return true
            case .openFileBrowser:
                toggleFileBrowser(nil)
                return true
            case .openLocalDiagnostics:
                if let window = NSApp.keyWindow,
                   let controller = window.windowController as? TerminalController,
                   let context = context(for: window),
                   polar_station_control_center_page_shortcut_closes(
                       controller.terminalViewContainer?.isPolarStationPaneVisible == true,
                       context.presentation.body.selectedTab == .settings &&
                           context.settingsNavigation.state?.is_local_diagnostics == true
                   ) {
                    toggleControlCenter(for: controller)
                } else {
                    openDiagnostics(.localDiagnostics)
                }
                return true
            case .openColumbus:
                guard let window = NSApp.keyWindow, let controller = window.windowController as? TerminalController,
                      let context = context(for: window) else { return false }
                let visible = controller.terminalViewContainer?.isPolarStationPaneVisible == true
                let showingSearch = context.presentation.body.inboxVisible && context.presentation.body.focusedInboxMessageID == nil
                if polar_station_control_center_page_shortcut_closes(visible, showingSearch) {
                    context.applicationShortcuts.columbusFocusRequested = false
                    toggleControlCenter(for: controller)
                    return true
                }
                handlePresentationAction(.selectTab(.inbox), in: context)
                if !visible {
                    toggleControlCenter(for: controller)
                }
                context.applicationShortcuts.columbusFocusRequested = true
                return true
            case .controlCenterToggle:
                return performControlCenterShortcut()
            case .workspaceModeToggle:
                guard let tabID = model.nativeLayoutView?.selectedTabID
                else { return false }
                performLocalWorkspaceOperation(.toggleDisplayMode(tabID: tabID))
                return true
            case .focusPrevious:
                return activateFocusTarget(.previous)
            case .focusNext:
                return activateFocusTarget(.next)
            case .previousTab, .nextTab:
                performLocalWorkspaceOperation(.nativeTabGroup(
                    action == .previousTab ? .previous : .next, tabID: nil
                ))
                return true
            case let .focusPaneNumber(number):
                guard let paneID = executor.numberedPaneTarget(number) else {
                    return false
                }
                performLocalWorkspaceOperation(.activatePane(paneID: paneID))
                return true
            case .closeFocusedPane:
                if let pane = executor.quickCreateContext()?.source {
                    performLocalWorkspaceOperation(.removePane(paneID: pane.id))
                    return true
                }
                return true
            case .newShell: return beginQuickCreate(.shell)
            case .newCodex: return beginQuickCreate(.codex)
            case .resumeCodex: return beginQuickCreate(.codex, resume: true)
            case .openInquiry:
                guard let window = NSApp.mainWindow ?? NSApp.keyWindow else { return false }
                return lgpWorkspace.openInquiry(in: window)
            case .insertIdeaNode:
                guard let window = NSApp.keyWindow else { return false }
                return lgpWorkspace.insertIdeaNode(in: window)
            case .editIdeaInstruction:
                guard let window = NSApp.keyWindow else { return false }
                return lgpWorkspace.editIdeaInstruction(in: window)
            case .openFileReference:
                guard let selected=executor.selectedResourceFile() else{return false}
                return openResourceFile(selected.value,surface:selected.surface)
            case .quoteSelection:
                guard let window = NSApp.keyWindow else { return false }
                return lgpWorkspace.quoteSelection(in: window)
            case .openIdeaTree:
                Task { @MainActor in
                    do { try await executor.openConversation(.init(viewID: UUID().uuidString.lowercased())) }
                    catch { model.presentLocalError(error) }
                }
                return true
            case .newWorkspace:
                return presentShortcutEditor(
                    actionID: "workspace.create",
                    command: .newWorkspace
                )
            case .renameWorkspace:
                return presentShortcutEditor(
                    actionID: "workspace.rename",
                    command: .renameWorkspace
                )
            case .refreshSessions:
                guard projectedAction("sessions.refresh")?.enabled == true else {
                    return false
                }
                model.send(.invokeProjectedAction(actionID: "sessions.refresh"))
                return true
            }
        }

        private func beginQuickCreate(_ kind: QuickSessionKindV1, resume: Bool = false) -> Bool {
            guard let target = executor.quickCreateContext() else { return false }
            guard target.paneCount < 9 else {
                model.presentLocalError(NSError(domain: "PolarStation", code: 1, userInfo: [NSLocalizedDescriptionKey: "This Tab already has nine Panes."]))
                revealQuickCreateError()
                return true
            }
            let shortcuts = activeWindow.applicationShortcuts
            DispatchQueue.main.async { shortcuts.send(resume ? .resumeCodex : .newSession(kind == .codex ? "codex" : "shell")) }
            return true
        }

        private func completeQuickCreate(workspaceID: String, tabID: String, paneID: String, session: SessionRowProjectionV1.Identity) {
            completeQuickCreateBatch(workspaceID: workspaceID, tabID: tabID, paneID: paneID, sessions: [session])
        }

        private func completeQuickCreateBatch(workspaceID: String, tabID: String, paneID: String,
                                              sessions: [SessionRowProjectionV1.Identity], focusSingle: Bool = false,
                                              completion: ((String?) -> Void)? = nil) {
            guard let context = context(workspaceID: workspaceID) else {
                completion?("The originating Workspace is unavailable.")
                return
            }
            admitLayoutOperation(.init(window: context, generation: context.executor.windowGeneration, operation: nil,
                log: .init(operation: "append_created_sessions", workspaceID: workspaceID, tabID: tabID, paneID: paneID),
                creation: .init(workspaceID: workspaceID, tabID: tabID, paneID: paneID, sessions: sessions, focusSingle: focusSingle),
                completion: { [weak self] error in
                    self?.quickCreateTabs.remove("\(workspaceID)/\(tabID)")
                    completion?(error)
                }))
            sendNextLocalWorkspaceOperation()
        }

        private func revealQuickCreateError() {
            if activeContainer?.isPolarStationPaneVisible != true { toggleControlCenter(nil) }
        }

        private func activateFocusTarget(
            _ direction: PolarTmuxFocusCycleDirection
        ) -> Bool {
            guard let paneID = executor.focusCycleTarget(direction) else {
                return false
            }
            performLocalWorkspaceOperation(.activatePane(paneID: paneID))
            return true
        }

        private func dispatchControlCenterIntent(
            _ intent: ControlCenterIntentV1,
            in context: PolarStationWindowContext? = nil
        ) {
            if let context, context.presentation.body.sessionsVisible, context.workspaceManager.isPreview {
                switch intent.operation {
                case .invokeProjectedAction(actionID: "sessions.refresh"), .checkConnection: break
                default: return
                }
            }
            switch intent.operation {
            case .invokeProjectedAction(actionID: "workspace.window.new"):
                do { try (context ?? activeWindow).executor.authorizeLifecycle("new_window") }
                catch { model.presentLocalError(error); return }
                if let ghostty = startupGhostty {
                    pendingUnboundWindows += 1
                    _ = TerminalController.newWindow(ghostty)
                }
                return
            case .invokeProjectedAction(actionID: "window.close"), .invokeProjectedAction(actionID: "workspace.detach"),
                 .invokeConfirmedAction(actionID: "workspace.detach", confirmationID: _):
                let window = context ?? activeWindow
                if let native = TerminalController.all.first(where: { window.executor.owns($0) })?.window {
                    _ = closeManagedWindow(native)
                }
                return
            case .createSession, .createCodexSession:
                let window = context ?? activeWindow
                guard let target = window.executor.quickCreateContext() else {
                    model.reportNativeWorkspaceFailure("The originating Workspace is unavailable.")
                    return
                }
                let paneID = UUID().uuidString.lowercased()
                model.sendSessionCreation(intent) { [weak self] session in
                    self?.completeQuickCreate(workspaceID: target.workspaceID, tabID: target.tabID, paneID: paneID, session: session)
                }
                return
            default: break
            }
            if intent.operation.requiresNativeWorkspaceMutation {
                performLocalWorkspaceOperation(intent.operation, in: context)
            } else {
                if case let .openAuxiliary(surface) = intent.operation {
                    showAuxiliary(surface)
                }
                model.send(intent)
            }
        }

        private func navigateToSessionPane(_ paneID: String, from origin: PolarStationWindowContext) {
            guard !backendSwitchInProgress, !quitRequested else { return }
            origin.executor.enqueueWork({ [weak self, weak origin] in
                guard let self, let origin else { throw PolarStationNativeExecutorError.workspaceUnavailable }
                let windows = [origin] + self.allWindows.filter { $0 !== origin }
                guard let target = windows.first(where: { context in
                    context.executor.layoutView()?.tabs.contains { $0.panes.contains { $0.paneID == paneID } } == true
                }) else {
                    throw NSError(domain: "PolarStation", code: 1, userInfo: [NSLocalizedDescriptionKey: "That Pane is no longer open."])
                }
                try await target.executor.activateSessionPane(paneID) { window in
                    if origin.presentation.body.sessionsVisible {
                        self.handlePresentationAction(.showCompactLayout, in: origin)
                    }
                    if target !== origin, target.presentation.body.sessionsVisible {
                        self.handlePresentationAction(.showCompactLayout, in: target)
                    }
                    self.presentExplicitly(window)
                    target.executor.focusInputSource(paneID: paneID, window: window)
                }
            }, true, paneID: paneID, { _ in })
        }

        private func performLocalWorkspaceOperation(
            _ operation: ControlCenterIntentOperationV1,
            in context: PolarStationWindowContext? = nil,
            completion: (@MainActor (String?) -> Void)? = nil
        ) {
            guard !backendSwitchInProgress else { completion?("Wait for the backend switch to finish."); return }
            guard !quitRequested else { completion?("Workspace saves are finishing before Quit."); return }
            let window = context ?? activeWindow
            if case let .selectWorkspace(id) = operation,
               let existing = self.context(workspaceID: id), existing !== window,
               let native = TerminalController.all.first(where: { existing.executor.owns($0) })?.window {
                presentExplicitly(native)
                completion?(nil)
                return
            }
            let hydrated = model.prepareNativeWorkspaceOperation(operation, layout: window.executor.layoutView())
            admitLayoutOperation(.init(
                window: window, generation: window.executor.windowGeneration, operation: hydrated,
                log: .init(operation: "workspace_intent", workspaceID: window.executor.workspaceID),
                completion: completion
            ))
            sendNextLocalWorkspaceOperation()
        }

        private func admitLayoutOperation(_ value: PendingLocalWorkspaceOperation) {
            var pending = value
            nextLayoutToken &+= 1
            pending.token = nextLayoutToken
            let size: Int
            do {
                if let bytes = pending.operation?.nativeWorkspaceArgumentBytes { size = bytes }
                else if let intent = pending.operation { size = try JSONEncoder().encode(intent).count }
                else if let created = pending.creation { size = try JSONEncoder().encode(created).count }
                else { size = pending.log.payloadBytes }
            } catch {
                pending.workCompletion?(error)
                pending.completion?(error.localizedDescription)
                model.presentLocalError(error)
                return
            }
            let ids = [pending.log.operation, pending.log.workspaceID, pending.log.tabID, pending.log.paneID]
                .compactMap { $0 }.reduce(0) { $0 + $1.utf8.count }
            let (total, overflow) = size.addingReportingOverflow(ids + MemoryLayout<PendingLocalWorkspaceOperation>.stride)
            guard !overflow, polar_station_layout_reserve(layoutAdmissions.pointer, pending.token, total) else {
                let error = PolarStationNativeExecutorError.workspaceQueueFull
                pending.workCompletion?(error)
                pending.completion?(error.localizedDescription)
                model.presentLocalError(error)
                return
            }
            pendingLocalWorkspaceOperations.append(pending)
        }

        private func sendNextLocalWorkspaceOperation() {
            if !localWorkspaceOperationInFlight && pendingLocalWorkspaceOperations.isEmpty { finishQuitIfDrained(); return }
            guard !localWorkspaceOperationInFlight,
                  !pendingLocalWorkspaceOperations.isEmpty
            else { return }
            let pending = pendingLocalWorkspaceOperations.removeFirst()
            let executor = pending.window.executor
            guard !pending.requireWindow || (executor.initialControllerIsAttached && executor.windowGeneration == pending.generation) else {
                pending.workCompletion?(PolarStationNativeExecutorError.workspaceChanged)
                pending.completion?("The originating window has closed.")
                polar_station_layout_ack(layoutAdmissions.pointer, pending.token)
                sendNextLocalWorkspaceOperation()
                return
            }
            localWorkspaceOperationInFlight = true
            Task {
                var failure: String?
                do {
                    try await StationMutationScope.$active.withValue(true) {
                    if let work = pending.work { try await work() }
                    else if let created = pending.creation {
                        try await executor.appendCreatedSessions(workspaceID: created.workspaceID, tabID: created.tabID,
                            sessions: created.sessions, reservationID: created.paneID, focusSingle: created.focusSingle)
                    } else if let operation = pending.operation {
                        if case let .toggleSessionAssignment(identity, _, _) = operation,
                           !executor.hasSessionView(execution: identity.executionTargetID, session: identity.tmuxSessionID),
                           let owner = allWindows.first(where: {
                               $0.executor.hasSessionView(execution: identity.executionTargetID, session: identity.tmuxSessionID)
                           }),
                           let paneID = owner.executor.sessionPaneID(execution: identity.executionTargetID, session: identity.tmuxSessionID) {
                            try await owner.executor.activateSessionPane(paneID, present: presentExplicitly)
                        } else if case let .activatePane(paneID) = operation,
                                  executor.layoutView()?.tabs.contains(where: { $0.panes.contains { $0.paneID == paneID } }) != true,
                                  let owner = allWindows.first(where: { context in
                                      context.executor.layoutView()?.tabs.contains { $0.panes.contains { $0.paneID == paneID } } == true
                                  }) {
                            try await owner.executor.activateSessionPane(paneID, present: presentExplicitly)
                        } else {
                            try await executor.performImmediate(operation)
                        }
                    }
                    }
                    pending.workCompletion?(nil)
                    // Metadata/feed jobs may refresh presentation, but must not
                    // enqueue another metadata job merely by completing.
                    refreshWindowLayouts(rememberWindows: pending.requireWindow)
                } catch {
                    let code: String
                    switch error {
                    case let workspaceError as PolarStationNativeWorkspaceError:
                        code = String(describing: workspaceError)
                    case let executorError as PolarStationNativeExecutorError:
                        code = String(describing: executorError)
                    default:
                        code = "workspaceOperationFailed"
                    }
                    let log = pending.operation.map { NativeWorkspaceOperationLog(intent: $0, workspaceID: pending.log.workspaceID) }
                        ?? pending.log
                    NSLog("%@", log.message(code: code))
                    pending.workCompletion?(error)
                    failure = error.localizedDescription
                    refreshWindowLayouts(rememberWindows: pending.requireWindow)
                    model.presentLocalError(error)
                    if pending.creation != nil { revealQuickCreateError() }
                    else if pending.completion == nil,
                            executor.windowGeneration == pending.generation,
                            let window = TerminalController.all.first(where: {
                                executor.owns($0)
                            })?.window {
                        let alert = NSAlert()
                        alert.messageText = "Workspace"
                        alert.informativeText = error.localizedDescription
                        alert.beginSheetModal(for: window) { _ in }
                    }
                }
                pending.completion?(failure)
                polar_station_layout_ack(layoutAdmissions.pointer, pending.token)
                localWorkspaceOperationInFlight = false
                sendNextLocalWorkspaceOperation()
            }
        }

        private func projectedAction(_ id: String) -> ActionProjectionV1? {
            model.projection?.projectedActions.first { $0.id == id }
        }

        private func presentShortcutEditor(
            actionID: String,
            command: ApplicationShortcutEditorCommand
        ) -> Bool {
            guard projectedAction(actionID)?.enabled == true else { return false }
            guard selectedControllerForControlCenter()?.window != nil else {
                return false
            }
            if activeContainer?.isPolarStationPaneVisible != true {
                toggleControlCenter(nil)
            }
            let shortcuts = activeWindow.applicationShortcuts
            DispatchQueue.main.async { shortcuts.send(command) }
            return true
        }

        private func controlCenterPaneHost(for supplied: PolarStationWindowContext? = nil)
            -> NSHostingView<PolarStationPaneRoot> {
            let context = supplied ?? activeWindow
            if let paneHost = context.paneHost { return paneHost }
            let view = NSHostingView(
                rootView: PolarStationPaneRoot(
                    windowContext: context, model: model, workspaceManager: context.workspaceManager,
                    applicationShortcuts: context.applicationShortcuts,
                    presentation: context.presentation,
                    handlePresentationAction: { [weak self] action in
                        self?.handlePresentationAction(action, in: context)
                    },
                    dispatchIntent: { [weak self] intent in
                        self?.dispatchControlCenterIntent(intent, in: context)
                    },
                    newChat: { [weak self, weak context] in
                        self?.lgpWorkspace.showBrowser(relativeTo: context?.paneHost?.window)
                    },
                    navigateToSessionPane: { [weak self, weak context] paneID in
                        guard let context else { return }
                        self?.navigateToSessionPane(paneID, from: context)
                    },
                    performLocalWorkspaceOperation: { [weak self] operation in
                        self?.performLocalWorkspaceOperation(operation, in: context)
                    },
                )
            )
            context.settingsNavigation.onPresent = { [weak self, weak context] in
                guard let self, let context else { return }
                self.handlePresentationAction(.selectTab(.settings), in: context)
            }
            context.paneHost = view
            return view
        }

        private func handlePresentationAction(
            _ action: ControlCenterPresentationAction,
            in context: PolarStationWindowContext
        ) {
            let presentation = context.presentation
            if case let .selectTab(tab) = action, presentation.body.selectedTab == tab {
                if presentation.body.focusedInboxMessageID != nil { presentation.send(action) }
                return
            }
            let window = context.activeContainer?.window
            let available = window?.styleMask.contains(.fullScreen) == true || window?.isZoomed == true
                ? window?.contentView?.bounds.width : window?.screen?.visibleFrame.width
            let wasVisible = presentation.body.sessionsVisible
            guard presentation.send(action, availableWidth: available ?? .greatestFiniteMagnitude) else {
                model.presentLocalError(NSError(domain: "PolarStation", code: 1, userInfo: [NSLocalizedDescriptionKey: "There is not enough room for another panel. Close a panel or enlarge the window."]))
                return
            }
            if !wasVisible && presentation.body.sessionsVisible {
                model.sessionsBecameVisible()
            }
            let shouldPersist: Bool
            switch action {
            case let .selectTab(tab):
                context.activeContainer?.window?.makeFirstResponder(nil)
                if tab != .settings { context.settingsNavigation.showLayout() }
                context.executor.savePanelVisibility(
                    layout: presentation.body.selectedTab != .inbox,
                    inbox: presentation.body.inboxVisible
                )
                shouldPersist = false
            case let .resize(_, commit):
                shouldPersist = commit
            case .toggleSessions, .pressLayout, .showCompactLayout, .expandLayout:
                context.settingsNavigation.showLayout()
                shouldPersist = false
            }
            if shouldPersist {
                model.saveMapWidth(UInt16(presentation.body.mapWidth))
            }
            context.activeContainer?.updatePolarStationPaneWidth(
                presentation.body.preferredWidth
            )
            if !presentation.body.sessionsVisible { context.workspaceManager.selected = context.executor.workspaceID }
            reconcileExpandedLayout(in: context)
            shortcuts.refreshVisibleHints()
        }

        private func loadMapWidth(for window: NSWindow) {
            guard !widthPreferenceLoaded else { return }
            let visibleWidth = max(
                window.screen?.visibleFrame.width ?? window.frame.width,
                1
            )
            let selected = model.settingsProjection?.appearance.layoutMapWidth
                .map(CGFloat.init)
                ?? widthPreferences.loadOrDefault(visibleLogicalWidth: visibleWidth)
            presentation.applyWidth(selected)
            presentation.restoreLegacyTab(inboxVisible: executor.panelVisibility.inbox)
            widthPreferenceLoaded = true
        }

        private func applySettingsProjection(
            _ projection: SettingsProjectionV1, previous: SettingsProjectionV1?
        ) {
            if previous?.appearance.theme != projection.appearance.theme ||
                previous?.themeProjection != projection.themeProjection {
                StationTheme.shared.update(projection)
            }
            if previous?.appearance.chatSendMode != projection.appearance.chatSendMode {
                lgpWorkspace.setSendMode(projection.appearance.chatSendMode)
            }
            if previous?.appearance.lgpCache != projection.appearance.lgpCache {
                lgpWorkspace.setCachePolicy(projection.appearance.lgpCache)
            }
            guard previous == nil || previous?.appearance.layoutMapWidth != projection.appearance.layoutMapWidth,
                  let window = selectedControllerForControlCenter()?.window else {
                return
            }
            let visibleWidth = max(
                window.screen?.visibleFrame.width ?? window.frame.width,
                1
            )
            let selected = projection.appearance.layoutMapWidth
                .map(CGFloat.init)
                ?? ControlCenterWidthPolicy.adaptiveDefault(
                    visibleLogicalWidth: visibleWidth
                )
            presentation.applyWidth(selected)
            widthPreferenceLoaded = true
            activeContainer?.updatePolarStationPaneWidth(
                presentation.body.preferredWidth
            )
        }

        @objc private func openLgpConversation(_ sender: Any?) {
            lgpWorkspace.showBrowser(relativeTo: selectedControllerForControlCenter()?.window)
        }

        private func installNativeEntries() {
            if let menu = NSApp.mainMenu?.items.first?.submenu,
               !menu.items.contains(where: { $0.action == #selector(openRemoteDiagnostics(_:)) }) {
                let remote = NSMenuItem(title: "Remote Hosts", action: #selector(openRemoteDiagnostics(_:)), keyEquivalent: "")
                remote.target = self
                menu.insertItem(remote, at: min(4, menu.items.count))
            }
            if let applicationMenu = NSApp.mainMenu?.items.first?.submenu,
               !applicationMenu.items.contains(where: { $0.action == #selector(showSettingsFromMenu(_:)) }) {
                let item = NSMenuItem(title: "Settings…", action: #selector(showSettingsFromMenu(_:)), keyEquivalent: ",")
                item.target = self
                applicationMenu.insertItem(item, at: min(2, applicationMenu.items.count))
            }
            if let menu = NSApp.mainMenu?.items.first?.submenu,
               !menu.items.contains(where: { $0.action == #selector(showHostFromMenu(_:)) }) {
                let item = NSMenuItem(title: "Polar Station Host…", action: #selector(showHostFromMenu(_:)), keyEquivalent: "")
                item.target = self
                menu.insertItem(item, at: min(3, menu.items.count))
            }
            let status = NSStatusBar.system.statusItem(
                withLength: NSStatusItem.variableLength
            )
            guard let button = status.button else {
                NSStatusBar.system.removeStatusItem(status)
                return
            }
            button.target = self
            button.action = #selector(toggleControlCenter(_:))
            button.sendAction(
                on: [.leftMouseDown, .rightMouseDown]
            )
            button.toolTip = "Polar Station"
            button.setAccessibilityLabel("Polar Station")
            button.setAccessibilityIdentifier("polar-station-status-item")
            button.title = "Polar"
            button.imagePosition = .imageLeading
            button.imageScaling = .scaleProportionallyDown
            if let image = Bundle.main.image(
                forResource: "PolarStationStatusTemplate"
            ) {
                image.isTemplate = true
                image.size = NSSize(width: 18, height: 18)
                button.image = image
            } else if let image = NSImage(
                systemSymbolName: "pawprint.fill",
                accessibilityDescription: "Polar Station"
            ) {
                image.isTemplate = true
                image.size = NSSize(width: 18, height: 18)
                button.image = image
            }
            button.needsDisplay = true
            statusItem = status
            status.autosaveName = "PolarStationStatusItem"
            status.isVisible = true
        }

        private nonisolated static func hostArguments(_ support: URL) -> [String] {
            [
                "host", "--listen", "127.0.0.1:47820",
                "--runtime-data-root", support.appendingPathComponent("runtime").path,
                "--target-config", support.appendingPathComponent("targets.json").path,
            ]
        }

        private nonisolated static func hostBundle(_ desktop: URL) -> URL {
            desktop.appendingPathComponent("Contents/Helpers/Polar Station Host.app")
        }

        private nonisolated static func wakeHostService(_ bundle: URL) throws {
            let label = "com.polarealm.polar-station.host"
            let domain = "gui/\(getuid())"
            let job = domain + "/" + label
            let fm = FileManager.default
            let home = fm.homeDirectoryForCurrentUser
            let agents = home.appendingPathComponent("Library/LaunchAgents")
            let file = agents.appendingPathComponent(label + ".plist")
            let support = home.appendingPathComponent("Library/Application Support/Polar Station")
            let source = hostBundle(bundle)
            let installed = home.appendingPathComponent("Applications/Polar Station Host.app")
            let executable = "Contents/MacOS/polar-station-host"
            let host = installed.appendingPathComponent(executable)
            let terminfo = bundle.appendingPathComponent("Contents/Resources/terminfo")
            let failure = PolarTmuxLocalIPCError.connectionFailed("Could not register Polar Station Host. Check Login Items and the installed app.")
            for dir in [support, agents, installed.deletingLastPathComponent()] {
                try fm.createDirectory(at: dir, withIntermediateDirectories: true)
            }
            let lock = open(support.appendingPathComponent("service.lock").path, O_CREAT | O_RDWR, 0o600)
            guard lock >= 0 else { throw failure }
            defer { close(lock) }
            guard flock(lock, LOCK_EX) == 0 else { throw failure }
            let paused = fm.fileExists(atPath: support.appendingPathComponent("manually-stopped").path)
            func launch(_ args: [String]) throws -> Bool {
                let command = Process()
                command.executableURL = URL(fileURLWithPath: "/bin/launchctl")
                command.arguments = args
                command.standardOutput = FileHandle.nullDevice
                command.standardError = FileHandle.nullDevice
                try command.run()
                command.waitUntilExit()
                return command.terminationStatus == 0
            }
            func signature(_ url: URL, verify: Bool = false) throws -> [String:String] {
                let command = Process()
                command.executableURL = URL(fileURLWithPath: "/usr/bin/codesign")
                command.arguments = verify ? ["--verify", "--strict", "--deep", url.path] : ["-dvvv", url.path]
                let pipe = Pipe()
                command.standardError = pipe
                try command.run()
                let bytes = pipe.fileHandleForReading.readDataToEndOfFile()
                command.waitUntilExit()
                guard command.terminationStatus == 0 else { throw failure }
                var values = [String:String]()
                for line in String(decoding: bytes, as: UTF8.self).split(separator: "\n") {
                    let fields = line.split(separator: "=", maxSplits: 1)
                    if fields.count == 2 { values[String(fields[0])] = String(fields[1]) }
                }
                return values
            }
            guard fm.isExecutableFile(atPath: source.appendingPathComponent(executable).path),
                  fm.fileExists(atPath: terminfo.path),
                  Bundle(url: source)?.object(forInfoDictionaryKey: "CFBundleShortVersionString") as? String ==
                    Bundle.main.object(forInfoDictionaryKey: "CFBundleShortVersionString") as? String
            else { throw PolarTmuxLocalIPCError.connectionFailed("Polar Station Host is missing or has a different version.") }
            let signed = try signature(source)
            guard signed["Identifier"] == label, let hash = signed["CDHash"],
                  let team = signed["TeamIdentifier"], team == (try signature(bundle))["TeamIdentifier"]
            else { throw failure }
            let prior = try? signature(installed)
            let replace = prior?["CDHash"] != hash || !fm.isExecutableFile(atPath: host.path)
            let old = fm.fileExists(atPath: file.path) ? try Data(contentsOf: file) : nil
            let registered = old.flatMap { try? PropertyListSerialization.propertyList(from: $0, format: nil) as? [String:Any] }
            let env = registered?["EnvironmentVariables"] as? [String:String]
            let args = registered?["ProgramArguments"] as? [String]
            if !replace && args?.first == host.path && env?["POLAR_STATION_MANAGED_HOST"] == "1" && env?["TERMINFO"] == terminfo.path {
                if paused { return }
                if try launch(["kickstart", domain + "/" + label]) { return }
                if try launch(["bootstrap", domain, file.path]) { return }
                throw failure
            }
            let stage = installed.deletingLastPathComponent().appendingPathComponent(UUID().uuidString + ".app")
            let backup = installed.deletingLastPathComponent().appendingPathComponent(UUID().uuidString + ".app")
            defer { try? fm.removeItem(at: stage) }
            if replace {
                if fm.fileExists(atPath: installed.path) {
                    guard prior?["Identifier"] == label, prior?["TeamIdentifier"] == team,
                        !fm.fileExists(atPath: installed.appendingPathComponent("Contents/embedded.provisionprofile").path)
                        || fm.fileExists(atPath: source.appendingPathComponent("Contents/embedded.provisionprofile").path)
                    else { throw failure }
                }
                _ = try signature(bundle, verify: true)
                try fm.copyItem(at: source, to: stage)
                _ = try signature(stage, verify: true)
                guard try signature(stage)["CDHash"] == hash else { throw failure }
            }
            let plist: [String: Any] = [
                "Label": label, "RunAtLoad": true, "KeepAlive": ["SuccessfulExit": false],
                "ProcessType": "Interactive", "ProgramArguments": [host.path] + hostArguments(support),
                "EnvironmentVariables": [
                    "HOME": home.path, "POLAR_STATION_MANAGED_HOST": "1",
                    "TERMINFO": terminfo.path, "TMPDIR": fm.temporaryDirectory.path,
                    "PATH": "/opt/homebrew/bin:/usr/local/bin:/usr/bin:/bin:/usr/sbin:/sbin"
                ]
            ]
            let data = try PropertyListSerialization.data(fromPropertyList: plist, format: .xml, options: 0)
            let loaded = try launch(["print", job])
            if loaded {
                guard try launch(["bootout", job]) else { throw failure }
                for _ in 0..<100 {
                    if try !launch(["print", job]) { break }
                    Thread.sleep(forTimeInterval: 0.1)
                }
                guard try !launch(["print", job]) else { throw failure }
            }
            var moved = false
            do {
                if replace {
                    if fm.fileExists(atPath: installed.path) { try fm.moveItem(at: installed, to: backup) }
                    try fm.moveItem(at: stage, to: installed)
                    moved = true
                }
                try data.write(to: file, options: .atomic)
                if !paused {
                    guard try launch(["bootstrap", domain, file.path]) else { throw failure }
                }
                try? fm.removeItem(at: backup)
            } catch {
                if moved { try fm.removeItem(at: installed) }
                if fm.fileExists(atPath: backup.path) { try fm.moveItem(at: backup, to: installed) }
                if let old { try old.write(to: file, options: .atomic) }
                else { try? fm.removeItem(at: file) }
                if loaded && !paused { _ = try? launch(["bootstrap", domain, file.path]) }
                throw error
            }
        }

        private func startHost() -> Bool {
            let helper = Self.hostBundle(Bundle.main.bundleURL).appendingPathComponent("Contents/MacOS/polar-station-host")
            guard let terminfo = Bundle.main.resourceURL?
                .appendingPathComponent("terminfo", isDirectory: true),
                FileManager.default.fileExists(atPath: terminfo.path),
                FileManager.default.isExecutableFile(atPath: helper.path)
            else {
                model.hostStartupFailed(PolarTmuxLocalIPCError.connectionFailed(
                    "Host startup: bundled helper is not executable or bundled terminfo is missing (\(helper.path))"
                ))
                return false
            }
            let support = FileManager.default.urls(
                for: .applicationSupportDirectory,
                in: .userDomainMask
            )[0].appendingPathComponent("Polar Station", isDirectory: true)
            try? FileManager.default.createDirectory(
                at: support.appendingPathComponent("state", isDirectory: true),
                withIntermediateDirectories: true
            )
            let process = Process()
            process.executableURL = helper
            process.environment = ProcessInfo.processInfo.environment.merging(
                [
                    "TERMINFO": terminfo.path,
                ],
                uniquingKeysWith: { _, managed in managed }
            )
            process.arguments = Self.hostArguments(support) + ["--parent-lease-stdin"]
            let lease = Pipe()
            process.standardInput = lease
            process.standardOutput = FileHandle.nullDevice
            process.standardError = FileHandle.nullDevice
            process.terminationHandler = { [weak self] terminated in
                DispatchQueue.main.async { [weak self, weak terminated] in
                    guard let self, let terminated else { return }
                    guard hostProcess === terminated else { return }
                    hostProcess = nil
                    hostLease?.closeFile()
                    hostLease = nil
                    let abnormalExit =
                        terminated.terminationReason != .exit ||
                        terminated.terminationStatus != 0
                    guard !stopping, abnormalExit else { return }
                    scheduleHostRestart()
                }
            }
            do {
                try process.run()
                lease.fileHandleForReading.closeFile()
                hostProcess = process
                hostLease = lease.fileHandleForWriting
                DispatchQueue.main.asyncAfter(deadline: .now() + 5.0) {
                    [weak self, weak process] in
                    guard let self, let process,
                          hostProcess === process
                    else { return }
                    hostRestartAttempt = 0
                }
                return true
            } catch {
                lease.fileHandleForReading.closeFile()
                lease.fileHandleForWriting.closeFile()
                model.hostStartupFailed(error)
                return false
            }
        }

        private func scheduleHostRestart() {
            guard !stopping, hostProcess == nil else { return }
            let delayIndex = min(
                hostRestartAttempt,
                Self.hostRestartDelays.count - 1
            )
            let delay = Self.hostRestartDelays[delayIndex]
            hostRestartAttempt = min(
                hostRestartAttempt + 1,
                Self.hostRestartDelays.count - 1
            )
            DispatchQueue.main.asyncAfter(deadline: .now() + delay) {
                [weak self] in
                guard let self, !stopping, hostProcess == nil else { return }
                if !startHost() { scheduleHostRestart() }
            }
        }
    }
#endif
