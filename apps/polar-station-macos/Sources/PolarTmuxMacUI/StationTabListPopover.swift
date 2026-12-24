import AppKit
import PolarTmuxHostClient

/// One transient picker per workspace window. The native strip remains the owner
/// of Tab windows. List actions use the same mutation queue as Layout.
@MainActor
public final class StationTabListPopover: NSObject, NSSearchFieldDelegate, NSPopoverDelegate {
    public typealias Project = @MainActor (String) -> [NativeTabListRow]?
    public typealias Submit = @MainActor (ControlCenterIntentOperationV1, @escaping @MainActor (String?) -> Void) -> Void
    private var project: Project?
    private var submit: Submit?
    private var popup: NSPopover?
    private let field = NSSearchField()
    private let scroll = NSScrollView()
    private var rows: [NativeTabListRow] = []
    private var cells: [NSView] = []
    private var cursor = 0
    private var pending = false

    public func show(at anchor: NSButton, projection: @escaping Project, submit: @escaping Submit) {
        if let popup, popup.isShown { popup.close(); return }
        project = projection
        self.submit = submit
        pending = false
        let popup = NSPopover()
        self.popup = popup
        popup.delegate = self
        popup.animates = false
        popup.behavior = .transient
        let controller = NSViewController()
        controller.view = NSView(frame: NSRect(x: 0, y: 0, width: 440, height: 432))
        field.placeholderString = "Search tabs"
        field.setAccessibilityLabel("Search tabs")
        field.delegate = self
        field.stringValue = ""
        field.frame = NSRect(x: 12, y: 392, width: 416, height: 28)
        scroll.frame = NSRect(x: 8, y: 8, width: 424, height: 376)
        scroll.hasVerticalScroller = true
        scroll.drawsBackground = false
        controller.view.addSubview(field)
        controller.view.addSubview(scroll)
        popup.contentViewController = controller
        guard refresh() else { return }
        popup.show(relativeTo: anchor.bounds, of: anchor, preferredEdge: .minY)
        field.window?.makeFirstResponder(field)
        highlight()
    }

    public func popoverDidClose(_ notification: Notification) {
        guard notification.object as? NSPopover === popup else { return }
        project = nil
        submit = nil
        popup = nil
        rows = []
        cells = []
        scroll.documentView = nil
    }

    private final class Document: NSView {
        override var isFlipped: Bool { true }
    }

    @discardableResult
    private func refresh(keeping id: String? = nil) -> Bool {
        guard let next = project?(field.stringValue) else { popup?.close(); return false }
        rows = next
        cursor = rows.firstIndex(where: { $0.id == id }) ?? rows.firstIndex(where: { $0.selected }) ?? 0
        cells.removeAll(keepingCapacity: true)
        let document = Document()
        let width = scroll.contentSize.width
        var y: CGFloat = 0
        for folded in [false, true] {
            let group = rows.indices.filter { rows[$0].folded == folded }
            guard !group.isEmpty else { continue }
            let header = NSTextField(labelWithString: (folded ? "Folded" : "Tabs") + "    \(group.count)")
            header.textColor = folded ? .systemGreen : .secondaryLabelColor
            header.font = .systemFont(ofSize: 12, weight: .semibold)
            header.frame = NSRect(x: 10, y: y + 6, width: width - 20, height: 18)
            document.addSubview(header)
            y += 27
            for index in group {
                let cell = makeCell(rows[index], index: index, width: width)
                cell.setFrameOrigin(NSPoint(x: 0, y: y))
                document.addSubview(cell)
                cells.append(cell)
                y += 38
            }
        }
        if rows.isEmpty {
            let empty = NSTextField(labelWithString: "No matching tabs")
            empty.textColor = .secondaryLabelColor
            empty.frame = NSRect(x: 10, y: 10, width: width - 20, height: 24)
            document.addSubview(empty)
            y = 44
        }
        document.frame = NSRect(x: 0, y: 0, width: width, height: max(y, scroll.contentSize.height))
        scroll.documentView = document
        highlight()
        return true
    }

    private func makeCell(_ row: NativeTabListRow, index: Int, width: CGFloat) -> NSView {
        let view = NSView(frame: NSRect(x: 0, y: 0, width: width, height: 36))
        view.wantsLayer = true
        view.layer?.cornerRadius = 7
        let title = NSButton(title: row.title, target: self, action: #selector(selectRow(_:)))
        title.tag = index
        title.isBordered = false
        title.alignment = .left
        title.font = .systemFont(ofSize: 15, weight: row.selected ? .semibold : .regular)
        title.lineBreakMode = .byTruncatingMiddle
        title.toolTip = row.title
        title.frame = NSRect(x: 0, y: 0, width: width - 112, height: 36)
        let prefix = (row.selected ? "✓" : "") + "\t" + (row.number.map(String.init) ?? "▣") + "\t"
        let style = NSMutableParagraphStyle()
        style.tabStops = [32, 62].map { NSTextTab(textAlignment: .left, location: CGFloat($0)) }
        style.firstLineHeadIndent = 8
        style.lineBreakMode = .byTruncatingMiddle
        title.attributedTitle = NSAttributedString(string: prefix + row.title, attributes: [
            .paragraphStyle: style, .font: title.font ?? NSFont.systemFont(ofSize: 15),
            .foregroundColor: NSColor.labelColor,
        ])
        title.setAccessibilityLabel((row.selected ? "Selected, " : "") + row.title)
        view.addSubview(title)
        func action(_ x: CGFloat, _ symbol: String, _ label: String, _ selector: Selector, _ enabled: Bool) {
            let button = NSButton(title: "", target: self, action: selector)
            button.frame = NSRect(x: x, y: 3, width: 32, height: 30)
            button.image = NSImage(systemSymbolName: symbol, accessibilityDescription: label)
            button.imagePosition = .imageOnly
            button.isBordered = false
            button.tag = index
            button.toolTip = label
            button.setAccessibilityLabel(label + " " + row.title)
            button.isEnabled = enabled
            view.addSubview(button)
        }
        action(width - 108, row.folded ? "arrow.up.to.line" : "arrow.down.to.line",
               row.folded ? "Restore Tab" : "Fold Tab", #selector(toggle(_:)), row.canToggle)
        action(width - 72, "chevron.up", "Move Up", #selector(up(_:)), row.up != nil)
        action(width - 36, "chevron.down", "Move Down", #selector(down(_:)), row.down != nil)
        return view
    }

    private func highlight() {
        for (index, cell) in cells.enumerated() {
            cell.layer?.backgroundColor = index == cursor
                ? NSColor.controlAccentColor.withAlphaComponent(0.22).cgColor : nil
        }
        if cells.indices.contains(cursor) { cells[cursor].scrollToVisible(cells[cursor].bounds) }
    }

    public func controlTextDidChange(_ obj: Notification) { refresh() }

    public func control(_ control: NSControl, textView: NSTextView, doCommandBy command: Selector) -> Bool {
        guard !textView.hasMarkedText() else { return false }
        switch command {
        case #selector(NSResponder.moveDown(_:)): cursor = max(0, min(cursor + 1, rows.count - 1))
        case #selector(NSResponder.moveUp(_:)): cursor = max(0, cursor - 1)
        case #selector(NSResponder.insertNewline(_:)): choose(cursor); return true
        case #selector(NSResponder.cancelOperation(_:)): popup?.close(); return true
        default: return false
        }
        highlight()
        return true
    }

    @objc private func selectRow(_ sender: NSButton) { choose(sender.tag) }
    private func choose(_ i: Int) {
        guard !pending, rows.indices.contains(i), let submit else { return }
        let id = rows[i].id
        popup?.close()
        submit(.selectTab(tabID: id)) { _ in }
    }
    @objc private func toggle(_ sender: NSButton) {
        let row = rows[sender.tag]
        edit(row, .nativeTabGroup(row.folded ? .restore : .fold, tabID: row.id))
    }
    @objc private func up(_ sender: NSButton) {
        let row = rows[sender.tag]
        if let to = row.up { edit(row, .reorderTab(tabID: row.id, toIndex: to)) }
    }
    @objc private func down(_ sender: NSButton) {
        let row = rows[sender.tag]
        if let to = row.down { edit(row, .reorderTab(tabID: row.id, toIndex: to)) }
    }

    private func edit(_ row: NativeTabListRow, _ operation: ControlCenterIntentOperationV1) {
        guard !pending, let popup, let submit else { return }
        guard project?(field.stringValue) == rows else { refresh(keeping: row.id); return }
        pending = true
        submit(operation) { [weak self, weak popup] _ in
            guard let self, let popup, popup === self.popup else { return }
            self.pending = false
            self.refresh(keeping: row.id)
            self.field.window?.makeFirstResponder(self.field)
        }
    }
}
