#if POLAR_STATION
import AppKit
import ObjectiveC
import OSLog
import PolarTmuxHostClient

/// Owns every managed Ghostty Tab controller and the AppKit presentation state
/// that must stay coherent across selection and native-fullscreen transitions.
@MainActor
final class PolarStationNativeTabGroupCoordinator: NSObject {
    private var focusButtons: [String: NSButton] = [:]
    private let toggleTabFocus: @MainActor (String) -> Void

    private struct FullscreenEntryWatchdog: Equatable, Sendable {
        let windowToken: String
        let generation: UInt64
        let ticket: UInt64
    }

    private struct StartupPresentationSettle: Equatable, Sendable {
        let windowToken: String
        let readyUptime: TimeInterval
    }

    private weak var initialController: TerminalController?
    private var controllers: [String: TerminalController] = [:]
    private var expectedTabIDs: [String] = []
    private var catalogTabIDs: [String] = []
    private var foldedTabIDs: Set<String> = []
    private var showsFoldedTabs = false
    private var selectedForDisplay: String?
    var openTabList: (@MainActor (NSButton) -> Void)?
    private let foldedStrip = NativeFoldedStrip()
    private var tabChromeReconcileScheduled = false
    private var foldDragTabID: String?
    private final class FoldInsertionMarker: NSView {
        override func hitTest(_ point: NSPoint) -> NSView? { nil }
    }
    private lazy var foldInsertionMarker: NSView = {
        let marker = FoldInsertionMarker()
        marker.wantsLayer = true
        marker.layer?.backgroundColor = NSColor.controlAccentColor.cgColor
        marker.layer?.cornerRadius = 1
        marker.setAccessibilityElement(false)
        return marker
    }()
    private static let tabFocusWidth: CGFloat = 24
    private static let tabAccessoryHeight: CGFloat = 22
    var tabGroupAction: (@MainActor (NativeTabGroupOperation, String?, NativeTabGroupPlacement?) -> Void)?
    private var nativeOrderPending = false
    private var nativeOrderTicket: UInt64 = 0
    private var tabOrderObservation: NSKeyValueObservation?
    private weak var observedTabGroup: NSWindowTabGroup?
    private var nativeTransferID: UUID?
    var terminalFocusSettled: (@MainActor (String, Ghostty.SurfaceView) -> Void)?
    var nativeTransferRecoveryFailed: (@MainActor (NSWindow) -> Void)?
    var nativeOrderChanged: (@MainActor ([String], UInt64) -> Void)?

    func tabID(for controller: TerminalController) -> String? {
        controllers.first { $0.value === controller }?.key
    }

    func nativeTabOrder() -> [String]? {
        guard !isMutatingNativeTabs,
              let group = expectedTabIDs.compactMap({ controllers[$0]?.window?.tabGroup }).first else { return nil }
        let order = group.windows.compactMap { window in
            controllers.first(where: { $0.value.window === window })?.key
        }
        guard order.count == group.windows.count,
              order.count == expectedTabIDs.count,
              Set(order) == Set(expectedTabIDs) else { return nil }
        return order
    }

    func nativeTabOrderChanged() {
        guard foldDragTabID == nil, nativeTransferID == nil, let order = nativeTabOrder(), order != expectedTabIDs,
              displayedTabOrder() == order else { return }
        persistVisibleOrder(order)
    }

    private func persistVisibleOrder(_ order: [String]) {
        guard let nativeOrderChanged else { return }
        let ordinaryCount = order.filter { !foldedTabIDs.contains($0) }.count
        // A native reorder must keep the two sets of visible members contiguous.
        // Cross-group drops are handled by the drag destination on the same strip.
        guard order.prefix(ordinaryCount).allSatisfy({ !foldedTabIDs.contains($0) }) else {
            tabTreeMutationDepth += 1
            reorderTabs(expectedTabIDs.compactMap { controllers[$0] })
            tabTreeMutationDepth -= 1
            return
        }
        var ordinary = order.prefix(ordinaryCount).makeIterator()
        let visibleIDs = Set(order)
        var folded = order.dropFirst(ordinaryCount).makeIterator()
        let savedOrder = catalogTabIDs.map { id in
            guard visibleIDs.contains(id) else { return id }
            return foldedTabIDs.contains(id) ? (folded.next() ?? id) : (ordinary.next() ?? id)
        }
        // A projection must not erase a native reorder while its write is pending.
        catalogTabIDs = savedOrder
        expectedTabIDs = order
        let numbers = displayNumbers()
        for id in savedOrder {
            if let controller = controllers[id], let title = controller.titleOverride {
                updateTabBadge(numbers[id], title: title, controller: controller, folded: foldedTabIDs.contains(id))
            }
        }
        installFoldedButton()
        nativeOrderPending = true
        nativeOrderTicket &+= 1
        nativeOrderChanged(savedOrder, nativeOrderTicket)
    }

    func rejectNativeTabOrder(ticket: UInt64) -> Bool {
        guard ticket == nativeOrderTicket else { return false }
        nativeOrderPending = false
        return true
    }

    func acknowledgeNativeTabOrder(ticket: UInt64) {
        // An older completed drag cannot acknowledge a newer user intention.
        if ticket == nativeOrderTicket { nativeOrderPending = false }
    }

    private func observeTabOrder() {
        guard let group = expectedTabIDs.compactMap({ controllers[$0]?.window?.tabGroup }).first,
              observedTabGroup !== group else { return }
        tabOrderObservation = nil
        observedTabGroup = group
        tabOrderObservation = group.observe(\.windows, options: [.new]) { [weak self] group, _ in
            // Also reconcile unexpected group changes made outside pointer tracking.
            MainActor.assumeIsolated {
                guard let self, !self.isMutatingNativeTabs else { return }
                DispatchQueue.main.async { [weak self, weak group] in
                    guard let self, let group, !self.isMutatingNativeTabs,
                          self.foldDragTabID == nil, self.observedTabGroup === group else { return }
                    self.handleNativeTabGroupChange(from: group)
                }
            }
            // AppKit delivers its tab-group KVO on the main UI thread.
            MainActor.assumeIsolated {
                self?.nativeTabOrderChanged()
            }
        }
    }

    private func handleNativeTabGroupChange(from sourceGroup: NSWindowTabGroup) {
        guard nativeTransferID == nil else { return }
        // AppKit can replace the group object during an ordinary reorder.
        if nativeTabOrder() != nil {
            observeTabOrder()
            nativeTabOrderChanged()
            return
        }
        let sourceControllers = expectedTabIDs.compactMap { controllers[$0] }
        guard sourceControllers.contains(where: { controller in
            guard let window = controller.window else { return false }
            return !sourceGroup.windows.contains(window)
        }), let anchor = sourceGroup.windows.first(where: { window in
            sourceControllers.contains { $0.window === window }
        }) else { return }
        let selected = selectionIngressState.effectiveSelectedTabID.flatMap { controllers[$0]?.window } ?? anchor
        let responder = selected.firstResponder
        let fullscreen = anchor.styleMask.contains(.fullScreen)
        let id = UUID()
        nativeTransferID = id
        Task { @MainActor [weak self] in
            guard let self else { return }
            let restored = await restoreNativeTransfer(id, anchor: anchor, selected: selected,
                                                       responder: responder, fullscreen: fullscreen)
            guard nativeTransferID == id else { return }
            nativeTransferID = nil
            if restored == nil { nativeTransferRecoveryFailed?(anchor) }
        }
    }

    private func restoreNativeTransfer(
        _ id: UUID, anchor: NSWindow, selected: NSWindow, responder: NSResponder?, fullscreen: Bool
    ) async -> NSWindow? {
        var repairAttempts = 0
        var requestedKey = false
        var observedReady = false
        for _ in 0..<Self.maxPresentationReconcileAttempts {
            guard nativeTransferID == id, !Task.isCancelled else { return nil }
            let desired = expectedTabIDs.compactMap { controllers[$0] }
            let order = desired.compactMap(\.window)
            guard order.contains(anchor), order.contains(selected) else { return nil }
            if let group = anchor.tabGroup, group.windows == order {
                if group.selectedWindow !== selected {
                    group.selectedWindow = selected
                }
                if NSApp.isActive, !requestedKey {
                    requestedKey = true
                    if !selected.isKeyWindow || !selected.isOnActiveSpace {
                        selected.makeKeyAndOrderFront(nil)
                    }
                }
                let ready = NSApp.isActive && selected.isVisible && selected.isOnActiveSpace
                    && selected.isKeyWindow && group.selectedWindow === selected
                    && selected.styleMask.contains(.fullScreen) == fullscreen
                if ready && observedReady {
                    observeTabOrder()
                    if let view = responder as? NSView, view.window === selected {
                        selected.makeFirstResponder(view)
                    }
                    presentationLogger.notice("Native Tab transfer: restored source window=\(selected.windowNumber)")
                    return selected
                }
                observedReady = ready
            } else {
                observedReady = false
                requestedKey = false
                if repairAttempts < 2 {
                    repairAttempts += 1
                    tabTreeMutationDepth += 1
                    reorderTabs(desired, anchoredAt: anchor)
                    tabTreeMutationDepth -= 1
                }
            }
            try? await Task.sleep(for: .seconds(Self.presentationReconcileRetryDelay))
        }
        // Keep the surviving source available even if AppKit declined to regroup.
        if NSApp.isActive, controllers.values.contains(where: { $0.window === anchor }) {
            anchor.makeKeyAndOrderFront(nil)
        }
        presentationLogger.error("Native Tab transfer: source window did not recover")
        return nil
    }
    private var presentationState = NativeTabGroupPresentationState()
    private var selectionIngressState = NativeTabSelectionIngressState()
    private var tabTreeMutationDepth = 0
    private var creatingNativeTab = false
    var isMutatingNativeTabs: Bool { tabTreeMutationDepth > 0 }
    private var startupFullscreenRequested = false
    private var presentationReconcileScheduled = false
    private var presentationReconcileAttempt = 0
    private var presentationFrame: NSRect?
    private var pendingFocusRequest: NativeTerminalFocusRequest?
    private var activeFullscreenEntryWatchdog: FullscreenEntryWatchdog?
    private var nextFullscreenEntryWatchdogTicket: UInt64 = 0
    private var startupPresentationSettle: StartupPresentationSettle?
    private var lastLoggedPresentationPhase:
        NativeTabGroupPresentationState.Phase?
    private let surfaceForPane: @MainActor (String) -> Ghostty.SurfaceView?
    private let presentationLogger = Logger(
        subsystem: "com.polarealm.polar-station",
        category: "native-presentation"
    )

    private static let maxPresentationReconcileAttempts = 80
    private static let presentationReconcileRetryDelay: TimeInterval = 0.05
    private static let startupPresentationQuietInterval: TimeInterval = 0.75
    private static let fullscreenEntryWatchdogDelay: TimeInterval = 3

    init(
        surfaceForPane: @escaping @MainActor (String) -> Ghostty.SurfaceView?,
        toggleTabFocus: @escaping @MainActor (String) -> Void
    ) {
        self.surfaceForPane = surfaceForPane
        self.toggleTabFocus = toggleTabFocus
        super.init()
        foldedStrip.setAction(target: self, action: #selector(toggleFoldedGroup), list: #selector(showTabList(_:)))
        NotificationCenter.default.addObserver(
            self, selector: #selector(tabAccessoryFrameChanged(_:)),
            name: NSView.frameDidChangeNotification, object: nil
        )
        NotificationCenter.default.addObserver(
            self, selector: #selector(tabAccessoryFrameChanged(_:)),
            name: NSView.boundsDidChangeNotification, object: nil
        )
        NotificationCenter.default.addObserver(
            self, selector: #selector(tabChromeWindowChanged(_:)),
            name: NSWindow.didBecomeMainNotification, object: nil
        )
        NotificationCenter.default.addObserver(
            self, selector: #selector(terminalSurfaceMounted(_:)),
            name: .init("PolarStationTerminalMounted"), object: nil
        )
    }

    deinit { NotificationCenter.default.removeObserver(self) }

    @objc private func tabAccessoryFrameChanged(_ notification: Notification) {
        guard let view = notification.object as? NSView, !isMutatingNativeTabs,
              foldedStrip.observes(view)
                || focusButtons.values.contains(where: { $0 === view }) else { return }
        scheduleTabChromeReconcile()
    }

    @objc private func tabChromeWindowChanged(_ notification: Notification) {
        guard let window = notification.object as? NSWindow,
              controllers.values.contains(where: { $0.window === window }) else { return }
        scheduleTabChromeReconcile()
    }

    private func scheduleTabChromeReconcile() {
        guard !tabChromeReconcileScheduled else { return }
        tabChromeReconcileScheduled = true
        // Reuse Ghostty TerminalController's native tab reorder signal. AppKit
        // can replace the strip on selection and lay it out after the event.
        DispatchQueue.main.async { [weak self] in
            guard let self else { return }
            self.tabChromeReconcileScheduled = false
            self.observeTabOrder()
            self.nativeTabOrderChanged()
            self.installFoldedButton()
        }
    }

    @objc private func terminalSurfaceMounted(_ notification: Notification) {
        guard let request = pendingFocusRequest,
              let surface = notification.object as? Ghostty.SurfaceView,
              surfaceForPane(request.paneID) === surface else { return }
        schedulePresentationReconcile()
    }

    var initialControllerIsAttached: Bool {
        initialController?.window != nil
            || controllers.values.contains { $0.window != nil }
    }

    func selectedManagedTabID() -> String? {
        if nativeTransferID != nil { return selectionIngressState.effectiveSelectedTabID }
        if let key = controllers.first(where: {
            $0.value.window?.isKeyWindow == true
        })?.key { return key }
        let referenceWindow = controllers.values.compactMap(\.window).first(where: \.isVisible)
            ?? initialController?.window
        let selectedWindow = referenceWindow?.tabGroup?.selectedWindow ?? referenceWindow
        return selectedWindow.flatMap { selected in
            controllers.first(where: { $0.value.window === selected })?.key
        }
    }

    private func newManagedTab(from controller: TerminalController) -> TerminalController? {
        creatingNativeTab = true
        defer { creatingNativeTab = false }
        // The coordinator owns selection. The user-facing factory otherwise
        // activates every newly created Tab asynchronously after restoration.
        return TerminalController.newTab(
            controller.ghostty, from: controller.window, activate: false
        )
    }

    func owns(_ controller: TerminalController) -> Bool {
        if creatingNativeTab { return true }
        if controller === initialController || controllers.values.contains(where: { $0 === controller }) { return true }
        guard let group = controller.window?.tabGroup else { return false }
        return initialController?.window?.tabGroup === group
            || controllers.values.contains { $0.window?.tabGroup === group }
    }

    @discardableResult
    func attach(_ controller: TerminalController) -> Bool {
        if initialController == nil {
            initialController = controller
            presentationFrame = controller.window?.frame
        }
        schedulePresentationReconcile()
        return controller === initialController
    }

    func reset() {
        for controller in controllers.values {
            controller.window?.tab.accessoryView = nil
            if let window = controller.window as? TerminalWindow {
                window.stationOwnsTabCaption = false
                window.refreshDefaultTabCaption()
            }
        }
        focusButtons.removeAll()
        initialController = nil
        controllers.removeAll()
        tabOrderObservation = nil
        observedTabGroup = nil
        nativeTransferID = nil
        expectedTabIDs.removeAll()
        catalogTabIDs.removeAll()
        foldedTabIDs.removeAll()
        showsFoldedTabs = false
        foldedStrip.unmount()
        foldDragTabID = nil
        nativeOrderPending = false
        nativeOrderTicket &+= 1
        presentationState = NativeTabGroupPresentationState()
        selectionIngressState = NativeTabSelectionIngressState()
        tabTreeMutationDepth = 0
        startupFullscreenRequested = false
        presentationReconcileScheduled = false
        presentationReconcileAttempt = 0
        presentationFrame = nil
        pendingFocusRequest = nil
        activeFullscreenEntryWatchdog = nil
        startupPresentationSettle = nil
        lastLoggedPresentationPhase = nil
    }

    /// Keep one native container for the chooser while releasing every bound Tab.
    func unbind(prepare: (TerminalController) -> Void) {
        guard let keeper = controllers.values.first(where: { $0.window?.isKeyWindow == true })
            ?? controllers.values.first(where: { $0.window != nil })
            ?? initialController.flatMap({ $0.window != nil ? $0 : nil }) else { return }
        let retired = controllers
        tabTreeMutationDepth += 1
        for controller in retired.values { prepare(controller) }
        if !retired.values.contains(where: { $0 === keeper }) { prepare(keeper) }
        closeRetiredControllers(retired, retained: ["unbound": keeper])
        tabTreeMutationDepth -= 1
        reset()
        _ = attach(keeper)
    }

    @discardableResult
    func reconcileTabs(
        _ tabs: [PolarStationNativeTab],
        revealsFoldedTabs: Bool,
        selectedTabID: String,
        retireAbsent: Bool,
        beforeInstalling: (() -> Void)? = nil,
        install: (
            _ tab: PolarStationNativeTab,
            _ controller: TerminalController,
            _ hasInstalledController: Bool
        ) -> Void
    ) -> [String: TerminalController] {
        let catalogOrder = tabs.map(\.id)
        let folded = Set(tabs.filter { $0.folded == true }.map(\.id))
        if catalogOrder == catalogTabIDs && folded == foldedTabIDs { nativeTabOrderChanged() }
        if nativeOrderPending && (Set(catalogOrder) != Set(catalogTabIDs) || folded != foldedTabIDs) {
            nativeOrderPending = false
            nativeOrderTicket &+= 1
        }
        if !nativeOrderPending { catalogTabIDs = catalogOrder }
        foldedTabIDs = folded
        showsFoldedTabs = revealsFoldedTabs
        selectedForDisplay = selectedTabID
        let numbers = displayNumbers()
        let nextExpectedTabIDs = catalogTabIDs.filter { numbers[$0] != nil }
            .sorted { (numbers[$0] ?? 0) < (numbers[$1] ?? 0) }
        if let effectiveTabID = selectionIngressState
            .reconcileAvailableTabIDs(Set(nextExpectedTabIDs))
        {
            presentationState.requestSelection(tabID: effectiveTabID)
        }
        if expectedTabIDs != nextExpectedTabIDs {
            expectedTabIDs = nextExpectedTabIDs
            presentationReconcileAttempt = 0
        }

        guard let creationController = nextExpectedTabIDs.compactMap({
            controllers[$0]
        }).first(where: { $0.window != nil })
            ?? controllers.values.first(where: { $0.window != nil })
            ?? initialController,
              creationController.window != nil
        else { return [:] }

        tabTreeMutationDepth += 1
        defer { tabTreeMutationDepth -= 1 }
        beforeInstalling?()

        // Switching Workspace replaces its Tab identities, not its native Window.
        // Retain the current backing controller so AppKit cannot retire the whole
        // fullscreen Space while the new Workspace is being installed.
        let replacingWorkspace = retireAbsent && !controllers.isEmpty
            && !tabs.contains(where: { controllers[$0.id] != nil })
        let reusableController = replacingWorkspace
            ? (controllers.values.first(where: { $0.window?.isKeyWindow == true })
                ?? controllers.values.first(where: { $0.window != nil })) : nil
        var nextControllers: [String: TerminalController] = [:]
        for (index, tab) in tabs.enumerated() {
            let controller: TerminalController
            let hasInstalledController: Bool
            if let existing = controllers[tab.id] {
                controller = existing
                hasInstalledController = true
            } else if index == 0, let reusableController {
                controller = reusableController
                hasInstalledController = false
            } else if index == 0,
                      controllers.isEmpty,
                      let initialController,
                      initialController.window != nil {
                controller = initialController
                hasInstalledController = false
            } else if let created = newManagedTab(from: creationController) {
                controller = created
                hasInstalledController = false
            } else {
                continue
            }

            nextControllers[tab.id] = controller
            applyTabMetadata(tab, number: numbers[tab.id], controller: controller)
            install(tab, controller, hasInstalledController)
        }

        let retired = controllers.filter { nextControllers[$0.key] == nil }
        let displayed = Set(nextExpectedTabIDs)
        let parked = nextControllers.filter { !displayed.contains($0.key) }
        let retained = nextControllers.filter { displayed.contains($0.key) }
        handoffSelectionBeforeRetirement(retired.merging(parked) { retired, _ in retired }, retained: retained)
        controllers = nextControllers
        initialController = nextExpectedTabIDs.first.flatMap { nextControllers[$0] }
        focusButtons = focusButtons.filter { nextControllers[$0.key] != nil }
        closeRetiredControllers(retired, retained: nextControllers)

        // An AppKit Tab reserves its slot as long as its window belongs to the
        // group. Park background windows after handing off the selection.
        for controller in parked.values {
            guard let window = controller.window else { continue }
            if let group = window.tabGroup, group.windows.count > 1 {
                guard group.selectedWindow !== window else { continue }
                group.removeWindow(window)
            }
            if window.isVisible && !window.styleMask.contains(.fullScreen) { window.orderOut(nil) }
        }
        reorderTabs(nextExpectedTabIDs.compactMap { nextControllers[$0] })
        installFoldedButton()
        observeTabOrder()
        schedulePresentationReconcile()
        return nextControllers
    }

    func updateTabMetadata(_ tabs: [PolarStationNativeTab]) {
        let numbers = displayNumbers()
        for tab in tabs {
            if let controller = controllers[tab.id] {
                applyTabMetadata(tab, number: numbers[tab.id], controller: controller)
            }
        }
    }

    private func displayNumbers() -> [String: Int] {
        let numbers = nativeTabNumbers(folded: catalogTabIDs.map { foldedTabIDs.contains($0) }, expanded: showsFoldedTabs,
                                       selected: selectedForDisplay.flatMap { catalogTabIDs.firstIndex(of: $0) })
        return Dictionary(uniqueKeysWithValues: zip(catalogTabIDs, numbers).compactMap { id, number in
            number.map { (id, $0) }
        })
    }

    private func applyTabMetadata(_ tab: PolarStationNativeTab, number: Int?, controller: TerminalController) {
        if controller.titleOverride != tab.title { controller.titleOverride = tab.title }
        updateTabBadge(number, title: tab.title, controller: controller, folded: tab.folded == true)
        updateFocusButton(tab, controller: controller)
    }

    private func updateTabBadge(_ number: Int?, title: String, controller: TerminalController, folded: Bool) {
        guard let window = controller.window else { return }
        (window as? TerminalWindow)?.stationOwnsTabCaption = true
        let marker = folded ? " ▣ " : ""
        let prefix = marker + (number.map { " \($0) " } ?? "")
        let suffix = "  " + title
        guard window.tab.attributedTitle?.string != prefix + suffix else { return }
        let text = NSMutableAttributedString(string: prefix, attributes: [
            .font: NSFont.monospacedDigitSystemFont(ofSize: NSFont.smallSystemFontSize, weight: .semibold),
            .foregroundColor: NSColor.labelColor,
            .backgroundColor: (folded ? NSColor.systemGreen : .controlAccentColor).withAlphaComponent(0.20),
        ])
        text.append(NSAttributedString(string: suffix, attributes: [.font: NSFont.systemFont(ofSize: NSFont.systemFontSize)]))
        window.tab.attributedTitle = text
    }

    private func updateFocusButton(_ tab: PolarStationNativeTab, controller: TerminalController) {
        guard let window = controller.window else { return }
        let button: NSButton
        if let existing = focusButtons[tab.id] {
            button = existing
        } else {
            button = NSButton(title: "", target: self, action: #selector(focusClicked(_:)))
            button.postsFrameChangedNotifications = true
            button.identifier = NSUserInterfaceItemIdentifier(tab.id)
            button.setButtonType(.pushOnPushOff)
            button.bezelStyle = .accessoryBarAction
            button.imagePosition = .imageOnly
            button.translatesAutoresizingMaskIntoConstraints = false
            NSLayoutConstraint.activate([
                button.widthAnchor.constraint(equalToConstant: Self.tabFocusWidth),
                button.heightAnchor.constraint(equalToConstant: Self.tabAccessoryHeight)
            ])
            focusButtons[tab.id] = button
        }
        let focused = tab.mode == .focus
        let desiredState: NSControl.StateValue = focused ? .on : .off
        if button.image == nil || button.state != desiredState {
            button.state = desiredState
            button.image = NSImage(
                systemSymbolName: focused ? "rectangle.inset.filled" : "square.grid.2x2",
                accessibilityDescription: "Focus"
            )
        }
        let modeHint = focused ? "Focus on — switch to Monitor" : "Focus off — switch to Focus"
        button.toolTip = modeHint
        let label = "Focus for \(tab.title)"
        if button.accessibilityLabel() != label { button.setAccessibilityLabel(label) }
        if window.tab.accessoryView !== button { window.tab.accessoryView = button }
    }

    private func installFoldedButton() {
        guard catalogTabIDs.count > 1 else {
            foldedStrip.unmount()
            return
        }
        if expectedTabIDs.count == 1,
           let window = expectedTabIDs.first.flatMap({ controllers[$0]?.window }),
           window.tabGroup?.isTabBarVisible != true {
            window.toggleTabBar(nil)
        }
        guard let bar = currentNativeTabBar() else {
            foldedStrip.unmount()
            return
        }
        NativeFoldedTabDrag.observe(bar) { [weak self] tab, gesture in
            self?.trackFoldedTabDrag(from: tab, gesture: gesture)
        }
        let expanded = showsFoldedTabs && !foldedTabIDs.isEmpty
        let boundaryIndex = expectedTabIDs.prefix { !foldedTabIDs.contains($0) }.count
        let nativeButton: (String) -> NSView? = { id in
            self.focusButtons[id].flatMap(self.nativeTabButton(for:))
        }
        var boundary: NativeFoldedStrip.Boundary?
        if boundaryIndex > 0, boundaryIndex < expectedTabIDs.count,
           let left = nativeButton(expectedTabIDs[boundaryIndex - 1]),
           let right = nativeButton(expectedTabIDs[boundaryIndex]) {
            boundary = .init(index: boundaryIndex, left: left, right: right)
        }
        let foldedButtons = expectedTabIDs.filter(foldedTabIDs.contains).compactMap(nativeButton)
        foldedStrip.update(bar: bar, count: foldedTabIDs.count, expanded: expanded,
                           boundary: boundary, foldedButtons: foldedButtons)
    }

    private func currentNativeTabBar() -> NSView? {
        // In fullscreen the visible strip can live in AppKit's toolbar
        // window. Find it from a mounted native Focus accessory first.
        for id in expectedTabIDs {
            guard let accessory = focusButtons[id],
                  let button = nativeTabButton(for: accessory),
                  let bar = button.firstSuperview(withClassName: "NSTabBar"),
                  screenFrame(bar) != nil else { continue }
            return bar
        }
        return expectedTabIDs.compactMap { controllers[$0]?.window?.tabBarView }
            .first { screenFrame($0) != nil }
    }

    private func displayedTabOrder() -> [String]? {
        guard let bar = currentNativeTabBar() else { return nil }
        let positions = expectedTabIDs.compactMap { id -> (id: String, x: CGFloat)? in
            guard let accessory = focusButtons[id], let button = nativeTabButton(for: accessory),
                  button.isDescendant(of: bar), !button.isHidden, button.bounds.width > 0 else { return nil }
            return (id, button.convert(button.bounds, to: bar).midX)
        }
        guard positions.count == expectedTabIDs.count,
              Set(positions.map(\.x)).count == positions.count else { return nil }
        return positions.sorted { $0.x < $1.x }.map(\.id)
    }

    private func nativeTabButton(for accessory: NSView) -> NSView? {
        // Reuse the same native tab button identified by Ghostty's tabBarView
        // helper. Starting at its accessory works in the separate fullscreen
        // toolbar window as well as the standard window titlebar.
        var ancestor = accessory.superview
        while let view = ancestor {
            if NSStringFromClass(type(of: view)) == "NSTabButton" { return view }
            ancestor = view.superview
        }
        return nil
    }

    @objc private func showTabList(_ sender: NSButton) {
        openTabList?(sender)
    }

    @objc private func toggleFoldedGroup() {
        guard !foldedTabIDs.isEmpty else { return }
        tabGroupAction?(.toggle, nil, nil)
    }

    private func screenFrame(_ view: NSView) -> CGRect? {
        guard let window = view.window, window.isVisible, !view.isHiddenOrHasHiddenAncestor else { return nil }
        return window.convertToScreen(view.convert(view.bounds, to: nil))
    }

    private struct TabSlot {
        let id: String
        let frame: NSRect
    }

    private func tabSlots(in bar: NSView) -> [TabSlot] {
        guard let strip = screenFrame(bar) else { return [] }
        return expectedTabIDs.compactMap { id in
            guard let accessory = focusButtons[id],
                  let tab = nativeTabButton(for: accessory), tab.isDescendant(of: bar),
                  let frame = screenFrame(tab), frame.width > 0 else { return nil }
            let visible = frame.intersection(strip)
            return visible.isEmpty ? nil : TabSlot(id: id, frame: visible)
        }
    }

    private func tabDrop(at point: NSPoint, in slots: [TabSlot])
        -> (placement: NativeTabGroupPlacement, marker: NSRect)? {
        guard let slot = slots.first(where: { $0.frame.insetBy(dx: -1, dy: 0).contains(point) })
        else { return nil }
        let after = point.x >= slot.frame.midX
        let x = after ? slot.frame.maxX - 2 : slot.frame.minX
        return (.init(neighbor: slot.id, after: after),
                NSRect(x: x, y: slot.frame.minY + 5, width: 2, height: max(0, slot.frame.height - 10)))
    }

    private func finishFoldDrag() {
        foldDragTabID = nil
        foldedStrip.highlight(false)
        foldInsertionMarker.removeFromSuperview()
    }

    private func trackFoldedTabDrag(from view: NSView, gesture: NativeFoldedTabDrag.Gesture) {
        let bar = gesture.bar
        guard foldDragTabID == nil, nativeTransferID == nil, catalogTabIDs.count > 1,
              let tabID = expectedTabIDs.first(where: {
                  focusButtons[$0].flatMap(nativeTabButton(for:)) === view
              }), let group = controllers[tabID]?.window?.tabGroup,
              nativeTabOrder() == expectedTabIDs else { return }

        let selected = group.selectedWindow
        let order = expectedTabIDs
        let membership = foldedTabIDs
        let folded = membership.contains(tabID)
        let slots = tabSlots(in: bar).filter { folded || !membership.contains($0.id) }
        let canFold = !folded && catalogTabIDs.count - membership.count > 1
        foldDragTabID = tabID
        // Snapshot both kinds of hit region together. A high-rate mouse may
        // deliver hundreds of points over one edge before it actually changes.
        let foldTarget = foldedStrip.screenBounds
        var highlighted = false
        var previousMarker: NSRect?
        let end = gesture.follow { [self] point in
            let overFold = point.map { foldTarget.contains($0) } ?? false
            let highlight = canFold && overFold
            if highlight != highlighted {
                highlighted = highlight
                foldedStrip.highlight(highlight)
            }
            let marker: NSRect? = point.flatMap { location in
                guard !overFold, let drop = tabDrop(at: location, in: slots),
                      drop.placement.neighbor != tabID else { return nil }
                return drop.marker
            }
            guard marker != previousMarker else { return }
            previousMarker = marker
            guard let marker, let host = bar.superview, let window = host.window else {
                foldInsertionMarker.removeFromSuperview()
                return
            }
            if foldInsertionMarker.superview !== host {
                host.addSubview(foldInsertionMarker, positioned: .above, relativeTo: bar)
            }
            foldInsertionMarker.frame = host.convert(window.convertFromScreen(marker), from: nil)
        }
        finishFoldDrag()
        guard let end, expectedTabIDs == order, foldedTabIDs == membership,
              currentNativeTabBar() === bar, controllers[tabID]?.window?.tabGroup === group,
              group.selectedWindow === selected, nativeTabOrder() == order else { return }
        if canFold && foldedStrip.contains(screenPoint: end) {
            tabGroupAction?(.fold, tabID, nil)
            return
        }
        guard canFold || !foldedStrip.contains(screenPoint: end),
              let placement = tabDrop(at: end, in: slots)?.placement,
              placement.neighbor != tabID else { return }
        if folded && !membership.contains(placement.neighbor) {
            tabGroupAction?(.restore, tabID, placement)
            return
        }

        var reordered = order.filter { $0 != tabID }
        guard let index = reordered.firstIndex(of: placement.neighbor) else { return }
        reordered.insert(tabID, at: index + (placement.after ? 1 : 0))
        guard reordered != order else { return }
        tabTreeMutationDepth += 1
        reorderTabs(reordered.compactMap { controllers[$0] }, anchoredAt: selected)
        tabTreeMutationDepth -= 1
        guard nativeTabOrder() == reordered else {
            tabTreeMutationDepth += 1
            reorderTabs(order.compactMap { controllers[$0] }, anchoredAt: selected)
            tabTreeMutationDepth -= 1
            return
        }
        persistVisibleOrder(reordered)
    }

    @objc private func focusClicked(_ sender: NSButton) {
        guard let tabID = sender.identifier?.rawValue,
              controllers[tabID] != nil else { return }
        // Rendering follows the committed native mode, not NSButton's eager toggle.
        sender.state = sender.state == .on ? .off : .on
        toggleTabFocus(tabID)
    }

    func requestSelection(
        tabID: String,
        paneID: String?,
        focusIfActive: Bool,
        preservePendingFocus: Bool = false
    ) {
        guard let effectiveTabID = selectionIngressState
            .requestProjectedSelection(tabID: tabID)
        else { return }
        presentationState.requestSelection(
            tabID: effectiveTabID,
            presentation: focusIfActive ? .activeUser : .passive
        )
        if focusIfActive, effectiveTabID == tabID, let paneID {
            StationOperationTrace.record(3, identity: paneID)
            pendingFocusRequest = NativeTerminalFocusRequest(
                tabID: tabID,
                paneID: paneID
            )
        } else if !preservePendingFocus,
                  pendingFocusRequest?.tabID != effectiveTabID {
            pendingFocusRequest = nil
        }
        schedulePresentationReconcile()
    }

    var pendingNativeTabID: String? { selectionIngressState.pendingNativeSelection?.tabID }

    /// Converts a real AppKit Tab choice into one ordered native intent before
    /// attach-time presentation reconciliation can classify it as drift.
    func observeNativeTabSelection(
        _ controller: TerminalController
    ) -> NativeTabSelectionIngressState.Intent? {
        guard tabTreeMutationDepth == 0, foldDragTabID == nil, nativeTransferID == nil,
              expectedTabIDs.count <= 1 || nativeTabOrder() != nil,
              let window = controller.window,
              window.isKeyWindow,
              let tabID = controllers.first(where: {
                  $0.value === controller
              })?.key
        else { return nil }
        let selectedWindow = window.tabGroup?.selectedWindow ?? window
        guard selectedWindow === window,
              let intent = selectionIngressState.observeNativeSelection(
                  tabID: tabID
              )
        else { return nil }

        pendingFocusRequest = nil
        presentationState.requestSelection(tabID: intent.tabID)
        schedulePresentationReconcile()
        return intent
    }

    /// Resolves only the matching newest native intent. An older Host reply
    /// cannot clear or overwrite a later native Tab choice.
    func completeNativeTabSelection(
        _ intent: NativeTabSelectionIngressState.Intent
    ) {
        guard let effectiveTabID = selectionIngressState
            .completeNativeSelection(intent)
        else { return }
        presentationState.requestSelection(tabID: effectiveTabID)
        schedulePresentationReconcile()
    }

    func requestStartupFullscreen() {
        guard !startupFullscreenRequested else { return }
        startupFullscreenRequested = true
        presentationReconcileAttempt = 0
        presentationLogger.notice("startup fullscreen requested")
        schedulePresentationReconcile()
    }

    func windowDidEnterFullScreen(_ window: NSWindow) {
        let windowToken = token(for: window)
        let accepted = fullscreenCompletionIsCurrent(windowToken: windowToken)
        presentationLogger.notice(
            "didEnterFullScreen accepted=\(accepted, privacy: .public)"
        )
        let commands = presentationState.didEnterFullscreen(
            windowToken: windowToken
        )
        if accepted {
            activeFullscreenEntryWatchdog = nil
        }
        execute(commands)
        schedulePresentationReconcile()
    }

    func windowDidFailToEnterFullScreen(_ window: NSWindow) {
        let windowToken = token(for: window)
        let accepted = fullscreenCompletionIsCurrent(windowToken: windowToken)
        presentationLogger.error(
            "didFailToEnterFullScreen accepted=\(accepted, privacy: .public)"
        )
        let commands = presentationState.didFailToEnterFullscreen(
            windowToken: windowToken
        )
        if accepted {
            activeFullscreenEntryWatchdog = nil
        }
        execute(commands)
        if accepted {
            NSLog(
                "Polar Station: native fullscreen transition failed; staying windowed"
            )
        }
        schedulePresentationReconcile()
    }

    func windowDidExitFullScreen(_ window: NSWindow) {
        presentationLogger.notice("didExitFullScreen")
        presentationState.didExitFullscreen(windowToken: token(for: window))
        presentationFrame = window.frame
        schedulePresentationReconcile()
    }

    func controller(for tabID: String) -> TerminalController? {
        controllers[tabID]
    }

    var allControllers: [TerminalController] {
        Array(controllers.values)
    }

    private func schedulePresentationReconcile(
        after delay: TimeInterval = 0
    ) {
        guard !presentationReconcileScheduled else { return }
        presentationReconcileScheduled = true
        if delay == 0 {
            DispatchQueue.main.async { [weak self] in
                self?.runScheduledPresentationReconcile()
            }
        } else {
            DispatchQueue.main.asyncAfter(
                deadline: .now() + delay
            ) { [weak self] in
                self?.runScheduledPresentationReconcile()
            }
        }
    }

    private func runScheduledPresentationReconcile() {
        presentationReconcileScheduled = false
        reconcilePresentation()
        installFoldedButton()
    }

    private func reconcilePresentation() {
        guard nativeTransferID == nil else { return }
        guard let observation = presentationObservation() else {
            scheduleNextStartupObservationIfNeeded()
            return
        }
        let commands = presentationState.reconcile(
            observation,
            startupFullscreenRequested: startupFullscreenRequested
        )
        logPresentationPhaseIfChanged()
        execute(commands)
        logPresentationPhaseIfChanged()
        if let currentObservation = presentationObservation() {
            applyPendingFocusIfReady(observation: currentObservation)
        }
        if pendingFocusRequest != nil, !commands.isEmpty {
            schedulePresentationReconcile()
        }

        if commands.contains(where: { command in
            if case .enterFullscreen = command { return true }
            return false
        }) {
            return
        }
        switch presentationState.phase {
        case .enteringFullscreen, .readyFullscreen,
                .readyWindowedAfterUserExit, .windowedFallback:
            return
        default:
            if !commands.isEmpty || startupFullscreenRequested {
                scheduleNextStartupObservationIfNeeded()
            }
        }
    }

    private func scheduleNextStartupObservationIfNeeded() {
        guard startupFullscreenRequested else { return }
        presentationReconcileAttempt += 1
        guard presentationReconcileAttempt <
                Self.maxPresentationReconcileAttempts
        else {
            presentationState.timedOut()
            logPresentationPhaseIfChanged()
            presentationLogger.error(
                "startup presentation observation timed out"
            )
            NSLog(
                "Polar Station: Tab group did not stabilize before fullscreen"
            )
            return
        }
        schedulePresentationReconcile(
            after: Self.presentationReconcileRetryDelay
        )
    }

    private func presentationObservation()
        -> NativeTabGroupPresentationObservation? {
        guard !expectedTabIDs.isEmpty else { return nil }
        let windowTokensByTabID = Dictionary(
            uniqueKeysWithValues: expectedTabIDs.compactMap { tabID in
                controllers[tabID]?.window.map { (tabID, token(for: $0)) }
            }
        )
        guard windowTokensByTabID.count == expectedTabIDs.count else {
            return nil
        }
        let expectedWindows = expectedTabIDs.compactMap {
            controllers[$0]?.window
        }
        guard expectedWindows.count == expectedTabIDs.count,
              let firstWindow = expectedWindows.first
        else { return nil }

        let group = firstWindow.tabGroup
        let groupWindows = group?.windows ?? [firstWindow]
        let groupWindowTokens = groupWindows.map(token(for:))
        let groupTokensByWindowToken = Dictionary(
            uniqueKeysWithValues: expectedWindows.map { window in
                let owner = window.tabGroup.map {
                    token(for: $0)
                } ?? "single-\(token(for: window))"
                return (token(for: window), owner)
            }
        )
        let selectedWindow = group?.selectedWindow ?? firstWindow
        let referenceWindowToken: String
        if let initialWindow = initialController?.window,
           expectedWindows.contains(where: { $0 === initialWindow }) {
            referenceWindowToken = token(for: initialWindow)
        } else {
            referenceWindowToken = token(for: selectedWindow)
        }
        let frames = Dictionary(
            uniqueKeysWithValues: expectedWindows.map { window in
                (token(for: window), nativeFrame(window.frame))
            }
        )
        let fullscreenWindowTokens = Set(expectedWindows.compactMap { window in
            window.styleMask.contains(.fullScreen) ? token(for: window) : nil
        })
        let settledPresentationWindowToken =
            startupPresentationSettle.flatMap { settle in
                ProcessInfo.processInfo.systemUptime >= settle.readyUptime
                    ? settle.windowToken : nil
            }

        return NativeTabGroupPresentationObservation(
            expectedTabIDs: expectedTabIDs,
            windowTokensByTabID: windowTokensByTabID,
            groupTokensByWindowToken: groupTokensByWindowToken,
            groupWindowTokens: groupWindowTokens,
            selectedWindowToken: token(for: selectedWindow),
            referenceWindowToken: referenceWindowToken,
            frames: frames,
            fullscreenWindowTokens: fullscreenWindowTokens,
            transitioningWindowTokens: [],
            applicationIsActive: NSApp.isActive,
            visibleWindowTokens: Set(expectedWindows.compactMap { window in
                window.isVisible ? token(for: window) : nil
            }),
            keyWindowToken: expectedWindows.first(where: \.isKeyWindow)
                .map(token(for:)),
            settledPresentationWindowToken:
                settledPresentationWindowToken
        )
    }

    private func execute(
        _ commands: [NativeTabGroupPresentationState.Command]
    ) {
        for command in commands {
            switch command {
            case .normalizeFrames(let referenceWindowToken):
                normalizeFrames(referenceWindowToken: referenceWindowToken)
            case .selectWindow(_, let windowToken, let presentation):
                selectWindow(
                    windowToken: windowToken,
                    presentation: presentation
                )
            case .presentWindow(_, let windowToken):
                presentForStartupFullscreen(windowToken: windowToken)
            case .enterFullscreen(let windowToken, let generation):
                guard let controller = controller(windowToken: windowToken)
                else {
                    execute(
                        presentationState.didFailToEnterFullscreen(
                            windowToken: windowToken
                        )
                    )
                    continue
                }
                scheduleFullscreenEntryWatchdog(
                    windowToken: windowToken,
                    generation: generation
                )
                presentationLogger.notice(
                    "issuing one native fullscreen transition generation=\(generation, privacy: .public)"
                )
                controller.toggleFullscreen(mode: .native)
            case .applyDeferredSelection:
                schedulePresentationReconcile()
            }
        }
    }

    private func normalizeFrames(referenceWindowToken: String) {
        guard let reference = window(windowToken: referenceWindowToken) else {
            return
        }
        let frame = presentationFrame ?? reference.frame
        presentationFrame = frame
        NSAnimationContext.beginGrouping()
        NSAnimationContext.current.duration = 0
        for controller in controllers.values {
            guard let window = controller.window,
                  !window.styleMask.contains(.fullScreen)
            else { continue }
            window.setFrame(frame, display: false, animate: false)
        }
        NSAnimationContext.endGrouping()
    }

    private func selectWindow(
        windowToken: String,
        presentation: NativeTabSelectionPresentation
    ) {
        guard let target = window(windowToken: windowToken) else { return }
        let selected = target.tabGroup?.selectedWindow
            ?? controllers.values.compactMap(\.window).first
        if let selected, selected !== target {
            let frame = selected.frame
            target.setFrame(frame, display: false, animate: false)
            presentationFrame = frame
        }
        if target.tabGroup?.selectedWindow !== target {
            target.tabGroup?.selectedWindow = target
        }
        if presentation == .activeUser, NSApp.isActive {
            target.makeKeyAndOrderFront(nil)
        }
    }

    private func presentForStartupFullscreen(windowToken: String) {
        guard startupFullscreenRequested,
              let target = window(windowToken: windowToken)
        else { return }
        let frame = presentationFrame ?? target.frame
        if !target.styleMask.contains(.fullScreen) {
            target.setFrame(frame, display: false, animate: false)
        }
        _ = NSRunningApplication.current.activate(options: [
            .activateAllWindows,
            .activateIgnoringOtherApps,
        ])
        NSApp.activate(ignoringOtherApps: true)
        target.makeKeyAndOrderFront(nil)
        startupPresentationSettle = StartupPresentationSettle(
            windowToken: windowToken,
            readyUptime: ProcessInfo.processInfo.systemUptime
                + Self.startupPresentationQuietInterval
        )
        presentationLogger.notice(
            "presented exact startup window; waiting for quiet interval"
        )
    }

    private func scheduleFullscreenEntryWatchdog(
        windowToken: String,
        generation: UInt64
    ) {
        nextFullscreenEntryWatchdogTicket &+= 1
        if nextFullscreenEntryWatchdogTicket == 0 {
            nextFullscreenEntryWatchdogTicket = 1
        }
        let watchdog = FullscreenEntryWatchdog(
            windowToken: windowToken,
            generation: generation,
            ticket: nextFullscreenEntryWatchdogTicket
        )
        activeFullscreenEntryWatchdog = watchdog
        DispatchQueue.main.asyncAfter(
            deadline: .now() + Self.fullscreenEntryWatchdogDelay
        ) { [weak self] in
            self?.fullscreenEntryWatchdog(watchdog)
        }
    }

    private func fullscreenEntryWatchdog(
        _ watchdog: FullscreenEntryWatchdog
    ) {
        guard activeFullscreenEntryWatchdog == watchdog,
              case .enteringFullscreen(
                  let targetWindowToken,
                  let currentGeneration
              ) = presentationState.phase,
              targetWindowToken == watchdog.windowToken,
              currentGeneration == watchdog.generation
        else { return }

        activeFullscreenEntryWatchdog = nil
        if window(windowToken: watchdog.windowToken)?.styleMask.contains(
            .fullScreen
        ) == true {
            execute(
                presentationState.didEnterFullscreen(
                    windowToken: watchdog.windowToken
                )
            )
            NSLog(
                "Polar Station: fullscreen watchdog accepted observed fullscreen"
            )
            presentationLogger.notice(
                "fullscreen watchdog accepted observed fullscreen"
            )
        } else {
            execute(
                presentationState.didFailToEnterFullscreen(
                    windowToken: watchdog.windowToken
                )
            )
            NSLog(
                "Polar Station: fullscreen entry timed out; staying windowed"
            )
            presentationLogger.error(
                "fullscreen entry timed out; staying windowed"
            )
        }
        schedulePresentationReconcile()
    }

    private func fullscreenCompletionIsCurrent(
        windowToken: String
    ) -> Bool {
        guard case .enteringFullscreen(let targetWindowToken, _) =
                presentationState.phase
        else { return false }
        return targetWindowToken == windowToken
    }

    private func logPresentationPhaseIfChanged() {
        let phase = presentationState.phase
        guard lastLoggedPresentationPhase != phase else { return }
        lastLoggedPresentationPhase = phase
        presentationLogger.notice(
            "native presentation phase=\(self.presentationPhaseName(phase), privacy: .public)"
        )
    }

    private func presentationPhaseName(
        _ phase: NativeTabGroupPresentationState.Phase
    ) -> String {
        switch phase {
        case .awaitingInitialController:
            "awaiting-initial-controller"
        case .buildingNormalTree:
            "building-normal-tree"
        case .stabilizingSelection:
            "stabilizing-selection"
        case .enteringFullscreen:
            "entering-fullscreen"
        case .readyFullscreen:
            "ready-fullscreen"
        case .readyWindowedAfterUserExit:
            "ready-windowed-after-user-exit"
        case .windowedFallback:
            "windowed-fallback"
        }
    }

    private func applyPendingFocusIfReady(
        observation: NativeTabGroupPresentationObservation
    ) {
        guard tabTreeMutationDepth == 0,
              var request = pendingFocusRequest,
              presentationState.requestedSelectedTabID == request.tabID,
              let expectedWindowToken =
                observation.windowTokensByTabID[request.tabID],
              observation.selectedWindowToken == expectedWindowToken
        else { return }
        guard NSApp.isActive,
              let controller = controllers[request.tabID],
              controller.window?.isKeyWindow == true,
              let window = controller.window,
              let surface = surfaceForPane(request.paneID),
              surface.window === window,
              controller.surfaceTree.contains(where: { $0 === surface })
        else { return }
        // focusSurface/moveFocus enqueue unowned future focus work (and can
        // activate another window). This mounted, selected view is ready now.
        if controller.focusedSurface !== surface {
            controller.focusedSurfaceDidChange(to: surface)
        }
        // A mounted table or path editor already owns keyboard focus.
        let childFocused = surface.stationNativeContent.map { content in
            (window.firstResponder as? NSView)?.isDescendant(of: content) == true
        } ?? false
        if window.firstResponder !== surface && !childFocused {
            _ = window.makeFirstResponder(surface)
        }
        if request.observe(
            selectedTabID: selectedManagedTabID(),
            focusedPaneID: controller.focusedSurface === surface ? request.paneID : nil,
            firstResponderPaneID: childFocused || window.firstResponder === surface ? request.paneID : nil
        ) {
            StationOperationTrace.record(4, identity: request.paneID)
            pendingFocusRequest = nil
            terminalFocusSettled?(request.paneID, surface)
        } else {
            pendingFocusRequest = request
            // Reuse the presentation turn already responsible for mounting
            // AppKit trees; no independent timer or Host readiness gate.
            if request.observedFocused { schedulePresentationReconcile() }
        }
    }

    private func handoffSelectionBeforeRetirement(
        _ retired: [String: TerminalController],
        retained: [String: TerminalController]
    ) {
        guard !retired.isEmpty,
              let requestedTabID = presentationState.requestedSelectedTabID
        else { return }

        let windows = controllers.values.compactMap(\.window)
        let referenceWindow = windows.first(where: \.isKeyWindow)
            ?? windows.first(where: \.isVisible) ?? initialController?.window
        let selectedWindow = referenceWindow?.tabGroup?.selectedWindow ?? referenceWindow
        let selectedTabID = selectedWindow.flatMap { selected in
            controllers.first(where: { $0.value.window === selected })?.key
        }
        let keyTabID = controllers.first(where: {
            $0.value.window?.isKeyWindow == true
        })?.key
        let visibleTabIDs = Set(controllers.compactMap { tabID, controller in
            controller.window?.isVisible == true ? tabID : nil
        })
        guard let handoff = NativeTabRetirementHandoff.plan(
            requestedTabID: requestedTabID,
            selectedTabID: selectedTabID,
            keyTabID: keyTabID,
            visibleTabIDs: visibleTabIDs,
            retiringTabIDs: Set(retired.keys),
            applicationIsActive: NSApp.isActive
        ),
        let target = retained[handoff.targetTabID],
        let targetWindow = target.window,
        let sourceWindow = controllers[handoff.frameSourceTabID]?.window
        else { return }

        if targetWindow !== sourceWindow,
           !targetWindow.styleMask.contains(.fullScreen)
        {
            targetWindow.setFrame(
                sourceWindow.frame,
                display: false,
                animate: false
            )
            presentationFrame = sourceWindow.frame
        }
        if targetWindow.tabGroup?.selectedWindow !== targetWindow {
            targetWindow.tabGroup?.selectedWindow = targetWindow
        }
        if handoff.makeKey {
            targetWindow.makeKeyAndOrderFront(nil)
        } else if handoff.orderFront {
            targetWindow.orderFront(nil)
        }
    }

    private func closeRetiredControllers(
        _ retired: [String: TerminalController],
        retained: [String: TerminalController]
    ) {
        for (_, controller) in retired {
            guard !retained.values.contains(where: { $0 === controller })
            else { continue }
            presentationLogger.notice("Retiring native Tab; group windows=\(controller.window?.tabGroup?.windows.count ?? 0)")
            if controller.window?.tabGroup?.windows.count ?? 0 > 1 {
                controller.closeTabImmediately(registerRedo: false)
            } else {
                controller.closeWindowImmediately()
            }
        }
    }

    private func reorderTabs(_ desired: [TerminalController], anchoredAt sourceWindow: NSWindow? = nil) {
        let ordered = desired.compactMap(\.window)
        guard ordered.count > 1,
              let anchor = sourceWindow ?? ordered.first(where: \.isKeyWindow)
                ?? ordered.first(where: { $0.isVisible && $0.tabGroup?.selectedWindow === $0 })
                ?? ordered.first(where: \.isVisible) ?? ordered.first,
              let anchorIndex = ordered.firstIndex(where: { $0 === anchor }) else { return }
        let referenceFrame = anchor.frame
        NSAnimationContext.beginGrouping()
        NSAnimationContext.current.duration = 0
        defer { NSAnimationContext.endGrouping() }

        func place(_ window: NSWindow, nextTo neighbor: NSWindow, after: Bool) {
            if let group = neighbor.tabGroup,
               let index = group.windows.firstIndex(where: { $0 === neighbor }),
               let current = group.windows.firstIndex(where: { $0 === window }) {
                let destination = index - (current < index ? 1 : 0) + (after ? 1 : 0)
                guard destination != current else { return }
                // AppKit reorders its window list without moving the visible
                // button when insertWindow is called on an existing member.
                // Reinsert just this background window to update both.
                group.removeWindow(window)
            }
            if let group = neighbor.tabGroup,
               let index = group.windows.firstIndex(where: { $0 === neighbor }) {
                group.insertWindow(window, at: index + (after ? 1 : 0))
            } else {
                _ = neighbor.addTabbedWindowSafely(window, ordered: after ? .above : .below)
            }
        }

        var neighbor = anchor
        for window in ordered[..<anchorIndex].reversed() {
            place(window, nextTo: neighbor, after: false)
            neighbor = window
        }
        neighbor = anchor
        for window in ordered[(anchorIndex + 1)...] {
            place(window, nextTo: neighbor, after: true)
            neighbor = window
        }
        // AppKit can copy a joining window's last windowed frame to the active
        // fullscreen window. Restore the live frame before presenting the group.
        if anchor.frame != referenceFrame {
            anchor.setFrame(referenceFrame, display: false, animate: false)
        }
    }

    private func controller(
        windowToken: String
    ) -> TerminalController? {
        controllers.values.first {
            $0.window.map { token(for: $0) } == windowToken
        }
    }

    private func window(windowToken: String) -> NSWindow? {
        controller(windowToken: windowToken)?.window
    }

    private func token(for object: AnyObject) -> String {
        String(describing: ObjectIdentifier(object))
    }

    private func nativeFrame(_ frame: NSRect) -> NativeWindowFrame {
        NativeWindowFrame(
            x: frame.origin.x,
            y: frame.origin.y,
            width: frame.size.width,
            height: frame.size.height
        )
    }
}

/// Intercept AppKit before its drag loop can select or detach a managed Tab.
@MainActor
final class NativeFoldedTabDrag {
    private static var barKey: UInt8 = 0
    private let track: (NSView, Gesture) -> Void

    private init(track: @escaping (NSView, Gesture) -> Void) {
        self.track = track
    }

    static func observe(_ bar: NSView, track: @escaping (NSView, Gesture) -> Void) {
        guard installed else { return }
        objc_setAssociatedObject(bar, &barKey, NativeFoldedTabDrag(track: track), .OBJC_ASSOCIATION_RETAIN_NONATOMIC)
    }

    @MainActor struct Gesture {
        let bar: NSView
        let window: NSWindow
        let strip: NSRect
        let first: NSEvent

        // Leaving the strip clears the preview. Only release commits a drop.
        func follow(preview: (NSPoint?) -> Void) -> NSPoint? {
            var event = first
            while true {
                guard bar.window === window, window.isVisible, !bar.isHiddenOrHasHiddenAncestor else { return nil }
                if event.type == .keyDown {
                    if event.keyCode == 53 { return nil }
                } else {
                    let point = event.window?.convertPoint(toScreen: event.locationInWindow) ?? event.locationInWindow
                    let inside = (event.window == nil || event.window === window) && strip.contains(point)
                    if event.type == .leftMouseUp { return inside ? point : nil }
                    preview(inside ? point : nil)
                }
                guard let next = nextPointerEvent() else { return nil }
                event = next
            }
        }
    }

    private static func nextPointerEvent() -> NSEvent? {
        repeat {
            if let event = NSApp.nextEvent(matching: [.leftMouseDragged, .leftMouseUp, .keyDown],
                                          until: .now.addingTimeInterval(0.25), inMode: .eventTracking,
                                          dequeue: true) { return event }
        } while NSEvent.pressedMouseButtons & 1 != 0
        return nil
    }

    private func intercept(_ down: NSEvent, on bar: NSView) -> Bool {
        guard let window = bar.window,
              let tabs = bar.perform(NSSelectorFromString("tabButtons"))?.takeUnretainedValue() as? [NSView],
              let tab = tabs.first(where: {
                  !$0.isHiddenOrHasHiddenAncestor && $0.bounds.contains($0.convert(down.locationInWindow, from: nil))
              }) else { return false }
        let strip = window.convertToScreen(bar.convert(bar.bounds, to: nil))
        let start = window.convertPoint(toScreen: down.locationInWindow)
        while let next = Self.nextPointerEvent() {
            if next.type == .keyDown {
                if next.keyCode == 53 { return true }
                continue
            }
            let point = next.window?.convertPoint(toScreen: next.locationInWindow) ?? next.locationInWindow
            if next.type == .leftMouseUp {
                guard next.window == nil || next.window === window, strip.contains(point) else { return true }
                // Hand an ordinary click, including native close and accessory hits,
                // back to AppKit with its matching release still queued.
                NSApp.postEvent(next, atStart: true)
                return false
            }
            guard hypot(point.x - start.x, point.y - start.y) >= 3 else { continue }
            track(tab, Gesture(bar: bar, window: window, strip: strip, first: next))
            return true
        }
        return true
    }

    private static let installed: Bool = {
        let selector = #selector(NSResponder.mouseDown(with:))
        guard let type = NSClassFromString("NSTabBar"),
              class_getInstanceMethod(type, NSSelectorFromString("tabButtons")) != nil,
              let method = class_getInstanceMethod(type, selector) else { return false }
        typealias Press = @convention(c) (NSView, Selector, NSEvent) -> Void
        let original = unsafeBitCast(method_getImplementation(method), to: Press.self)
        let press: @convention(block) (NSView, NSEvent) -> Void = { bar, event in
            if let observer = objc_getAssociatedObject(bar, &barKey) as? NativeFoldedTabDrag,
               observer.intercept(event, on: bar) { return }
            original(bar, selector, event)
        }
        // Replace only NSTabBar, even when mouseDown is inherited.
        class_replaceMethod(type, selector, imp_implementationWithBlock(press), method_getTypeEncoding(method))
        return true
    }()
}

/// Owns the display and hit target for both Folded positions.
@MainActor
private final class NativeFoldedStrip {
    struct Boundary {
        let index: Int
        let left: NSView
        let right: NSView
    }

    private enum Slot {
        case trailing
        case between(Boundary, NativeFoldedTabGap)
    }

    private let listButton = NSButton()
    private var trailingGap: (constraint: NSLayoutConstraint, original: CGFloat)?
    private static let listWidth: CGFloat = 32
    private static let width: CGFloat = 110
    private static let height: CGFloat = 22
    private static let padding: CGFloat = 6
    private static let reservation = width + 2 * padding
    private let button: NSButton
    private weak var bar: NSView?
    private weak var track: NSView?
    private weak var plus: NSView?
    private weak var clip: NSClipView?
    private var slot: Slot?
    private var marks: [ObjectIdentifier: Mark] = [:]

    init() {
        button = FoldedGroupButton(title: "Folded", target: nil, action: nil)
        button.isBordered = false
        button.font = .systemFont(ofSize: NSFont.smallSystemFontSize, weight: .semibold)
        button.isHidden = true
    }

    func setAction(target: AnyObject, action: Selector, list: Selector) {
        listButton.image = NSImage(systemSymbolName: "list.bullet", accessibilityDescription: "Tab List")
        listButton.title = ""
        listButton.imagePosition = .imageOnly
        listButton.isBordered = false
        listButton.toolTip = "Tab List"
        listButton.setAccessibilityLabel("Tab List")
        listButton.target = target
        listButton.action = list
        button.target = target
        button.action = action
    }

    func observes(_ view: NSView) -> Bool {
        if view === bar || view === track || view === plus || view === clip { return true }
        guard case let .between(boundary, _) = slot else { return false }
        return view === boundary.left || view === boundary.right
    }

    var screenBounds: NSRect {
        guard let window = button.window, window.isVisible, !button.isHiddenOrHasHiddenAncestor else { return .zero }
        return window.convertToScreen(button.convert(button.bounds, to: nil))
    }

    func contains(screenPoint: NSPoint) -> Bool {
        guard let window = button.window, window.isVisible, !button.isHiddenOrHasHiddenAncestor else { return false }
        return button.bounds.contains(button.convert(window.convertPoint(fromScreen: screenPoint), from: nil))
    }

    func highlight(_ highlighted: Bool) { button.highlight(highlighted) }

    func update(bar: NSView, count: Int, expanded: Bool, boundary: Boundary?, foldedButtons: [NSView]) {
        guard let host = bar.superview,
              let plus = bar.subviews.first(where: {
                  NSStringFromClass(type(of: $0)) == "NSTabBarNewTabButton" && !$0.isHidden
              }),
              let track = bar.subviews.first(where: {
                  let name = NSStringFromClass(type(of: $0))
                  return name == "NSTabBarTrackView" || name == "NSTabBarScrollView"
              })
        else {
            unmount()
            return
        }

        if self.bar !== bar || self.track !== track || self.plus !== plus || button.superview !== host {
            unmount()
            self.bar = bar
            self.track = track
            self.plus = plus
            for view in [bar, track, plus] { view.postsFrameChangedNotifications = true }
            clip = (track as? NSScrollView)?.contentView
            clip?.postsBoundsChangedNotifications = true
            // NSTabBar takes hits inside its track even when a child button
            // is visibly drawn there. Reserve the gap in the bar and mount
            // the real button alongside the bar in the titlebar.
            host.addSubview(button, positioned: .above, relativeTo: bar)
            host.addSubview(listButton, positioned: .above, relativeTo: bar)
        }

        let label = count == 0 ? "Folded" : "Folded \(count)"
        let title = label + (expanded ? " ▾" : " ▸")
        let hint = count == 0 ? "Drag a Tab here"
            : (expanded ? "Collapse folded Tabs" : "Expand folded Tabs")
        if button.title != title { button.title = title }
        if button.toolTip != hint { button.toolTip = hint }
        if button.accessibilityLabel() != label { button.setAccessibilityLabel(label) }
        button.setAccessibilityExpanded(expanded)

        let between = boundary.map {
            $0.left.isDescendant(of: track) && $0.right.isDescendant(of: track) && reserveBoundary($0, in: bar)
        } ?? false
        if !between, case .between = slot { clearSlot() }
        let reserved = reserveTrailing(in: bar, track: track, plus: plus, includeFolded: !between)
        let plusFrame = plus.convert(plus.bounds, to: bar)
        let listFrame = NSRect(x: plusFrame.minX - Self.listWidth, y: plusFrame.midY - 12,
                               width: Self.listWidth, height: 24)
        let hosted = bar.convert(listFrame, to: host)
        if listButton.frame != hosted { listButton.frame = hosted }
        listButton.isHidden = !reserved || !bar.bounds.contains(listFrame)
        if let boundary, between {
            let left = boundary.left.convert(boundary.left.bounds, to: bar)
            let right = boundary.right.convert(boundary.right.bounds, to: bar)
            let trackFrame = track.convert(track.bounds, to: bar)
            place(nextTo: right, after: max(left.maxX, trackFrame.minX - 2), before: trackFrame.maxX, in: bar, host: host)
        } else if reserved {
            slot = .trailing
            place(nextTo: listFrame, after: track.convert(track.bounds, to: bar).maxX, before: listFrame.minX, in: bar, host: host)
        } else {
            button.isHidden = true
        }
        showMarks(on: foldedButtons.filter { $0.isDescendant(of: track) })
    }

    private func reserveBoundary(_ boundary: Boundary, in bar: NSView) -> Bool {
        if case let .between(current, _) = slot,
           current.index == boundary.index, current.left === boundary.left, current.right === boundary.right {
            return true
        }
        clearSlot()
        guard let gap = NativeFoldedTabGap.install(in: bar, firstTab: boundary.right, index: boundary.index,
                                                   width: Self.reservation) else { return false }
        slot = .between(boundary, gap)
        for view in [boundary.left, boundary.right] { view.postsFrameChangedNotifications = true }
        gap.reload()
        return true
    }

    private func reserveTrailing(in bar: NSView, track: NSView, plus: NSView, includeFolded: Bool) -> Bool {
        guard let spacing = bar.constraints.first(where: { constraint in
            guard constraint.isActive, constraint.relation == .equal, constraint.multiplier == 1 else { return false }
            let joinsPlusToTrack = constraint.firstItem === plus && constraint.secondItem === track
                && [.leading, .left].contains(constraint.firstAttribute)
                && [.trailing, .right].contains(constraint.secondAttribute)
            let joinsTrackToPlus = constraint.firstItem === track && constraint.secondItem === plus
                && [.trailing, .right].contains(constraint.firstAttribute)
                && [.leading, .left].contains(constraint.secondAttribute)
            return joinsPlusToTrack || joinsTrackToPlus
        }) else {
            return false
        }
        if trailingGap?.constraint !== spacing {
            if let gap = trailingGap { gap.constraint.constant = gap.original }
            trailingGap = (spacing, spacing.constant)
        }
        guard let gap = trailingGap else { return false }
        let width = Self.listWidth + (includeFolded ? Self.reservation : 0)
        let desired = gap.original + (spacing.firstItem === plus ? width : -width)
        guard spacing.constant != desired else { return true }
        spacing.constant = desired
        bar.needsLayout = true
        bar.layoutSubtreeIfNeeded()
        return true
    }

    private func place(nextTo right: NSRect, after leftEdge: CGFloat, before rightEdge: CGFloat, in bar: NSView, host: NSView) {
        let frame = NSRect(x: right.minX - Self.padding - Self.width, y: right.midY - Self.height / 2,
                           width: Self.width, height: Self.height)
        let visible = frame.minX >= leftEdge + 2 && frame.maxX <= rightEdge && bar.bounds.contains(frame)
        let hostedFrame = bar.convert(frame, to: host)
        if button.frame != hostedFrame { button.frame = hostedFrame }
        if button.isHidden == visible { button.isHidden = !visible }
    }

    private func showMarks(on tabs: [NSView]) {
        var visible: [ObjectIdentifier: Mark] = [:]
        for tab in tabs {
            let id = ObjectIdentifier(tab)
            let mark = marks[id] ?? Mark(frame: .zero)
            let frame = NSRect(x: 6, y: tab.isFlipped ? tab.bounds.maxY - 3 : 1,
                               width: max(0, tab.bounds.width - 12), height: 2)
            if mark.frame != frame { mark.frame = frame }
            if mark.superview !== tab {
                mark.autoresizingMask = [.width, tab.isFlipped ? .minYMargin : .maxYMargin]
                mark.setAccessibilityElement(false)
                tab.addSubview(mark, positioned: .above, relativeTo: nil)
            }
            visible[id] = mark
        }
        for (id, mark) in marks where visible[id] == nil { mark.removeFromSuperview() }
        marks = visible
    }

    private func clearSlot() {
        button.isHidden = true
        switch slot {
        case .trailing: break
        case let .between(_, gap): gap.remove()
        case nil: break
        }
        slot = nil
    }

    func unmount() {
        clearSlot()
        if let gap = trailingGap { gap.constraint.constant = gap.original }
        trailingGap = nil
        listButton.removeFromSuperview()
        button.removeFromSuperview()
        showMarks(on: [])
        bar = nil
        track = nil
        plus = nil
        clip = nil
    }

    private final class FoldedGroupButton: NSButton {
        override func draw(_ dirtyRect: NSRect) {
            let outline = NSBezierPath(roundedRect: bounds.insetBy(dx: 0.5, dy: 1.5), xRadius: 5, yRadius: 5)
            NSColor.controlAccentColor.withAlphaComponent(isHighlighted ? 0.35 : 0.13).setFill()
            outline.fill()
            NSColor.secondaryLabelColor.withAlphaComponent(0.58).setStroke()
            outline.stroke()
            super.draw(dirtyRect)
        }
    }

    private final class Mark: NSView {
        override func hitTest(_ point: NSPoint) -> NSView? { nil }

        override func draw(_ dirtyRect: NSRect) {
            NSColor.labelColor.withAlphaComponent(0.62).setFill()
            NSBezierPath(roundedRect: bounds, xRadius: 1, yRadius: 1).fill()
        }
    }
}

/// A presentation gap in the AppKit track. The original buttons, tab items,
/// window indices and overflow state remain in the native tab bar.
@MainActor
private final class NativeFoldedTabGap {
    private static var association: UInt8 = 0
    private weak var bar: NSView?
    private(set) weak var firstTab: NSView?
    let index: Int
    private let width: CGFloat
    private var resolvingNativeHit = false

    private init(bar: NSView, firstTab: NSView, index: Int, width: CGFloat) {
        self.bar = bar
        self.firstTab = firstTab
        self.index = index
        self.width = width
    }

    static func install(in bar: NSView, firstTab: NSView, index: Int, width: CGFloat) -> NativeFoldedTabGap? {
        guard hooksInstalled else { return nil }
        let gap = NativeFoldedTabGap(bar: bar, firstTab: firstTab, index: index, width: width)
        objc_setAssociatedObject(bar, &association, gap, .OBJC_ASSOCIATION_RETAIN_NONATOMIC)
        return gap
    }

    func reload() {
        bar?.needsLayout = true
        bar?.layoutSubtreeIfNeeded()
    }

    func remove() {
        guard let bar, Self.active(in: bar) === self else { return }
        objc_setAssociatedObject(bar, &Self.association, nil, .OBJC_ASSOCIATION_RETAIN_NONATOMIC)
        reload()
    }

    private static func active(in bar: AnyObject) -> NativeFoldedTabGap? {
        objc_getAssociatedObject(bar, &association) as? NativeFoldedTabGap
    }

    private func nativePoint(_ point: NSPoint) -> NSPoint {
        guard let bar, let firstTab else { return point }
        let end = firstTab.convert(firstTab.bounds, to: bar).minX
        var logical = point
        if logical.x >= end { logical.x -= width }
        else if logical.x > end - width { logical.x = end - width }
        return logical
    }

    private func displayedIndex(at point: NSPoint) -> UInt? {
        guard let bar,
              let tabButtons = bar.perform(NSSelectorFromString("tabButtons"))?.takeUnretainedValue() as? [NSView]
        else { return nil }
        return tabButtons.firstIndex(where: { tab in
            !tab.isHidden && tab.convert(tab.bounds, to: bar).contains(point)
        }).map(UInt.init)
    }

    private static let hooksInstalled: Bool = {
        // The NSWindowTab public API allocates accessory width inside a Tab,
        // and has no inter-item spacing API. Interpose only presentation on
        // registered Station bars and pass other AppKit bars straight through.
        guard let tabBar = NSClassFromString("NSTabBar") else { return false }
        let widthSelector = NSSelectorFromString("_layoutBoundsWidth")
        let frameSelector = NSSelectorFromString("_adjustedFrameForButtonAtIndex:isHidden:")
        let indexSelector = NSSelectorFromString("_tabIndexAtPoint:withButtonWidth:supplementalWidth:")
        let visibleSelector = NSSelectorFromString("_visibleTabIndexAtPoint:stackingRegion:ignorePointsOutsideOfLayoutBounds:")
        guard let widthMethod = class_getInstanceMethod(tabBar, widthSelector),
              let frameMethod = class_getInstanceMethod(tabBar, frameSelector),
              let indexMethod = class_getInstanceMethod(tabBar, indexSelector),
              let visibleMethod = class_getInstanceMethod(tabBar, visibleSelector),
              class_getInstanceMethod(tabBar, NSSelectorFromString("tabButtons")) != nil
        else { return false }

        typealias Width = @convention(c) (AnyObject, Selector) -> CGFloat
        typealias Frame = @convention(c) (AnyObject, Selector, UInt, UnsafeMutablePointer<ObjCBool>?) -> NSRect
        typealias Index = @convention(c) (AnyObject, Selector, NSPoint, CGFloat, CGFloat) -> UInt
        typealias Visible = @convention(c) (AnyObject, Selector, NSPoint, UnsafeMutablePointer<UInt>?, ObjCBool) -> UInt
        let originalWidth = unsafeBitCast(method_getImplementation(widthMethod), to: Width.self)
        let originalFrame = unsafeBitCast(method_getImplementation(frameMethod), to: Frame.self)
        let originalIndex = unsafeBitCast(method_getImplementation(indexMethod), to: Index.self)
        let originalVisible = unsafeBitCast(method_getImplementation(visibleMethod), to: Visible.self)

        let layoutWidth: @convention(block) (AnyObject) -> CGFloat = { bar in
            let width = originalWidth(bar, widthSelector)
            guard let gap = active(in: bar) else { return width }
            return max(1, width - gap.width)
        }
        let layoutFrame: @convention(block) (AnyObject, UInt, UnsafeMutablePointer<ObjCBool>?) -> NSRect = { bar, index, hidden in
            let rect = originalFrame(bar, frameSelector, index, hidden)
            guard let gap = active(in: bar), !gap.resolvingNativeHit, index >= UInt(gap.index) else { return rect }
            return rect.offsetBy(dx: gap.width, dy: 0)
        }
        let tabIndex: @convention(block) (AnyObject, NSPoint, CGFloat, CGFloat) -> UInt = { bar, point, width, extra in
            guard let gap = active(in: bar), !gap.resolvingNativeHit else {
                return originalIndex(bar, indexSelector, point, width, extra)
            }
            return gap.displayedIndex(at: point) ?? originalIndex(bar, indexSelector, gap.nativePoint(point), width, extra)
        }
        let visibleIndex: @convention(block) (AnyObject, NSPoint, UnsafeMutablePointer<UInt>?, ObjCBool) -> UInt = { bar, point, region, ignore in
            guard let gap = active(in: bar), !gap.resolvingNativeHit else {
                return originalVisible(bar, visibleSelector, point, region, ignore)
            }
            // Let AppKit classify the overflow region in its own coordinate
            // space, then resolve the actual visible tab by its displaced frame.
            gap.resolvingNativeHit = true
            defer { gap.resolvingNativeHit = false }
            let nativeIndex = originalVisible(bar, visibleSelector, gap.nativePoint(point), region, ignore)
            return gap.displayedIndex(at: point) ?? nativeIndex
        }
        method_setImplementation(widthMethod, imp_implementationWithBlock(layoutWidth))
        method_setImplementation(frameMethod, imp_implementationWithBlock(layoutFrame))
        method_setImplementation(indexMethod, imp_implementationWithBlock(tabIndex))
        method_setImplementation(visibleMethod, imp_implementationWithBlock(visibleIndex))
        return true
    }()
}
#endif
