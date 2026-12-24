#if POLAR_STATION
import AppKit
import SwiftUI
import Foundation
import GhosttyKit
import PolarTmuxHostClient
import PolarTmuxMacUI
import CPolarStationDesktopClient

/// Native shared input shell and its content-specific controls. Business state stays in Rust.
@MainActor
final class StationInputBarView: NSView, NSTextViewDelegate, NSPopoverDelegate {
    let dictateControls: StationDictateControls
    var onIdeaInput: (([String:Any]) -> Void)?
    private var canOpenIdeaSession = false
    var onChooseIdea: (() -> Void)?
    private var hasIdeaBinding = false
    private var ideaReferences: [[String:Any]] = []
    private let ideaAttach = NSButton(title: "+", target: nil, action: nil)
    private let ideaReferenceMenu = NSPopUpButton(frame: .zero, pullsDown: true)
    var onIdeaAction: ((String, String) -> Void)?
    private(set) var refineProject:String?
    private(set) var conversationContext:String?
    private(set) var barPolicy: [String:Any] = [:]
    private var canChooseAgent: Bool { barPolicy["choose"] as? Bool == true }
    private var canAttach: Bool { barPolicy["attach"] as? Bool == true }
    private var recipientID: String { barPolicy["recipient"] as? String ?? "" }
    private var currentFile: FileHistoryBar? { paneID.flatMap { historyBar?($0) } }
    var genericLease: [String:Any]?
    var dictateInputIdentity: Data? {
        if inquiryActive {
            return try? JSONSerialization.data(withJSONObject:["pane":paneID ?? "","inquiry":inquiryView["token"] as? String ?? ""],options:.sortedKeys)
        }
        guard let genericLease else { return nil }
        return try? JSONSerialization.data(withJSONObject: genericLease, options: [.sortedKeys])
    }
    var onExit: (() -> Void)?
    var onQuote: (() -> Void)?
    var onSendHistory: (([String: Any]) -> Void)?
    var onDraft: ((String) -> Void)?; var onSend: ((String) -> Void)?
    var onReferences: (() -> Void)?
    var onActivity: (() -> Void)?
    var onOlder: (() -> Void)?; var onRetry: (() -> Void)?; var onSearch: ((String) -> Void)?
    var onWindowClosed: (() -> Void)?
    var onChoose: ((String?) -> Void)?; var onMode: ((ChatSendModeV1) -> Void)?
    var onInquiry: ((String,String?,String?) -> Void)?
    var onEnvironment: ((Bool,Bool) -> Void)?
    var onDictated: (([String:Any],[String:Any],String)->Void)?
    var onRefined: (([String:Any],String,String,Bool)->Void)?
    var onNativeIdeaCommand: ((String, String) -> Void)?
    private let inquiryButton = NSButton(title:"Inquiry",target:nil,action:nil)
    private let inquiryPopover = NSPopover()
    private var inquiryView: [String:Any] = [:]
    private var inquiryButtons: [InquiryButton] = []
    private var inquiryMonitor: Any?
    private var inquiryActive = false
    private var inquirySignature:Data?
    private var inquiryExtra:NSTextField?
    private let inquiryText = NSTextView()
    private var inquiryTaskPreview:NSTextView?
    private var inquiryPreviewHeight:NSLayoutConstraint?
    private var inquiryDetailScroll:NSScrollView?
    var hasInquiry: Bool { inquiryActive || (inquiryView["count"] as? Int ?? 0) > 0 }
    var paneID: String?
    private(set) var dictateRevision: UInt64 = 0
    var attachments: [[String: Any]] = []
    var picker: ConversationPicker?
    var currentScope: [String: Any] = [:]
    var channelID = ""
    let targetButton = NSButton(title: "Choose Channel / Thread…", target: nil, action: nil)
    private let draftEditor = StationDraftEditor()
    private var text: NSTextView { draftEditor.text }
    private let status = NSTextField(labelWithString: "")
    private let statusButton = NSButton(title: "●", target: nil, action: nil)
    private let statusPopover = NSPopover()
    private let send = NSButton(title: "Send", target: nil, action: nil)
    private let sendHistory = NSButton(title: "▾", target: nil, action: nil)
    private var sendHistoryRows: [[String: Any]] = []
    private let quote = NSButton(title: "❞", target: nil, action: nil)
    private let retry = NSButton(title: "Reconnect", target: nil, action: nil)
    private let older = NSMenuItem(title: "Load older messages", action: #selector(olderPressed), keyEquivalent: "")
    private let toggle = NSButton(title: "▾ Chat", target: nil, action: nil)
    private let mode = NSPopUpButton(frame: .zero, pullsDown: true)
    private var footerLayout: StationFooterLayout!
    private var editorRow: NSView { footerLayout.slot }
    private var footerDensityKey = ""
    private let ideaRow = NSStackView()
    private let ideaMenu = NSPopUpButton(frame: .zero, pullsDown: true)
    private let ideaSearchButton = NSButton(title: "⌕", target: nil, action: nil)
    private let ideaSearchPopover = NSPopover()
    private var ideaDocument: NSStackView { draftEditor.document }
    private var ideaGeneralHeight: NSLayoutConstraint? { get { draftEditor.generalHeight } set { draftEditor.generalHeight = newValue } }
    private var ideaBlockEditors: [String: IdeaNodeInstructionEditor] { get { draftEditor.blocks } set { draftEditor.blocks = newValue } }
    private var ideaViewID = ""
    private weak var lastIdeaEditor: NSTextView?
    private var ideaReaderOpen = false
    private var ideaSelectedNode: [String: String]?
    private var ideaDetailEditor: IdeaNodeInstructionEditor?
    private var ideaDetailBox: NSView?

    private var lastIdeaComposerHeight: CGFloat = -1
    private weak var ideaDetailCanvas: NSView?
    private var ideaEditorRect: [String: Double]?
    private var ideaInstructionStyle: [String: String]?
    private var ideaAnchorX: NSLayoutConstraint?
    private var ideaAnchorTop: NSLayoutConstraint?
    private var ideaAnchorHeight: NSLayoutConstraint?
    private var ideaAnchorWidth: NSLayoutConstraint?
    private var ideaSessionTitle = "Codex ▾"
    private var ideaDocumentText = ""
    private let ideaCopyDraft = NSMenuItem(title: "Copy draft", action: #selector(copyIdeaDraft), keyEquivalent: "")
    private var ideaGroups: [String: NSMenu] = [:]

    func acceptsIdeaShortcut(canvas: NSView) -> Bool {
        guard isIdea, let window, window.attachedSheet == nil else { return false }
        if let responder = window.firstResponder as? NSView {
            return responder === text || responder === canvas || responder.isDescendant(of: canvas) || responder.isDescendant(of: self)
                || (ideaDetailBox.map { responder.isDescendant(of: $0) } ?? false)
        }
        return false
    }
    private var editorScroll: NSScrollView { draftEditor.scroll }
    private let ideaStatus = NSMenuItem(title: "", action: nil, keyEquivalent: "")
    private var ideaCompact = false
    private weak var ideaPreviousResponder: NSResponder?
    private var ideaPopoverPane: String?
    private let ideaSearch = NSSearchField()
    private let ideaMore = NSPopUpButton(frame: .zero, pullsDown: true)
    private let ideaTheme = NSPopUpButton(frame: .zero, pullsDown: true)
    var paneChoices: (() -> [StationPaneChoice])?
    var choosePane: ((StationPaneChoice, Bool, @escaping @MainActor () -> Void) -> Void)?
    private let paneButton = NSButton(title: "▾", target: nil, action: nil)
    private let pageSlot = NSStackView()
    var historyBar: ((String) -> FileHistoryBar?)?
    var fileInput: (([String:Any]) -> Void)?
    func clearHistoryPrompt(_ prompt: String) {
        if text.string == prompt && !text.hasMarkedText() { onDraft?("") }
    }
    var attachmentRequest: ((PolarTmuxJSONValue) async throws -> PolarTmuxJSONValue)?
    private let attachmentButton = NSButton(title: "", target: nil, action: nil)
    private var attachmentHost = ""
    private var canSendText = false
    private var defaultRecipient = ""
    private var attachmentDrafts: [String: StationAttachments] = [:]
    private var attachmentKey: String? {
        guard genericLease != nil, canAttach || canChooseAgent else { return nil }
        return genericLease?["draft_key"] as? String
    }
    private var agentAttachmentDraft: StationAttachments? {
        guard let key = attachmentKey else { return nil }
        if let existing = attachmentDrafts[key] { return existing }
        let draft = StationAttachments()
        attachmentDrafts[key] = draft
        return draft
    }

    private func refreshAttachments() {
        guard let draft = agentAttachmentDraft else { return }
        let count = draft.paths.count
        attachmentButton.title = " \(count)"
        attachmentButton.isEnabled = !draft.busy && (canAttach || count > 0)
        attachmentButton.setAccessibilityLabel("Attachments \(count)")
        targetButton.isEnabled = canChooseAgent && !draft.busy
        targetButton.title = defaultRecipient
        targetButton.toolTip = targetButton.title
        send.isEnabled = !draft.busy && ((count > 0 && !recipientID.isEmpty) || (count == 0 && canSendText))
        footerLayout.needsLayout = true
    }

    func fileReferences(_ upload: Bool, _ paths: [String], _ ids: [String], _ source: String) {
        guard let draft = agentAttachmentDraft, let key = attachmentKey, !draft.busy,
              let request = attachmentRequest, canAttach, !recipientID.isEmpty, !paths.isEmpty else { return }
        commitDraft()
        let target = recipientID, host = attachmentHost, title = defaultRecipient
        let input = fileInput
        draft.busy = true
        refreshAttachments()
        Task { @MainActor in
            defer { draft.busy = false; refreshAttachments() }
            do {
                var command: [String:PolarTmuxJSONValue] = [
                    "kind":.string(upload ? "prepare_agent_send" : "quote_files"),
                    "target_id":.string(host), "recipient":.string(target),
                    "paths":.array((ids.isEmpty ? paths : []).map(PolarTmuxJSONValue.string)),
                    "download_ids":.array(ids.map(PolarTmuxJSONValue.string))]
                if upload { command["directory"] = draft.folder.map(PolarTmuxJSONValue.string) ?? .null }
                else { command["host"] = .string(source) }
                var response = try await request(.object(command))
                if upload {
                    let rows = try JSONDecoder().decode(StationAttachments.Batch.self, from: JSONEncoder().encode(response)).reviews
                    guard rows.count == paths.count, attachmentKey == key,
                          let items = StationAttachments.review(title, paths, rows, "", quoting: true), attachmentKey == key else {
                        for row in rows { _ = try? await request(.object(["kind":.string("cancel_upload"),"id":.string(row.id)])) }
                        return
                    }
                    response = try await request(.object(["kind":.string("confirm_file_quote"),"items":.array(items)]))
                }
                guard case .object(let fields) = response, let values = fields["paths"] else {
                    throw StationAttachments.error("Missing file paths. Check Transfers.")
                }
                let quoted = try JSONDecoder().decode([String].self, from: JSONEncoder().encode(values))
                if attachmentKey == key { commitDraft() }
                input?(["type":"file_paths", "draft_key":key, "paths":quoted])
            } catch { NSAlert(error: error).runModal() }
        }
    }

    private func acceptLocalFiles(_ draft: StationAttachments) {
        if currentFile != nil {
            let paths = draft.paths
            draft.paths = []
            fileReferences(attachmentHost != "local", paths, [], "local")
        }
        refreshAttachments()
    }

    private func sendFileDraft() -> Bool {
        guard canSendText, let request = attachmentRequest, let draft = agentAttachmentDraft, !draft.busy else { return false }
        commitDraft()
        guard let lease = genericLease else { return false }
        let target = recipientID, host = attachmentHost
        draft.busy = true
        refreshAttachments()
        Task { @MainActor in
            defer { draft.busy = false; refreshAttachments() }
            do {
                let result = try await request(.object(["kind":.string("file_target"), "recipient":.string(target), "target_id":.string(host)]))
                guard case .object(let fields) = result, let value = fields["route"],
                      let current = genericLease, NSDictionary(dictionary: current).isEqual(to: lease) else { return }
                let route = try JSONSerialization.jsonObject(with: JSONEncoder().encode(value))
                fileInput?(["type":"submit_file","lease":lease,"route":route])
            } catch { NSAlert(error: error).runModal() }
        }
        return true
    }

    @objc private func attachmentsPressed() {
        guard let draft = agentAttachmentDraft else { return }
        let menu = NSMenu()
        func add(_ title: String, _ tag: Int) {
            let item = menu.addItem(withTitle: title, action: #selector(editAttachment(_:)), keyEquivalent: "")
            item.target = self
            item.tag = tag
            item.representedObject = draft
        }
        if canAttach { add("Add files…", -1) }
        for (i, path) in draft.paths.enumerated() { add("Remove · " + path, -3 - i) }
        if canAttach {
            menu.addItem(.separator())
            add("Upload to · " + (draft.folder ?? "Session attachments") + "  …", -2)
        }
        menu.popUp(positioning: nil, at: NSPoint(x: 0, y: attachmentButton.bounds.height), in: attachmentButton)
    }

    @objc private func editAttachment(_ item: NSMenuItem) {
        guard let draft = agentAttachmentDraft, draft === item.representedObject as? StationAttachments, !draft.busy else { return }
        switch item.tag {
        case -1:
            let open = NSOpenPanel()
            open.canChooseDirectories = false
            open.allowsMultipleSelection = true
            if open.runModal() == .OK, agentAttachmentDraft === draft, canAttach { draft.add(open.urls); acceptLocalFiles(draft) }
        case -2:
            let alert = NSAlert()
            alert.messageText = "Upload folder on the receiving Host"
            alert.informativeText = "Enter an existing absolute directory or leave blank for the default."
            let field = NSTextField(string: draft.folder ?? "")
            field.frame.size = NSSize(width: 420, height: 24)
            alert.accessoryView = field
            alert.addButton(withTitle: "Use folder")
            alert.addButton(withTitle: "Cancel")
            if alert.runModal() == .alertFirstButtonReturn {
                draft.folder = field.stringValue.isEmpty ? nil : field.stringValue
            }
        default: draft.remove(-3 - item.tag)
        }
        refreshAttachments()
    }

    private func chooseRecipient(_ sending: Bool = false) {
        guard let draft = agentAttachmentDraft, !draft.busy, let request = attachmentRequest, attachmentKey != nil else { return }
        let prompt = text.string
        let paths = draft.paths
        let host = attachmentHost
        let bound = recipientID
        guard sending ? (canAttach && !bound.isEmpty) : canChooseAgent else { return }
        draft.busy = true
        refreshAttachments()
        Task { @MainActor in
            defer { draft.busy = false; refreshAttachments() }
            do {
                let result = try await request(.object(["kind": .string("agent_recipients")]))
                let catalog = try JSONDecoder().decode(StationAttachments.Catalog.self, from: JSONEncoder().encode(result))
                guard agentAttachmentDraft === draft, text.string == prompt else { return }
                let rows = catalog.recipients.filter { $0.available && (!sending || $0.target_id == host) }
                if !sending {
                    let picker = StationRecipientPicker(rows, original: nil, current: nil)
                    guard picker.choose(), let selected = picker.selected, agentAttachmentDraft === draft,
                          host == attachmentHost, canChooseAgent else { return }
                    currentFile?.pick?(selected.key, selected.title, selected.target_id)
                    return
                }
                let matches = rows.filter { $0.key == bound }
                guard matches.count == 1, let recipient = matches.first, recipientID == bound else {
                    throw StationAttachments.error("The bound session is unavailable or ambiguous. Attachments retained.")
                }
                let response = try await request(.object(["kind":.string("prepare_agent_send"), "recipient":.string(recipient.key), "target_id":.string(host),
                    "paths":.array(draft.paths.map(PolarTmuxJSONValue.string)), "download_ids":.array([]),
                    "directory":draft.folder.map(PolarTmuxJSONValue.string) ?? .null]))
                let reviews = try JSONDecoder().decode(StationAttachments.Batch.self, from: JSONEncoder().encode(response)).reviews
                guard reviews.count == paths.count, !reviews.isEmpty, agentAttachmentDraft === draft,
                      text.string == prompt,
                      let items = StationAttachments.review(recipient.title, paths, reviews, prompt),
                      agentAttachmentDraft === draft, recipientID == bound, text.string == prompt else {
                    for row in reviews { _ = try? await request(.object(["kind":.string("cancel_upload"),"id":.string(row.id)])) }
                    return
                }
                let receipt = try await request(.object(["kind":.string("confirm_history_send"),"items":.array(items),"prompt":.string(prompt)]))
                guard case .object(let fields) = receipt, case .object(let upload)? = fields["upload"], upload["phase"] == .string("published") else {
                    throw StationAttachments.error("No publication receipt. Check Transfers before retrying.")
                }
                draft.clear()
                if agentAttachmentDraft === draft {
                    clearHistoryPrompt(prompt)
                }
                if upload["notification"] != .string("accepted") {
                    throw StationAttachments.error("Files published. The message was not confirmed. Check History before sending again.")
                }
            } catch {
                let alert = NSAlert()
                alert.messageText = "Attachments"
                alert.informativeText = error.localizedDescription
                alert.runModal()
            }
        }
    }
    private let pageTitle = NSTextField(labelWithString: "")
    private var restoreEditor = false
    private var targetDetails: [String] = []
    // Catalog updates repaint the same selection without touching the editor or lease.
    func refreshPaneLabel() {
        guard let paneID, let item = paneChoices?().first(where: { $0.id == paneID }) else { return }
        paintPaneLabel(item)
    }

    private func paintPaneLabel(_ item: StationPaneChoice?) {
        paneButton.title = item.map { " \($0.number) ▾" } ?? " ▾"
        paneButton.image = item?.image ?? NSImage(systemSymbolName: "square.split.2x1", accessibilityDescription: nil)
        paneButton.toolTip = item?.label ?? "Switch Pane"
        paneButton.setAccessibilityLabel("Switch Pane · " + (item?.label ?? ""))
        // The Pane projection already knows the original thread while the
        // input engine is still verifying whether this destination can send.
        guard let item, item.kind == "codex", item.id == paneID, genericLease != nil else { return }
        if item.title != "Codex" || targetButton.title == "Shell" {
            defaultRecipient = attachmentHost.isEmpty ? item.title : attachmentHost + " · " + item.title
            targetButton.title = defaultRecipient
            targetButton.toolTip = ([item.title] + targetDetails).joined(separator: " · ")
        }
        pageTitle.stringValue = item.title
    }

    private func updatePaneButton(page: Bool) {
        guard let paneID else { return }
        let item = paneChoices?().first(where: { $0.id == paneID })
        paintPaneLabel(item)
        footerLayout.isHidden = page
        pageSlot.isHidden = !page
        if page {
            pageTitle.stringValue = item?.title ?? ""
            let child = pageTitle
            if pageSlot.arrangedSubviews.first !== child {
                pageSlot.arrangedSubviews.forEach { $0.removeFromSuperview() }
                child.removeFromSuperview()
                pageSlot.addArrangedSubview(child)
            }
        }
        resizeEditor()
    }
    private var panePopover: NSPopover?

    @objc private func openPanes() {
        guard !activeTextEditor.hasMarkedText(), let rows = paneChoices?(), !rows.isEmpty else { return }
        restoreEditor = editorHasFocus
        let popup = NSPopover()
        popup.behavior = .transient
        popup.animates = false
        let view = PaneActions(rows: rows, selected: paneID) { [weak self, weak popup] item in
            guard let self, let item else { popup?.close(); return }
            self.commitDraft()
            switch item.action {
            case .visibility, .reorder, .move:
                self.choosePane?(item, false) { [weak self, weak popup] in
                    guard let self, let popup, self.panePopover === popup, popup.isShown,
                          let host = popup.contentViewController as? NSHostingController<PaneActions> else { return }
                    guard let latest = self.paneChoices?(), latest.isEmpty || latest.first?.tab == item.tab
                    else { popup.close(); return }
                    var updated = host.rootView
                    updated.rows = latest
                    // The editor binding can arrive after the layout change.
                    let active = self.paneID ?? updated.selected
                    let row = latest.first { $0.id == active }
                    let preferred = row?.hidden == false ? active : row?.replacement ?? item.replacement
                    updated.selected = latest.first { !$0.hidden && $0.id == preferred }?.id
                        ?? latest.first { !$0.hidden }?.id
                    host.rootView = updated
                }
            case .select:
                popup?.close()
                self.choosePane?(item, self.restoreEditor) {}
            }
        }
        popup.contentViewController = NSHostingController(rootView: view)
        panePopover = popup
        popup.show(relativeTo: paneButton.bounds, of: paneButton, preferredEdge: .maxY)
    }

    private struct PaneActions: View {
        var rows: [StationPaneChoice]
        var selected: String?
        let finish: (StationPaneChoice?) -> Void
        @State private var cursorID: String?
        @FocusState private var focused: Bool
        private var current: Int { rows.firstIndex { $0.id == (cursorID ?? selected) } ?? 0 }

        var body: some View {
            VStack(spacing: 3) {
                if rows.isEmpty { Text("No Panes in this Tab").foregroundStyle(.secondary).padding(8) }
                ForEach(rows, id: \.id) { row in
                    HStack(spacing: 6) {
                        Button { finish(row) } label: {
                            HStack(spacing: 7) {
                                Image(systemName: "checkmark").opacity(row.id == selected ? 1 : 0)
                                if let image = row.image { Image(nsImage: image) }
                                Text(String(row.number)).monospacedDigit()
                                Text(row.title).lineLimit(1).truncationMode(.middle)
                                Spacer(minLength: 4)
                                if let host = row.host { Text(host).foregroundStyle(.secondary).lineLimit(1).frame(maxWidth: 105, alignment: .trailing) }
                            }.frame(maxWidth: .infinity).contentShape(Rectangle())
                        }.help(row.label).accessibilityLabel(row.label)
                        action(row, row.hidden ? "eye.slash" : "eye", row.visibilityLabel, row.canToggle ? .visibility : nil)
                        action(row, "chevron.up", "Move Up", row.up.map(StationPaneChoice.Action.reorder))
                        action(row, "chevron.down", "Move Down", row.down.map(StationPaneChoice.Action.reorder))
                        Menu {
                            ForEach(row.destinations, id: \.id) { target in
                                Button(target.title) { submit(row, .move(target.id)) }
                            }
                        } label: {
                            Image(systemName: "rectangle.portrait.and.arrow.right").frame(width: 24, height: 24)
                        }.menuStyle(.borderlessButton).menuIndicator(.hidden).fixedSize()
                            .disabled(row.destinations.isEmpty).help("Move to Other Tab")
                            .accessibilityLabel("Move to Other Tab")
                    }
                    .padding(.horizontal, 8).frame(height: 32)
                    .background(rows[current].id == row.id ? Color.accentColor.opacity(0.22) : Color.clear,
                                in: RoundedRectangle(cornerRadius: 6))
                }
            }
            .buttonStyle(.plain).padding(8).frame(width: 480)
            .focusable().focusEffectDisabled().focused($focused).onAppear { focused = true }
            .onMoveCommand { direction in
                guard !rows.isEmpty else { return }
                if direction == .up { cursorID = rows[max(0, current - 1)].id }
                if direction == .down { cursorID = rows[min(rows.count - 1, current + 1)].id }
            }
            .onExitCommand { finish(nil) }
            .onKeyPress(.return) { if !rows.isEmpty { finish(rows[current]) }; return .handled }
        }

        private func action(_ row: StationPaneChoice, _ icon: String, _ label: String,
                            _ value: StationPaneChoice.Action?) -> some View {
            Button { if let value { submit(row, value) } } label: {
                Image(systemName: icon).frame(width: 24, height: 24).contentShape(Rectangle())
            }.disabled(value == nil).help(label).accessibilityLabel(label + " " + row.title)
        }

        private func submit(_ row: StationPaneChoice, _ action: StationPaneChoice.Action) {
            if case .reorder = action { cursorID = row.id }
            if case .visibility = action { cursorID = nil }
            if case .move = action { cursorID = nil }
            var item = row
            item.action = action
            finish(item)
        }
    }

    private let tools = NSPopUpButton(frame: .zero, pullsDown: true)
    private var ideaItems: [String: NSMenuItem] = [:]
    private var isIdea = false
    private var changing = false
    private var sendMode: ChatSendModeV1 = .enter
    private weak var container: TerminalViewContainer?
    private var focusWork: DispatchWorkItem?
    private var expanded = true
    private var closedObserver: NSObjectProtocol?
    private var activeTextEditor: NSTextView { inquiryActive ? inquiryText : text }
    var editorHasFocus: Bool { activeTextEditor.window?.firstResponder === activeTextEditor }
    required init?(coder: NSCoder) { return nil }
    init(dictate: PolarStationDictate) {
        dictateControls = StationDictateControls(dictate: dictate)
        super.init(frame: .zero)
        dictateControls.activateInput = { [weak self] in
            guard let self, let window = self.window, self.paneID != nil, window.isVisible,
                  !self.text.isHiddenOrHasHiddenAncestor else { return }
            self.activeTextEditor.window?.makeFirstResponder(self.activeTextEditor)
        }
        dictateControls.refineContext = { [weak self] in self?.paneID ?? "" }
        dictateControls.refine = { [weak self, weak dictate] in
            guard let self, let dictate, self.paneID != nil else { return }
            let editor = self.isIdea ? self.lastIdeaEditor ?? self.text : self.activeTextEditor
            guard editor.isEditable, !editor.hasMarkedText(), !editor.string.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty else { return }
            let pane = self.paneID, revision = self.dictateRevision, identity = self.dictateInputIdentity
            editor.window?.makeFirstResponder(editor)
            editor.setSelectedRange(NSRange(location: 0, length: (editor.string as NSString).length))
            let lease=self.genericLease,original=editor.string,english=dictate.refineEnglish(contextID:self.paneID ?? "")
            guard let target = StationDictateTarget.editor(editor, applied:{[weak self] result in
                if let lease {self?.onRefined?(lease,original,result,english)}
            }, valid: { [weak self] in
                self?.paneID == pane && self?.dictateRevision == revision && self?.dictateInputIdentity == identity
            }) else { return }
            dictate.refine(target: target, text: editor.string, contextID:self.paneID ?? "",project:self.refineProject)
        }
        text.delegate = self
        inquiryText.isRichText = false; inquiryText.allowsUndo = true; inquiryText.delegate = self
        inquiryText.font = .systemFont(ofSize:14); inquiryText.textContainer?.widthTracksTextView = true
        inquiryText.autoresizingMask = [.width]
        let scroll = editorScroll
        scroll.translatesAutoresizingMaskIntoConstraints = false
        send.target = self; send.action = #selector(sendPressed); send.isEnabled = false
        sendHistory.target = self; sendHistory.action = #selector(openSendHistory)
        sendHistory.isHidden = true
        sendHistory.toolTip = "Send history"
        sendHistory.setAccessibilityLabel("Send history")
        toggle.target = self; toggle.action = #selector(toggleExpanded)
        targetButton.target = self; targetButton.action = #selector(choosePressed)
        targetButton.setContentCompressionResistancePriority(.defaultLow, for: .horizontal)
        targetButton.lineBreakMode = .byTruncatingMiddle
        attachmentButton.target = self
        attachmentButton.action = #selector(attachmentsPressed)
        attachmentButton.isHidden = true
        attachmentButton.image = NSImage(systemSymbolName: "paperclip", accessibilityDescription: "Attachments")
        attachmentButton.widthAnchor.constraint(equalToConstant: 58).isActive = true
        attachmentButton.imagePosition = .imageLeading
        attachmentButton.toolTip = "Add files, remove attachments or change the destination"
        draftEditor.text.registerForDraggedTypes([.fileURL, .png, .tiff, .string])
        draftEditor.text.receive = { [weak self] board in
            guard let self, self.canAttach, let draft = self.agentAttachmentDraft, !draft.busy, draft.receive(board) else { return false }
            self.acceptLocalFiles(draft)
            return true
        }
        quote.target = self; quote.action = #selector(quotePressed); quote.isHidden = true
        quote.toolTip = "Quote selection · ⌘⌥G"
        quote.setAccessibilityLabel("Quote selection")
        retry.target = self; retry.action = #selector(retryPressed); retry.isHidden = true
        retry.toolTip = "Reconnect this conversation; messages are not resent"
        status.lineBreakMode = .byTruncatingTail
        tools.setAccessibilityLabel("More actions")
        tools.addItem(withTitle: "⋯"); older.target = self; older.isEnabled = false
        tools.menu?.autoenablesItems = false; tools.menu?.addItem(older)
        let references = NSMenuItem(title: "Message references…", action: #selector(referencesPressed), keyEquivalent: "")
        references.target = self; tools.menu?.addItem(references)
        let activity = NSMenuItem(title: "Tool activity…", action: #selector(activityPressed), keyEquivalent: "")
        activity.target = self; tools.menu?.addItem(activity)
        let search = NSMenuItem(title: "Search loaded messages…", action: #selector(searchPressed), keyEquivalent: "")
        search.target = self; tools.menu?.addItem(search)
        statusButton.target = self; statusButton.action = #selector(connectionPressed)
        let details = NSStackView(views: [status]); details.orientation = .vertical
        details.edgeInsets = NSEdgeInsets(top: 10, left: 10, bottom: 10, right: 10)
        let controller = NSViewController(); controller.view = details
        statusPopover.contentViewController = controller; statusPopover.behavior = .transient
        mode.addItems(withTitles: ["▾", "Enter sends", "Cmd+Enter sends"]); mode.target = self; mode.action = #selector(modePressed)
        inquiryButton.target = self; inquiryButton.action = #selector(inquiryEntryPressed); inquiryButton.isHidden = true
        ideaAttach.target = self; ideaAttach.action = #selector(attachIdeaReference)
        ideaAttach.title = "Insert node"
        ideaAttach.toolTip = "Insert selected node title and UUID · Cmd+Option+I"
        ideaAttach.setAccessibilityLabel("Insert node")
        ideaReferenceMenu.addItem(withTitle:"References")
        ideaAttach.isHidden = true; ideaReferenceMenu.isHidden = true
        footerLayout = StationFooterLayout(leading: [ideaMenu, targetButton], trailing: [ideaAttach, attachmentButton, quote, tools, dictateControls], primary: send, history: sendHistory, viewport: editorScroll, target: targetButton)
        footerLayout.onDensityChanged = { [weak self] compact in self?.renderDensity(compact) }
        paneButton.target = self
        paneButton.action = #selector(openPanes)
        paneButton.imagePosition = .imageLeading
        paneButton.bezelStyle = .rounded
        pageSlot.orientation = .horizontal
        pageSlot.isHidden = true
        for part in [paneButton as NSView, footerLayout as NSView, pageSlot as NSView] {
            addSubview(part)
            part.translatesAutoresizingMaskIntoConstraints = false
        }
        NSLayoutConstraint.activate([
            paneButton.leadingAnchor.constraint(equalTo: leadingAnchor, constant: 6),
            paneButton.bottomAnchor.constraint(equalTo: bottomAnchor, constant: -6),
            paneButton.widthAnchor.constraint(equalToConstant: 68),
            pageSlot.leadingAnchor.constraint(equalTo: paneButton.trailingAnchor, constant: 6),
            pageSlot.trailingAnchor.constraint(equalTo: trailingAnchor, constant: -6),
            pageSlot.centerYAnchor.constraint(equalTo: centerYAnchor),
            footerLayout.leadingAnchor.constraint(equalTo: paneButton.trailingAnchor), footerLayout.trailingAnchor.constraint(equalTo: trailingAnchor), footerLayout.topAnchor.constraint(equalTo: topAnchor), footerLayout.bottomAnchor.constraint(equalTo: bottomAnchor)])
        ideaRow.orientation = .horizontal; ideaRow.spacing = 6; ideaRow.isHidden = true
        ideaSearch.placeholderString = "Search nodes…"
        ideaSearch.target = self; ideaSearch.action = #selector(ideaSearchChanged)
        ideaSearch.sendsSearchStringImmediately = true
        ideaSearch.setContentCompressionResistancePriority(.defaultLow, for: .horizontal)
        ideaMore.addItem(withTitle: "View"); ideaMore.toolTip = "Idea view and motion preferences"
        ideaMore.menu?.autoenablesItems = false
        ideaTheme.addItem(withTitle: "Theme"); ideaTheme.menu?.autoenablesItems = false
        ideaMenu.addItem(withTitle: "Idea"); ideaMenu.menu?.autoenablesItems = false
        ideaSearchButton.target = self; ideaSearchButton.action = #selector(openIdeaSearch)
        ideaSearchButton.toolTip = "Search nodes"; ideaSearchButton.setAccessibilityLabel("Search nodes")
        for button in [ideaSearchButton] { button.bezelStyle = .rounded }
        for view in [ideaMenu, ideaSearchButton, ideaMore, ideaTheme] { view.isHidden = true }
        let searchController = NSViewController()
        let searchBox = NSStackView(views: [ideaSearch]); searchBox.edgeInsets = NSEdgeInsets(top: 10, left: 10, bottom: 10, right: 10)
        searchController.view = searchBox
        ideaSearch.widthAnchor.constraint(equalToConstant: 280).isActive = true
        ideaSearchPopover.contentViewController = searchController
        ideaSearchPopover.behavior = .transient; ideaSearchPopover.delegate = self
        for (label, action) in [("Connection status…", #selector(connectionPressed)), ("Refresh / reconnect", #selector(retryPressed)), ("Inquiries…", #selector(inquiryEntryPressed))] {
            let item = NSMenuItem(title: label, action: action, keyEquivalent: "")
            item.target = self; tools.menu?.addItem(item)
        }
        let shortcut = NSMenuItem(title: "Send shortcut", action: nil, keyEquivalent: "")
        let shortcuts = NSMenu(); shortcut.submenu = shortcuts
        for (title, value) in [("Enter sends", "enter"), ("Cmd+Enter sends", "modified_enter")] {
            let item = NSMenuItem(title: title, action: #selector(footerShortcutPressed(_:)), keyEquivalent: "")
            item.target = self; item.representedObject = value; shortcuts.addItem(item)
        }
        tools.menu?.addItem(shortcut)
    }
    func attach(to window: NSWindow) {
        guard let target = (window.windowController as? TerminalController)?.terminalViewContainer else { return }
        if container !== target {
            container?.hideStationComposer(); container = target; lastIdeaComposerHeight = -1
            if let closedObserver { NotificationCenter.default.removeObserver(closedObserver) }
            closedObserver = NotificationCenter.default.addObserver(forName: NSWindow.willCloseNotification, object: window, queue: .main) { [weak self, weak window] _ in
                MainActor.assumeIsolated {
                    guard let self else { return }
                    // Closing one native tab must preserve its group's editor.
                    if let remaining = window?.tabbedWindows?.first(where: { $0 !== window }) {
                        self.attach(to: remaining)
                    } else {
                        self.commitDraft(); self.close(); self.onWindowClosed?()
                    }
                }
            }
        }
        resizeEditor()
    }
    func close() {
        focusWork?.cancel(); focusWork=nil
        closeIdeaInstruction()
        closeIdeaPopovers()
        hideInquiry()
        picker?.close(); statusPopover.close(); container?.hideStationComposer(); container = nil
        if let closedObserver { NotificationCenter.default.removeObserver(closedObserver) }; closedObserver = nil
    }
    func clearSelection() {
        sendHistory.isHidden = true
        sendHistoryRows = []
        genericLease = nil; barPolicy = [:]; text.isEditable = true; attachmentButton.isHidden = true; refineProject = nil; conversationContext = nil; targetButton.isEnabled = true; quote.isHidden = true; retry.title = "Reconnect"
        focusWork?.cancel(); focusWork=nil
        hideInquiry()
        dictateRevision = 0
        setIdeaMode(false)
        paneID = nil; currentScope = [:]; channelID = ""
        paintPaneLabel(nil)
        pageTitle.stringValue = ""
        pageSlot.isHidden = true
        footerLayout.isHidden = false
        targetButton.toolTip = "Choose a conversation"
        send.title = "Send"
        changing = true; text.string = ""; changing = false
        targetButton.title = "Choose Channel / Thread…"
        send.isEnabled = false; older.isEnabled = false; retry.isHidden = true
        showStatus("Choose a conversation"); resizeEditor()
    }
    func activate() {
        expanded = true; editorRow.isHidden = false; send.isHidden = inquiryActive; mode.isHidden = isIdea || inquiryActive; toggle.title = isIdea ? "▾ Idea" : "▾ Chat"
        resizeEditor()
        let selected = paneID
        focusWork?.cancel()
        let work = DispatchWorkItem { [weak self] in
            guard let self, self.expanded, self.paneID == selected, self.window?.isKeyWindow == true else { return }
            if let responder=self.window?.firstResponder as? NSView, responder !== self.text && !(responder is Ghostty.SurfaceView) { return }
            self.window?.makeFirstResponder(self.text)
        }
        focusWork=work; DispatchQueue.main.async(execute:work)
    }
    func publishInquiryEnvironment() {
        let foreground = window?.isKeyWindow == true || inquiryPopover.contentViewController?.view.window?.isKeyWindow == true
        onEnvironment?(foreground, activeTextEditor.hasMarkedText())
    }
    func setInquiryText(_ value:String) {
        guard !inquiryText.hasMarkedText(), inquiryText.string != value else {return}
        changing = true; inquiryText.string = value; changing = false
    }
    private func closeInquiryPanel() {
        let returning = inquiryPopover.contentViewController?.view.window?.isKeyWindow == true

        inquiryPopover.close()
        if returning, let window, window.isVisible {
            window.makeKey(); window.makeFirstResponder(text)
        }
    }
    private func hideInquiry() {
        closeInquiryPanel(); inquiryButton.isHidden = true; inquiryActive = false; text.isEditable = true
        if let monitor = inquiryMonitor { NSEvent.removeMonitor(monitor) }; inquiryMonitor = nil
    }
    @objc private func inquiryEntryPressed() {
        commitDraft(); publishInquiryEnvironment(); onInquiry?("inbox", nil, nil)
    }
    private func inquiryLater() { onInquiry?("later", inquiryView["token"] as? String, nil) }
    @objc private func inquiryControlPressed(_ sender: InquiryButton) {
        if let event=NSApp.currentEvent, event.type == .keyDown, event.isARepeat { return }
        onInquiry?(sender.inquiryAction, sender.inquiryToken, sender.inquiryValue)
    }
    func updateInquiry(_ value: [String:Any], focus: Bool) {
        inquiryView = value; inquiryActive = value["active"] as? Bool == true
        send.isHidden=inquiryActive;mode.isHidden=inquiryActive
        let count = value["count"] as? Int ?? 0
        inquiryButton.isHidden = !inquiryActive && count == 0 && value["has_history"] as? Bool != true
        inquiryButton.title = value["entry_title"] as? String ?? "Inquiry"
        text.isEditable = !inquiryActive
        inquiryText.isEditable = inquiryActive && value["editable"] as? Bool == true
        // Inquiry actions live in its native panel; the hidden footer action
        // retains the normal composer caption for restoration.
        if !inquiryActive { setSendMode(sendMode) }
        renderFooterControls()
        let stage = value["stage"] as? String ?? "badge"
        guard stage != "badge", window?.isKeyWindow == true || inquiryPopover.isShown else { closeInquiryPanel(); return }
        let token = value["token"] as? String ?? ""
        var body:[String:Any]=[:]
        for key in ["stage","token","title","question","choices","status","editable","invitations","history"] { if let v=value[key] { body[key]=v } }
        let signature=try? JSONSerialization.data(withJSONObject:body,options:.sortedKeys)
        if inquirySignature == signature && !focus && inquiryPopover.isShown {
            inquiryExtra?.stringValue=value["others_label"] as? String ?? ""; inquiryExtra?.isHidden=count<=1
            updateInquiryPreview(value["task_preview"] as? String ?? "")
            return
        }

        inquirySignature=signature
        // An inactive popover retains its last responder. Rebuilding the task
        // preview while typing must not promote that stale candidate focus.
        let previousIndex = inquiryPopover.contentViewController?.view.window?.isKeyWindow == true
            ? inquiryButtons.firstIndex(where: { $0.window?.firstResponder === $0 }) : nil
        inquiryButtons = []
        inquiryTaskPreview = nil; inquiryPreviewHeight = nil
        let panelWidth = min(760,max(240,(window?.contentView?.bounds.width ?? 800)*0.618))
        let popupWidth = panelWidth
        let listing = stage == "list"
        let prompt = stage == "prompt"
        let routing = value["routing"] as? Bool == true
        func stack()->NSStackView {
            let v=NSStackView();v.orientation = .vertical;v.alignment = .leading;v.spacing=8
            v.edgeInsets=NSEdgeInsets(top:8,left:12,bottom:8,right:12)
            v.widthAnchor.constraint(equalToConstant:panelWidth).isActive=true
            return v
        }
        func label(_ text:String,dim:Bool=false)->NSTextField {
            let v=NSTextField(wrappingLabelWithString:text);v.font = .systemFont(ofSize:12)
            v.preferredMaxLayoutWidth=panelWidth-24;v.widthAnchor.constraint(lessThanOrEqualToConstant:panelWidth-24).isActive=true
            v.isHidden=text.isEmpty;if dim {v.textColor = .secondaryLabelColor};return v
        }
        func button(_ title:String,_ action:String,_ selectedValue:String? = nil)->InquiryButton {
            let b = InquiryButton(title:title,target:self,action:#selector(inquiryControlPressed(_:)))
            b.inquiryAction=action;b.inquiryToken=token;b.inquiryValue=selectedValue;b.setAccessibilityLabel(title)
            inquiryButtons.append(b);return b
        }
        let header=stack(), root=stack(), footer=stack()
        let navigation=NSStackView();navigation.spacing=6
        if listing {
            navigation.addArrangedSubview(button("Pending","inbox"));navigation.addArrangedSubview(button("History","history"))
        } else {navigation.addArrangedSubview(button(value["inbox_label"] as? String ?? "All Inquiries","inbox"))}
        header.addArrangedSubview(navigation)
        let title=label(value["title"] as? String ?? "Inquiry");title.font = .boldSystemFont(ofSize:14);header.addArrangedSubview(title)
        header.addArrangedSubview(label(value["details"] as? String ?? "",dim:true))
        if !listing {
            if routing {root.addArrangedSubview(label(value["task_label"] as? String ?? "",dim:true))}
            if !routing && !prompt {root.addArrangedSubview(label(value["question"] as? String ?? ""))}
            if value["editable"] as? Bool == true {
                let answerScroll = NSScrollView(); answerScroll.hasVerticalScroller = true
                inquiryText.removeFromSuperview(); answerScroll.documentView = inquiryText
                root.addArrangedSubview(answerScroll)
                answerScroll.widthAnchor.constraint(equalToConstant:panelWidth-24).isActive = true
                answerScroll.heightAnchor.constraint(equalToConstant:110).isActive = true
            } else {
                let task=label(value["task_preview"] as? String ?? "");task.isSelectable=true;root.addArrangedSubview(task)
            }
        }
        if !prompt {
            if routing {root.addArrangedSubview(label(value["question"] as? String ?? "",dim:true))}
            for choice in value["choices"] as? [[String:Any]] ?? [] {
                let number=choice["number"] as? Int ?? 0
                let prefix = routing || listing ? "" : (choice["selected"] as? Bool == true ? "● " : "○ ")
                let title="\(prefix)\(number). \(choice["label"] as? String ?? "")"
                let b=button(title,"choose",choice["value"] as? String);b.isEnabled=choice["enabled"] as? Bool == true
                b.widthAnchor.constraint(lessThanOrEqualToConstant:popupWidth-24).isActive=true
                b.cell?.lineBreakMode = .byTruncatingMiddle
                let row=NSStackView();row.orientation = .vertical;row.alignment = .leading;row.spacing=3
                if routing {b.setButtonType(.radio);b.state=choice["selected"] as? Bool == true ? .on : .off}
                else if listing {b.bezelStyle = .inline}
                row.addArrangedSubview(b)
                if routing {
                    row.addArrangedSubview(label(choice["subtitle"] as? String ?? "",dim:true))
                    row.addArrangedSubview(label(choice["reason_text"] as? String ?? ""))
                    if choice["selected"] as? Bool == true {
                        let directory=label(choice["directory"] as? String ?? "",dim:true);directory.isSelectable=true;row.addArrangedSubview(directory)
                        row.addArrangedSubview(label(choice["context"] as? String ?? ""))
                    }
                } else if listing {
                    row.addArrangedSubview(label(choice["context"] as? String ?? ""))
                    row.addArrangedSubview(label(choice["detail"] as? String ?? "",dim:true))
                }
                root.addArrangedSubview(row)
            }
            if routing {
                let alternatives=NSStackView();alternatives.spacing=6
                let other=button(value["recommend_label"] as? String ?? "Other Sessions…","recommend");other.isEnabled=value["can_recommend"] as? Bool == true;alternatives.addArrangedSubview(other)
                if value["can_retry_view"] as? Bool == true {alternatives.addArrangedSubview(button(value["retry_view_label"] as? String ?? "Retry opening","retry_view"))}
                root.addArrangedSubview(alternatives)
                root.addArrangedSubview(label(value["delivery_hint"] as? String ?? "",dim:true))
            }
        }
        let separator=NSBox();separator.boxType = .separator;separator.widthAnchor.constraint(equalToConstant:panelWidth-24).isActive=true;footer.addArrangedSubview(separator)
        if routing && !listing {footer.addArrangedSubview(label(value["destination"] as? String ?? ""))}
        footer.addArrangedSubview(label(value["status"] as? String ?? ""))
        let actions=NSStackView();actions.spacing=6
        if listing {
            if value["history"] as? Bool != true {let dismiss=button("Dismiss pending","dismiss_all");dismiss.isEnabled=count>0;actions.addArrangedSubview(dismiss)}
            actions.addArrangedSubview(button("Load older","older"))
        } else if value["can_restore"] as? Bool == true {actions.addArrangedSubview(button("Restore","restore"))}
        else if value["history"] as? Bool != true {actions.addArrangedSubview(button("Dismiss","dismiss"))}
        actions.addArrangedSubview(button(value["later_label"] as? String ?? "Later","later"))
        let spacer=NSView();spacer.setContentHuggingPriority(.defaultLow,for:.horizontal);actions.addArrangedSubview(spacer)
        if !listing && value["history"] as? Bool != true {
            let primary=button(value[prompt ? "open_label" : "primary_label"] as? String ?? "Open",prompt ? "open" : "submit")
            primary.isEnabled=prompt || value["can_next"] as? Bool == true;actions.addArrangedSubview(primary)
        }
        actions.widthAnchor.constraint(equalToConstant:panelWidth-24).isActive=true;footer.addArrangedSubview(actions)
        header.layoutSubtreeIfNeeded();footer.layoutSubtreeIfNeeded();root.layoutSubtreeIfNeeded()
        let headerHeight=header.fittingSize.height, footerHeight=footer.fittingSize.height
        let bodyHeight=min(max(100,(window?.contentView?.bounds.height ?? 900)-headerHeight-footerHeight-100),max(80,root.fittingSize.height))
        let panelHeight=headerHeight+bodyHeight+footerHeight
        let content=NSView(frame:NSRect(x:0,y:0,width:panelWidth,height:panelHeight))
        for (view,y,height) in [(header,footerHeight+bodyHeight,headerHeight),(footer,CGFloat(0),footerHeight)] {
            view.translatesAutoresizingMaskIntoConstraints=true;view.frame=NSRect(x:0,y:y,width:panelWidth,height:height);content.addSubview(view)
        }
        let scroll=NSScrollView(frame:NSRect(x:0,y:footerHeight,width:panelWidth,height:bodyHeight))
        scroll.drawsBackground=false;scroll.hasVerticalScroller=true
        scroll.documentView=InquiryDocumentView(stack:root,width:panelWidth,minimumHeight:bodyHeight)
        content.addSubview(scroll);inquiryDetailScroll=scroll;inquiryExtra=nil
        let controller=NSViewController();controller.view=content;inquiryPopover.contentViewController=controller
        // Editing in the positioning window must keep this interaction open.
        // Rust's Later/Escape and pane/window lifecycle own its dismissal.
        inquiryPopover.delegate = self
        inquiryPopover.behavior = .applicationDefined
        inquiryPopover.contentSize=content.frame.size
        if !inquiryPopover.isShown && !activeTextEditor.hasMarkedText() { inquiryPopover.show(relativeTo:tools.bounds,of:tools,preferredEdge:.maxY) }
        if focus || previousIndex != nil {
            DispatchQueue.main.async { [weak self] in
                guard let self, self.inquiryView["token"] as? String == token, !self.activeTextEditor.hasMarkedText(), self.inquiryPopover.isShown else { return }
                guard self.window?.isKeyWindow == true || self.inquiryPopover.contentViewController?.view.window?.isKeyWindow == true else { return }
                if focus && self.inquiryView["editable"] as? Bool == true { self.activeTextEditor.window?.makeKey(); self.activeTextEditor.window?.makeFirstResponder(self.activeTextEditor) }
                else { let i=focus ? (self.inquiryButtons.firstIndex(where:{$0.inquiryAction=="open" || $0.inquiryAction=="choose" || $0.inquiryAction=="inspect"}) ?? 0) : (previousIndex ?? 0); if self.inquiryButtons.indices.contains(i) { let b=self.inquiryButtons[i]; b.window?.makeKey(); b.window?.makeFirstResponder(b); b.scrollToVisible(b.bounds) } }
            }
        }
        if inquiryMonitor == nil {
            inquiryMonitor=NSEvent.addLocalMonitorForEvents(matching:.keyDown) { [weak self] event in
                guard let self,self.inquiryPopover.isShown,let popup=self.inquiryPopover.contentViewController?.view.window,
                      event.window === popup || (event.window === self.window && popup.isKeyWindow) else { return event }
                if self.editorHasFocus { return event }
                if event.keyCode == 53 { self.inquiryLater(); return nil }
                if event.modifierFlags.contains(.command) && event.keyCode == 36 { if self.inquiryActive && !event.isARepeat { self.sendPressed() };return nil }
                if !event.modifierFlags.intersection([.command,.option,.control]).isEmpty { return event }
                let enabled=self.inquiryButtons.filter(\.isEnabled)
                guard !enabled.isEmpty else { return event }
                let selected=enabled.firstIndex(where:{$0.window?.firstResponder === $0}) ?? 0
                if event.keyCode == 125 || event.keyCode == 126 {
                    let next=(selected+(event.keyCode == 125 ? 1 : enabled.count-1)) % enabled.count
                    enabled[next].window?.makeFirstResponder(enabled[next]);enabled[next].scrollToVisible(enabled[next].bounds);return nil
                }
                if event.keyCode == 36 { if !event.isARepeat { enabled[selected].performClick(nil) };return nil }
                if let c=event.charactersIgnoringModifiers,let digit=Int(c),digit>0 {
                    let choices=enabled.filter{$0.inquiryAction == (self.inquiryView["stage"] as? String == "list" && self.inquiryButtons.contains(where:{$0.inquiryAction=="inspect"}) ? "inspect" : "choose")}
                    if choices.indices.contains(digit-1) { if !event.isARepeat { choices[digit-1].performClick(nil) };return nil }
                }
                return event
            }
        }
    }
    private func updateInquiryPreview(_ preview:String) {
        guard let task=inquiryTaskPreview, task.string != preview else { return }
        // Draft typing changes only preview content. Replacing the popover's
        // controller here would make its read-only NSTextView the responder.
        let wasHidden=task.enclosingScrollView?.isHidden == true
        task.string=preview; task.enclosingScrollView?.isHidden=preview.isEmpty
        let height=min(120,max(38,CGFloat(preview.components(separatedBy:"\n").count)*18))
        guard inquiryPreviewHeight?.constant != height || wasHidden != preview.isEmpty else { return }
        inquiryPreviewHeight?.constant=height
        guard let content=inquiryDetailScroll,
              let document=content.documentView as? InquiryDocumentView else { return }
        document.measure(minimumHeight:content.contentSize.height)
    }
    func commitDraft() {
        guard paneID != nil, barPolicy["mode"] as? String != "transfers" else { return }
        let editor = inquiryActive ? inquiryText : text
        editor.unmarkText()
        if !editor.hasMarkedText() { onDraft?(editor.string) }
    }
    @objc private func toggleExpanded() {
        expanded.toggle(); toggle.title = isIdea ? (expanded ? "▾ Idea" : "▸ Idea") : (expanded ? "▾ Chat" : "▸ Chat")
        resizeEditor(); if expanded { window?.makeFirstResponder(text) }
    }
    func updateGeneric(_ view: [String:Any]) {
        hideInquiry()
        guard let lease = view["lease"] as? [String:Any] else { return }
        update(view)
        genericLease = lease
        barPolicy = view["bar"] as? [String:Any] ?? [:]
        refineProject = view["project"] as? String
        conversationContext = view["conversation_context"] as? String
        let sendLabel=view["send_label"] as? String ?? "Send"
        send.title = sendLabel; setSendMode(sendMode)
        tools.isHidden = false
        quote.isHidden = false
        retry.isHidden = view["can_refresh"] as? Bool != true
        retry.title = "↻"
        retry.toolTip = "Refresh sending status"
        retry.setAccessibilityLabel("Refresh sending status")
        targetButton.title = view["target_label"] as? String ?? "Shell"
        targetDetails = ["target_host", "target_status", "unavailable"].compactMap { view[$0] as? String }.filter { !$0.isEmpty }
        targetButton.toolTip = ([targetButton.title] + targetDetails).joined(separator: " · ")
        targetButton.isEnabled = false
        toggle.isHidden = true
        expanded = true
        editorRow.isHidden = false
        text.setAccessibilityLabel("Pane input")
        let page = view["target_kind"] as? String == "page"
        quote.title = "❞"
        quote.action = #selector(quotePressed)
        quote.image = nil
        quote.imagePosition = .noImage
        quote.toolTip = "Quote selection · ⌘⌥G"
        quote.setAccessibilityLabel("Quote selection")
        let file = paneID.flatMap { historyBar?($0) } != nil
        canSendText = send.isEnabled
        attachmentHost = barPolicy["host"] as? String ?? ""
        let title = barPolicy["title"] as? String ?? ""
        defaultRecipient = file ? (title.isEmpty ? "Choose recipient…" : title) : (attachmentHost.isEmpty ? "" : attachmentHost + " · ") + targetButton.title
        attachmentButton.isHidden = false
        attachmentButton.isEnabled = false
        attachmentButton.title = " 0"
        quote.isEnabled = barPolicy["quote"] as? Bool == true
        text.isEditable = barPolicy["edit"] as? Bool == true
        sendHistory.isHidden = false
        if file { sendHistory.isEnabled = false }
        if let source = currentFile, source.mode == "transfers" {
            targetButton.title = "Transfers"
            text.string = source.taskStatus
            send.title = source.taskLabel.isEmpty ? "Send" : source.taskLabel
            send.isEnabled = source.taskAction != nil
        }
        if let source = currentFile {
            let reason = barPolicy["file_quote_reason"] as? String ?? "Choose a recipient first."
            let upload = barPolicy["file_upload"] as? Bool == true
            if source.quoteReason != reason { source.quoteReason = reason }
            if source.canUpload != upload { source.canUpload = upload }
        }
        renderFooterControls()
        updatePaneButton(page: page && !file)
        refreshAttachments()
    }
    func update(_ effect: [String: Any]) {
        updateSendHistory(effect)
        genericLease = nil; barPolicy = [:]; text.isEditable = true; attachmentButton.isHidden = true; refineProject = nil; conversationContext = nil; targetButton.isEnabled = true; quote.isHidden = true; retry.title = "Reconnect"
        dictateRevision = (effect["draft_revision"] as? NSNumber)?.uint64Value ?? 0
        setIdeaMode(false)
        send.title = "Send"
        text.toolTip = sendMode == .enter ? "Enter sends; Shift+Enter inserts newline" : "Cmd+Enter sends; Enter inserts newline"
        if paneID != effect["pane_id"] as? String { focusWork?.cancel(); focusWork=nil }
        paneID = effect["pane_id"] as? String
        currentScope = effect["scope"] as? [String: Any] ?? [:]; channelID = effect["channel_id"] as? String ?? ""
        let channelTitle = effect["channel_title"] as? String ?? ""
        targetButton.title = "\(effect["target_title"] as? String ?? "Polar") › \(channelTitle.isEmpty ? "Channel" : channelTitle) › \(effect["thread_title"] as? String ?? "Thread") ▾"
        targetButton.toolTip = targetButton.title
        targetButton.title = (effect["thread_title"] as? String ?? "Untitled conversation") + " ▾"
        if effect["kind"] as? String == "chat" { updatePaneButton(page: false) }
        text.setAccessibilityLabel("Message \(effect["thread_title"] as? String ?? "Thread") · Chat target")
        if inquiryActive, let incoming = effect["text"] as? String { setInquiryText(incoming) }
        if !inquiryActive, let incoming = effect["text"] as? String, incoming != text.string, !text.hasMarkedText() {
            changing = true; text.string = incoming; changing = false
        }
        send.isEnabled = effect["can_send"] as? Bool == true
        older.isEnabled = effect["can_load_older"] as? Bool == true
        retry.isHidden = effect["can_reconnect"] as? Bool != true
        let message = effect["status"] as? String ?? ""
        let connection = effect["connection"] as? String ?? "offline"
        showStatus(message.isEmpty ? (connection == "live" ? "Connected" : connection) : message)
        renderFooterControls(); resizeEditor()
    }
    private func updateSendHistory(_ effect: [String: Any]) {
        sendHistoryRows = effect["send_history"] as? [[String: Any]] ?? []
        sendHistory.isHidden = effect["send_history"] == nil
        sendHistory.isEnabled = !sendHistoryRows.isEmpty
    }
    @objc private func openSendHistory() {
        let menu = NSMenu()
        menu.autoenablesItems = false
        for row in sendHistoryRows {
            guard let status = row["status"] as? String, let preview = row["preview"] as? String,
                  let action = row["action"] as? String, let intent = row["intent"] as? String else { continue }
            let title = action.isEmpty ? "\(status) · \(preview)" : "\(action) · \(status) · \(preview)"
            let item = NSMenuItem(title: title, action: #selector(chooseSendHistory(_:)), keyEquivalent: "")
            item.target = self
            if let lease = genericLease {
                item.representedObject = ["type": "recover_send", "lease": lease, "intent": intent] as [String: Any]
            } else if let paneID {
                item.representedObject = ["type": "recover_content_send", "pane_id": paneID,
                                          "draft_revision": dictateRevision, "intent": intent] as [String: Any]
            }
            item.isEnabled = !action.isEmpty
            menu.addItem(item)
        }
        menu.popUp(positioning: nil, at: NSPoint(x: 0, y: sendHistory.bounds.minY), in: sendHistory)
    }
    @objc private func chooseSendHistory(_ item: NSMenuItem) {
        guard let request = item.representedObject as? [String: Any] else { return }
        onSendHistory?(request)
    }
    private func setIdeaMode(_ value: Bool) {
        if isIdea != value { lastIdeaEditor = nil; closeIdeaPopovers(); leaveIdeaInstruction() }
        draftEditor.setIdeaDocument(value)
        isIdea = value; ideaRow.isHidden = !value; targetButton.isHidden = false
        ideaAttach.isHidden = !value; ideaReferenceMenu.isHidden = true
        toggle.isHidden = true; statusButton.isHidden = true
        ideaMenu.isHidden = !value
        for view in [ideaSearchButton, ideaMore, ideaTheme] { view.isHidden = true }
        if value { ideaRow.isHidden = true; statusButton.isHidden = true; send.title = "Send" }
        tools.isHidden = false; mode.isHidden = value || inquiryActive; send.isHidden = inquiryActive

        toggle.title = value ? (expanded ? "▾ Idea" : "▸ Idea") : (expanded ? "▾ Chat" : "▸ Chat")
    }
    func updateIdea(_ effect: [String: Any]) {
        updateSendHistory(effect)
        genericLease = nil; barPolicy = [:]; text.isEditable = true; attachmentButton.isHidden = true; refineProject = nil; conversationContext = nil; targetButton.isEnabled = true; quote.isHidden = true; retry.title = "Reconnect"
        dictateRevision = (effect["draft_revision"] as? NSNumber)?.uint64Value ?? 0
        hideInquiry()
        let changed = paneID != effect["pane_id"] as? String
        if changed {
            lastIdeaEditor = nil
            closeIdeaPopovers(); leaveIdeaInstruction()
            for editor in ideaBlockEditors.values { ideaDocument.removeArrangedSubview(editor); editor.removeFromSuperview() }
            ideaBlockEditors.removeAll()
        }
        setIdeaMode(true); paneID = effect["pane_id"] as? String
        ideaViewID = effect["view_id"] as? String ?? ""
        ideaDocumentText = effect["document_text"] as? String ?? ""
        ideaCopyDraft.isEnabled = !ideaDocumentText.isEmpty
        currentScope = [:]; channelID = ""; retry.isHidden = true; send.isEnabled = effect["can_send"] as? Bool == true
        canOpenIdeaSession = effect["can_open_session"] as? Bool == true
        hasIdeaBinding = effect["binding_id"] as? String != nil
        ideaReferences = effect["references"] as? [[String:Any]] ?? []
        ideaSessionTitle = (effect["target_label"] as? String ?? "Bind Codex…") + " ▾"
        updatePaneButton(page: false)
        targetButton.title = ideaSessionTitle
        targetButton.toolTip = ideaSessionTitle + " · " + (effect["status"] as? String ?? "Codex session for this Idea Pane")
        rebuildIdeaReferences()
        ideaSelectedNode = effect["selected_node"] as? [String: String]
        ideaAttach.isEnabled = !(ideaSelectedNode?["node_uuid"] ?? "").isEmpty
        updateIdeaDocument(effect["node_blocks"] as? [[String: String]] ?? [])
        if changed { ideaSearch.stringValue = ""; picker?.close(); statusPopover.close() }
        if inquiryActive, let incoming = effect["text"] as? String { setInquiryText(incoming) }
        if !inquiryActive, let incoming = effect["text"] as? String, incoming != text.string, !text.hasMarkedText() {
            changing = true; text.string = incoming; changing = false
        }
        text.setAccessibilityLabel(effect["placeholder"] as? String ?? "Idea Tree instruction")
        text.toolTip = effect["placeholder"] as? String
        let controls = effect["controls"] as? [[String: Any]] ?? []
        let keys = Set(controls.compactMap { control -> String? in
            guard let action = control["action"] as? String else { return nil }
            let query = control["query"] as? String ?? ""
            return query.isEmpty ? action : action + "\u{1f}" + query
        })
        for key in Array(ideaItems.keys) where !keys.contains(key) {
            if let item = ideaItems.removeValue(forKey: key) { item.menu?.removeItem(item) }
        }
        for control in controls {
            guard let action = control["action"] as? String, let label = control["label"] as? String else { continue }
            let query = control["query"] as? String ?? ""
            let key = query.isEmpty ? action : action + "\u{1f}" + query
            let item = ideaItems[key] ?? NSMenuItem(title: label, action: #selector(ideaMenuPressed(_:)), keyEquivalent: "")
            if ideaItems[key] == nil {
                item.target = self; item.representedObject = ["action": action, "query": query]
                ideaActionMenu(action, group: control["group"] as? String ?? "").addItem(item)
                ideaItems[key] = item
            }
            item.title = action == "back" ? "Back" : action == "forward" ? "Forward" : label
            let tooltip = control["tooltip"] as? String ?? ""
            item.toolTip = tooltip.isEmpty ? nil : tooltip
            item.isEnabled = control["enabled"] as? Bool == true
            item.state = control["active"] as? Bool == true ? .on : .off
        }

        if ideaStatus.menu == nil {
            ideaMenu.menu?.addItem(.separator())
            ideaCopyDraft.target = self; tools.menu?.addItem(ideaCopyDraft)
            let search = NSMenuItem(title: "Search nodes…", action: #selector(openIdeaSearch), keyEquivalent: "")
            search.target = self; ideaMenu.menu?.addItem(search)
            let edit = NSMenuItem(title: "Edit instruction…", action: #selector(editSelectedInstruction), keyEquivalent: "")
            edit.target = self; tools.menu?.addItem(edit)
            let check = NSMenuItem(title: "Refresh sending status", action: #selector(checkIdeaReceipt), keyEquivalent: "")
            check.target = self; tools.menu?.addItem(check)
            let session = NSMenuItem(title: "Show original session", action: #selector(showIdeaSession), keyEquivalent: "")
            session.target = self; tools.menu?.addItem(session)
            let unbind = NSMenuItem(title: "Unbind session", action: #selector(bindIdeaSession(_:)), keyEquivalent: "")
            unbind.target = self; tools.menu?.addItem(unbind)
            tools.menu?.addItem(ideaStatus)
        }
        tools.menu?.items.first(where: { $0.action == #selector(checkIdeaReceipt) })?.isHidden = effect["can_check_receipt"] as? Bool != true
        ideaStatus.title = effect["status"] as? String ?? "Local preview"; ideaStatus.isEnabled = false
        ideaSearch.isEnabled = effect["can_search"] as? Bool == true
        ideaSearchButton.isEnabled = ideaSearch.isEnabled
        renderFooterControls()
        showStatus(effect["status"] as? String ?? "")
        statusButton.title = "●"
        statusButton.setAccessibilityLabel("Codex instruction status")
        resizeEditor()
    }
    override func hitTest(_ point: NSPoint) -> NSView? {
        let hit = super.hitTest(point)
        return hit === self ? nil : hit
    }
    override func layout() { super.layout(); resizeEditor() }
    private func ideaActionMenu(_ action: String, group explicitGroup: String = "") -> NSMenu {
        if action == "open_files", let menu = ideaMenu.menu { return menu }
        let group: String
        if !explicitGroup.isEmpty { group = explicitGroup }
        else if action == "open_files" || action == "open_source" { group = "Files" }
        else if (action.hasPrefix("theme_") || action == "select_theme") { group = "Theme" }
        else if ["back","forward","locate","read","fit","focus_this_node"].contains(action) { group = "Navigate" }
        else if ["navigation_animation","frame_endpoints","path_feedback","camera_inertia","node_elasticity","reduce_motion","connection_flow"].contains(action) { group = "Motion" }
        else { group = "View" }
        if let menu = ideaGroups[group] { return menu }
        let menu = NSMenu(title: group); menu.autoenablesItems = false
        let item = NSMenuItem(title: group, action: nil, keyEquivalent: ""); item.submenu = menu
        ideaMenu.menu?.addItem(item); ideaGroups[group] = menu
        return menu
    }
    private func renderDensity(_ compact:Bool) {
        ideaCompact = compact
        ideaMenu.title = compact ? "☰" : "Idea"
        ideaAttach.title = compact ? "+" : "Insert node"
        if isIdea { targetButton.title = ideaSessionTitle }
    }
    private func renderFooterControls() {
        let key = isIdea ? "idea" : genericLease == nil ? "chat" : "generic"
        if footerDensityKey != key {
            footerDensityKey = key
            renderDensity(false)
            footerLayout.configureTargetSlot(normalWidth:isIdea ? 140 : 200)
        }
        renderDensity(footerLayout.compact)
        // Overflow items may change state, never row geometry.
        for item in tools.menu?.items ?? [] {
            if item.action == #selector(retryPressed) { item.isEnabled = !retry.isHidden }
            if item.action == #selector(inquiryEntryPressed) { item.isEnabled = !isIdea && hasInquiry }
            if let action = item.action, [#selector(referencesPressed), #selector(activityPressed), #selector(olderPressed), #selector(searchPressed)].contains(action) { item.isHidden = isIdea || genericLease != nil }
            if item.title == "Send shortcut" { item.isHidden = isIdea || inquiryActive }
        }
    }
    @objc private func footerShortcutPressed(_ item: NSMenuItem) {
        onMode?(item.representedObject as? String == "enter" ? .enter : .modifiedEnter)
    }
    private func closeIdeaPopovers() {
        ideaPopoverPane = nil
        ideaMore.menu?.cancelTracking(); ideaTheme.menu?.cancelTracking()
        ideaSearchPopover.close()
    }
    func focusIdeaSearch() { if isIdea { openIdeaSearch() } }
    @objc private func openIdeaSearch() {
        guard isIdea, ideaSearch.isEnabled else { return }
        ideaPreviousResponder = window?.firstResponder; ideaPopoverPane = paneID
        ideaSearchPopover.show(relativeTo: ideaMenu.bounds, of: ideaMenu, preferredEdge: .maxY)
        ideaSearch.window?.makeFirstResponder(ideaSearch)
    }
    func popoverDidClose(_ notification: Notification) {
        if isIdea, paneID == ideaPopoverPane, window?.isKeyWindow == true {
            window?.makeFirstResponder(ideaPreviousResponder ?? text)
        }
        ideaPopoverPane = nil
    }
    @objc private func ideaPressed(_ sender: NSButton) { if let action = sender.identifier?.rawValue { onIdeaAction?(action, "") } }
    @objc private func ideaMenuPressed(_ sender: NSMenuItem) { if let intent = sender.representedObject as? [String: String], let action = intent["action"] { onIdeaAction?(action, intent["query"] ?? "") } else if let action = sender.representedObject as? String { onIdeaAction?(action, "") } }
    @objc private func ideaSearchChanged() { onIdeaAction?("search", ideaSearch.stringValue) }
    func showStatus(_ message: String) {
        status.stringValue = message; statusButton.toolTip = message
        statusButton.title = "●"
        statusButton.setAccessibilityLabel(message.isEmpty ? "Not connected" : message)
        statusButton.lineBreakMode = .byTruncatingTail
        statusButton.setContentCompressionResistancePriority(.defaultLow, for: .horizontal)
    }
    @objc private func connectionPressed() { statusPopover.show(relativeTo: tools.bounds, of: tools, preferredEdge: .maxY) }
    func setSendMode(_ value: ChatSendModeV1) {
        sendMode = value; mode.item(at: 1)?.state = value == .enter ? .on : .off; mode.item(at: 2)?.state = value == .modifiedEnter ? .on : .off; mode.selectItem(at: 0)
        // Global Chat preferences also reach Idea and Inquiry composers.
        // They must not replace those modes' action or change the input width.

        if !isIdea && !inquiryActive { text.toolTip = value == .enter ? "Enter sends; Shift+Enter inserts newline" : "Cmd+Enter sends; Enter inserts newline" }
    }
    private func resizeEditor() {
        let height = pageSlot.isHidden ? draftEditor.preferredHeight() : 30
        footerLayout.setDraftPreferredHeight(height)
        if abs(lastIdeaComposerHeight - height - 10) > 0.5 {
            lastIdeaComposerHeight = height + 10
            container?.showStationComposer(self, height: height + 10)
        }
    }
    func textDidBeginEditing(_ notification: Notification) {
        if isIdea, notification.object as? NSTextView === text { lastIdeaEditor = text }
    }
    func textViewDidChangeSelection(_ notification: Notification) {
        if isIdea, notification.object as? NSTextView === text { lastIdeaEditor = text }
    }
    func textDidChange(_ notification: Notification) {
        publishInquiryEnvironment()
        let editor = notification.object as? NSTextView ?? text
        if paneID != nil && !changing && !editor.hasMarkedText() { onDraft?(editor.string) }
        if editor === text { resizeEditor() }
    }
    func textView(_ textView: NSTextView, doCommandBy selector: Selector) -> Bool {

        if inquiryActive && selector == #selector(NSResponder.cancelOperation(_:)) && !textView.hasMarkedText() { inquiryLater(); return true }
        if selector == #selector(NSResponder.cancelOperation(_:)) && !textView.hasMarkedText() {
            onExit?()
            return true
        }
        let event = NSApp.currentEvent
        let keypadNewline = event?.keyCode == 76
            && selector == NSSelectorFromString("insertNewlineIgnoringFieldEditor:")
        guard (selector == #selector(NSResponder.insertNewline(_:)) || keypadNewline),
              !textView.hasMarkedText() else { return false }
        if inquiryActive {
            guard event?.modifierFlags.intersection([.command,.option,.control,.shift]) == [.command] else { return false }
            if event?.isARepeat != true { sendPressed() }; return true
        }
        let flags = event?.modifierFlags.intersection(.deviceIndependentFlagsMask) ?? []
        if flags.contains(.shift) || flags.contains(.option) || flags.contains(.control) { return false }
        if (isIdea || sendMode == .modifiedEnter) && !flags.contains(.command) { return false }
        sendPressed(); return true
    }
    @objc private func modePressed() { onMode?(mode.indexOfSelectedItem == 1 ? .enter : .modifiedEnter) }
    @objc private func choosePressed() {
        if genericLease != nil { if canChooseAgent { chooseRecipient() }; return }
        if isIdea { onChooseIdea?() } else { onChoose?(paneID) }
    }
    @objc private func bindIdeaSession(_ item:NSMenuItem) {
        onIdeaInput?(["type":"idea_bind","binding_id":item.representedObject ?? NSNull()])
    }
    @objc private func checkIdeaReceipt() { onIdeaInput?(["type":"idea_check_receipt"]) }
    @objc private func showIdeaSession() {onIdeaInput?(["type":"idea_show_session"])}
    @objc private func attachIdeaReference() { insertIdeaNode() }
    func insertIdeaNode() {
        guard let node = ideaSelectedNode, let uuid = node["node_uuid"], !uuid.isEmpty else { return }
        let insertion = "\(node["title"] ?? "Node")（\(uuid)）"
        let focused = (window?.firstResponder as? NSTextView).flatMap { ownsIdeaEditor($0) ? $0 : nil }
        let saved = lastIdeaEditor.flatMap { ownsIdeaEditor($0) ? $0 : nil }
        let target = focused ?? saved ?? text
        guard !target.hasMarkedText() else { return }
        lastIdeaEditor = target
        target.window?.makeFirstResponder(target)
        target.insertText(insertion, replacementRange: target.selectedRange())
    }
    private func ownsIdeaEditor(_ candidate: NSTextView) -> Bool {
        candidate === text || ideaBlockEditors.values.contains(where: { $0.editor === candidate }) || ideaDetailEditor?.editor === candidate
    }
    func dictateEditorTarget(_ editor:NSTextView, preserveSelection:Bool=false)->StationDictateTarget? {
        let pane=paneID, revision=dictateRevision, identity=dictateInputIdentity, lease=genericLease
        let target=StationDictateTarget.editor(editor,preserveSelection:preserveSelection,includeContext:dictateControls.dictate?.collectsContext == true,valid:{[weak self] in
            self?.paneID==pane && self?.dictateRevision==revision && self?.dictateInputIdentity==identity
        })
        if editor === text, let lease {
            target?.sourceApplied = {[weak self,weak editor] source in
                guard let self,let editor else{return}
                self.onDictated?(lease,source,editor.string)
            }
        }
        if editor === text {
            target?.submit = {[weak self] _ in (self?.submitEditorDraft() ?? false)}
        }
        return target
    }
    func dictateDefaultTarget(node: Bool) -> StationDictateTarget? {
        let identity = paneID, viewID = ideaViewID, revision = dictateRevision, inputIdentity = dictateInputIdentity
        if node, isIdea, let selected = ideaSelectedNode, let uuid = selected["node_uuid"], !uuid.isEmpty {
            let original = ideaBlockEditors[uuid]?.editor.string ?? ""
            return StationDictateTarget(kind: "idea_node", context: dictateControls.dictate?.collectsContext == true ? String((selected["title"] ?? "").prefix(1024)) + "\n" + String(original.prefix(1024)) : "") { [weak self] text in
                guard let self, self.window != nil, self.paneID == identity, self.ideaViewID == viewID, self.dictateRevision == revision,
                      self.ideaSelectedNode?["node_uuid"] == uuid,
                      (self.ideaBlockEditors[uuid]?.editor.string ?? "") == original else { return .unchanged }
                let inserted = original + (original.isEmpty || original.hasSuffix("\n") ? "" : "\n") + text
                self.setDictateNode(uuid, title: selected["title"] ?? "Node", view: viewID, text: inserted)
                return self.ideaBlockEditors[uuid]?.editor.string == inserted ? .applied : .unknown
            }
        }
        guard activeTextEditor.isEditable else { return nil }
        activeTextEditor.window?.makeFirstResponder(activeTextEditor)
        return StationDictateTarget.editor(activeTextEditor, kind: "default_editor", includeContext:dictateControls.dictate?.collectsContext == true, valid: { [weak self] in self?.paneID == identity && self?.dictateRevision == revision && self?.dictateInputIdentity == inputIdentity })
    }
    private func setDictateNode(_ uuid: String, title: String, view: String, text: String) {
        guard ideaViewID == view else { return }
        let old = ideaBlockEditors[uuid]?.editor.string ?? ""
        undoManager?.registerUndo(withTarget: self) { target in target.setDictateNode(uuid, title: title, view: view, text: old) }
        onIdeaInput?(["type":"idea_node_instruction", "view_id":view, "node_uuid":uuid, "title":title, "text":text])
    }
    func setIdeaReaderOpen(_ value: Bool) {
        ideaReaderOpen = value
        if !value { closeIdeaInstruction() }
    }
    private func updateIdeaDocument(_ blocks: [[String: String]]) {
        let ids = Set(blocks.compactMap { $0["node_uuid"] })
        for id in Array(ideaBlockEditors.keys) where !ids.contains(id) {
            if let editor = ideaBlockEditors.removeValue(forKey: id) { ideaDocument.removeArrangedSubview(editor); editor.removeFromSuperview() }
        }
        for block in blocks {
            guard let id = block["node_uuid"] else { continue }
            let editor = ideaBlockEditors[id] ?? makeNodeEditor(block, detail: false)
            if ideaBlockEditors[id] == nil {
                ideaBlockEditors[id] = editor; ideaDocument.addArrangedSubview(editor)
                editor.widthAnchor.constraint(equalTo: ideaDocument.widthAnchor).isActive = true
            }
            editor.update(block)
        }
        if ideaReaderOpen, let detail = ideaDetailEditor, let selected = ideaSelectedNode?["node_uuid"], selected != detail.nodeID, let canvas = ideaDetailCanvas {
            editIdeaInstruction(in: canvas)
        }
        if let detail = ideaDetailEditor {
            detail.update(blocks.first(where: { $0["node_uuid"] == detail.nodeID }) ?? ["node_uuid": detail.nodeID, "title": detail.nodeTitle, "text": ""])
        }
    }
    private func makeNodeEditor(_ block: [String: String], detail: Bool) -> IdeaNodeInstructionEditor {
        let editor = IdeaNodeInstructionEditor(block: block, detail: detail)
        let identity = paneID
        let viewIdentity = ideaViewID
        editor.onFocus = { [weak self, weak editor] in
            guard let self, let editor, self.paneID == identity, self.ideaViewID == viewIdentity else { return }
            self.lastIdeaEditor = editor.editor
        }
        editor.onChange = { [weak self, weak editor] in
            guard let self, let editor, self.paneID == identity else { return }
            self.onIdeaInput?(["type":"idea_node_instruction", "view_id":viewIdentity, "node_uuid":editor.nodeID, "title":editor.nodeTitle, "text":editor.editor.string])
            self.resizeEditor()
        }
        editor.onRemove = { [weak self, weak editor] in
            guard let self, let editor, self.paneID == identity else { return }
            self.onIdeaInput?(["type":"idea_node_instruction", "view_id":viewIdentity, "node_uuid":editor.nodeID, "title":editor.nodeTitle, "text":"", "remove":true])
        }
        editor.onReview = { [weak self, weak editor] in
            guard let self, let editor else { return }
            let id = editor.nodeID; self.closeIdeaInstruction(notifyScene: true)
            if let body = self.ideaBlockEditors[id] {
                self.lastIdeaEditor = body.editor
                body.scrollToVisible(body.bounds); body.window?.makeFirstResponder(body.editor)
            } else { self.window?.makeFirstResponder(self.text) }
        }
        editor.onSend = { [weak self] in self?.sendPressed() }
        editor.onLocate = { [weak self, weak editor] in
            guard let self, let editor else { return }
            self.onNativeIdeaCommand?("locate_node", editor.nodeID)
        }
        editor.onClose = { [weak self] in self?.closeIdeaInstruction(notifyScene: true) }
        return editor
    }
    @objc private func copyIdeaDraft() {
        guard isIdea, !ideaDocumentText.isEmpty else { return }
        // This is the shared projection used by sending, never a native serializer.
        NSPasteboard.general.clearContents()
        NSPasteboard.general.setString(ideaDocumentText, forType: .string)
    }
    @objc private func editSelectedInstruction() {
        onNativeIdeaCommand?("edit_instruction", "")
    }
    func editIdeaInstruction(in canvas: NSView) {
        guard isIdea, ideaReaderOpen, let node = ideaSelectedNode, let id = node["node_uuid"], !id.isEmpty,
              let parent = canvas.superview, let rect = ideaEditorRect,
              (rect["width"] ?? 0) > 0, (rect["height"] ?? 0) > 0 else { return }
        closeIdeaInstruction()
        var block = node; block["text"] = ideaBlockEditors[id]?.editor.string ?? ""
        let editor = makeNodeEditor(block, detail: true)
        let box = NSView(); box.wantsLayer = true
        box.layer?.cornerRadius = 10; box.layer?.borderWidth = 1
        box.layer?.shadowColor = NSColor.black.cgColor; box.layer?.shadowOpacity = 0.22
        box.layer?.shadowRadius = 8; box.layer?.shadowOffset = NSSize(width: 0, height: -2)
        box.setAccessibilityElement(false)
        box.translatesAutoresizingMaskIntoConstraints = false
        // SurfaceView is an accessibility text-area leaf. A native sibling
        // exposes the annotation controls without exposing terminal contents.
        parent.addSubview(box, positioned: .above, relativeTo: canvas)
        box.addSubview(editor)
        ideaAnchorX = box.leadingAnchor.constraint(equalTo: canvas.leadingAnchor)
        ideaAnchorTop = box.topAnchor.constraint(equalTo: canvas.topAnchor)
        ideaAnchorWidth = box.widthAnchor.constraint(equalToConstant: 1)
        ideaAnchorHeight = box.heightAnchor.constraint(equalToConstant: 1)
        NSLayoutConstraint.activate([
            ideaAnchorX!, ideaAnchorTop!, ideaAnchorWidth!, ideaAnchorHeight!,
            editor.leadingAnchor.constraint(equalTo: box.leadingAnchor, constant: 12),
            editor.trailingAnchor.constraint(equalTo: box.trailingAnchor, constant: -12),
            editor.topAnchor.constraint(equalTo: box.topAnchor, constant: 12),
            editor.bottomAnchor.constraint(equalTo: box.bottomAnchor, constant: -12),
        ])
        ideaDetailBox = box; ideaDetailEditor = editor; ideaDetailCanvas = canvas
        updateInstructionPresentation(rect: ideaEditorRect, style: ideaInstructionStyle)
        lastIdeaEditor = editor.editor
        editor.window?.makeFirstResponder(editor.editor)
    }
    func updateInstructionPresentation(rect: [String: Double]?, style: [String: String]?) {
        ideaEditorRect = rect; ideaInstructionStyle = style
        guard let rect else { closeIdeaInstruction(); return }
        guard let box = ideaDetailBox else { return }
        // Godot owns the entire adjacent composition, in Pane logical pixels.
        // No native clamping: that could silently cover the detail card again.
        ideaAnchorX?.constant = CGFloat(rect["x"] ?? 0)
        ideaAnchorTop?.constant = CGFloat(rect["y"] ?? 0)
        ideaAnchorWidth?.constant = CGFloat(rect["width"] ?? 0)
        ideaAnchorHeight?.constant = CGFloat(rect["height"] ?? 0)
        box.isHidden = (rect["width"] ?? 0) <= 0 || (rect["height"] ?? 0) <= 0
        if let style {
            box.layer?.backgroundColor = IdeaNodeInstructionEditor.color(style["card"])?.cgColor
            box.layer?.borderColor = IdeaNodeInstructionEditor.color(style["border"])?.cgColor
            ideaDetailEditor?.applyStyle(style)
        }
    }
    private func leaveIdeaInstruction() {
        // The callback routes using paneID: notify before assigning the new Pane.
        let notify = isIdea && ideaEditorRect != nil
        ideaEditorRect = nil; ideaInstructionStyle = nil; ideaReaderOpen = false
        closeIdeaInstruction(notifyScene: notify, restoreCanvasFocus: false)
    }
    private func closeIdeaInstruction(notifyScene: Bool = false, restoreCanvasFocus: Bool = true) {
        let canvas = ideaDetailCanvas
        let retiredResponder = (window?.firstResponder as? NSView).map { responder in
            ideaDetailBox.map { responder === $0 || responder.isDescendant(of: $0) } ?? false
        } ?? false
        ideaDetailBox?.removeFromSuperview(); ideaDetailBox = nil; ideaDetailEditor = nil; ideaDetailCanvas = nil
        if notifyScene { onNativeIdeaCommand?("close_instruction", "") }
        if restoreCanvasFocus && (notifyScene || retiredResponder) { canvas?.window?.makeFirstResponder(canvas) }
    }
    private func rebuildIdeaReferences() {
        ideaReferenceMenu.removeAllItems()
        let title = ideaReferences.isEmpty ? "Tree context" : ideaReferences.count == 1 ? (ideaReferences[0]["title"] as? String ?? "Node") : "\(ideaReferences.count) nodes"
        ideaReferenceMenu.addItem(withTitle:String(title.prefix(22)))
        for (index,ref) in ideaReferences.enumerated() {
            for (operation,label) in [("locate","Locate"),("remove","Remove")] {
                let item=NSMenuItem(title:"\(label): \(ref["title"] as? String ?? "Node")",action:#selector(ideaReferencePressed(_:)),keyEquivalent:"")
                item.target=self;item.representedObject=["type":"idea_reference","operation":operation,"index":index];ideaReferenceMenu.menu?.addItem(item)
            }
        }
        if canOpenIdeaSession { let item=NSMenuItem(title:"Show original session",action:#selector(showIdeaSession),keyEquivalent:"");item.target=self;ideaReferenceMenu.menu?.addItem(item) }
        if hasIdeaBinding { let item=NSMenuItem(title:"Unbind session",action:#selector(bindIdeaSession(_:)),keyEquivalent:"");item.target=self;ideaReferenceMenu.menu?.addItem(item) }
    }
    @objc private func ideaReferencePressed(_ item:NSMenuItem) { if let value=item.representedObject as? [String:Any] {onIdeaInput?(value)} }

    @objc private func sendPressed() {
        guard send.isEnabled else{return}
        _ = submitEditorDraft()
    }
    /// Use the same Rust submission path for a click and a verified Dictate insertion.
    /// Rust captures text and destination in one submission action.
    private func submitEditorDraft()->Bool {
        guard !activeTextEditor.hasMarkedText(),
              !ideaBlockEditors.values.contains(where: { $0.editor.hasMarkedText() }),
              ideaDetailEditor?.editor.hasMarkedText() != true,
              let onSend else{return false}
        if let file = currentFile, file.mode == "transfers" {
            guard let run = file.taskAction else { return false }
            run()
            return true
        }
        if let draft = agentAttachmentDraft {
            guard !draft.busy else { return false }
            if currentFile != nil { return sendFileDraft() }
            if !draft.paths.isEmpty {
                chooseRecipient(true)
                return true
            }
            guard canSendText else { return false }
        }
        onSend(activeTextEditor.string)
        return true
    }
    @objc private func quotePressed() {
        quoteSelection()
    }
    func quoteSelection() {
        guard genericLease != nil, quote.isEnabled, !text.hasMarkedText() else { return }
        onQuote?()
    }
    func insertQuotedText(_ selection: String, lease: [String:Any]) {
        guard let current = genericLease, NSDictionary(dictionary: current).isEqual(to: lease), !text.hasMarkedText() else { return }
        window?.makeFirstResponder(text)
        // NSTextView publishes this edit once through textDidChange.
        // A second queued edit would reuse the pre-insertion draft lease.
        text.breakUndoCoalescing()
        text.insertText(selection, replacementRange: text.selectedRange())
        text.breakUndoCoalescing()
    }
    @objc private func olderPressed() { onOlder?() }
    @objc private func retryPressed() { onRetry?() }
    @objc private func referencesPressed() { onReferences?() }
    @objc private func activityPressed() { onActivity?() }
    @objc private func searchPressed() {
        let alert = NSAlert(); alert.messageText = "Search loaded messages"
        let field = NSTextField(frame: NSRect(x: 0, y: 0, width: 320, height: 26)); alert.accessoryView = field
        alert.addButton(withTitle: "Search"); alert.addButton(withTitle: "Cancel")
        if alert.runModal() == .alertFirstButtonReturn { onSearch?(field.stringValue) }
    }
}

@MainActor
final class StationFooterLayout: NSView {
    let leadingControls = NSStackView(), trailingControls = NSStackView()
    let slot = NSView()
    let viewport: NSScrollView
    var viewportHeight: NSLayoutConstraint!
    var targetWidth: NSLayoutConstraint!
    var onDensityChanged: ((Bool)->Void)?
    private(set) var compact = false
    private var normalTargetWidth:CGFloat = 140
    private var normalMinimum:CGFloat = 0
    private var viewportAnchors: [NSLayoutConstraint] = []
    init(leading: [NSView], trailing: [NSView], primary: NSButton, history: NSButton? = nil, viewport: NSScrollView, target: NSButton) {
        self.viewport = viewport
        super.init(frame: .zero)
        for v in leading { leadingControls.addArrangedSubview(v) }
        for v in trailing { trailingControls.addArrangedSubview(v) }
        let primarySlot = NSView(); primarySlot.translatesAutoresizingMaskIntoConstraints = false
        let sendControls = NSStackView(views: [primary])
        if let history { sendControls.addArrangedSubview(history) }
        sendControls.orientation = .horizontal
        sendControls.alignment = .bottom
        sendControls.spacing = 0
        sendControls.translatesAutoresizingMaskIntoConstraints = false
        primarySlot.addSubview(sendControls)
        trailingControls.addArrangedSubview(primarySlot)
        let width = ["Send", "Sending…", "Retry"].map { NSButton(title:$0,target:nil,action:nil).fittingSize.width }.max() ?? 80
        NSLayoutConstraint.activate([primary.widthAnchor.constraint(equalToConstant:width),sendControls.leadingAnchor.constraint(equalTo:primarySlot.leadingAnchor),sendControls.trailingAnchor.constraint(equalTo:primarySlot.trailingAnchor),sendControls.bottomAnchor.constraint(equalTo:primarySlot.bottomAnchor),primarySlot.heightAnchor.constraint(equalToConstant:30)])
        for group in [leadingControls,trailingControls] {
            group.orientation = .horizontal; group.alignment = .bottom; group.spacing = 6
            group.distribution = .fill
            group.setHuggingPriority(.required,for:.horizontal)
            group.translatesAutoresizingMaskIntoConstraints = false; addSubview(group)
        }
        slot.translatesAutoresizingMaskIntoConstraints = false;addSubview(slot)
        viewport.translatesAutoresizingMaskIntoConstraints = false
        viewportHeight = viewport.heightAnchor.constraint(equalToConstant:30)
        targetWidth = target.widthAnchor.constraint(equalToConstant:140)
        NSLayoutConstraint.activate([viewportHeight,targetWidth,
            leadingControls.leadingAnchor.constraint(equalTo:leadingAnchor,constant:8),
            trailingControls.trailingAnchor.constraint(equalTo:trailingAnchor,constant:-8),
            leadingControls.bottomAnchor.constraint(equalTo:bottomAnchor,constant:-6),trailingControls.bottomAnchor.constraint(equalTo:bottomAnchor,constant:-6),
            slot.leadingAnchor.constraint(equalTo:leadingControls.trailingAnchor,constant:6),slot.trailingAnchor.constraint(equalTo:trailingControls.leadingAnchor,constant:-6),slot.bottomAnchor.constraint(equalTo:bottomAnchor,constant:-6),slot.heightAnchor.constraint(equalToConstant:30),slot.widthAnchor.constraint(greaterThanOrEqualToConstant:120)])
        mountViewport()
    }
    required init?(coder:NSCoder) { nil }
    func setDraftPreferredHeight(_ height:CGFloat) {
        if abs(viewportHeight.constant-height)>0.5 { viewportHeight.constant=height }
    }
    func configureTargetSlot(normalWidth:CGFloat) {
        normalTargetWidth=normalWidth;targetWidth.constant=normalWidth
        normalMinimum=leadingControls.fittingSize.width+trailingControls.fittingSize.width+148
        resolveDensity()
    }
    private func resolveDensity() {
        let value=bounds.width<normalMinimum
        targetWidth.constant=value ? 76 : normalTargetWidth
        if compact != value {compact=value;onDensityChanged?(value)}
    }
    override func setFrameSize(_ newSize:NSSize) {
        super.setFrameSize(newSize)
        if targetWidth != nil {resolveDensity()}
    }
    func mountViewport() {
        NSLayoutConstraint.deactivate(viewportAnchors)
        addSubview(viewport)
        viewportAnchors=[viewport.leadingAnchor.constraint(equalTo:slot.leadingAnchor),viewport.trailingAnchor.constraint(equalTo:slot.trailingAnchor),viewport.bottomAnchor.constraint(equalTo:slot.bottomAnchor)]
        NSLayoutConstraint.activate(viewportAnchors)
    }
    override func draw(_ dirtyRect:NSRect) {
        NSColor.windowBackgroundColor.setFill()
        NSRect(x:0,y:0,width:bounds.width,height:40).intersection(dirtyRect).fill()
    }
    override func hitTest(_ point:NSPoint)->NSView? {
        let p=convert(point,from:superview)
        if viewport.superview === self && !viewport.isHidden && viewport.frame.contains(p) {return viewport.hitTest(p)}
        guard p.y<=40 else {return nil}
        let hit=super.hitTest(point);return hit === self ? nil : hit
    }
}

@MainActor
final class StationAttachmentText: NSTextView {
    var receive: ((NSPasteboard) -> Bool)?
    override func paste(_ sender: Any?) {
        if receive?(.general) != true { super.paste(sender) }
    }
    override func performDragOperation(_ sender: NSDraggingInfo) -> Bool {
        receive?(sender.draggingPasteboard) == true || super.performDragOperation(sender)
    }
}

@MainActor
final class StationAttachments {
    struct Recipient: Decodable {
        let key, target_id, host_name, session_name, kind: String
        let terminals: [String]
        let available: Bool
        var title: String { host_name + " · " + session_name }
    }
    struct Catalog: Decodable { let recipients: [Recipient] }
    struct Review: Decodable {
        struct Location: Decodable { let path: String }
        let directory: Location
        let id, filename: String
    }
    struct Batch: Decodable { let reviews: [Review] }

    var paths: [String] = []
    var busy = false
    var folder: String?
    private var captures = Set<String>()
    deinit { for path in captures { try? FileManager.default.removeItem(atPath: path) } }
    func add(_ urls: [URL]) {
        for url in urls where url.isFileURL && !paths.contains(url.path) { paths.append(url.path) }
    }
    func receive(_ board: NSPasteboard) -> Bool {
        if let files = board.readObjects(forClasses: [NSURL.self], options: [.urlReadingFileURLsOnly:true]) as? [URL], !files.isEmpty {
            add(files)
            return true
        }
        guard let data = board.data(forType: .png) ?? board.data(forType: .tiff).flatMap({ NSBitmapImageRep(data:$0)?.representation(using:.png, properties:[:]) }) else { return false }
        let url = FileManager.default.temporaryDirectory.appendingPathComponent("Screenshot-\(UUID().uuidString).png")
        do {
            try data.write(to: url, options: .withoutOverwriting)
            captures.insert(url.path)
            add([url])
            return true
        } catch { return false }
    }
    func remove(_ index: Int) {
        guard paths.indices.contains(index) else { return }
        let path = paths.remove(at: index)
        if captures.remove(path) != nil { try? FileManager.default.removeItem(atPath: path) }
    }
    func clear() {
        while !paths.isEmpty { remove(0) }
        folder = nil
    }
    static func error(_ detail: String) -> NSError {
        NSError(domain: "Station.Attachments", code: 1, userInfo: [NSLocalizedDescriptionKey:detail])
    }
    static func review(_ title: String, _ paths: [String], _ rows: [Review], _ prompt: String, quoting: Bool = false) -> [PolarTmuxJSONValue]? {
        let alert = NSAlert()
        alert.messageText = (quoting ? "Upload & Quote · " : "Upload and send to ") + title
        let stack = NSStackView()
        stack.orientation = .vertical
        stack.alignment = .leading
        func label(_ text: String) {
            let field = NSTextField(wrappingLabelWithString: text)
            field.isSelectable = true
            field.widthAnchor.constraint(equalToConstant: 450).isActive = true
            stack.addArrangedSubview(field)
        }
        var names: [NSTextField] = []
        for (path, row) in zip(paths, rows) {
            label(path + "\n→ " + row.directory.path)
            let name = NSTextField(string: row.filename)
            name.isEditable = !quoting
            names.append(name)
            name.widthAnchor.constraint(equalToConstant: 450).isActive = true
            stack.addArrangedSubview(name)
        }
        label(prompt)
        stack.frame.size = stack.fittingSize
        let scroll = NSScrollView(frame:NSRect(x:0,y:0,width:480,height:min(360,stack.frame.height + 12)))
        scroll.hasVerticalScroller = true
        scroll.documentView = stack
        alert.accessoryView = scroll
        alert.addButton(withTitle:quoting ? "Upload & Quote" : "Upload and Send")
        alert.addButton(withTitle:"Cancel").keyEquivalent = "\u{1b}"
        guard alert.runModal() == .alertFirstButtonReturn else { return nil }
        return zip(rows,names).map { .object(["id":.string($0.0.id),"filename":.string($0.1.stringValue)]) }
    }
}

@MainActor
final class StationRecipientPicker: NSObject, NSSearchFieldDelegate {
    let search = NSSearchField()
    let picker = NSPopUpButton()
    let rows: [StationAttachments.Recipient]
    let original: String?
    let current: StationAttachments.Recipient?
    var selected: StationAttachments.Recipient?
    init(_ rows: [StationAttachments.Recipient], original: String?, current: StationAttachments.Recipient?) {
        self.rows = rows
        self.original = original
        self.current = current
        super.init()
        search.delegate = self
        search.placeholderString = "Search by Host or session name"
        refresh()
    }
    func controlTextDidChange(_ obj: Notification) { refresh() }
    private func refresh() {
        picker.removeAllItems()
        if let original { picker.addItem(withTitle: original + " · Original folders") }
        else if let current { picker.addItem(withTitle: current.title + " · Current session") }
        for row in rows where search.stringValue.isEmpty || row.title.localizedCaseInsensitiveContains(search.stringValue) {
            picker.addItem(withTitle: row.title + " · " + row.kind + " · " + row.key.prefix(8))
            picker.lastItem?.representedObject = row
        }
        if !search.stringValue.isEmpty, picker.numberOfItems > 0 { picker.selectItem(at: (original != nil || current != nil) ? 1 : 0) }
    }
    func choose() -> Bool {
        let alert = NSAlert()
        alert.messageText = "Attachment recipient"
        alert.informativeText = rows.isEmpty ? "No connected Agent sessions." : "Other sessions receive copies in their own attachment folder."
        let stack = NSStackView(views:[search,picker])
        stack.orientation = .vertical
        stack.alignment = .leading
        search.widthAnchor.constraint(equalToConstant: 440).isActive = true
        picker.widthAnchor.constraint(equalToConstant: 440).isActive = true
        stack.frame.size = NSSize(width: 440,height: 64)
        alert.accessoryView = stack
        alert.window.initialFirstResponder = search
        alert.addButton(withTitle:"Choose")
        alert.addButton(withTitle:"Cancel")
        guard alert.runModal() == .alertFirstButtonReturn, let item = picker.selectedItem else { return false }
        selected = item.representedObject as? StationAttachments.Recipient
        return true
    }
}

@MainActor
final class StationDraftEditor {
    let text = StationAttachmentText(), scroll = NSScrollView(), document = NSStackView()
    var generalHeight: NSLayoutConstraint?
    var blocks: [String: IdeaNodeInstructionEditor] = [:]
    var mounted = false
    init() {
        text.isRichText = false; text.allowsUndo = true
        text.font = .monospacedSystemFont(ofSize: 14, weight: .regular)
        text.isAutomaticQuoteSubstitutionEnabled = false; text.isAutomaticDashSubstitutionEnabled = false
        text.isHorizontallyResizable = false; text.isVerticallyResizable = true
        text.autoresizingMask = [.width]; text.textContainerInset = NSSize(width: 6, height: 6)
        text.textContainer?.widthTracksTextView = true; text.drawsBackground = false
        scroll.hasVerticalScroller = true; scroll.documentView = text
        scroll.drawsBackground = true; scroll.backgroundColor = .textBackgroundColor; scroll.borderType = .bezelBorder
    }
    func setIdeaDocument(_ value: Bool) {
        if value && !mounted {
            scroll.documentView = nil
            text.autoresizingMask = []
            document.orientation = .vertical; document.alignment = .leading; document.spacing = 8
            document.translatesAutoresizingMaskIntoConstraints = false
            text.translatesAutoresizingMaskIntoConstraints = false
            text.isVerticallyResizable = false
            text.textContainer?.heightTracksTextView = false
            text.textContainer?.containerSize.height = .greatestFiniteMagnitude
            document.addArrangedSubview(text)
            generalHeight = text.heightAnchor.constraint(equalToConstant: 30); generalHeight?.isActive = true
            text.widthAnchor.constraint(equalTo: document.widthAnchor).isActive = true
            scroll.documentView = document
            document.widthAnchor.constraint(equalTo: scroll.contentView.widthAnchor).isActive = true
            mounted = true
        } else if !value && mounted {
            for editor in blocks.values { document.removeArrangedSubview(editor); editor.removeFromSuperview() }
            blocks.removeAll()
            document.removeArrangedSubview(text); text.removeFromSuperview()
            generalHeight?.isActive = false; generalHeight = nil
            text.translatesAutoresizingMaskIntoConstraints = true
            text.autoresizingMask = [.width]
            text.isVerticallyResizable = true
            scroll.documentView = text; mounted = false
        }

    }
    func preferredHeight() -> CGFloat {
        let line = text.layoutManager?.defaultLineHeight(for: text.font ?? .systemFont(ofSize: 14)) ?? 18
        if mounted {
            if let lm = text.layoutManager, let tc = text.textContainer {
                lm.ensureLayout(for: tc); generalHeight?.constant = max(30, lm.usedRect(for: tc).height + 12)
            }
            return max(30, min(document.fittingSize.height, line * 6 + 12))
        }
        guard let lm = text.layoutManager, let tc = text.textContainer else { return 30 }
        lm.ensureLayout(for: tc)
        return max(30, min(lm.usedRect(for: tc).height + 12, line * 6 + 12))
    }
}

@MainActor
final class ConversationChoiceButton: NSButton {
    var choose: (() -> Void)?
    init(_ title: String, choose: @escaping () -> Void) {
        super.init(frame: .zero); self.title = title; self.choose = choose
        target = self; action = #selector(invoke); bezelStyle = .rounded
        lineBreakMode = .byTruncatingTail; alignment = .left
    }
    required init?(coder: NSCoder) { nil }
    @objc private func invoke() { choose?() }
}

@MainActor
final class ToolActivityPanel: NSObject, NSWindowDelegate {
    var onInput: (([String: Any]) -> Void)?
    var onClose: (() -> Void)?
    private let panel = NSPanel(contentRect: NSRect(x: 0, y: 0, width: 640, height: 500),
        styleMask: [.titled, .closable, .resizable], backing: .buffered, defer: false)
    private let rows = NSStackView()
    private var actions: [[String: Any]] = []
    override init() {
        super.init()
        panel.delegate = self
        panel.title = "Tool activity"; panel.isReleasedWhenClosed = false
        rows.orientation = .vertical; rows.alignment = .leading; rows.spacing = 8
        rows.edgeInsets = NSEdgeInsets(top: 12, left: 12, bottom: 12, right: 12)
        let scroll = NSScrollView(); scroll.hasVerticalScroller = true; scroll.documentView = rows
        rows.translatesAutoresizingMaskIntoConstraints = false
        panel.contentView = scroll
        rows.widthAnchor.constraint(equalTo: scroll.contentView.widthAnchor).isActive = true
    }
    func show(_ items: [String: Any]) {
        for view in rows.arrangedSubviews { rows.removeArrangedSubview(view); view.removeFromSuperview() }
        actions.removeAll()
        panel.title = items["title"] as? String ?? "Tool activity"
        for row in items["entries"] as? [[String: Any]] ?? [] {
            let title = row["title"] as? String ?? ""
            if let input = row["input"] as? [String: Any] {
                let button = NSButton(title: title, target: self, action: #selector(selected(_:)))
                button.tag = actions.count; actions.append(input); rows.addArrangedSubview(button)
            } else {
                let label = NSTextField(wrappingLabelWithString: title); label.isSelectable = true
                rows.addArrangedSubview(label)
            }
        }
        panel.makeKeyAndOrderFront(nil)
    }
    @objc private func selected(_ sender: NSButton) {
        guard actions.indices.contains(sender.tag) else { return }; onInput?(actions[sender.tag])
    }
    func close() { panel.close() }
    func windowWillClose(_ notification: Notification) { onClose?() }
}

@MainActor
final class ConversationPicker: NSObject, NSSearchFieldDelegate {
    var onInput: (([String: Any]) -> Void)?
    var onOpen: ((StationPaneContentV1, String?) -> Void)?
    var onManageConnections: (() -> Void)?
    private let windowID: String
    private let popover = NSPopover()
    private let root = NSStackView()
    private let columns = NSStackView()
    private let channelColumn = NSStackView()
    private let threadColumn = NSStackView()
    private let channels = NSStackView()
    private let threads = NSStackView()
    private let targets = NSPopUpButton(frame: .zero, pullsDown: false)
    private let channelSearch = NSSearchField()
    private let threadSearch = NSSearchField()
    private let status = NSTextField(labelWithString: "Choose a channel, then a thread")
    private var replacement: String?
    private let back = NSButton(title: "‹ Channels", target: nil, action: nil)
    private var generation: UInt64 = 0
    private var targetID = "", nodeID = "", channelID = ""
    private var scope: [String: Any] = [:]
    private var targetRows: [[String: Any]] = [], channelRows: [[String: Any]] = [], threadRows: [[String: Any]] = []
    private var narrow = false
    private var requestedThreads = false
    init(windowID: String) {
        self.windowID = windowID; super.init()
        let vc = NSViewController(); vc.view = NSView(); popover.contentViewController = vc; popover.behavior = .transient
        root.orientation = .vertical; root.alignment = .leading; root.spacing = 6
        root.translatesAutoresizingMaskIntoConstraints = false; vc.view.addSubview(root)
        NSLayoutConstraint.activate([root.leadingAnchor.constraint(equalTo: vc.view.leadingAnchor, constant: 10), root.trailingAnchor.constraint(equalTo: vc.view.trailingAnchor, constant: -10), root.topAnchor.constraint(equalTo: vc.view.topAnchor, constant: 10), root.bottomAnchor.constraint(equalTo: vc.view.bottomAnchor, constant: -10)])
        targets.target = self; targets.action = #selector(targetChanged)
        back.target = self; back.action = #selector(showChannels)
        channelSearch.placeholderString = "Search channels"; threadSearch.placeholderString = "Search threads in this channel"
        channelSearch.delegate = self; threadSearch.delegate = self
        channelSearch.target = self; channelSearch.action = #selector(confirmChannel)
        threadSearch.target = self; threadSearch.action = #selector(confirmThread)
        columns.orientation = .horizontal; columns.spacing = 8; columns.distribution = .fillEqually
        for (column, search, rows) in [(channelColumn, channelSearch, channels),(threadColumn,threadSearch,threads)] {
            column.orientation = .vertical; column.alignment = .leading; column.spacing = 4
            rows.orientation = .vertical; rows.alignment = .leading; rows.spacing = 2
            let scroll = NSScrollView(); scroll.hasVerticalScroller = true; scroll.documentView = rows
            rows.translatesAutoresizingMaskIntoConstraints = false
            rows.widthAnchor.constraint(equalTo: scroll.contentView.widthAnchor).isActive = true
            scroll.heightAnchor.constraint(equalToConstant: 240).isActive = true
            column.addArrangedSubview(search); column.addArrangedSubview(scroll)
            search.widthAnchor.constraint(equalTo: column.widthAnchor).isActive = true
            scroll.widthAnchor.constraint(equalTo: column.widthAnchor).isActive = true
            columns.addArrangedSubview(column)
        }
        let manage = NSButton(title: "Add Polar / Manage Connections…", target: self, action: #selector(managePressed))
        for view in [targets,status,back,columns,manage] as [NSView] { root.addArrangedSubview(view) }
        columns.widthAnchor.constraint(equalTo: root.widthAnchor).isActive = true
        status.lineBreakMode = .byTruncatingTail
    }
    @objc private func managePressed() { close(); onManageConnections?() }
    private var context: [String: Any] { ["window_id":windowID,"generation":generation] }
    func present(from button: NSButton, scope: [String: Any], replacement: String?) {
        generation += 1; self.scope = scope; requestedThreads = false
        self.replacement = replacement
        targetID = ""; nodeID = ""; channelID = ""; targetRows = []; targets.removeAllItems()
        status.stringValue = "Loading Polar instances…"
        channelSearch.stringValue = ""; threadSearch.stringValue = ""
        narrow = (button.window?.frame.width ?? 900) < 700
        channelColumn.isHidden = false; threadColumn.isHidden = narrow; back.isHidden = true
        popover.contentSize = NSSize(width: narrow ? 320 : 660, height: 380)
        channelRows = []; threadRows = []; renderRows()
        popover.show(relativeTo: button.bounds, of: button, preferredEdge: .maxY)
        popover.contentViewController?.view.window?.makeFirstResponder(narrow ? channelSearch : threadSearch)
        var request: [String: Any] = ["type":"open_chat_picker", "context":context]
        if let replacement { request["replace_pane"] = replacement }
        onInput?(request)
    }
    func close() { popover.performClose(nil) }
    private func browse() {
        status.stringValue = "Loading channels…"
        onInput?(["type":"browse","target_id":targetID,"context":context])
    }
    private func loadThreads() {
        requestedThreads = true; status.stringValue = "Loading threads…"; threadRows = []; renderRows()
        onInput?(["type":"threads","target_id":targetID,"node_id":nodeID,"channel_id":channelID,"context":context])
    }
    func consume(_ effect: [String: Any]) {
        guard popover.isShown, let kind = effect["type"] as? String else { return }
        guard let ctx = effect["context"] as? [String: Any], ctx["window_id"] as? String == windowID,
              (ctx["generation"] as? NSNumber)?.uint64Value == generation else { return }
        if kind == "chat_picker_ready" {
            targetID = effect["target_id"] as? String ?? ""
            channelID = effect["channel_id"] as? String ?? ""
            targetRows = effect["items"] as? [[String: Any]] ?? []
            targets.removeAllItems()
            targets.addItems(withTitles: targetRows.map { $0["display_name"] as? String ?? $0["target_id"] as? String ?? "Polar" })
            targets.selectItem(at: targetRows.firstIndex(where: { $0["target_id"] as? String == targetID }) ?? -1)
            if targetID.isEmpty { status.stringValue = targetRows.isEmpty ? "No Polar instances configured" : "Select a Polar instance" }
            else { browse() }
            return
        }
        if kind == "browse_error" { status.stringValue = effect["message"] as? String ?? "Cannot load conversations"; return }
        guard effect["target_id"] as? String == targetID else { return }
        if kind == "channels" {
            nodeID = effect["node_id"] as? String ?? ""; channelRows = effect["items"] as? [[String: Any]] ?? []
            status.stringValue = channelRows.isEmpty ? "No channels available" : "Choose a channel, then a thread"
            renderRows(); if !channelID.isEmpty && !requestedThreads { loadThreads() }
        } else if kind == "threads", effect["node_id"] as? String == nodeID, effect["channel_id"] as? String == channelID {
            threadRows = effect["items"] as? [[String: Any]] ?? []
            status.stringValue = threadRows.isEmpty ? "No threads in this channel" : "Select a conversation"
            renderRows()
        }
    }
    private func filtered(_ rows: [[String: Any]], query: String, key: String) -> [[String: Any]] {
        rows.filter { query.isEmpty || ($0["display_name"] as? String ?? "").localizedCaseInsensitiveContains(query) || ($0[key] as? String ?? "").localizedCaseInsensitiveContains(query) }
    }
    private func renderRows() {
        let positions = [channels, threads].compactMap { rows -> (NSScrollView, NSPoint)? in
            guard let scroll = rows.enclosingScrollView else { return nil }
            return (scroll, scroll.contentView.bounds.origin)
        }
        defer {
            root.layoutSubtreeIfNeeded()
            for (scroll, position) in positions {
                scroll.contentView.scroll(to: position); scroll.reflectScrolledClipView(scroll.contentView)
            }
        }
        for box in [channels,threads] { for view in box.arrangedSubviews { box.removeArrangedSubview(view); view.removeFromSuperview() } }
        for row in filtered(channelRows, query: channelSearch.stringValue, key: "channel_id") {
            guard let id = row["channel_id"] as? String else { continue }
            let button = ConversationChoiceButton((id == channelID ? "✓ " : "") + (row["display_name"] as? String ?? id)) { [weak self] in self?.selectChannel(id) }
            channels.addArrangedSubview(button); button.widthAnchor.constraint(equalTo: channels.widthAnchor).isActive = true
        }
        for row in filtered(threadRows, query: threadSearch.stringValue, key: "thread_id") {
            guard let id = row["thread_id"] as? String else { continue }
            let selected = id == scope["thread"] as? String && targetID == scope["target_id"] as? String
            let button = ConversationChoiceButton((selected ? "✓ " : "") + (row["display_name"] as? String ?? id)) { [weak self] in self?.selectThread(id) }
            threads.addArrangedSubview(button); button.widthAnchor.constraint(equalTo: threads.widthAnchor).isActive = true
        }
    }
    private func selectChannel(_ id: String) {
        generation += 1; channelID = id; threadSearch.stringValue = ""
        if narrow { channelColumn.isHidden = true; threadColumn.isHidden = false; back.isHidden = false }
        loadThreads(); popover.contentViewController?.view.window?.makeFirstResponder(threadSearch)
    }
    private func selectThread(_ id: String) {
        let content = StationPaneContentV1(targetID: targetID, nodeID: nodeID, owner: nodeID, thread: id, actor: nodeID)
        close(); onOpen?(content,replacement)
    }
    @objc private func targetChanged() {
        guard targetRows.indices.contains(targets.indexOfSelectedItem), let id = targetRows[targets.indexOfSelectedItem]["target_id"] as? String else { return }
        channelSearch.stringValue = ""; threadSearch.stringValue = ""
        channelColumn.isHidden = false; threadColumn.isHidden = narrow; back.isHidden = true
        generation += 1; requestedThreads = false; targetID = id; nodeID = ""; channelID = ""; channelRows = []; threadRows = []; renderRows(); browse()
    }
    @objc private func showChannels() { channelColumn.isHidden = false; threadColumn.isHidden = true; back.isHidden = true }
    @objc private func confirmChannel() { if let id = filtered(channelRows, query: channelSearch.stringValue, key: "channel_id").first?["channel_id"] as? String { selectChannel(id) } }
    @objc private func confirmThread() { if let id = filtered(threadRows, query: threadSearch.stringValue, key: "thread_id").first?["thread_id"] as? String { selectThread(id) } }
    func controlTextDidChange(_ notification: Notification) { renderRows() }
}

@MainActor
final class BrowserPanel: NSPanel {
    var onTarget: ((String) -> Void)?
    var onChannel: ((String, String, String) -> Void)?
    var onOpen: ((StationPaneContentV1) -> Void)?
    var targetID = "embedded"
    private var nodeID = ""
    private var channelRows: [[String: Any]] = []; private var threadRows: [[String: Any]] = []
    private let target = NSTextField(string: "embedded")
    private let knownTargets = NSPopUpButton(frame: .zero, pullsDown: false)
    private var targetRows: [[String: Any]] = []
    private let channels = NSPopUpButton(frame: .zero, pullsDown: false)
    private let threads = NSPopUpButton(frame: .zero, pullsDown: false)
    private let status = NSTextField(wrappingLabelWithString: "Connect to an explicitly configured Polar target.")
    init() {
        super.init(contentRect: NSRect(x: 0, y: 0, width: 540, height: 250), styleMask: [.titled, .closable], backing: .buffered, defer: false)
        title = "Open Polar Conversation"; isReleasedWhenClosed = false
        let connect = NSButton(title: "Connect", target: self, action: #selector(connectPressed))
        channels.target = self; channels.action = #selector(channelPressed)
        let open = NSButton(title: "Open in Pane", target: self, action: #selector(openPressed))
        knownTargets.target = self; knownTargets.action = #selector(targetSelected)
        let stack = NSStackView(views: [knownTargets, NSStackView(views: [target, connect]), channels, threads, status, open])
        stack.orientation = .vertical; stack.alignment = .leading; stack.spacing = 12
        stack.edgeInsets = NSEdgeInsets(top: 14, left: 14, bottom: 14, right: 14); contentView = stack
        target.widthAnchor.constraint(equalToConstant: 350).isActive = true
        channels.widthAnchor.constraint(equalToConstant: 490).isActive = true
        threads.widthAnchor.constraint(equalToConstant: 490).isActive = true
    }
    func present(relativeTo window: NSWindow?) {
        if let window { setFrameOrigin(NSPoint(x: window.frame.midX - frame.width/2, y: window.frame.midY - frame.height/2)) }
        else { center() }
        makeKeyAndOrderFront(nil)
    }
    func showStatus(_ value: String) { status.stringValue = value }
    func consume(_ value: [String: Any]) {
        let kind = value["type"] as? String
        if kind == "targets", let rows = value["items"] as? [[String: Any]] {
            if rows.contains(where: { $0["origin"] != nil }) || rows.isEmpty {
                targetRows = rows; knownTargets.removeAllItems()
                knownTargets.addItems(withTitles: rows.map {
                    let name = $0["display_name"] as? String ?? "Polar"
                    let id = $0["target_id"] as? String ?? ""
                    return "\(name) — \(id)"
                })
                if let index = rows.firstIndex(where: { $0["target_id"] as? String == targetID }) {
                    knownTargets.selectItem(at: index)
                } else { knownTargets.select(nil) }
                if rows.isEmpty { status.stringValue = "No Polar targets configured. Terminal sessions remain available." }
            }
            // Only a verified Describe effect contains node_id; a configured pin
            // must not be promoted to an authenticated conversation by this UI.
            if let row = rows.first(where: { $0["target_id"] as? String == targetID }),
               let node = row["node_id"] as? String { nodeID = node }
        }
        if kind == "channels", value["target_id"] as? String == targetID {
            nodeID = value["node_id"] as? String ?? ""
            channelRows = value["items"] as? [[String: Any]] ?? []; channels.removeAllItems()
            channels.addItems(withTitles: channelRows.map { $0["display_name"] as? String ?? $0["channel_id"] as? String ?? "Channel" })
            threadRows = []; threads.removeAllItems(); channelPressed()
        }
        if kind == "threads", value["target_id"] as? String == targetID, value["node_id"] as? String == nodeID {
            threadRows = value["items"] as? [[String: Any]] ?? []; threads.removeAllItems()
            threads.addItems(withTitles: threadRows.map { $0["display_name"] as? String ?? $0["thread_id"] as? String ?? "Thread" })
            status.stringValue = "\(threadRows.count) Threads — \(nodeID.prefix(16))"
        }
    }
    @objc private func targetSelected() {
        let index = knownTargets.indexOfSelectedItem
        guard targetRows.indices.contains(index), let id = targetRows[index]["target_id"] as? String else { return }
        target.stringValue = id
        connectPressed()
    }
    @objc private func connectPressed() {
        let next = target.stringValue.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !next.isEmpty, next.utf8.count <= 256 else { return }
        targetID = next; nodeID = ""; channels.removeAllItems(); threads.removeAllItems()
        channelRows = []; threadRows = []; onTarget?(next)
    }
    @objc private func channelPressed() {
        let index = channels.indexOfSelectedItem
        guard channelRows.indices.contains(index), !nodeID.isEmpty,
              let id = channelRows[index]["channel_id"] as? String else { return }
        onChannel?(targetID, nodeID, id)
    }
    @objc private func openPressed() {
        let index = threads.indexOfSelectedItem
        guard threadRows.indices.contains(index), !nodeID.isEmpty,
              let id = threadRows[index]["thread_id"] as? String else { return }
        onOpen?(StationPaneContentV1(targetID: targetID, nodeID: nodeID, owner: nodeID, thread: id, actor: nodeID))
    }
}
/// Scroll documents use a top origin; AppKit stacks keep their measured height.
@MainActor
final class InquiryDocumentView: NSView {
    let stack:NSStackView
    override var isFlipped:Bool { true }
    init(stack:NSStackView,width:CGFloat,minimumHeight:CGFloat) {
        self.stack=stack
        super.init(frame:NSRect(x:0,y:0,width:width,height:minimumHeight))
        stack.frame=NSRect(x:0,y:0,width:width,height:stack.fittingSize.height)
        stack.translatesAutoresizingMaskIntoConstraints=true
        addSubview(stack)
        measure(minimumHeight:minimumHeight)
    }
    required init?(coder:NSCoder) { fatalError("init(coder:) has not been implemented") }
    func measure(minimumHeight:CGFloat) {
        stack.layoutSubtreeIfNeeded()
        let height=stack.fittingSize.height
        stack.frame=NSRect(x:0,y:0,width:bounds.width,height:height)
        frame.size.height=max(minimumHeight,height)
    }
}

@MainActor
final class InquiryButton: NSButton {
    var inquiryAction=""
    var inquiryToken=""
    var inquiryValue:String?
}

/// Two native presentations edit the same Rust-owned node block. No canvas copy.
@MainActor
final class IdeaNodeInstructionEditor: NSView, NSTextViewDelegate {
    private var editorHeight: NSLayoutConstraint!
    override var isFlipped: Bool { true }
    let editor = NSTextView()
    let nodeID: String
    let nodeTitle: String
    var onChange: (() -> Void)?
    var onFocus: (() -> Void)?
    var onRemove: (() -> Void)?
    var onLocate: (() -> Void)?
    var onReview: (() -> Void)?
    var onSend: (() -> Void)?
    var onClose: (() -> Void)?
    private var updating = false
    private let detail: Bool
    private let header = NSStackView()
    private var titleLabel: NSTextField?
    private var flatButtons: [NSButton] = []
    private var detailScroll: NSScrollView?
    var maxEditorHeight: CGFloat = 200 { didSet { measure() } }
    var measuredHeight: CGFloat { fittingSize.height }
    init(block: [String: String], detail: Bool) {
        nodeID = block["node_uuid"] ?? ""; nodeTitle = block["title"] ?? "Node"; self.detail = detail
        super.init(frame: .zero)
        translatesAutoresizingMaskIntoConstraints = false
        if detail {
            let spacer = NSView(); header.addArrangedSubview(spacer)
            let remove = NSButton(image: NSImage(systemSymbolName: "trash", accessibilityDescription: "Delete instruction")!, target: self, action: #selector(removePressed))
            let close = NSButton(image: NSImage(systemSymbolName: "xmark", accessibilityDescription: "Close instruction")!, target: self, action: #selector(closePressed))
            flatButtons = [remove, close]
            for (button, name) in [(remove, "Delete instruction"), (close, "Close instruction")] {
                button.toolTip = name; button.setAccessibilityLabel(name)
                button.imagePosition = .imageOnly; button.bezelStyle = .rounded
                button.widthAnchor.constraint(equalToConstant: 28).isActive = true
                button.heightAnchor.constraint(equalToConstant: 28).isActive = true
                header.addArrangedSubview(button)
            }
            header.heightAnchor.constraint(equalToConstant: 32).isActive = true
        } else {
            let title = NSTextField(labelWithString: "\(nodeTitle) · \(nodeID)")
            titleLabel = title; title.isSelectable = true; title.lineBreakMode = .byTruncatingMiddle
            title.maximumNumberOfLines = 1
            title.setContentCompressionResistancePriority(.defaultLow, for: .horizontal)
            title.toolTip = title.stringValue; header.addArrangedSubview(title)
            let actions = NSPopUpButton(frame: .zero, pullsDown: true); actions.addItem(withTitle: "⋯")
            actions.setAccessibilityLabel("Node actions")
            for (label, action) in [("Locate", #selector(locatePressed)), ("Remove", #selector(removePressed))] {
                let item = NSMenuItem(title: label, action: action, keyEquivalent: ""); item.target = self; actions.menu?.addItem(item)
            }
            actions.widthAnchor.constraint(equalToConstant: 28).isActive = true; header.addArrangedSubview(actions)
        }
        header.orientation = .horizontal; header.spacing = detail ? 12 : 6; header.distribution = .fill
        editor.isRichText = false; editor.allowsUndo = true; editor.delegate = self
        editor.drawsBackground = false; editor.textContainer?.widthTracksTextView = true
        editor.isVerticallyResizable = detail; editor.isHorizontallyResizable = false
        editor.textContainer?.heightTracksTextView = false
        editor.font = .monospacedSystemFont(ofSize: 14, weight: .regular)
        editor.textContainerInset = NSSize(width: 6, height: 6)
        editor.isAutomaticQuoteSubstitutionEnabled = false; editor.isAutomaticDashSubstitutionEnabled = false
        editor.setAccessibilityLabel("Instruction for \(nodeTitle)")
        let input: NSView
        if detail {
            let scroll = NSScrollView(); scroll.hasVerticalScroller = true; scroll.documentView = editor
            editor.autoresizingMask = [.width]; detailScroll = scroll; input = scroll
        } else { input = editor }
        input.translatesAutoresizingMaskIntoConstraints = false
        editorHeight = input.heightAnchor.constraint(equalToConstant: detail ? 100 : 30)
        if detail {
            editorHeight.priority = .defaultLow
            input.heightAnchor.constraint(greaterThanOrEqualToConstant: 60).isActive = true
        }
        editorHeight.isActive = true
        let column = NSStackView(views: [header, input]); column.orientation = .vertical; column.alignment = .leading; column.spacing = 4
        column.translatesAutoresizingMaskIntoConstraints = false; addSubview(column)
        NSLayoutConstraint.activate([
            column.leadingAnchor.constraint(equalTo: leadingAnchor), column.trailingAnchor.constraint(equalTo: trailingAnchor),
            column.topAnchor.constraint(equalTo: topAnchor), column.bottomAnchor.constraint(equalTo: bottomAnchor),
            header.widthAnchor.constraint(equalTo: column.widthAnchor), input.widthAnchor.constraint(equalTo: column.widthAnchor)
        ])
        if detail {
            column.distribution = .fill; column.spacing = 8
            header.setContentHuggingPriority(.required, for: .vertical)
            editor.font = .systemFont(ofSize: 16)
            editor.textContainerInset = NSSize(width: 12, height: 12)
            detailScroll?.drawsBackground = true
            detailScroll?.wantsLayer = true; detailScroll?.layer?.cornerRadius = 6
            detailScroll?.borderType = .noBorder
        }
        update(block)
    }
    required init?(coder: NSCoder) { nil }
    static func color(_ token: String?) -> NSColor? {
        guard let token else { return nil }
        let hex = token.hasPrefix("#") ? String(token.dropFirst()) : token
        guard hex.count == 8, let value = UInt64(hex, radix: 16) else { return nil }
        return NSColor(srgbRed: CGFloat((value >> 24) & 255) / 255,
                       green: CGFloat((value >> 16) & 255) / 255,
                       blue: CGFloat((value >> 8) & 255) / 255,
                       alpha: CGFloat(value & 255) / 255)
    }
    func applyStyle(_ style: [String: String]) {
        guard detail else { return }
        editor.textColor = Self.color(style["text"])
        editor.insertionPointColor = Self.color(style["text"]) ?? .labelColor
        titleLabel?.textColor = Self.color(style["muted"])
        if let card = Self.color(style["card"]) { detailScroll?.backgroundColor = card }
        if let selection = Self.color(style["selection"]) {
            editor.selectedTextAttributes = [.backgroundColor: selection]
        }
        for button in flatButtons { button.contentTintColor = Self.color(style["text"]) }
    }
    func update(_ block: [String: String]) {
        let incoming = block["text"] ?? ""
        if !editor.hasMarkedText(), editor.string != incoming {
            updating = true
            let selection = editor.selectedRange()
            editor.string = incoming
            editor.setSelectedRange(NSRange(location: min(selection.location, (incoming as NSString).length), length: 0))
            updating = false
        }
        measure()
    }
    private func measure() {
        editor.textContainer?.containerSize.height = .greatestFiniteMagnitude
        if let lm = editor.layoutManager, let tc = editor.textContainer {
            lm.ensureLayout(for: tc)
            let contentHeight = max(detail ? 100 : 30, lm.usedRect(for: tc).height + 12)
            let height = detail ? min(maxEditorHeight, contentHeight) : contentHeight
            if detail { editor.frame.size.height = max(contentHeight, detailScroll?.contentSize.height ?? 0) }
            if abs(editorHeight.constant - height) > 0.5 { editorHeight.constant = height }
        }
    }
    override func layout() { super.layout(); measure() }
    func textDidBeginEditing(_ notification: Notification) { onFocus?() }
    func textViewDidChangeSelection(_ notification: Notification) {
        if !updating { onFocus?() }
    }
    func textDidChange(_ notification: Notification) {
        onFocus?()
        measure()
        if !updating && !editor.hasMarkedText() { onChange?() }
    }
    func textView(_ textView: NSTextView, doCommandBy selector: Selector) -> Bool {
        guard !textView.hasMarkedText() else { return false }
        if detail && selector == #selector(NSResponder.cancelOperation(_:)) { onClose?(); return true }
        if selector == #selector(NSResponder.insertNewline(_:)), NSApp.currentEvent?.modifierFlags.intersection([.command,.option,.control,.shift]) == [.command] {
            if detail { onReview?() } else { onSend?() }; return true
        }
        return false
    }
    @objc private func locatePressed() { onLocate?() }
    @objc private func removePressed() { onRemove?() }
    @objc private func reviewPressed() { onReview?() }
    @objc private func closePressed() { onClose?() }
}

#endif
