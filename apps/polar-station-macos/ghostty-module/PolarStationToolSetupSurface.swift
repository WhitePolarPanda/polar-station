#if POLAR_STATION
import AppKit
import GhosttyKit
import PolarTmuxHostClient

/// Ghostty normally closes a waiting terminal on every encoded key. A setup
/// result remains selectable and is closed only by its owner or explicit UI.
final class PolarStationSetupTerminalView: Ghostty.SurfaceView {
    var ended = false
    var dismissResult: (() -> Void)?
    override func keyDown(with event: NSEvent) {
        guard ended else { super.keyDown(with: event); return }
        if event.keyCode == 53 && !event.isARepeat { dismissResult?() }
    }
    override func performKeyEquivalent(with event: NSEvent) -> Bool {
        if ended && !event.modifierFlags.contains(.command) { return false }
        return super.performKeyEquivalent(with: event)
    }
}

/// A native interactive PTY. Commands are consumed once and never saved here.
@MainActor final class PolarStationToolSetupSurface:NSObject {
    struct Origin {
        let tabID: String
        let mode: PolarStationNativeDisplayMode
        let selected: String?
    }
    var origin: Origin?
    let view:PolarStationSetupTerminalView
    var mounted: (@MainActor (NSWindow) -> Void)?
    private let resultBar=NSStackView()
    private let detail=NSTextField(wrappingLabelWithString: "")
    private let retryButton=NSButton(title:"",target:nil,action:nil)
    private var retryAction: (@MainActor () -> Void)?
    private var elapsed=""
    let content:StationPaneContentV1
    private var exited:(@MainActor (UInt32?)->Void)?
    private var commandResult: ToolSetupCommandResult?
    private var pasteNotice: NSTextField?
    var running:Bool {exited != nil}
    init(app:ghostty_app_t,setup:ToolSetupLaunchV1,fontSize:UInt8,exited:@escaping @MainActor (UInt32?)->Void) throws {
        var config=Ghostty.SurfaceConfiguration()
        let result = try ToolSetupCommandResult()
        commandResult = result
        config.command = result.terminalCommand(setup.command)
        config.fontSize=Float32(fontSize)
        config.waitAfterCommand=true
        self.view=PolarStationSetupTerminalView(app,baseConfig:config)
        self.content=StationPaneContentV1(setupID:setup.id,executionTargetID:setup.execution_target_id)
        self.exited=exited
        super.init()
        view.setTitle(setup.title)
        guard view.surface != nil else {throw PolarStationNativeExecutorError.workspaceUnavailable}
        NotificationCenter.default.addObserver(self, selector: #selector(didMount), name: .init("PolarStationTerminalMounted"), object: view)
        NotificationCenter.default.addObserver(self,selector:#selector(childExited(_:)),name:.init("PolarStationChildExited"),object:view)
        NotificationCenter.default.addObserver(self,selector:#selector(pasteCommitted),name:.init("PolarStationPasteCommitted"),object:view)
    }
    @objc private func didMount() {
        guard let window = view.window else { return }
        mounted?(window)
    }
    @objc private func pasteCommitted() {
        guard running else { return }
        pasteNotice?.removeFromSuperview()
        let notice = NSTextField(labelWithString: "Pasted into terminal")
        notice.font = .systemFont(ofSize: 13, weight: .semibold)
        notice.backgroundColor = .windowBackgroundColor
        notice.drawsBackground = true
        notice.translatesAutoresizingMaskIntoConstraints = false
        view.addSubview(notice)
        NSLayoutConstraint.activate([
            notice.leadingAnchor.constraint(equalTo: view.leadingAnchor, constant: 12),
            notice.bottomAnchor.constraint(equalTo: view.bottomAnchor, constant: -12),
        ])
        pasteNotice = notice
        DispatchQueue.main.asyncAfter(deadline: .now() + 3) { [weak notice] in notice?.removeFromSuperview() }
    }
    @objc private func childExited(_ event:Notification) {
        guard let milliseconds = (event.userInfo?["milliseconds"] as? NSNumber)?.uint64Value,
              let commandResult else { return }
        let code = commandResult.exitCode()
        view.ended=true
        elapsed = milliseconds < 1000 ? "\(milliseconds) ms" : String(format: "%.1f s", Double(milliseconds) / 1000)
        if let copy=ToolSetupCopy.load() {
            detail.stringValue = copy.checking
            detail.setContentCompressionResistancePriority(.defaultLow, for: .horizontal)
            retryButton.target=self
            retryButton.action=#selector(retry)
            retryButton.isHidden=true
            let close=NSButton(title:copy.close,target:self,action:#selector(dismiss))
            resultBar.orientation = .horizontal
            resultBar.wantsLayer=true
            resultBar.layer?.backgroundColor=NSColor.windowBackgroundColor.cgColor
            resultBar.layer?.cornerRadius=8
            resultBar.edgeInsets = .init(top:8,left:12,bottom:8,right:12)
            for item in [detail,retryButton,close] as [NSView] {resultBar.addArrangedSubview(item)}
            resultBar.translatesAutoresizingMaskIntoConstraints=false
            view.addSubview(resultBar)
            NSLayoutConstraint.activate([
                resultBar.leadingAnchor.constraint(equalTo:view.leadingAnchor,constant:8),
                resultBar.trailingAnchor.constraint(equalTo:view.trailingAnchor,constant:-8),
                resultBar.bottomAnchor.constraint(equalTo:view.bottomAnchor,constant:-8),
            ])
        }
        finish(code)
    }
    func showResult(_ status: ToolSetupStatus, retry: @escaping @MainActor () -> Void) {
        guard !running && status.setup_id == content.setupID else {return}
        detail.stringValue = status.detail+" · "+elapsed
        retryButton.isHidden = status.action == nil
        retryButton.title = status.action ?? ""
        retryAction = status.action == nil ? nil : retry
    }
    @objc private func retry() { retryAction?() }
    @objc private func dismiss() { view.dismissResult?() }
    private func finish(_ code:UInt32?) {
        mounted = nil
        pasteNotice?.removeFromSuperview()
        commandResult = nil
        let callback=exited;exited=nil;callback?(code)
    }
    func confirmClose() async -> Bool {
        guard running else {return true}
        guard let copy=ToolSetupCopy.load() else {return false}
        let alert=NSAlert()
        alert.messageText=copy.close_title;alert.informativeText=copy.close_detail
        alert.addButton(withTitle:copy.keep);alert.addButton(withTitle:copy.stop)
        if let window=view.window {
            return await withCheckedContinuation { continuation in
                alert.beginSheetModal(for:window){continuation.resume(returning:$0 == .alertSecondButtonReturn)}
            }
        }
        return alert.runModal() == .alertSecondButtonReturn
    }
    /// Called after accepted native removal. Ghostty releases the PTY with its view.
    func retire() {
        view.dismissResult=nil
        retryAction=nil
        NotificationCenter.default.removeObserver(self)
        finish(nil)
    }
}
#endif
