#if POLAR_STATION
    import AppKit
    import CPolarStationDesktopClient
    import PolarTmuxHostClient
    import PolarTmuxMacUI
    import SwiftUI

    extension Notification.Name {
        static let polarStationSurfaceGeometryDidChange =
            Notification.Name("PolarStationSurfaceGeometryDidChange")
    }

    private final class PolarStationPaneNumberBadge: NSView {
        var number = 0 {
            didSet { needsDisplay = true }
        }

        override func hitTest(_ point: NSPoint) -> NSView? { nil }

        override func setFrameSize(_ newSize: NSSize) {
            super.setFrameSize(newSize)
            needsDisplay = true
        }

        override func draw(_ dirtyRect: NSRect) {
            guard number > 0, bounds.width > 0, bounds.height > 0 else { return }
            let glyphSize = min(896, max(24, min(bounds.width, bounds.height) * 0.70))
            let glyph = NSAttributedString(
                string: String(number),
                attributes: [
                    .font: NSFont.boldSystemFont(ofSize: glyphSize),
                    .foregroundColor: NSColor(
                        calibratedRed: 114 / 255,
                        green: 220 / 255,
                        blue: 186 / 255,
                        alpha: 0.66
                    ),
                    .strokeColor: NSColor(
                        calibratedRed: 8 / 255,
                        green: 18 / 255,
                        blue: 32 / 255,
                        alpha: 0.66
                    ),
                    .strokeWidth: -2,
                ]
            )
            let size = glyph.size()
            glyph.draw(at: NSPoint(
                x: (bounds.width - size.width) / 2,
                y: (bounds.height - size.height) / 2
            ))
        }
    }

    extension Ghostty.SurfaceView {
        func polarStationRefreshSurfaceLayouts() {
            needsLayout = true
            superview?.needsLayout = true
            NotificationCenter.default.post(
                name: .polarStationSurfaceGeometryDidChange,
                object: self
            )
        }

        /// Delivers approved Inbox text through Ghostty's native Surface API.
        /// This deliberately bypasses the clipboard and synthetic key events.
        func polarStationSendText(_ text: String) {
            surfaceModel?.sendText(text)
        }
    }

    enum StationMutationScope {
        @TaskLocal static var active = false
    }

    /// Applies the native-owned Workspace table directly to managed Ghostty.
    @MainActor
    final class PolarStationNativeExecutor {
        private(set) var windowGeneration: UInt64 = 0
        // Reuse the runtime FIFO for every writer, including non-UI callbacks.
        var enqueueMutation: ((@escaping @MainActor () async throws -> Void, Bool, NativeWorkspaceOperationLog, @escaping @MainActor (Error?) -> Void) -> Void)?
        func enqueueWork(
            _ work: @escaping @MainActor () async throws -> Void,
            _ requireWindow: Bool,
            tabID: String? = nil,
            paneID: String? = nil,
            source: StaticString = #function,
            _ completion: @escaping @MainActor (Error?) -> Void
        ) {
            let log = NativeWorkspaceOperationLog(operation: source.description, workspaceID: workspaceID,
                                                  tabID: tabID, paneID: paneID)
            enqueueMutation?(work, requireWindow, log, completion)
        }
        private func serialized(
            _ work: @escaping @MainActor () async throws -> Void,
            requireWindow: Bool = true,
            source: StaticString = #function
        ) async throws {
            guard enqueueMutation != nil else { throw PolarStationNativeExecutorError.workspaceUnavailable }
            try await withCheckedThrowingContinuation { (continuation: CheckedContinuation<Void, Error>) in
                enqueueWork(work, requireWindow, source: source) { error in
                    if let error { continuation.resume(throwing: error) } else { continuation.resume() }
                }
            }
        }
        var confirmContentRetirement:((Set<String>) async -> Bool)?
        private func confirmRetirement(retaining retained:Set<String> = []) async -> Bool {
            guard await surfaceCoordinator.confirmSetupRetirement(retaining:retained) else {return false}
            let removed=Set((workspace?.tabs.flatMap(\.panes) ?? []).filter { $0.content?.kind == .settingsText && !retained.contains($0.id) }.map(\.id))
            guard !removed.isEmpty else {return true}
            return await confirmContentRetirement?(removed) ?? true
        }
        var lifecycleIntent: ((ControlCenterIntentOperationV1) -> Void)?
        private var chooserView: NSView?
        private var chooserChoices: [NativeWorkspaceChoiceView]?
        func showWorkspaceChooser() {
            guard workspace == nil, let layout = layoutView(),
                  let controller = TerminalController.all.first(where: { owns($0) }),
                  let content = controller.window?.contentView else { return }
            if chooserView?.superview === content, chooserChoices == layout.workspaceChoices { return }
            chooserChoices = layout.workspaceChoices
            chooserView?.removeFromSuperview()
            let view = NSHostingView(rootView: WorkspaceChooserView(choices: layout.workspaceChoices) { [weak self] in self?.lifecycleIntent?($0) })
            view.frame = content.bounds
            view.autoresizingMask = [.width, .height]
            content.addSubview(view)
            chooserView = view
            controller.titleOverride = "Polar Station — Open Workspace"
        }
        var catalogChanged: (@MainActor () -> Void)?
        var tabMoveRecoveryFailed: ((NSWindow) -> Void)?
        var toggleTabFocus: (@MainActor (String) -> Void)?
        private var numberBadgesVisible = false
        private struct InstalledTabStructure: Equatable {
            let paneIDs: [String]
            let bindings: [WorkspaceStructurePaneV1]
            let visualPaneIDs: [String]
            let mode: PolarStationNativeDisplayMode
            let mainPaneID: String?
            let processlessPlaceholder: Bool

            init(tab: PolarStationNativeTab, processlessPlaceholder: Bool) {
                paneIDs = tab.panes.map(\.id)
                bindings = tab.panes.map {
                    WorkspaceStructurePaneV1(id: $0.id, executionTargetID: $0.executionTargetID,
                        tmuxSessionID: $0.tmuxSessionID, content: $0.content)
                }
                visualPaneIDs = tab.visualPaneIDs
                mode = tab.mode
                mainPaneID = tab.mainPaneID
                self.processlessPlaceholder = processlessPlaceholder
            }
        }

        private var catalogOwner: PolarStationNativeExecutor?
        private var ownedCatalog: PolarStationNativeWorkspaceCatalog?
        private var selectedWorkspaceID: String?
        private var catalog: PolarStationNativeWorkspaceCatalog? {
            get {
                var value = (catalogOwner ?? self).ownedCatalog
                if let selectedWorkspaceID { value?.selectedWorkspaceID = selectedWorkspaceID }
                return value
            }
            set {
                (catalogOwner ?? self).ownedCatalog = newValue
                selectedWorkspaceID = newValue?.selectedWorkspaceID
            }
        }
        var workspaceID: String? { workspace?.id }
        var workspaceName: String? { workspace?.name }
        var panelVisibility: (layout: Bool, inbox: Bool) {
            (workspace?.layoutMapVisible ?? true, workspace?.inboxVisible ?? false)
        }

        /// Called at native pointer-up; no frame polling or per-drag disk writes.
        func saveSplitRatios() {
            guard !isMutatingNativeTabs, let id=workspaceID, let workspace else { return }
            var values:[String:[Double]]=[:]
            func ratios(_ node:SplitTree<Ghostty.SurfaceView>.Node?) -> [Double] {
                guard case let .split(split)=node else { return [] }
                return [split.ratio]+ratios(split.left)+ratios(split.right)
            }
            for tab in workspace.tabs {
                guard let controller=tabGroupCoordinator.controller(for:tab.id),
                      installedTabStructures[tab.id]?.paneIDs == tab.panes.map(\.id)
                else { continue }
                let actual=ratios(controller.surfaceTree.root)
                if !actual.isEmpty, actual.allSatisfy({$0.isFinite && $0>0 && $0<1}), actual != tab.splitRatios {values[tab.id]=actual}
            }
            guard !values.isEmpty else {return}
            enqueueWork({ [self] in
                guard var saved=catalog,let wi=saved.workspaces.firstIndex(where:{$0.id==id}),workspaceID==id else{return}
                for ti in saved.workspaces[wi].tabs.indices {
                    if let actual=values[saved.workspaces[wi].tabs[ti].id] {saved.workspaces[wi].tabs[ti].splitRatios=actual}
                }
                guard saved.revision<UInt64.max else {throw PolarStationNativeExecutorError.workspaceChanged}
                saved.revision+=1
                try await persistLifecycle(saved)
                self.workspace=saved.workspaces[wi]
            },false){[weak self] error in if error != nil {self?.persistenceFailed?("Pane proportions could not be saved.")}}
        }

        func savePanelVisibility(layout: Bool, inbox: Bool) {
            let id = workspaceID
            enqueueWork({ [self] in
                guard let id, var saved = catalog,
                      let index = saved.workspaces.firstIndex(where: { $0.id == id }) else { return }
                guard saved.workspaces[index].layoutMapVisible != layout || saved.workspaces[index].inboxVisible != inbox else { return }
                saved.workspaces[index].layoutMapVisible = layout
                saved.workspaces[index].inboxVisible = inbox
                guard saved.revision < UInt64.max else { throw PolarStationNativeExecutorError.workspaceChanged }
                saved.revision += 1
                try await persistLifecycle(saved)
                if workspaceID == id { workspace = saved.workspaces[index] }
            }, false) { [weak self] error in
                if error != nil { self?.persistenceFailed?("Panel visibility could not be saved.") }
            }
        }

        private(set) var initialReadFinished = false
        var restoredWorkspaceIDs: [String] { catalog?.openWorkspaceIDs ?? [] }
        var isMutatingNativeTabs: Bool { tabGroupCoordinator.isMutatingNativeTabs }


        func owns(_ controller: TerminalController) -> Bool { tabGroupCoordinator.owns(controller) }
        func owns(_ window: NSWindow) -> Bool {
            guard let controller = window.windowController as? TerminalController else { return false }
            return owns(controller)
        }

        private var workspace: PolarStationNativeWorkspace?
        private var pendingWorkspace: PolarStationNativeWorkspace?
        private let surfaceCoordinator = PolarStationPaneSurfaceCoordinator()
        var displayCreated: ((String, StationPaneContentV1, PolarStationDisplaySurface, NSWindow?) -> Void)? {
            didSet { surfaceCoordinator.displayCreated = displayCreated }
        }
        var displayRetired: ((String) -> Void)? { didSet { surfaceCoordinator.displayRetired = displayRetired } }
        var displayInteraction: (() -> Void)? { didSet { surfaceCoordinator.displayInteraction = displayInteraction } }
        var displayActivated: ((String) -> Void)? { didSet { surfaceCoordinator.displayActivated = displayActivated } }
        var inputPanePressed: ((NSWindow, String) -> Void)? { didSet { surfaceCoordinator.inputPanePressed = inputPanePressed } }
        var displaySelected: ((String) -> Void)? { didSet { surfaceCoordinator.displaySelected = displaySelected } }
        var setupSelected:((NSWindow,String)->Void)? {didSet {surfaceCoordinator.setupSelected=setupSelected}}
        var terminalSelected: ((NSWindow, String, String, String) -> Void)? { didSet { surfaceCoordinator.terminalSelected = terminalSelected } }
        func focusInputSource(paneID:String, window:NSWindow) { surfaceCoordinator.focusInputSource(paneID:paneID,window:window) }
        func terminalSelection(paneID: String, window: NSWindow) -> String? {
            surfaceCoordinator.terminalSelection(paneID: paneID, window: window)
        }
        var displayFailed: ((String, String) -> Void)? { didSet { surfaceCoordinator.displayFailed = displayFailed } }
        func launchSetup(_ setup:ToolSetupLaunchV1,replacing previous:String?,started:@escaping @MainActor (String?)->Void,exited:@escaping @MainActor (UInt32?)->Void) {
            Task { @MainActor [weak self] in
                guard let self else {started("The originating workspace is unavailable.");return}
                do {
                    try await serialized { [self] in
                        guard let workspace = self.workspace, let tab=workspace.tabs.first(where: {$0.id==workspace.selectedTabID}) else {throw PolarStationNativeExecutorError.workspaceUnavailable}
                        let old = previous.flatMap { id in workspace.tabs.flatMap(\.panes).first { $0.content?.setupID == id } }
                        if let old, !tab.panes.contains(where: {$0.id == old.id}) || self.surfaceCoordinator.setupPane(old.id)?.running != false {
                            throw PolarStationNativeExecutorError.workspaceUnavailable
                        }
                        let origin = old.flatMap { self.surfaceCoordinator.setupPane($0.id)?.origin }
                            ?? .init(tabID:tab.id, mode:tab.mode, selected:workspace.selectedPaneID)
                        try self.surfaceCoordinator.stageSetup(setup,origin:origin,started:started,exited:exited)
                        do {try await self.openConversation(.init(setupID:setup.id,executionTargetID:setup.execution_target_id), replacing:old?.id)}
                        catch {self.surfaceCoordinator.failPendingSetup(error.localizedDescription);throw error}
                    }
                } catch {started(error.localizedDescription)}
            }
        }
        func setupResult(_ status:ToolSetupStatus,retry:@escaping @MainActor ()->Void) {
            if status.close { closeFinishedSetup(status.setup_id); return }
            guard let pane=workspace?.tabs.flatMap(\.panes).first(where: {$0.content?.setupID==status.setup_id}) else {return}
            surfaceCoordinator.setupPane(pane.id)?.showResult(status,retry:retry)
        }
        private func closeFinishedSetup(_ id:String) {
            enqueueWork({ [weak self] in
                guard let self, let pane=workspace?.tabs.flatMap(\.panes).first(where: {$0.content?.setupID==id}),
                      let task=surfaceCoordinator.setupPane(pane.id), task.content.setupID==id, !task.running else {return}
                try await self.closeContentPane(pane.id)
            }, true) { error in
                if let error { NSLog("Station setup close failed %@",error.localizedDescription) }
            }
        }
        func focusSetup(_ setupID:String) {
            Task { @MainActor [weak self] in
                guard let self else {return}
                try? await serialized { [self] in
                    guard let pane=self.workspace?.tabs.flatMap(\.panes).first(where:{$0.content?.kind == .toolSetup && $0.content?.setupID == setupID}) else {return}
                    try await self.performMutation(.activatePane(pane.id))
                }
            }
        }
        func confirmSetupTermination() async -> Bool {await surfaceCoordinator.confirmSetupRetirement(retaining:[])}
        func toggleFileBrowser(location: StationPaneContentV1.FileBrowserLocation? = nil, seed: @escaping @MainActor (String) -> Void, onError: @escaping @MainActor (Error) -> Void) {
            guard let workspace, let tabID = tabGroupCoordinator.selectedManagedTabID(),
                  let window = tabGroupCoordinator.controller(for: tabID)?.window,
                  fileBrowserToggleAvailable(in: window)
            else { return }
            let workspaceID = workspace.id
            let generation = windowGeneration
            enqueueWork({ [weak self, weak window] in
                guard let self, let window, self.windowGeneration == generation,
                      let current = self.workspace, current.id == workspaceID,
                      current.selectedTabID == tabID,
                      self.tabGroupCoordinator.selectedManagedTabID() == tabID,
                      self.tabGroupCoordinator.controller(for: tabID)?.window === window,
                      self.fileBrowserToggleAvailable(in: window),
                      let tab = current.tabs.first(where: { $0.id == tabID })
                else { return }
                let browsers = Set(tab.panes.filter { $0.content?.kind == .fileBrowser }.map(\.id))
                let ordered = tab.visualPaneIDs.filter { browsers.contains($0) }
                var focus = window.firstResponder as? NSView
                if let editor = focus as? NSTextView, editor.isFieldEditor,
                   let owner = editor.delegate as? NSView {
                    focus = owner
                }
                let focused = ordered.first { id in
                    guard let surface = self.surfaceCoordinator.surface(for: id), let focus else { return false }
                    return focus === surface || focus.isDescendant(of: surface)
                }
                switch Int(polar_station_file_browser_toggle(!ordered.isEmpty, focused != nil)) {
                case Int(STATION_FILE_BROWSER_OPEN):
                    let paneID = UUID().uuidString.lowercased()
                    seed(paneID)
                    try await self.performMutation(.openContent(tabID: tabID, paneID: paneID, content: .init(location: location)))
                case Int(STATION_FILE_BROWSER_FOCUS):
                    if let first = ordered.first { try await self.performMutation(.activatePane(first)) }
                case Int(STATION_FILE_BROWSER_CLOSE):
                    if let existing = focused ?? ordered.first { try await self.performMutation(.removePane(existing)) }
                default:
                    break
                }
            }, true, tabID: tabID, { error in
                if let error { onError(error) }
            })
        }

        private func fileBrowserToggleAvailable(in window: NSWindow) -> Bool {
            window.attachedSheet == nil && NSApp.modalWindow == nil &&
                !NSApp.windows.contains { $0 is NSSavePanel && $0.isVisible }
        }

        func openConversation(_ content: StationPaneContentV1, replacing paneID: String? = nil) async throws {
            if !StationMutationScope.active {
                return try await serialized { [self] in try await openConversation(content, replacing: paneID) }
            }
            guard let current = workspace else { throw PolarStationNativeExecutorError.workspaceUnavailable }
            if content.kind == .settingsPane,
               let tab = current.tabs.first(where: { $0.id == current.selectedTabID }),
               tab.mode == .focus,
               let main = tab.mainPaneID,
               let pane = tab.panes.first(where: { $0.id == main }),
               pane.content?.kind == .settingsPane {
                return
            }
            if let paneID, let tab = current.tabs.first(where: { $0.id == current.selectedTabID }),
               tab.panes.contains(where: { $0.id == paneID && $0.content != nil }) {
                try await performMutation(.replaceContent(paneID: paneID, content: content))
                return
            }
            try await performMutation(.openContent(tabID: current.selectedTabID,
                paneID: UUID().uuidString.lowercased(), content: content))
        }
        func openDiagnostics(_ content: StationPaneContentV1) async throws {
            if !StationMutationScope.active {
                return try await serialized { [self] in try await openDiagnostics(content) }
            }
            try await performMutation(.openDiagnostics(tabID: UUID().uuidString.lowercased(),
                paneID: UUID().uuidString.lowercased(), content: content))
        }
        func hasOpenDiagnostics(_ content: StationPaneContentV1) -> Bool {
            guard let workspace, let catalog,
                  !(catalog.archivedWorkspaceIDs ?? []).contains(workspace.id),
                  initialControllerIsAttached else { return false }
            return workspace.tabs.contains { tab in tab.panes.contains { $0.content?.kind == content.kind } }
        }
        func closeContentPane(_ paneID: String) async throws {
            try await performMutation(.removePane(paneID))
        }
        var requestContent: ((URL, PolarTmuxPaneContentRequest) async throws -> PolarTmuxPaneContentResponse)? {
            didSet { surfaceCoordinator.requestContent = requestContent }
        }
        var submitRecovery: ((URL, PolarTmuxPaneContentRequest) async throws -> Void)? {
            didSet { surfaceCoordinator.submitRecovery = submitRecovery }
        }
        private lazy var tabGroupCoordinator: PolarStationNativeTabGroupCoordinator = {
            let coordinator = PolarStationNativeTabGroupCoordinator(
                surfaceForPane: { [weak self] paneID in
                    self?.surfaceCoordinator.surface(for: paneID)
                },
                toggleTabFocus: { [weak self] tabID in
                    self?.toggleTabFocus?(tabID)
                }
            )
            coordinator.tabGroupAction = { [weak self] operation, tabID, placement in
                self?.performTabGroupAction?(.nativeTabGroup(operation, tabID: tabID, placement: placement))
            }
            coordinator.terminalFocusSettled = { [weak self] paneID, surface in
                self?.surfaceCoordinator.terminalFocusSettled(paneID, surface: surface)
            }
            coordinator.nativeTransferRecoveryFailed = { [weak self] source in
                self?.tabMoveRecoveryFailed?(source)
            }
            coordinator.nativeOrderChanged = { [weak self] order, ticket in
                Task { @MainActor [weak self] in
                    guard let self else { return }
                    do {
                        try await adoptNativeTabOrder(order)
                        tabGroupCoordinator.acknowledgeNativeTabOrder(ticket: ticket)
                    }
                    catch {
                        guard tabGroupCoordinator.rejectNativeTabOrder(ticket: ticket) else { return }
                        restoreNativePresentation()
                        persistenceFailed?("Tab order could not be saved.")
                    }
                }
            }
            return coordinator
        }()
        private var installedTabStructures: [String: InstalledTabStructure] = [:]
        private var installedWorkspaceID: String?
        private let ownedPersistence: PolarStationNativeWorkspacePersistence?
        private var persistence: PolarStationNativeWorkspacePersistence? { (catalogOwner ?? self).ownedPersistence }
        private let ownedPersistenceQueue = DispatchQueue(label: "com.polarealm.PolarStation.native-state", qos: .utility)
        private var persistenceQueue: DispatchQueue { (catalogOwner ?? self).ownedPersistenceQueue }
        private var ownedMutationSerial: UInt64 = 0
        private var nativeMutationSerial: UInt64 {
            get { (catalogOwner ?? self).ownedMutationSerial }
            set { (catalogOwner ?? self).ownedMutationSerial = newValue }
        }
        var performTabGroupAction: (@MainActor (ControlCenterIntentOperationV1) -> Void)?
        var persistenceFailed: (@MainActor (String) -> Void)?
        private var sessionRuntime: [
            PolarTmuxSessionKey: PolarTmuxSessionProjection
        ] = [:]
        private var inboxRecoverySnapshots: [
            String: PolarStationNativeWorkspace
        ] = [:]

        init(
            persistence: PolarStationNativeWorkspacePersistence? =
                try? .applicationDefault(),
            createInitialWorkspace: Bool = true
        ) {
            self.ownedPersistence = persistence
            initialReadFinished = persistence == nil
            surfaceCoordinator.closeRecovery = { [weak self] id, channel in
                guard let self else { return }
                self.enqueueWork({ [weak self] in
                    guard let self, self.surfaceCoordinator.canCloseRecovery(id, channel: channel) else { return }
                    try await self.closeContentPane(id)
                }, true, source: #function) { [weak self] error in
                    if let error { self?.persistenceFailed?(error.localizedDescription) }
                }
            }
            surfaceCoordinator.closeSetup = { [weak self] id in self?.closeFinishedSetup(id) }
            surfaceCoordinator.surfaceLost = { [weak self] paneID in
                Task { @MainActor [weak self] in
                    guard let self, let workspace = self.workspace,
                          workspace.tabs.contains(where: { tab in
                              tab.panes.contains(where: { $0.id == paneID })
                          })
                    else { return }
                    self.installedTabStructures.removeAll()
                    _ = self.applyPhysical(workspace, focusIfActive: false)
                }
            }
            guard createInitialWorkspace else { return }
            let workspaceID = UUID().uuidString.lowercased()
            let tabID = UUID().uuidString.lowercased()
            let empty = PolarStationNativeWorkspace(
                id: workspaceID, name: "Workspace", revision: 1, selectedTabID: tabID, selectedPaneID: nil,
                managedTerminalFontSizePoints: 14,
                tabs: [.init(id: tabID, title: "Main", mode: .monitor, mainPaneID: nil, panes: [])]
            )
            catalog = .init(revision: 1, selectedWorkspaceID: workspaceID, workspaces: [empty])
            workspace = empty
            pendingWorkspace = empty
            // Load on the same serial persistence queue. A user mutation wins
            // over a late read; disk state never overwrites newer native intent.
            if let persistence {
                persistenceQueue.async { [weak self] in
                    let loaded = Result { try persistence.load() }
                    Task { @MainActor [weak self] in
                        guard let self else { return }
                        initialReadFinished = true
                        defer { catalogChanged?() }
                        guard nativeMutationSerial == 0 else { return }
                        switch loaded {
                        case .success(let saved?):
                            catalog = saved
                            if saved.settingsMigrationPerformed {
                                persistenceQueue.async { [weak self] in
                                    do {try persistence.save(saved)}
                                    catch {Task { @MainActor [weak self] in self?.persistenceFailed?("Settings layout migration could not be saved.") }}
                                }
                            }
                            workspace = saved.selectedWorkspace
                            pendingWorkspace = initialControllerIsAttached ? nil : saved.selectedWorkspace
                            if initialControllerIsAttached { _ = applyPhysical(saved.selectedWorkspace, focusIfActive: false) }
                        case .failure:
                            persistenceFailed?("Could not load native layout; existing tmux Sessions are unchanged.")
                        case .success(nil): break
                        }
                    }
                }
            }
        }

        /// Another native tab group shares this process catalog and serial
        /// persistence lane, while owning its physical surfaces and selection.
        convenience init(shared owner: PolarStationNativeExecutor, workspaceID: String? = nil) throws {
            self.init(persistence: nil, createInitialWorkspace: false)
            let root = owner.catalogOwner ?? owner
            catalogOwner = root
            guard var candidate = root.catalog else { throw PolarStationNativeExecutorError.workspaceUnavailable }
            if let workspaceID {
                try candidate.select(workspaceID)
                workspace = candidate.selectedWorkspace
                selectedWorkspaceID = workspaceID
            } else {
                workspace = nil
                selectedWorkspaceID = nil
            }
            pendingWorkspace = workspace
            sessionRuntime = owner.sessionRuntime
        }

        func consumeLegacySettingsScope()->Bool? {
            guard let workspaceID else {return nil}
            return (catalogOwner ?? self).ownedCatalog?.legacySettingsScopes.removeValue(forKey:workspaceID)
        }

        func rememberOpenWindows(_ ids: [String]) {
            enqueueWork({ [self] in
                guard var saved = catalog, saved.openWorkspaceIDs != ids else { return }
                saved.openWorkspaceIDs = ids.filter { id in saved.workspaces.contains { $0.id == id } }
                guard saved.revision < UInt64.max else { throw PolarStationNativeExecutorError.workspaceChanged }
                saved.revision += 1
                let bound = selectedWorkspaceID
                try await persistLifecycle(saved)
                selectedWorkspaceID = bound
            }, false) { [weak self] error in
                if error != nil { self?.persistenceFailed?("Open windows could not be saved.") }
            }
        }

        func flushPersistence() async throws {
            guard let saved = catalog, let persistence else { return }
            try await withCheckedThrowingContinuation { (continuation: CheckedContinuation<Void, Error>) in
                persistenceQueue.async {
                    do { try persistence.save(saved); continuation.resume() }
                    catch { continuation.resume(throwing: error) }
                }
            }
        }

        @discardableResult
        func attach(_ controller: TerminalController) -> Bool {
            let isInitial = tabGroupCoordinator.attach(controller)
            guard let pendingWorkspace else { showWorkspaceChooser(); return isInitial }
            self.pendingWorkspace = nil
            applyPhysical(pendingWorkspace, focusIfActive: true)
            return isInitial
        }

        func observeNativeTabSelection(
            _ controller: TerminalController
        ) -> NativeTabSelectionIngressState.Intent? {
            return tabGroupCoordinator.observeNativeTabSelection(controller)
        }

        func completeNativeTabSelection(
            _ intent: NativeTabSelectionIngressState.Intent
        ) {
            tabGroupCoordinator.completeNativeTabSelection(intent)
            reconcilePaneVisibility()
        }

        var initialControllerIsAttached: Bool {
            tabGroupCoordinator.initialControllerIsAttached
        }

        /// Startup presentation is eligible only after every projected Tab has a
        /// live native controller and its exact physical Surface structure is the
        /// one currently installed. Host lifecycle actions do not describe this
        /// AppKit-owned readiness boundary.
        var startupPresentationIsReady: Bool {
            guard pendingWorkspace == nil,
                  let workspace,
                  !workspace.tabs.isEmpty
            else { return false }
            return physicalPresentationMatches(workspace)
        }

        private func physicalPresentationMatches(
            _ candidate: PolarStationNativeWorkspace
        ) -> Bool {
            let presentation = terminalPresentation(for: candidate)
            return !presentation.tabs.isEmpty && presentation.tabs.allSatisfy { tab in
                installedTabStructures[tab.id] == InstalledTabStructure(
                    tab: tab, processlessPlaceholder: needsProcesslessPlaceholder(for: tab, in: candidate)
                )
                    && tabGroupCoordinator.controller(for: tab.id)?.window != nil
            }
        }

        func requestStartupFullscreen() {
            tabGroupCoordinator.requestStartupFullscreen()
        }

        func windowDidEnterFullScreen(_ window: NSWindow) {
            tabGroupCoordinator.windowDidEnterFullScreen(window)
        }

        func windowDidFailToEnterFullScreen(_ window: NSWindow) {
            tabGroupCoordinator.windowDidFailToEnterFullScreen(window)
        }

        func windowDidExitFullScreen(_ window: NSWindow) {
            tabGroupCoordinator.windowDidExitFullScreen(window)
        }

        func authorizeLifecycle(_ action: String, target: String? = nil) throws {
            guard let catalog else { throw PolarStationNativeExecutorError.workspaceUnavailable }
            _ = try catalog.lifecycle(action, bound: workspaceID, target: target)
        }
        func prepareUnboundWindow() {
            workspace = nil
            pendingWorkspace = nil
            selectedWorkspaceID = nil
        }
        func reset(restoreSelection: Bool = true) {
            windowGeneration &+= 1
            chooserView?.removeFromSuperview()
            chooserView = nil
            workspace = restoreSelection ? catalog?.selectedWorkspace : nil
            pendingWorkspace = workspace
            installedTabStructures.removeAll()
            installedWorkspaceID = nil
            tabGroupCoordinator.reset()
            surfaceCoordinator.reset()
        }

        func apply(_ update: PolarTmuxSessionFeedUpdate) {
            if !StationMutationScope.active {
                enqueueWork({ [self] in apply(update) }, false) { _ in }
                return
            }
            switch update {
            case let .snapshot(snapshot):
                sessionRuntime = Dictionary(
                    uniqueKeysWithValues: snapshot.sessions.map {
                        ($0.key, $0)
                    }
                )
            case let .event(event):
                for change in event.changes {
                    switch change {
                    case let .upsert(session):
                        sessionRuntime[session.key] = session
                    case let .remove(key):
                        sessionRuntime.removeValue(forKey: key)
                    }
                }
            }
            guard var catalog else { return }
            let boundID = workspace?.id
            let sessions = Array(sessionRuntime.values)
            for index in catalog.workspaces.indices {
                catalog.workspaces[index].mergeSessionRuntime(sessions)
            }
            self.catalog = catalog
            selectedWorkspaceID = boundID
            workspace = boundID.flatMap { id in catalog.workspaces.first { $0.id == id } }
        }

        func performImmediate(
            _ operation: ControlCenterIntentOperationV1
        ) async throws {
            if !StationMutationScope.active {
                return try await serialized { [self] in try await performImmediate(operation) }
            }
            switch operation {
            case let .deleteTab(tabID, _, _):
                try await performNativeAction("close_tab", tabID: tabID)
                return
            case let .renameTab(tabID, title):
                try await performNativeAction("rename_tab", tabID: tabID, title: title)
                return
            case .invokeProjectedAction(actionID: "window.close"):
                try authorizeLifecycle("close")
                guard await confirmRetirement() else {return}
                await unbindWorkspace()
                if let controller = TerminalController.all.first(where: { owns($0) }),
                   let window = controller.window {
                    controller.closeWindowImmediately()
                    // Fullscreen teardown may order its closing window front.
                    // Complete native close without allowing it to reappear.
                    window.orderOut(nil)
                }
                return
            case let .invokeConfirmedAction(actionID, confirmationID)
                where actionID == "workspace.restore":
                guard !confirmationID.isEmpty else {
                    throw PolarStationNativeWorkspaceError.invalidStructure
                }
                try await restoreSavedLayout()
                return
            case let .createWorkspace(name):
                try await performCreateWorkspace(name: name)
                return
            case let .selectWorkspace(workspaceID):
                try await performSelectWorkspace(workspaceID)
                return
            case .deleteWorkspace:
                _ = try catalog?.lifecycle("delete", bound: workspaceID)
                return
            case let .invokeConfirmedAction(actionID, confirmationID) where actionID == "workspace.archive":
                guard confirmationID == workspaceID else { throw PolarStationNativeExecutorError.workspaceChanged }
                try await performArchiveWorkspace(confirmationID)
                return
            case let .invokeConfirmedAction(actionID, confirmationID) where actionID == "workspace.unarchive":
                try await performRestoreWorkspace(confirmationID)
                return
            default:
                break
            }
            guard let current = workspace else {
                throw PolarStationNativeExecutorError.workspaceUnavailable
            }
            guard let mutation = try current.mutation(for: operation) else {
                return
            }
            try await performMutation(mutation)
            if let id=workspace?.selectedPaneID, let pane=workspace?.tabs.flatMap(\.panes).first(where:{$0.id==id}), pane.content?.kind == .lgpText {
                displayActivated?(id)
            }
        }

        private var reservedSessionPanes: [String: (tabID: String, count: Int)] = [:]
        func reserveSessionPanes(id: String, workspaceID: String, tabID: String, count: Int) -> String? {
            guard let current = workspace, current.id == workspaceID, let tab = current.tabs.first(where: { $0.id == tabID }) else { return "The Tab that opened Add Session no longer exists." }
            let reserved = reservedSessionPanes.filter { $0.key != id && $0.value.tabID == tabID }.values.reduce(0) { $0 + $1.count }
            guard let placement = try? current.panePlacement([], in: tab, reserved: reserved, unbound: count),
                  !placement.full else { return "This Tab has insufficient room (maximum nine Panes)." }
            if count == 0 {
                releaseSessionPanes(id: id)
                return nil
            }
            reservedSessionPanes[id] = (tabID, count)
            return nil
        }
        private func reservedSessionPaneCount(tabID: String) -> Int {
            reservedSessionPanes.values.filter { $0.tabID == tabID }.reduce(0) { $0 + $1.count }
        }
        func releaseSessionPanes(id: String) { reservedSessionPanes.removeValue(forKey: id) }
        private func validateReservedPanes(_ candidate: PolarStationNativeWorkspace, excluding: String? = nil) throws {
            for tab in candidate.tabs {
                for pane in tab.panes where pane.content == nil && pane.source == nil && pane.tmuxSessionID?.hasPrefix("$") == true {
                    guard workspace?.tabs.contains(where: { previous in
                        previous.panes.contains { $0.id == pane.id && $0.executionTargetID == pane.executionTargetID && $0.tmuxSessionID == pane.tmuxSessionID }
                    }) == true else { throw PolarStationNativeWorkspaceError.invalidBinding }
                }
                let reserved = reservedSessionPanes.filter { $0.key != excluding && $0.value.tabID == tab.id }.values.reduce(0) { $0 + $1.count }
                if tab.panes.count + reserved > 9 { throw PolarStationNativeWorkspaceError.invalidBinding }
            }
        }

        func selectedResourceFile()->(value:String,surface:Ghostty.SurfaceView)? {
            guard let pane=quickCreateContext()?.source,let surface=surfaceCoordinator.surface(for:pane.id),let window=surface.window,let value=terminalSelection(paneID:pane.id,window:window) else{return nil}
            return (value,surface)
        }
        func resourceFileSource(surface:Ghostty.SurfaceView)->(target:String,cwd:String?,session:String?)? {
            guard let id=nativePaneID(surface),let pane=workspace?.tabs.flatMap(\.panes).first(where:{$0.id==id}),let target=pane.executionTargetID else{return nil}
            return (target,surface.pwd,pane.tmuxSessionID)
        }
        func quickCreateContext(tabID: String? = nil) -> (workspaceID: String, tabID: String, source: PolarStationNativePane?, paneCount: Int)? {
            guard let current = workspace,
                  let selected = tabID ?? tabGroupCoordinator.selectedManagedTabID(),
                  let tab = current.tabs.first(where: { $0.id == selected }),
                  let controller = tabGroupCoordinator.controller(for: selected),
                  controller.window != nil else { return nil }
            let source: PolarStationNativePane?
            if tab.mode == .focus { source = tab.panes.first(where: { $0.id == tab.mainPaneID }) }
            else { source = tab.panes.first(where: { surfaceCoordinator.surface(for: $0.id) === controller.focusedSurface }) }
            return (current.id, tab.id, source, tab.panes.count)
        }

        func hasSessionView(execution: String, session: String) -> Bool {
            sessionPaneID(execution: execution, session: session) != nil
        }
        func sessionPaneID(execution: String, session: String) -> String? {
            workspace?.sessionPaneID(execution: execution, session: session)
        }
        func activateSessionPane(_ paneID: String, present: (NSWindow) -> Void) async throws {
            try await performImmediate(.activatePane(paneID: paneID))
            if let tabID = workspace?.selectedTabID,
               let window = tabGroupCoordinator.controller(for: tabID)?.window {
                present(window)
            }
        }
        func showSession(execution: String, session: String, present: (NSWindow) -> Void) async throws -> PolarTmuxShownSession {
            guard let current = workspace else { throw PolarStationNativeWorkspaceError.invalidBinding }
            let ordered = current.tabs.sorted { $0.id == current.selectedTabID && $1.id != current.selectedTabID }
            let existing = ordered.first(where: { $0.panes.contains(where: { $0.executionTargetID == execution && $0.tmuxSessionID == session }) })
            guard let tab = existing ?? current.tabs.first(where: { $0.id == current.selectedTabID }) else { throw PolarStationNativeWorkspaceError.invalidBinding }
            try await performImmediate(.selectTab(tabID: tab.id))
            let source = tab.panes.first(where: { $0.executionTargetID == execution && $0.tmuxSessionID == session })?.id ?? tab.panes.first?.id ?? ""
            let target: [String:Any] = ["execution_target_id":execution,"tmux_session_id":session]
            if let window = tabGroupCoordinator.controller(for:tab.id)?.window { present(window) }
            try await ensureTerminalVisible(sourcePaneID:source,target:target)
            guard let pane = workspace?.tabs.first(where:{$0.id == tab.id})?.panes.first(where:{$0.executionTargetID == execution && $0.tmuxSessionID == session}),
                  let controller = tabGroupCoordinator.controller(for:tab.id), let window = controller.window else { throw PolarStationNativeWorkspaceError.invalidBinding }
            if let surface=surfaceCoordinator.surface(for:pane.id) {
                controller.focusedSurfaceDidChange(to:surface); window.makeFirstResponder(surface)
            }
            return .init(windowID:String(window.windowNumber),tabID:tab.id,paneID:pane.id,reused:existing != nil)
        }

        func ensureTerminalVisible(sourcePaneID: String, target: [String:Any]) async throws {
            if !StationMutationScope.active {
                return try await serialized { [self] in try await ensureTerminalVisible(sourcePaneID: sourcePaneID, target: target) }
            }
            guard var candidate = workspace, var saved = catalog,
                  let tab = candidate.tabs.first(where: { sourcePaneID.isEmpty ? $0.id == candidate.selectedTabID : $0.panes.contains(where: { $0.id == sourcePaneID }) }),
                  tabGroupCoordinator.selectedManagedTabID() == tab.id,
                  let controller = tabGroupCoordinator.controller(for:tab.id),
                  let window = controller.window, window.isVisible,
                  let execution = target["execution_target_id"] as? String,
                  let session = target["tmux_session_id"] as? String else {
                throw NSError(domain:"PolarStation.SessionView",code:1,userInfo:[NSLocalizedDescriptionKey:"The originating tab or target is unavailable. Task not sent."])
            }
            let responder = window.firstResponder
            var changed = false
            let placement = try candidate.panePlacement([.init(executionTargetID: execution, tmuxSessionID: session)], in: tab)
            if !placement.additions.isEmpty {
                try candidate.apply(.addSessions(tabID:tab.id,sessions:placement.additions)); changed = true
            }
            if tab.mode == .focus { try candidate.apply(.toggleMode(tab.id)); changed = true }
            if changed {
                try validateReservedPanes(candidate,excluding:nil)
                candidate.structureFingerprint = candidate.structureSnapshot().structureFingerprint
                try saved.replaceSelected(with:candidate)
                try await stageCatalog(saved)
                if let source = surfaceCoordinator.surface(for:sourcePaneID) {
                    controller.focusedSurfaceDidChange(to:source)
                }
                if let responder { window.makeFirstResponder(responder) }
            }
            guard let pane = workspace?.tabs.first(where:{$0.id == tab.id})?.panes.first(where:{$0.executionTargetID == execution && $0.tmuxSessionID == session}) else {
                throw PolarStationNativeWorkspaceError.invalidBinding
            }
            try await surfaceCoordinator.waitForTerminalView(paneID:pane.id,binding:.init(executionTargetID:execution,tmuxSessionID:session))
        }

        private var columbusFocus: PolarStationNativeWorkspace.ColumbusFocus?
        private(set) var focusedColumbusSource: ColumbusHit.Source?

        func checkColumbusResumeCapacity(tabID: String) throws {
            guard let workspace, let tab = workspace.tabs.first(where: { $0.id == tabID }) else {
                throw PolarStationNativeWorkspaceError.workspaceChanged
            }
            if let focus = columbusFocus, focus.workspaceID == workspace.id, focus.tabID == tabID,
               tab.panes.contains(where: { $0.id == focus.addedPaneID }) { return }
            if try workspace.panePlacement([], in: tab, reserved: reservedSessionPaneCount(tabID: tabID), unbound: 1).full {
                throw PolarStationNativeWorkspaceError.columbusTabFull
            }
        }

        func previewColumbusPane(_ identity: SessionRowProjectionV1.Identity, source: ColumbusHit.Source,
                                 workspaceID: String, tabID: String) async throws {
            guard var candidate = workspace, candidate.id == workspaceID, candidate.selectedTabID == tabID,
                  tabGroupCoordinator.selectedManagedTabID() == tabID else { throw PolarStationNativeWorkspaceError.workspaceChanged }
            let focus = try candidate.focusColumbusResult(identity, replacing: columbusFocus, reserved: reservedSessionPaneCount(tabID: tabID))
            defer {
                // A staged edit may already be saved when native presentation reports a repair.
                if workspace?.tabs == candidate.tabs, workspace?.id == candidate.id {
                    columbusFocus = focus
                    focusedColumbusSource = source
                }
            }
            try await commitPaneEdit(candidate)
        }

        func finishColumbusFocus(keeping source: ColumbusHit.Source? = nil) async throws -> Bool {
            guard let focus = columbusFocus else { return false }
            if let source, source == focusedColumbusSource, let workspace, workspace.id == focus.workspaceID,
               workspace.selectedTabID == focus.tabID, workspace.terminalFocusPaneID == focus.focusedPaneID {
                columbusFocus = nil
                focusedColumbusSource = nil
                return true
            }
            if var candidate = workspace, candidate.id == focus.workspaceID {
                try candidate.endColumbusFocus(focus)
                if candidate != workspace { try await commitPaneEdit(candidate) }
            }
            columbusFocus = nil
            focusedColumbusSource = nil
            return false
        }

        func placeColumbus(_ sessions: [SessionRowProjectionV1.Identity], workspaceID: String, tabID: String, batch: Bool) async throws {
            if !StationMutationScope.active {
                return try await serialized { [self] in try await placeColumbus(sessions, workspaceID: workspaceID, tabID: tabID, batch: batch) }
            }
            guard var candidate = workspace, candidate.id == workspaceID, var saved = catalog,
                  let original = candidate.tabs.first(where: { $0.id == tabID }), !sessions.isEmpty else {
                throw PolarStationNativeWorkspaceError.invalidBinding
            }
            let reserved = reservedSessionPaneCount(tabID: tabID)
            try candidate.placeColumbus(sessions, original: original, batch: batch, reserved: reserved)
            try validateReservedPanes(candidate, excluding: nil)
            candidate.structureFingerprint = candidate.structureSnapshot().structureFingerprint
            try saved.replaceSelected(with: candidate)
            try await stageCatalog(saved)
        }

        func appendCreatedSessions(workspaceID: String, tabID: String, sessions: [SessionRowProjectionV1.Identity],
                                   reservationID: String? = nil, focusSingle: Bool = false) async throws {
            if !StationMutationScope.active {
                return try await serialized { [self] in
                    try await appendCreatedSessions(workspaceID: workspaceID, tabID: tabID,
                        sessions: sessions, reservationID: reservationID, focusSingle: focusSingle)
                }
            }
            defer { if let reservationID { releaseSessionPanes(id: reservationID) } }
            guard var candidate = workspace, candidate.id == workspaceID, var candidateCatalog = catalog,
                  let tab = candidate.tabs.first(where: { $0.id == tabID })
            else { throw PolarStationNativeWorkspaceError.sessionDestinationUnavailable }
            let reserved = reservedSessionPanes.filter { $0.key != reservationID && $0.value.tabID == tabID }
                .values.reduce(0) { $0 + $1.count }
            let placement = try candidate.panePlacement(sessions, in: tab, reserved: reserved)
            guard !placement.full else { throw PolarStationNativeWorkspaceError.sessionDestinationFull }
            let additions = placement.additions
            if !additions.isEmpty { try candidate.apply(.addSessions(tabID: tabID, sessions: additions)) }
            if focusSingle, sessions.count == 1, let session = sessions.first, candidate.selectedTabID == tabID {
                guard let destination = candidate.tabs.first(where: { $0.id == tabID }),
                      let pane = destination.panes.first(where: { $0.runtimeSessionIdentity == session })
                else { throw PolarStationNativeWorkspaceError.invalidBinding }
                if destination.mode == .focus, destination.mainPaneID != pane.id {
                    try candidate.apply(.activatePane(pane.id))
                } else if candidate.selectedPaneID != pane.id {
                    try candidate.apply(.selectPane(pane.id))
                }
            }
            guard candidate != workspace else { return }
            try validateReservedPanes(candidate, excluding: reservationID)
            candidate.structureFingerprint = candidate.structureSnapshot().structureFingerprint
            try candidateCatalog.replaceSelected(with: candidate)
            try await stageCatalog(candidateCatalog)
        }

        func inboxOrigins(for key: PolarTmuxSessionKey) -> [TerminalOriginHandleV1] {
            guard let catalog else { return [] }
            return catalog.workspaces.flatMap { workspace in
                let token = "\(workspace.id):\(workspace.revision)"
                inboxRecoverySnapshots[token] = workspace
                return workspace.tabs.flatMap { tab in
                    tab.panes.filter { $0.executionTargetID == key.executionTarget && $0.tmuxSessionID == key.tmuxSessionID }.map { pane in
                        TerminalOriginHandleV1(workspaceID: workspace.id, tabID: tab.id, paneID: pane.id,
                            executionTargetID: key.executionTarget, tmuxSessionID: key.tmuxSessionID,
                            consumerGeneration: workspace.revision, nativeRecoveryToken: token)
                    }
                }
            }
        }

        func deliverInboxDraft(
            origin: TerminalOriginHandleV1,
            text: String,
            mode: TerminalDeliveryModeV1
        ) async throws {
            guard let current = workspace,
                  current.id == origin.workspaceID
            else {
                throw PolarStationNativeExecutorError.workspaceUnavailable
            }
            if !current.tabs.contains(where: { tab in
                tab.id == origin.tabID && tab.panes.contains(where: {
                    $0.id == origin.paneID && $0.executionTargetID == origin.executionTargetID
                    && $0.tmuxSessionID == origin.tmuxSessionID
                })
            }) {
                try await restoreInboxOrigin(origin)
            }
            guard let restored = workspace,
                  restored.id == origin.workspaceID,
                  restored.tabs.contains(where: { tab in
                      tab.id == origin.tabID && tab.panes.contains(where: {
                          $0.id == origin.paneID && $0.executionTargetID == origin.executionTargetID
                          && $0.tmuxSessionID == origin.tmuxSessionID
                      })
                  }),
                  let surface = surfaceCoordinator.surface(for: origin.paneID)
            else {
                throw PolarStationNativeExecutorError.presentationRestoreFailed
            }
            try await performImmediate(.activatePane(paneID: origin.paneID))
            surface.polarStationSendText(text + (mode == .send ? "\r" : ""))
        }

        func captureInboxRecoverySnapshots(_ page: InboxPageV1) {
            guard let workspace else { return }
            for message in page.messages where
                message.origin.workspaceID == workspace.id
                && workspace.tabs.contains(where: { tab in
                    tab.id == message.origin.tabID
                    && tab.panes.contains(where: { $0.id == message.origin.paneID })
                })
            {
                inboxRecoverySnapshots[message.origin.nativeRecoveryToken] = workspace
            }
        }

        private func restoreInboxOrigin(
            _ origin: TerminalOriginHandleV1
        ) async throws {
            if !StationMutationScope.active {
                return try await serialized { [self] in try await restoreInboxOrigin(origin) }
            }
            guard var candidateCatalog = catalog,
                  candidateCatalog.workspaces.contains(where: { $0.id == origin.workspaceID }),
                  let snapshot = inboxRecoverySnapshots[origin.nativeRecoveryToken],
                  snapshot.id == origin.workspaceID,
                  snapshot.tabs.contains(where: { tab in
                      tab.id == origin.tabID
                      && tab.panes.contains(where: { $0.id == origin.paneID })
                  })
            else {
                throw PolarStationNativeExecutorError.presentationRestoreFailed
            }
            try candidateCatalog.replaceSelected(with: snapshot)
            try await stageCatalog(candidateCatalog)
        }

        private func restoreSavedLayout() async throws {
            guard let saved = catalog?.selectedWorkspace,
                  initialControllerIsAttached
            else {
                throw PolarStationNativeExecutorError.workspaceUnavailable
            }
            try await surfaceCoordinator.reconnectSavedPaneContent(to: saved)
            installedTabStructures.removeAll()
            workspace = saved
            applyPhysical(saved, focusIfActive: true)
            guard startupPresentationIsReady else {
                throw PolarStationNativeExecutorError.presentationRestoreFailed
            }
        }

        var tabMoveDestinations: [(id: String, name: String)] {
            (catalog?.workspaces ?? []).filter { $0.id != workspaceID && !(catalog?.archivedWorkspaceIDs ?? []).contains($0.id) }.map { ($0.id, $0.name) }
        }
        func restoreNativePresentation() {
            if let workspace { _ = applyPhysical(workspace, focusIfActive: false) }
        }
        func refreshTransferredWorkspace() {
            guard let id = workspaceID, let saved = catalog?.workspaces.first(where: { $0.id == id }) else { return }
            let previous = workspace
            workspace = saved
            if let previous { _ = commitPhysicalWorkspace(previous: previous, candidate: saved); scheduleRetirement(from: previous, to: saved) }
            else { _ = applyPhysical(saved, focusIfActive: true) }
            catalogChanged?()
        }
        func moveNativeTab(_ tabID: String, to targetID: String?, newWorkspaceName: String?) async throws -> String {
            guard StationMutationScope.active, let source = workspaceID, var candidate = catalog else { throw PolarStationNativeExecutorError.workspaceUnavailable }
            let target: String
            if let targetID { target = targetID }
            else {
                target = UUID().uuidString.lowercased()
                try candidate.createAndSelect(id: target, name: newWorkspaceName ?? "Workspace", tabID: UUID().uuidString.lowercased(),
                    managedTerminalFontSizePoints: workspace?.managedTerminalFontSizePoints ?? 14, advanceRevision: false)
                candidate.selectedWorkspaceID = source
            }
            try candidate.moveTab(tabID, from: source, to: target, replacementTabID: UUID().uuidString.lowercased())
            try await persistLifecycle(candidate)
            refreshTransferredWorkspace()
            return target
        }

        func nativePaneID(_ surface: Ghostty.SurfaceView) -> String? {
            workspace?.tabs.flatMap(\.panes).first { surfaceCoordinator.surface(for: $0.id) === surface }?.id
        }
        func nativeTabOrderChanged() { tabGroupCoordinator.nativeTabOrderChanged() }
        func nativeTabID(_ controller: TerminalController) -> String? { tabGroupCoordinator.tabID(for: controller) }
        func nativeActionDecision(_ action: String, tabID: String?) throws -> WorkspaceLifecycleDecision {
            guard let saved = catalog else { throw PolarStationNativeExecutorError.workspaceUnavailable }
            return try decideWorkspaceLifecycle(action: "native." + action, ids: saved.workspaces.map(\.id),
                archived: saved.archivedWorkspaceIDs ?? [], open: saved.openWorkspaceIDs ?? [],
                selected: saved.selectedWorkspaceID, bound: workspaceID,
                tabCount: workspace?.tabs.count ?? 0, tabIndex: workspace?.tabs.firstIndex { $0.id == tabID })
        }
        func performNativeAction(_ action: String, tabID: String, title: String? = nil) async throws {
            if !StationMutationScope.active {
                return try await serialized { [self] in try await performNativeAction(action, tabID: tabID, title: title) }
            }
            let decision = try nativeActionDecision(action, tabID: tabID)
            if decision.effect == "close" {
                try await performImmediate(.invokeProjectedAction(actionID: "window.close"))
                return
            }
            guard var candidate = workspace, var saved = catalog,
                  let index = candidate.tabs.firstIndex(where: { $0.id == tabID }) else { throw PolarStationNativeExecutorError.workspaceChanged }
            switch decision.effect {
            case "rename_tab":
                let title = (title ?? "").trimmingCharacters(in: .whitespacesAndNewlines)
                try candidate.apply(.renameTab(id: tabID, title: title))
            case "close_tab", "close_other_tabs", "close_right_tabs":
                let ids = candidate.tabs.enumerated().filter { i, tab in
                    decision.effect == "close_tab" ? tab.id == tabID : (decision.effect == "close_other_tabs" ? tab.id != tabID : i > index)
                }.map { $0.element.id }
                for id in ids { try candidate.apply(.deleteTab(tabID: id, replacementTabID: nil)) }
            default: throw PolarStationNativeWorkspaceError.invalidStructure
            }
            candidate.structureFingerprint = candidate.structureSnapshot().structureFingerprint
            try saved.replaceSelected(with: candidate)
            try await stageCatalog(saved)
        }

        private func adoptNativeTabOrder(_ order: [String]) async throws {
            if !StationMutationScope.active {
                return try await serialized { [self] in try await adoptNativeTabOrder(order) }
            }
            guard var candidate = workspace, var candidateCatalog = catalog,
                  order != candidate.tabs.map(\.id),
                  order.count == candidate.tabs.count,
                  Set(order) == Set(candidate.tabs.map(\.id)) else { return }
            // Reuse the Layout mutation and persistence lane, retaining selected
            // Tab/Pane IDs and the already-moved native surfaces.
            for (index, id) in order.enumerated() {
                try candidate.apply(.reorderTab(tabID: id, toIndex: index))
            }
            candidate.structureFingerprint = candidate.structureSnapshot().structureFingerprint
            try candidateCatalog.replaceSelected(with: candidate)
            try await stageCatalog(candidateCatalog)
        }

        /// Return true only when all saved references have been rebound (including a retry).
        func replaceLostBindings(_ selection: SessionReplacementSelectionV1) async throws -> Bool {
            var mayRetire = false
            try await serialized { [self] in
                guard let workspace, workspace.id == selection.workspaceID else { throw PolarStationNativeWorkspaceError.workspaceChanged }
                let old = workspace.sessionPaneID(execution: selection.identity.executionTargetID, session: selection.identity.tmuxSessionID)
                let opensExisting = old != nil && workspace.openReplacementPaneID(selection) != nil
                try await performMutation(.replaceLostSession(selection))
                mayRetire = !opensExisting
            }
            return mayRetire
        }

        private func performMutation(
            _ mutation: PolarStationNativeWorkspaceMutation
        ) async throws {
            if !StationMutationScope.active {
                return try await serialized { [self] in try await performMutation(mutation) }
            }
            guard var candidate = workspace else {
                throw PolarStationNativeExecutorError.workspaceUnavailable
            }
            // Monitor clicks can change the active surface without a layout mutation.
            if case let .openContent(tabID, _, content) = mutation, content.kind == .fileBrowser,
               let source = quickCreateContext(tabID: tabID)?.source {
                candidate.selectedPaneID = source.id
            }
            if case let .removePane(id) = mutation, let origin=surfaceCoordinator.setupPane(id)?.origin,
               let index=candidate.tabs.firstIndex(where: {$0.id==origin.tabID}), candidate.tabs[index].mainPaneID==id,
               origin.mode == .monitor {
                let selected = candidate.selectedPaneID == id
                try candidate.apply(mutation)
                candidate.tabs[index].mode = .monitor
                candidate.tabs[index].mainPaneID = nil
                let order=candidate.tabs[index].panes.map(\.id)
                candidate.tabs[index].visualPaneIDs = order
                if selected {candidate.selectedPaneID=origin.selected.flatMap {order.contains($0) ? $0:nil} ?? order.first}
            } else {
                try candidate.apply(mutation)
            }
            if candidate == workspace {
                switch mutation {
                case .replaceLostSession, .tabGroup: return
                default: break
                }
            }
            try await commitPaneEdit(candidate)
        }

        private func commitPaneEdit(_ edited: PolarStationNativeWorkspace) async throws {
            guard var candidateCatalog = catalog else { throw PolarStationNativeExecutorError.workspaceUnavailable }
            try validateReservedPanes(edited)
            var candidate = edited
            candidate.structureFingerprint =
                candidate.structureSnapshot().structureFingerprint
            try candidateCatalog.replaceSelected(with: candidate)
            try await stageCatalog(candidateCatalog)
        }

        private func performCreateWorkspace(
            name: String
        ) async throws {
            guard var candidateCatalog = catalog
            else {
                throw PolarStationNativeExecutorError.workspaceUnavailable
            }
            _ = try candidateCatalog.lifecycle("create", bound: workspaceID)
            try candidateCatalog.createAndSelect(
                id: UUID().uuidString.lowercased(),
                name: name,
                tabID: UUID().uuidString.lowercased(),
                managedTerminalFontSizePoints:
                workspace?.managedTerminalFontSizePoints ?? 14
            )
            var selected = candidateCatalog.selectedWorkspace
            selected.structureFingerprint =
                selected.structureSnapshot().structureFingerprint
            try candidateCatalog.replaceSelected(
                with: selected,
                advanceRevision: false
            )
            try await stageCatalog(candidateCatalog)
        }

        private func performSelectWorkspace(
            _ workspaceID: String
        ) async throws {
            guard var candidateCatalog = catalog else {
                throw PolarStationNativeExecutorError.workspaceUnavailable
            }
            _ = try candidateCatalog.lifecycle("open", bound: self.workspaceID, target: workspaceID)
            let previousID = self.workspaceID
            if previousID == workspaceID { return }
            try candidateCatalog.select(workspaceID, openingUnboundWindow: workspace == nil)
            try await stageCatalog(candidateCatalog)
            if previousID != workspaceID { windowGeneration &+= 1 }
        }

        private func persistLifecycle(_ candidate: PolarStationNativeWorkspaceCatalog) async throws {
            guard StationMutationScope.active, let previous = catalog,
                  previous.revision < UInt64.max, candidate.revision == previous.revision + 1 else { throw PolarStationNativeExecutorError.workspaceChanged }
            try candidate.rejectNewSessionDuplicates(comparedTo: previous)
            if let persistence {
                try await withCheckedThrowingContinuation { (continuation: CheckedContinuation<Void, Error>) in
                    persistenceQueue.async {
                        do { try persistence.save(candidate); continuation.resume() }
                        catch { continuation.resume(throwing: error) }
                    }
                }
            }
            nativeMutationSerial &+= 1
            catalog = candidate
        }

        var backendSocket: (() -> URL?)? { didSet { surfaceCoordinator.backendSocket = backendSocket } }
        var backendSuspended = false
        func suspendBackend() async {
            backendSuspended = true
            await surfaceCoordinator.suspendBackend()
            installedTabStructures.removeAll()
        }
        func resumeBackend() {
            surfaceCoordinator.resumeBackend()
            backendSuspended = false
            installedTabStructures.removeAll()
            refreshTransferredWorkspace()
        }
        func manageBackendCatalog(_ data:Data) async throws {
            if !StationMutationScope.active {
                return try await serialized({ [self] in try await manageBackendCatalog(data) },requireWindow:false)
            }
            var candidate = try JSONDecoder().decode(PolarStationNativeWorkspaceCatalog.self,from:data)
            guard candidate.revision == managementCatalog?.revision, candidate.revision < UInt64.max else {
                throw PolarStationNativeExecutorError.workspaceChanged
            }
            candidate.revision += 1
            try candidate.validate()
            try await persistLifecycle(candidate)
        }

        func saveTerminalFont(workspaceID id: String, points: Int) async throws -> Int {
            var failures = 0
            try await serialized { [self] in
                guard initialReadFinished, workspaceID == id, let catalog, let current = workspace else {
                    throw PolarStationNativeExecutorError.workspaceChanged
                }
                let object = try JSONSerialization.jsonObject(with: JSONEncoder().encode(catalog))
                let edited = try WorkspaceManagerWindow.transfer([
                    "action": "set_workspace_font", "catalog": object, "workspace_id": id, "points": points,
                ])
                if Int(current.managedTerminalFontSizePoints) != points {
                    var candidate = try JSONDecoder().decode(PolarStationNativeWorkspaceCatalog.self,
                        from: JSONSerialization.data(withJSONObject: edited))
                    guard candidate.revision < UInt64.max else { throw PolarStationNativeExecutorError.workspaceChanged }
                    candidate.revision += 1
                    try await persistLifecycle(candidate)
                    workspace = candidate.selectedWorkspace
                    catalogChanged?()
                }
                guard let workspace, workspace.id == id else { return }
                for controller in tabGroupCoordinator.allControllers {
                    failures += surfaceCoordinator.synchronizeFontSize(workspace.managedTerminalFontSizePoints, in: controller)
                }
            }
            return failures
        }

        func saveWorkspaceSettings(_ id: String, candidate: @escaping @MainActor () throws -> Data?) async throws {
            try await serialized({ [self] in
                guard let data = try candidate() else { return }
                try await manageBackendCatalog(data)
                if workspaceID == id { refreshTransferredWorkspace() }
                else { catalogChanged?() }
            }, requireWindow: false)
        }

        var managementCatalog: PolarStationNativeWorkspaceCatalog? { (catalogOwner ?? self).ownedCatalog }

        /// Settings edits saved definitions through the existing runtime FIFO.
        func manageWorkspace(_ action: String, id: String, name: String = "") async throws {
            if !StationMutationScope.active {
                return try await serialized({ [self] in try await manageWorkspace(action, id: id, name: name) }, requireWindow: false)
            }
            guard var candidate = managementCatalog else { throw PolarStationNativeExecutorError.workspaceUnavailable }
            let boundID = workspaceID
            let retiring = action == "archive" && boundID == id
            switch action {
            case "resolve_commit":
                var updated=try JSONDecoder().decode(PolarStationNativeWorkspace.self,from:Data(name.utf8))
                guard let index=candidate.workspaces.firstIndex(where:{$0.id==updated.id}),candidate.revision<UInt64.max,candidate.workspaces[index].revision<UInt64.max else {throw PolarStationNativeWorkspaceError.invalidStructure}
                updated.revision=candidate.workspaces[index].revision+1;candidate.workspaces[index]=updated;candidate.revision += 1;try candidate.validate()
            case "import_commit":
                var imported=try JSONDecoder().decode(PolarStationNativeWorkspace.self,from:Data(name.utf8))
                try imported.normalizeSessionPanes()
                guard !candidate.workspaces.contains(where:{$0.id==imported.id}),candidate.revision<UInt64.max else {throw PolarStationNativeWorkspaceError.invalidStructure}
                candidate.workspaces.append(imported);candidate.revision += 1;try candidate.validate()
            case "archive":
                try candidate.archive(id, management: true)
                if retiring, !(await confirmRetirement()) { return }
            case "restore": try candidate.restore(id)
            case "rename":
                guard let index = candidate.workspaces.firstIndex(where: { $0.id == id }), candidate.revision < UInt64.max else {
                    throw PolarStationNativeWorkspaceError.invalidStructure
                }
                try candidate.workspaces[index].apply(.renameWorkspace(name))
                candidate.revision += 1
                try candidate.validate()
            default: throw PolarStationNativeWorkspaceError.invalidStructure
            }
            try await persistLifecycle(candidate)
            selectedWorkspaceID = boundID
            if retiring { await unbindWorkspace() }
            else if let boundID { workspace = candidate.workspaces.first { $0.id == boundID } }
            if action=="resolve_commit" {refreshTransferredWorkspace()}
            catalogChanged?()
        }

        private func performArchiveWorkspace(_ id: String) async throws {
            guard var candidate = catalog, workspaceID == id else { throw PolarStationNativeExecutorError.workspaceChanged }
            try candidate.archive(id)
            guard await confirmRetirement() else {return}
            try await persistLifecycle(candidate)
            await unbindWorkspace()
            catalogChanged?()
        }

        private func performRestoreWorkspace(_ id: String) async throws {
            guard var candidate = catalog else { throw PolarStationNativeExecutorError.workspaceUnavailable }
            try candidate.restore(id)
            let boundID = workspaceID
            try await persistLifecycle(candidate)
            selectedWorkspaceID = boundID
            catalogChanged?()
            showWorkspaceChooser()
        }

        func unbindWorkspace() async {
            let previous = workspace
            workspace = nil
            pendingWorkspace = nil
            selectedWorkspaceID = nil
            tabGroupCoordinator.unbind { [self] controller in
                let placeholder = surfaceCoordinator.placeholder(for: "unbound-window", controller: controller, fontSize: 14)
                replaceManagedSurfaceTree(.init(view: placeholder), in: controller)
            }
            if let previous {
                var empty = previous
                empty.tabs = [] // physical retirement set only; never persisted as a Workspace
                await surfaceCoordinator.retireAbsentPaneContent(from: previous, to: empty)
            }
            installedTabStructures.removeAll()
            installedWorkspaceID = nil
            showWorkspaceChooser()
        }

        private func stageCatalog(
            _ candidateCatalog: PolarStationNativeWorkspaceCatalog,
            persist: Bool = true
        ) async throws {
            let previous = workspace
            guard let revision = catalog?.revision, revision < UInt64.max,
                  candidateCatalog.revision == revision + 1 else {
                throw PolarStationNativeExecutorError.workspaceChanged
            }
            var candidateCatalog = candidateCatalog
            let candidate = candidateCatalog.selectedWorkspace
            let retained=Set(candidate.tabs.flatMap(\.panes).filter { next in
                previous?.tabs.flatMap(\.panes).first(where:{$0.id == next.id})?.content == next.content
            }.map(\.id))
            guard await confirmRetirement(retaining:retained) else {return}
            guard catalog?.revision == revision else {throw PolarStationNativeExecutorError.workspaceChanged}
            let priorOpen = catalog?.openWorkspaceIDs ?? [previous?.id].compactMap { $0 }
            var open: [String] = []
            for id in priorOpen {
                let next = id == previous?.id ? candidate.id : id
                if candidateCatalog.workspaces.contains(where: { $0.id == next }) && !open.contains(next) { open.append(next) }
            }
            if !open.contains(candidate.id) { open.append(candidate.id) }
            candidateCatalog.openWorkspaceIDs = open
            if persist { try await persistLifecycle(candidateCatalog) }
            else { catalog = candidateCatalog }
            workspace = candidate
            chooserView?.removeFromSuperview()
            chooserView = nil
            catalogChanged?()
            let physicallyApplied: Bool
            if let previous {
                physicallyApplied = commitPhysicalWorkspace(previous: previous, candidate: candidate)
                scheduleRetirement(from: previous, to: candidate)
            } else {
                physicallyApplied = applyPhysical(candidate, focusIfActive: true)
            }
            if !physicallyApplied { throw PolarStationNativeExecutorError.physicalRepairPending }
        }

        /// The only one-way boundary in a native Workspace mutation. Everything
        /// above this call is fallible and reversible; AppKit tree closure and
        /// Pane process retirement are never rolled back afterward.
        private func commitPhysicalWorkspace(
            previous: PolarStationNativeWorkspace,
            candidate: PolarStationNativeWorkspace
        ) -> Bool {
            detachRetiredSurfaceTrees(from: previous, to: candidate)
            return applyPhysical(
                candidate,
                retireAbsent: true,
                focusIfActive: true,
                preservePendingFocus: true
            )
        }

        private func detachRetiredSurfaceTrees(
            from previous: PolarStationNativeWorkspace,
            to candidate: PolarStationNativeWorkspace
        ) {
            let retainedTabIDs = Set(candidate.tabs.map(\.id))
            for tab in previous.tabs where !retainedTabIDs.contains(tab.id) {
                guard let controller = tabGroupCoordinator.controller(for: tab.id)
                else { continue }
                let placeholder = surfaceCoordinator.placeholder(
                    for: tab.id,
                    controller: controller,
                    fontSize: candidate.managedTerminalFontSizePoints
                )
                replaceManagedSurfaceTree(.init(view: placeholder), in: controller)
            }
        }

        private func scheduleRetirement(
            from previous: PolarStationNativeWorkspace,
            to candidate: PolarStationNativeWorkspace
        ) {
            Task { [weak self] in
                await self?.surfaceCoordinator.retireAbsentPaneContent(
                    from: previous,
                    to: candidate
                )
            }
        }

        /// Executes an allowlisted Companion Workspace request against the same
        /// native single-writer table used by direct AppKit interaction. The Rust
        /// Host only relays this envelope and never mirrors the resulting layout.
        func performWorkspaceRelay(
            _ value: PolarTmuxJSONValue
        ) async -> PolarTmuxJSONValue {
            let request: NativeWorkspaceRelayRequest
            do {
                request = try NativeWorkspaceRelayRequest(value)
            } catch {
                return NativeWorkspaceRelayRequest.invalidEnvelopeResponse(value)
            }
            guard let currentCatalog = catalog,
                  let current = workspace
            else {
                return request.errorResponse(
                    code: "desktop_workspace_unavailable",
                    message: "Polar Station has not loaded its native Workspace",
                    retryable: true,
                    revision: 0
                )
            }
            let scopedWorkspace: PolarStationNativeWorkspace
            if let workspaceID = request.scopeWorkspaceID {
                guard let scoped = currentCatalog.workspaces.first(where: {
                    $0.id == workspaceID
                }) else {
                    return request.errorResponse(
                        code: "workspace_not_found",
                        message: "The native Workspace does not exist",
                        retryable: false,
                        revision: currentCatalog.revision
                    )
                }
                scopedWorkspace = scoped
                if scoped.id != current.id, !request.command.isRead {
                    return request.errorResponse(
                        code: "workspace_not_found",
                        message: "The native Workspace is not selected",
                        retryable: false,
                        revision: scoped.revision
                    )
                }
            } else {
                scopedWorkspace = current
            }
            guard request.accepts(
                catalogRevision: currentCatalog.revision,
                workspaceRevision: scopedWorkspace.revision
            ) else {
                return request.errorResponse(
                    code: "workspace_revision_conflict",
                    message: "The native Workspace changed; refresh and retry",
                    retryable: true,
                    revision: request.scopeWorkspaceID == nil
                        ? currentCatalog.revision : scopedWorkspace.revision
                )
            }

            if case let .getSessionTabs(offset) = request.command {
                return request.successResponse(
                    projection: sessionTabsProjection(current, offset: offset),
                    revision: currentCatalog.revision
                )
            }

            do {
                if case let .selectWorkspace(workspaceID) = request.command {
                    guard catalog?.workspaces.contains(where: {
                        $0.id == workspaceID
                    }) == true else {
                        throw NativeWorkspaceRelayError.workspaceNotFound
                    }
                    try await performSelectWorkspace(workspaceID)
                } else if let mutation = try relayMutation(
                    for: request.command,
                    workspace: current
                ) {
                    try await performMutation(mutation)
                } else if request.command == .repair {
                    applyPhysical(
                        current,
                        retireAbsent: true,
                        focusIfActive: false
                    )
                }
                guard let acceptedCatalog = catalog,
                      let accepted = workspace
                else {
                    throw PolarStationNativeExecutorError.workspaceUnavailable
                }
                return request.successResponse(
                    projection: companionProjection(
                        acceptedCatalog,
                        scopeWorkspaceID: request.scopeWorkspaceID
                    ),
                    revision: request.scopeWorkspaceID == nil
                        ? acceptedCatalog.revision : accepted.revision
                )
            } catch let error as NativeWorkspaceRelayError {
                return request.errorResponse(
                    code: error.code,
                    message: error.message,
                    retryable: false,
                    revision: request.scopeWorkspaceID == nil
                        ? currentCatalog.revision : scopedWorkspace.revision
                )
            } catch {
                return request.errorResponse(
                    code: "desktop_workspace_apply_failed",
                    message: "The native Workspace change could not be applied",
                    retryable: true,
                    revision: request.scopeWorkspaceID == nil
                        ? (catalog?.revision ?? currentCatalog.revision)
                        : (workspace?.revision ?? scopedWorkspace.revision)
                )
            }
        }

        private func relayMutation(
            for command: NativeWorkspaceRelayCommand,
            workspace: PolarStationNativeWorkspace
        ) throws -> PolarStationNativeWorkspaceMutation? {
            switch command {
            case .getCatalog, .getWorkspace, .getSessionTabs, .open, .repair:
                return nil
            case .selectWorkspace:
                return nil
            case let .selectTab(tabID):
                return .selectTab(tabID)
            case let .setDisplayMode(tabID, mode):
                guard let tab = workspace.tabs.first(where: { $0.id == tabID })
                else { throw NativeWorkspaceRelayError.tabNotFound }
                return tab.mode == mode ? nil : .toggleMode(tabID)
            case let .selectFocusPane(tabID, paneID):
                guard let tab = workspace.tabs.first(where: { $0.id == tabID })
                else { throw NativeWorkspaceRelayError.tabNotFound }
                guard tab.panes.contains(where: { $0.id == paneID }) else {
                    throw NativeWorkspaceRelayError.paneNotFound
                }
                return .activatePane(paneID)
            case .focusPrevious:
                return .cycleFocus(.previous)
            case .focusNext:
                return .cycleFocus(.next)
            case let .focusSidebarSlot(slot):
                guard let tab = workspace.tabs.first(where: {
                    $0.id == workspace.selectedTabID
                }), tab.mode == .focus, tab.visualPaneIDs.indices.contains(slot)
                else { throw NativeWorkspaceRelayError.paneNotFound }
                return .activatePane(tab.visualPaneIDs[slot])
            }
        }

        private func sessionTabsProjection(
            _ workspace: PolarStationNativeWorkspace,
            offset: Int
        ) -> PolarTmuxJSONValue {
            let tabs = workspace.tabs.dropFirst(offset).prefix(4)
            return .object([
                "workspace_id": .string(workspace.id),
                "workspace_title": .string(workspace.name),
                "tabs": .array(tabs.enumerated().map { index, tab in
                    .object([
                        "number": .number(Double(offset + index + 1)),
                        "title": .string(tab.title),
                        "current": .bool(tab.id == workspace.selectedTabID),
                        "bindings": .array(tab.panes.compactMap { pane in
                            guard let binding = Self.terminalBinding(pane) else { return nil }
                            return .object(["execution_target": .string(binding.executionTarget),
                                            "tmux_session_id": .string(binding.tmuxSessionID)])
                        }),
                    ])
                }),
                "next_offset": offset + tabs.count < workspace.tabs.count
                    ? .number(Double(offset + tabs.count)) : .null,
            ])
        }

        private func companionProjection(
            _ catalog: PolarStationNativeWorkspaceCatalog,
            scopeWorkspaceID: String?
        ) -> PolarTmuxJSONValue {
            let sourceWorkspaces = scopeWorkspaceID.map { workspaceID in
                catalog.workspaces.filter { $0.id == workspaceID }
            } ?? catalog.workspaces
            let workspaces = sourceWorkspaces.map {
                workspace -> PolarTmuxJSONValue in
                let tabs = workspace.tabs.map { tab -> PolarTmuxJSONValue in
                    let canonicalPaneIDs = tab.panes.map(\.id)
                    let layout = try? PolarStationNativeLayoutFamily.layout(
                        orderedPaneIDs: canonicalPaneIDs,
                        mode: tab.mode,
                        mainPaneID: tab.mainPaneID
                    )
                    let slots = layout?.slots.map { slot -> PolarTmuxJSONValue in
                        let canonicalIndex = canonicalPaneIDs.firstIndex(
                            of: slot.surfaceID
                        ) ?? slot.visualIndex
                        let role: PolarTmuxJSONValue
                        switch slot.role {
                        case .monitor:
                            role = .object(["type": .string("monitor")])
                        case .main:
                            role = .object(["type": .string("main")])
                        case let .sidebar(slot):
                            role = .object([
                                "type": .string("sidebar"),
                                "slot": .number(Double(slot)),
                            ])
                        }
                        return .object([
                            "pane_id": .string(slot.surfaceID),
                            "canonical_index": .number(Double(canonicalIndex)),
                            "visual_index": .number(Double(slot.visualIndex)),
                            "column": .number(Double(slot.column)),
                            "row": .number(Double(slot.row)),
                            "width": .object([
                                "numerator": .number(Double(slot.width.numerator)),
                                "denominator": .number(Double(slot.width.denominator)),
                            ]),
                            "height": .object([
                                "numerator": .number(Double(slot.height.numerator)),
                                "denominator": .number(Double(slot.height.denominator)),
                            ]),
                            "role": role,
                        ])
                    } ?? []
                    let panes = tab.panes.map { pane -> PolarTmuxJSONValue in
                        if let content = pane.content {
                            return .object(["id": .string(pane.id), "content_kind": .string(content.kind.rawValue),
                                "target_label": .string(content.targetID), "session_name": .string(content.thread),
                                "transport_status": .string("offline")])
                        }
                        guard let target = pane.executionTargetID, let session = pane.tmuxSessionID else { return .null }
                        let key = PolarTmuxSessionKey(executionTarget: target, tmuxSessionID: session)
                        let runtime = sessionRuntime[key]
                        return .object([
                            "id": .string(pane.id),
                            "target_label": .string(
                                target == "local" ? "This computer" : target
                            ),
                            "session_name": .string(
                                runtime?.displayName ?? session
                            ),
                            "transport_status": .string(
                                pane.transportStatus.rawValue
                            ),
                        ])
                    }
                    return .object([
                        "id": .string(tab.id),
                        "title": .string(tab.title),
                        "display_mode": .string(tab.mode.rawValue),
                        "focused_pane_id": tab.mainPaneID.map {
                            .string($0)
                        } ?? .null,
                        "pane_order": .array(canonicalPaneIDs.map {
                            .string($0)
                        }),
                        "layout": .object([
                            "pane_order": .array(canonicalPaneIDs.map {
                                .string($0)
                            }),
                            "slots": .array(slots),
                            "fingerprint": .string(
                                "native-\(workspace.revision)-\(tab.id)"
                            ),
                        ]),
                        "panes": .array(panes),
                    ])
                }
                return .object([
                    "id": .string(workspace.id),
                    "name": .string(workspace.name),
                    "desired_revision": .number(Double(workspace.revision)),
                    "applied_revision": .number(Double(workspace.revision)),
                    "runtime_health": .string("healthy"),
                    "pending_impact": .string("none"),
                    "selected_tab_id": .string(workspace.selectedTabID),
                    "tabs": .array(tabs),
                ])
            }
            return .object([
                "schema_version": .number(1),
                "revision": .number(Double(catalog.revision)),
                "selected_workspace_id": .string(catalog.selectedWorkspaceID),
                "workspaces": .array(workspaces),
                "pending_operation": .bool(false),
            ])
        }

        func selectedTerminalBinding() -> PolarTmuxPaneContentBinding? {
            guard let workspace, let id = workspace.selectedPaneID,
                  let pane = workspace.tabs.first(where: { $0.id == workspace.selectedTabID })?
                    .panes.first(where: { $0.id == id }) else { return nil }
            return Self.terminalBinding(pane)
        }

        private static func terminalBinding(_ pane: PolarStationNativePane) -> PolarTmuxPaneContentBinding? {
            guard pane.content == nil, let target = pane.executionTargetID,
                  let session = pane.tmuxSessionID else { return nil }
            return PolarTmuxPaneContentBinding(
                executionTarget: target, tmuxSessionID: session, source: pane.source
            )
        }

        func workspaceTerminalBindings() -> [PolarTmuxPaneContentBinding] {
            workspace?.tabs.flatMap { tab in
                tab.panes.compactMap { Self.terminalBinding($0) }
            } ?? []
        }

        func layoutView() -> NativeWorkspaceLayoutView? {
            guard initialReadFinished, let catalog else { return nil }
            let choices = catalog.workspaces.map { NativeWorkspaceChoiceView(workspaceID: $0.id, name: $0.name,
                selected: $0.id == workspaceID, archived: (catalog.archivedWorkspaceIDs ?? []).contains($0.id)) }
            guard let workspace else {
                return NativeWorkspaceLayoutView(workspaceID: "", workspaceName: "Open Workspace", managedTerminalFontSizePoints: 14,
                    selectedTabID: "", selectedPaneID: nil, workspaceChoices: choices, tabs: [])
            }
            return Self.layoutView(for: workspace, choices: choices,
                otherOpenSessionTabs: catalog.sessionTabsOutside(workspace.id),
                otherOpenSessionLocations: Self.sessionLocationsOutside(workspace.id, catalog: catalog))
        }

        private static func sessionLocationsOutside(
            _ workspaceID: String, catalog: PolarStationNativeWorkspaceCatalog
        ) -> [SessionRowProjectionV1.Identity: [NativeSessionLocation]] {
            var locations: [SessionRowProjectionV1.Identity: [NativeSessionLocation]] = [:]
            for workspace in catalog.openWorkspaces where workspace.id != workspaceID {
                let folded = workspace.tabs.map { $0.folded == true }
                let selectedFolded = workspace.tabs.contains { $0.id == workspace.selectedTabID && $0.folded == true }
                let numbers = nativeTabNumbers(folded: folded, expanded: workspace.foldedTabsExpanded == true || selectedFolded)
                for (index, tab) in workspace.tabs.enumerated() {
                    let number = numbers.indices.contains(index) ? numbers[index] : nil
                    for pane in tab.panes {
                        guard let identity = pane.runtimeSessionIdentity else { continue }
                        locations[identity, default: []].append(.init(workspaceName: workspace.name,
                            tabTitle: number == nil && folded[index] ? "Folded › " + tab.title : tab.title,
                            tabNumber: number, paneID: pane.id))
                    }
                }
            }
            return locations
        }

        static func layoutView(
            for workspace: PolarStationNativeWorkspace,
            choices: [NativeWorkspaceChoiceView] = [],
            otherOpenSessionTabs: [SessionRowProjectionV1.Identity: String] = [:],
            otherOpenSessionLocations: [SessionRowProjectionV1.Identity: [NativeSessionLocation]] = [:]
        ) -> NativeWorkspaceLayoutView? {
            let tabs = workspace.tabs.compactMap(nativeTabLayoutView)
            guard tabs.count == workspace.tabs.count else { return nil }
            return NativeWorkspaceLayoutView(
                workspaceID: workspace.id,
                workspaceName: workspace.name,
                managedTerminalFontSizePoints: Int(
                    workspace.managedTerminalFontSizePoints
                ),
                selectedTabID: workspace.selectedTabID,
                selectedPaneID: workspace.selectedPaneID,
                workspaceChoices: choices,
                otherOpenSessionTabs: otherOpenSessionTabs,
                otherOpenSessionLocations: otherOpenSessionLocations,
                tabs: tabs,
                foldedTabsExpanded: workspace.foldedTabsExpanded == true
            )
        }

        private static func nativeTabLayoutView(
            _ tab: PolarStationNativeTab
        ) -> NativeTabLayoutView? {
            if tab.panes.isEmpty {
                return NativeTabLayoutView(
                    tabID: tab.id,
                    title: tab.title,
                    displayMode: tab.mode == .focus ? .focus : .monitor,
                    visualPaneIDs: [],
                    mainPaneID: nil,
                    panes: [],
                    folded: tab.folded == true
                )
            }
            guard let layout = try? PolarStationNativeLayoutFamily.layout(
                orderedPaneIDs: tab.panes.map(\.id),
                mode: tab.mode,
                mainPaneID: tab.mainPaneID
            ) else { return nil }
            let rowUnits = layout.columnPopulations.reduce(
                1,
                leastCommonMultiple
            )
            var columnOrigins: [Int] = []
            var nextColumn = 0
            for column in layout.columns {
                columnOrigins.append(nextColumn)
                nextColumn += column.width.numerator
            }
            let placements = Dictionary(
                uniqueKeysWithValues: layout.slots.map { slot in
                    let population = layout.columnPopulations[slot.column]
                    let rowSpan = rowUnits / population
                    return (
                        slot.surfaceID,
                        TabPanePlacement(
                            column: columnOrigins[slot.column],
                            row: slot.row * rowSpan,
                            columnSpan: slot.width.numerator,
                            rowSpan: rowSpan
                        )
                    )
                }
            )
            return NativeTabLayoutView(
                tabID: tab.id,
                title: tab.title,
                displayMode: tab.mode == .focus ? .focus : .monitor,
                visualPaneIDs: layout.visualPaneIDs,
                mainPaneID: tab.mainPaneID,
                panes: tab.panes.compactMap { pane in
                    guard let placement = placements[pane.id] else { return nil }
                    return NativePaneLayoutView(
                        paneID: pane.id,
                        executionTargetID: pane.executionTargetID,
                        tmuxSessionID: pane.tmuxSessionID,
                        content: pane.content,
                        originalAgentID: pane.source?.original_agent_id,
                        placement: placement
                    )
                },
                folded: tab.folded == true
            )
        }

        private static func leastCommonMultiple(_ left: Int, _ right: Int) -> Int {
            left / greatestCommonDivisor(left, right) * right
        }

        private static func greatestCommonDivisor(_ first: Int, _ second: Int) -> Int {
            var left = first
            var right = second
            while right != 0 {
                (left, right) = (right, left % right)
            }
            return max(1, left)
        }

        func focusCycleTarget(
            _ direction: PolarTmuxFocusCycleDirection
        ) -> String? {
            guard let workspace,
                  let tab = workspace.tabs.first(where: {
                      $0.id == workspace.selectedTabID
                  }),
                  tab.mode == .focus,
                  tab.panes.count > 1,
                  let mainPaneID = tab.mainPaneID,
                  let index = tab.panes.firstIndex(where: { $0.id == mainPaneID })
            else { return nil }
            switch direction {
            case .previous:
                return tab.panes[index == 0 ? tab.panes.count - 1 : index - 1].id
            case .next:
                return tab.panes[(index + 1) % tab.panes.count].id
            }
        }

        func focusSidebarTarget(_ slot: Int) -> String? {
            guard slot >= 1,
                  let workspace,
                  let tab = workspace.tabs.first(where: {
                      $0.id == workspace.selectedTabID
                  }),
                  tab.mode == .focus,
                  slot < tab.panes.count
            else { return nil }
            return tab.panes[slot].id
        }

        func bottomBarPanes(_ catalog: ControlCenterProjectionV1?) -> [StationPaneChoice] {
            guard let workspace, let tabID = tabGroupCoordinator.selectedManagedTabID(),
                  let tab = workspace.tabs.first(where: { $0.id == tabID }) else { return [] }
            return StationPaneChoice.project(tab: tabID, panes: tab.panes.map {
                .init(id: $0.id, target: $0.executionTargetID, session: $0.tmuxSessionID,
                      thread: $0.source?.original_agent_id, content: $0.content)
            }, sessions: catalog?.sessions.rows ?? [], agents: catalog?.agentSessions ?? [])
        }

        func selectInputPane(_ id: String, in window: NSWindow) {
            guard let tab = tabGroupCoordinator.selectedManagedTabID(),
                  tabGroupCoordinator.controller(for: tab)?.window === window,
                  let panes = workspace?.tabs.first(where: { $0.id == tab })?.panes,
                  panes.contains(where: { $0.content?.kind == .fileBrowser }),
                  let pane = panes.first(where: { $0.id == id }) else { return }
            let file = pane.content?.kind == .fileBrowser
            // The terminal may still be the first responder after a click on
            // empty space. Do not depend on another becomeFirstResponder edge.
            surfaceCoordinator.selectRestoredInput(paneID: id, window: window)
            let generation = windowGeneration
            enqueueWork({ [weak self, weak window] in
                guard let self, let window, self.windowGeneration == generation,
                      self.tabGroupCoordinator.selectedManagedTabID() == tab,
                      self.tabGroupCoordinator.controller(for: tab)?.window === window,
                      let workspace = self.workspace, workspace.selectedPaneID != id,
                      let current = workspace.tabs.first(where: { $0.id == tab })?.panes,
                      current.contains(where: { $0.id == id }),
                      file || current.contains(where: {
                          $0.id == workspace.selectedPaneID && $0.content?.kind == .fileBrowser
                      }) else { return }
                try await self.performMutation(.selectPane(id))
            }, true, tabID: tab, paneID: id) { [weak self] error in
                if error != nil { self?.reconcileInputSelection() }
            }
        }

        func chooseBottomPane(_ choice: StationPaneChoice, in window: NSWindow, completion: @escaping @MainActor (Error?) -> Void) {
            let generation = windowGeneration
            let original = workspaceID
            enqueueWork({ [weak self, weak window] in
                guard let self, let window, generation == self.windowGeneration, original == self.workspaceID,
                      self.tabGroupCoordinator.selectedManagedTabID() == choice.tab,
                      self.tabGroupCoordinator.controller(for: choice.tab)?.window === window,
                      let tab = self.workspace?.tabs.first(where: { $0.id == choice.tab }),
                      tab.panes.contains(where: { $0.id == choice.id }) else { return }
                if choice.file {
                    try await self.performMutation(.selectPane(choice.id))
                    self.setupSelected?(window,choice.id)
                } else {
                    try await self.performMutation(.activatePane(choice.id))
                }
            }, true, tabID: choice.tab, paneID: choice.id, completion)
        }

        func numberedPaneTarget(_ number: Int) -> String? {
            guard let workspace else { return nil }
            let selectedTabID = tabGroupCoordinator.selectedManagedTabID()
                ?? workspace.selectedTabID
            guard
                  let tab = workspace.tabs.first(where: { $0.id == selectedTabID })
            else { return nil }
            return tab.paneID(number: number)
        }

        func setNumberBadgesVisible(_ visible: Bool) {
            numberBadgesVisible = visible
            guard let workspace else { return }
            let selectedTabID = tabGroupCoordinator.selectedManagedTabID()
                ?? workspace.selectedTabID
            for tab in workspace.tabs {
                for (index, pane) in tab.panes.enumerated() {
                    guard let surface = surfaceCoordinator.surface(for: pane.id) else {
                        continue
                    }
                    let shouldShow = visible && tab.id == selectedTabID
                    let existing = surface.subviews.compactMap {
                        $0 as? PolarStationPaneNumberBadge
                    }.first
                    let badge: PolarStationPaneNumberBadge
                    if let existing {
                        badge = existing
                    } else if shouldShow {
                        badge = PolarStationPaneNumberBadge(frame: .zero)
                        badge.translatesAutoresizingMaskIntoConstraints = false
                        surface.addSubview(badge)
                        NSLayoutConstraint.activate([
                            badge.centerXAnchor.constraint(equalTo: surface.centerXAnchor),
                            badge.centerYAnchor.constraint(equalTo: surface.centerYAnchor),
                            badge.widthAnchor.constraint(equalTo: surface.widthAnchor),
                            badge.heightAnchor.constraint(equalTo: surface.heightAnchor),
                        ])
                    } else {
                        continue
                    }
                    badge.number = index + 1
                    badge.isHidden = !shouldShow
                }
            }
        }

        func refreshNumberBadges() {
            if numberBadgesVisible { setNumberBadgesVisible(true) }
        }

        private let graphicsWindowScope = UUID().uuidString
        private func reconcilePaneVisibility(_ installed: PolarStationNativeWorkspace? = nil) {
            guard let current = installed ?? workspace else { return }
            for tab in current.tabs {
                tabGroupCoordinator.controller(for: tab.id)?.synchronizeStationSurfaceVisibility()
            }
            let selected = tabGroupCoordinator.selectedManagedTabID() ?? current.selectedTabID
            let tab = current.tabs.first { $0.id == selected }
            // Both layouts retain the Tab panes; focus is not visibility.
            let visible = Set(tab?.panes.map(\.id) ?? [])
            surfaceCoordinator.setIdeaPresentation(scope: graphicsWindowScope, visiblePaneIDs: visible)
        }

        @discardableResult
        func reconcileInputSelection(_ installed: PolarStationNativeWorkspace? = nil) {
            guard let workspace = installed ?? workspace, let paneID = workspace.inputPaneID,
                  let window = tabGroupCoordinator.controller(for: workspace.selectedTabID)?.window
            else { return }
            surfaceCoordinator.selectRestoredInput(paneID: paneID, window: window)
        }

        private func terminalPresentation(for workspace: PolarStationNativeWorkspace) -> PolarStationNativeWorkspace {
            workspace.singleWindowTerminalPresentation(
                residentPaneIDs: installedWorkspaceID == workspace.id ? surfaceCoordinator.residentTerminalPaneIDs : [],
                selectedTabID: tabGroupCoordinator.pendingNativeTabID
            )
        }

        private func needsProcesslessPlaceholder(for tab: PolarStationNativeTab, in workspace: PolarStationNativeWorkspace) -> Bool {
            return tab.panes.isEmpty && workspace.tabs.first(where: { $0.id == tab.id })?.panes.isEmpty == false
        }

        private func detachTerminalTransfers(
            _ transfers: [PolarStationPaneSurfaceCoordinator.TerminalTransfer], fontSize: UInt8
        ) {
            guard !transfers.isEmpty else { return }
            for controller in tabGroupCoordinator.allControllers {
                let departing = transfers.filter { transfer in
                    controller.surfaceTree.contains { $0 === transfer.surface }
                }
                guard !departing.isEmpty, let tabID = tabGroupCoordinator.tabID(for: controller) else { continue }
                var tree = controller.surfaceTree
                for transfer in departing {
                    tree = tree.removing(.leaf(view: transfer.surface))
                }
                // A fully empty Ghostty tree closes its native Tab.
                if tree.isEmpty {
                    let placeholder = surfaceCoordinator.placeholder(
                        for: tabID, controller: controller, fontSize: fontSize, processless: true
                    )
                    tree = .init(view: placeholder)
                }
                replaceManagedSurfaceTree(tree, in: controller)
            }
            for transfer in transfers { transfer.surface.removeFromSuperview() }
            surfaceCoordinator.commitTerminalTransfers(transfers)
        }

        private func applyPhysical(
            _ logicalWorkspace: PolarStationNativeWorkspace,
            retireAbsent: Bool = true,
            focusIfActive: Bool,
            preservePendingFocus: Bool = false
        ) -> Bool {
            guard initialControllerIsAttached else {
                pendingWorkspace = logicalWorkspace
                return false
            }

            let workspace = terminalPresentation(for: logicalWorkspace)
            let transfers = installedWorkspaceID == workspace.id ? surfaceCoordinator.terminalTransfers(to: workspace) : []
            // Freeze the desired selection before AppKit creates or reorders any
            // backing windows. Synchronous didBecomeKey notifications caused by
            // our own physical mutation must not become reverse user intents.
            tabGroupCoordinator.requestSelection(
                tabID: logicalWorkspace.selectedTabID,
                paneID: logicalWorkspace.inputPaneID,
                focusIfActive: focusIfActive,
                preservePendingFocus: preservePendingFocus
            )
            let fontSize = workspace.managedTerminalFontSizePoints
            var installedAll = true
            let controllers = tabGroupCoordinator.reconcileTabs(
                workspace.tabs,
                revealsFoldedTabs: logicalWorkspace.foldedTabsExpanded == true ||
                    logicalWorkspace.tabs.first(where: { $0.id == logicalWorkspace.selectedTabID })?.folded == true,
                retireAbsent: retireAbsent,
                beforeInstalling: { [self] in detachTerminalTransfers(transfers, fontSize: fontSize) }
            ) { [unowned self] tab, controller, hasInstalledController in
                let backgroundOnly = needsProcesslessPlaceholder(for: tab, in: logicalWorkspace)
                if !hasInstalledController, tab.panes.isEmpty, !backgroundOnly {
                    surfaceCoordinator.captureInitialPlaceholderIfNeeded(
                        tabID: tab.id,
                        controller: controller
                    )
                }
                let structure = InstalledTabStructure(tab: tab, processlessPlaceholder: backgroundOnly)
                let expectedSurfaceCount = max(tab.panes.count, 1)
                let physicalTreeIntact = controller.surfaceTree.count == expectedSurfaceCount
                    && tab.panes.allSatisfy { pane in
                    guard let surface = surfaceCoordinator.surface(for: pane.id) else {
                        return false
                    }
                    return controller.surfaceTree.contains { $0 === surface }
                }
                if !hasInstalledController
                    || installedTabStructures[tab.id] != structure
                    || !physicalTreeIntact
                {
                    guard install(
                        tab: tab,
                        workspaceName: workspace.name,
                        in: controller,
                        fontSize: fontSize,
                        processlessPlaceholder: backgroundOnly
                    ) else {
                        installedAll = false
                        return
                    }
                }
                installedTabStructures[tab.id] = structure
                surfaceCoordinator.synchronizeFontSize(fontSize, in: controller)
            }

            if retireAbsent {
                let liveTabIDs = Set(workspace.tabs.map(\.id))
                surfaceCoordinator.prunePlaceholders(retaining: liveTabIDs)
                installedTabStructures = installedTabStructures.filter {
                    liveTabIDs.contains($0.key)
                }
            }
            reconcileSurfaceGeometry()
            refreshNumberBadges()
            reconcileInputSelection(workspace)
            reconcilePaneVisibility(workspace)
            if !controllers.isEmpty { installedWorkspaceID = workspace.id }
            return installedAll && controllers.count == workspace.tabs.count
        }

        private func updateTabMetadata(
            _ workspace: PolarStationNativeWorkspace
        ) {
            tabGroupCoordinator.updateTabMetadata(workspace.tabs)
        }

        private func install(
            tab: PolarStationNativeTab,
            workspaceName: String,
            in controller: TerminalController,
            fontSize: UInt8,
            processlessPlaceholder: Bool
        ) -> Bool {
            guard !tab.panes.isEmpty else {
                let placeholder = surfaceCoordinator.placeholder(
                    for: tab.id,
                    controller: controller,
                    fontSize: fontSize,
                    processless: processlessPlaceholder
                )
                replaceManagedSurfaceTree(
                    .init(view: placeholder),
                    in: controller
                )
                return true
            }

            surfaceCoordinator.removePlaceholder(for: tab.id)
            let tabSurfaces = surfaceCoordinator.surfaces(
                for: tab.panes,
                workspaceName: workspaceName,
                controller: controller,
                fontSize: fontSize
            )

            do {
                let layout = try PolarStationNativeLayoutFamily.layout(
                    orderedPaneIDs: tab.visualPaneIDs,
                    mode: tab.mode,
                    mainPaneID: tab.mainPaneID
                )
                guard let tree = splitTree(layout: layout, surfaces: tabSurfaces, ratios: tab.splitRatios ?? [])
                else { return false }
                replaceManagedSurfaceTree(
                    tree,
                    in: controller
                )
                return true
            } catch {
                NSLog("Polar Station could not build native layout: %@",
                      error.localizedDescription)
                return false
            }
        }

        private func replaceManagedSurfaceTree(
            _ tree: SplitTree<Ghostty.SurfaceView>,
            in controller: TerminalController
        ) {
            // The Tab coordinator alone delivers terminal focus after mounting.
            controller.replaceSurfaceTree(tree)
            controller.undoManager?.removeAllActions(withTarget: controller)
        }

        private func splitTree(
            layout: PolarStationNativeLayout,
            surfaces: [String: Ghostty.SurfaceView],
            ratios:[Double]
        ) -> SplitTree<Ghostty.SurfaceView>? {
            let columns = layout.columns.compactMap { column -> WeightedNode? in
                let rows = column.surfaceIDs.compactMap { id in
                    surfaces[id].map { WeightedNode(node: .leaf(view: $0), weight: 1) }
                }
                guard let node = rightAssociated(rows, direction: .vertical) else {
                    return nil
                }
                return WeightedNode(
                    node: node,
                    weight: Double(column.width.numerator)
                        / Double(column.width.denominator)
                )
            }
            guard let root = rightAssociated(columns, direction: .horizontal) else {
                return nil
            }
            var index=0
            func apply(_ node:SplitTree<Ghostty.SurfaceView>.Node)->SplitTree<Ghostty.SurfaceView>.Node {
                guard case let .split(split)=node else{return node}
                let current=index;index+=1
                let ratio=ratios.indices.contains(current) && ratios[current].isFinite && ratios[current]>0 && ratios[current]<1 ? ratios[current] : split.ratio
                return .split(.init(direction:split.direction,ratio:ratio,left:apply(split.left),right:apply(split.right)))
            }
            return SplitTree(root: apply(root), zoomed: nil)
        }

        private struct WeightedNode {
            let node: SplitTree<Ghostty.SurfaceView>.Node
            let weight: Double
        }

        private func rightAssociated(
            _ values: [WeightedNode],
            direction: SplitTree<Ghostty.SurfaceView>.Direction
        ) -> SplitTree<Ghostty.SurfaceView>.Node? {
            guard let first = values.first else { return nil }
            guard values.count > 1 else { return first.node }
            let remaining = Array(values.dropFirst())
            guard let right = rightAssociated(remaining, direction: direction) else {
                return first.node
            }
            let total = values.reduce(0) { $0 + $1.weight }
            return .split(.init(
                direction: direction,
                ratio: first.weight / total,
                left: first.node,
                right: right
            ))
        }

        private func reconcileSurfaceGeometry() {
            for controller in tabGroupCoordinator.allControllers {
                controller.terminalViewContainer?
                    .reconcilePolarStationTerminalGeometry()
            }
            for surface in surfaceCoordinator.allActiveSurfaces {
                surface.polarStationRefreshSurfaceLayouts()
            }
        }
    }

    private enum NativeWorkspaceRelayCommand: Equatable {
        case getCatalog
        case getWorkspace
        case getSessionTabs(Int)
        case selectWorkspace(String)
        case selectTab(String)
        case setDisplayMode(String, PolarStationNativeDisplayMode)
        case selectFocusPane(String, String)
        case open
        case repair
        case focusPrevious
        case focusNext
        case focusSidebarSlot(Int)

        var isRead: Bool {
            if case .getSessionTabs = self { return true }
            return self == .getCatalog || self == .getWorkspace
        }

        var isLifecycle: Bool {
            self == .open || self == .repair
        }
    }

    private struct NativeWorkspaceRelayRequest {
        let requestID: String
        let scope: PolarTmuxJSONValue
        let scopeWorkspaceID: String?
        let expectedCatalogRevision: UInt64?
        let expectedWorkspaceRevision: UInt64?
        let command: NativeWorkspaceRelayCommand

        init(_ value: PolarTmuxJSONValue) throws {
            guard case let .object(request) = value,
                  request["protocol_version"]?.uint64Value == 1,
                  request["api"]?.stringValue == "workspace_v1",
                  let requestID = request["request_id"]?.stringValue,
                  !requestID.isEmpty,
                  let scope = request["scope"],
                  case let .object(commandObject) = request["command"],
                  let type = commandObject["type"]?.stringValue
            else { throw NativeWorkspaceRelayError.invalidRequest }
            self.requestID = requestID
            self.scope = scope
            guard case let .object(scopeObject) = scope,
                  let scopeType = scopeObject["type"]?.stringValue
            else { throw NativeWorkspaceRelayError.invalidRequest }
            switch scopeType {
            case "catalog":
                scopeWorkspaceID = nil
            case "workspace":
                guard let workspaceID = scopeObject["workspace_id"]?.stringValue,
                      !workspaceID.isEmpty
                else { throw NativeWorkspaceRelayError.invalidRequest }
                scopeWorkspaceID = workspaceID
            default:
                throw NativeWorkspaceRelayError.invalidRequest
            }
            expectedCatalogRevision = request["expected_catalog_revision"]?
                .optionalUInt64Value
            expectedWorkspaceRevision = request["expected_workspace_revision"]?
                .optionalUInt64Value
            switch type {
            case "get_catalog": command = .getCatalog
            case "get_workspace": command = .getWorkspace
            case "get_session_tabs":
                guard let raw = commandObject["offset"]?.uint64Value, let offset = UInt32(exactly: raw)
                else { throw NativeWorkspaceRelayError.invalidRequest }
                command = .getSessionTabs(Int(offset))
            case "select_workspace":
                guard let id = commandObject["workspace_id"]?.stringValue
                else { throw NativeWorkspaceRelayError.invalidRequest }
                command = .selectWorkspace(id)
            case "select_tab":
                guard let id = commandObject["tab_id"]?.stringValue
                else { throw NativeWorkspaceRelayError.invalidRequest }
                command = .selectTab(id)
            case "set_display_mode":
                guard let id = commandObject["tab_id"]?.stringValue,
                      let rawMode = commandObject["display_mode"]?.stringValue,
                      let mode = PolarStationNativeDisplayMode(rawValue: rawMode)
                else { throw NativeWorkspaceRelayError.invalidRequest }
                command = .setDisplayMode(id, mode)
            case "select_focus_pane":
                guard let tabID = commandObject["tab_id"]?.stringValue,
                      let paneID = commandObject["pane_id"]?.stringValue
                else { throw NativeWorkspaceRelayError.invalidRequest }
                command = .selectFocusPane(tabID, paneID)
            case "open": command = .open
            case "repair": command = .repair
            case "focus_previous": command = .focusPrevious
            case "focus_next": command = .focusNext
            case "focus_sidebar_slot":
                guard let slot = commandObject["slot"]?.uint64Value,
                      (1 ... 8).contains(slot)
                else { throw NativeWorkspaceRelayError.invalidRequest }
                command = .focusSidebarSlot(Int(slot))
            default:
                throw NativeWorkspaceRelayError.commandNotAllowed
            }
        }

        func accepts(
            catalogRevision: UInt64,
            workspaceRevision: UInt64
        ) -> Bool {
            if let expectedCatalogRevision,
               expectedCatalogRevision != catalogRevision
            {
                return false
            }
            if let expectedWorkspaceRevision,
               expectedWorkspaceRevision != workspaceRevision
            {
                return false
            }
            return true
        }

        func successResponse(
            projection: PolarTmuxJSONValue,
            revision: UInt64
        ) -> PolarTmuxJSONValue {
            let result: PolarTmuxJSONValue
            if case .getSessionTabs = command {
                result = .object([
                    "type": .string("session_tabs"),
                    "projection": projection,
                ])
            } else if command.isRead {
                result = .object([
                    "type": .string("companion_catalog"),
                    "projection": projection,
                ])
            } else if command.isLifecycle {
                result = .object([
                    "type": .string("companion_operation_completed"),
                    "operation_id": .string(requestID),
                    "projection": projection,
                    "warnings": .array([]),
                ])
            } else {
                result = .object([
                    "type": .string("companion_transition"),
                    "projection": projection,
                    "impact": .string("none"),
                    "automatic_apply_candidate": .bool(false),
                ])
            }
            return response(revision: revision, result: result)
        }

        func errorResponse(
            code: String,
            message: String,
            retryable: Bool,
            revision: UInt64
        ) -> PolarTmuxJSONValue {
            response(
                revision: revision,
                result: .object([
                    "type": .string("error"),
                    "error": .object([
                        "code": .string(code),
                        "message": .string(message),
                        "retryable": .bool(retryable),
                    ]),
                ])
            )
        }

        private func response(
            revision: UInt64,
            result: PolarTmuxJSONValue
        ) -> PolarTmuxJSONValue {
            .object([
                "protocol_version": .number(1),
                "api": .string("workspace_v1"),
                "request_id": .string(requestID),
                "scope": scope,
                "revision": .number(Double(revision)),
                "result": result,
            ])
        }

        static func invalidEnvelopeResponse(
            _ value: PolarTmuxJSONValue
        ) -> PolarTmuxJSONValue {
            let fields = value.objectValue ?? [:]
            let requestID = fields["request_id"]?.stringValue
                ?? "invalid-workspace-relay"
            let scope = fields["scope"]
                ?? .object(["type": .string("catalog")])
            return .object([
                "protocol_version": .number(1),
                "api": .string("workspace_v1"),
                "request_id": .string(requestID),
                "scope": scope,
                "revision": .number(0),
                "result": .object([
                    "type": .string("error"),
                    "error": .object([
                        "code": .string("workspace_relay_invalid"),
                        "message": .string("The relayed Workspace request is invalid"),
                        "retryable": .bool(false),
                    ]),
                ]),
            ])
        }
    }

    private enum NativeWorkspaceRelayError: Error {
        case invalidRequest
        case commandNotAllowed
        case workspaceNotFound
        case tabNotFound
        case paneNotFound

        var code: String {
            switch self {
            case .invalidRequest: "workspace_relay_invalid"
            case .commandNotAllowed: "command_not_allowed"
            case .workspaceNotFound: "workspace_not_found"
            case .tabNotFound: "tab_not_found"
            case .paneNotFound: "pane_not_found"
            }
        }

        var message: String {
            switch self {
            case .invalidRequest: "The relayed Workspace request is invalid"
            case .commandNotAllowed: "The Workspace command is not allowed for Companion"
            case .workspaceNotFound: "The native Workspace does not exist"
            case .tabNotFound: "The native Tab does not exist"
            case .paneNotFound: "The native Pane does not exist"
            }
        }
    }

    private extension PolarTmuxJSONValue {
        var objectValue: [String: PolarTmuxJSONValue]? {
            guard case let .object(value) = self else { return nil }
            return value
        }

        var stringValue: String? {
            guard case let .string(value) = self else { return nil }
            return value
        }

        var uint64Value: UInt64? {
            guard case let .number(value) = self, value.isFinite,
                  value.rounded(.towardZero) == value,
                  value >= 0
            else { return nil }
            return UInt64(exactly: value)
        }

        var optionalUInt64Value: UInt64? {
            if case .null = self { return nil }
            return uint64Value
        }
    }

    enum PolarStationNativeExecutorError: LocalizedError {
        case workspaceUnavailable
        case workspaceChanged
        case contentBindingRejected
        case contentRetirementRejected
        case presentationRestoreFailed
        case physicalRepairPending

        var errorDescription: String? {
            switch self {
            case .workspaceUnavailable:
                "Polar Station has not loaded the Workspace."
            case .workspaceChanged:
                "The Workspace changed while saving. Review its current state and retry."
            case .contentBindingRejected:
                "Polar Station could not switch Pane content."
            case .contentRetirementRejected:
                "Polar Station could not retire Pane content."
            case .presentationRestoreFailed:
                "Polar Station could not restore the complete saved Layout."
            case .physicalRepairPending:
                "Layout saved; terminal view is waiting for repair."
            }
        }
    }
#endif
