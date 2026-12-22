import AppKit
import OSLog
import SwiftUI
import PolarTmuxHostClient

private let searchTimingLog = Logger(subsystem: "com.polarealm.polar-station", category: "Columbus")

public typealias ColumbusSearch = @MainActor (ColumbusRequest) async throws -> ColumbusResponse.Result
public typealias ColumbusExplorer = @MainActor (String, [ColumbusHit.Source]?, String?, ColumbusTreeSource?, Bool) async throws -> Void

public struct ColumbusResultActions {
    public let previewed: ColumbusHit.Source?
    public let previewStatus: String?
    public let location: @MainActor (ColumbusHit) -> String
    public let preview: @MainActor (ColumbusHit?) -> Void
    public let open: @MainActor ([ColumbusHit], Bool) async throws -> [ColumbusHit.Source: String]
    public init(previewed: ColumbusHit.Source?, previewStatus: String? = nil, location: @escaping @MainActor (ColumbusHit) -> String, preview: @escaping @MainActor (ColumbusHit?) -> Void,
                open: @escaping @MainActor ([ColumbusHit], Bool) async throws -> [ColumbusHit.Source: String]) {
        self.previewed = previewed
        self.previewStatus = previewStatus
        self.location = location
        self.preview = preview
        self.open = open
    }
}

struct ColumbusView: View {
    @ObservedObject var shortcuts: ApplicationShortcutCommandState
    let search: ColumbusSearch?
    let explorer: ColumbusExplorer?
    let showEditor: @MainActor (AnyView?) -> Void
    let explorerVisible: Bool
    let hostRevision: UInt64
    let setExplorerVisible: @MainActor (Bool, String?) throws -> Void
    let active: Bool
    let actions: ColumbusResultActions?
    @Environment(\.polarStationInterfaceTextScale) private var scale
    private enum Sort: String, CaseIterable { case relevance = "Relevance", latest = "Latest input", title = "Title" }
    private enum Grouping: String, CaseIterable { case topic = "By topic", host = "By host", repo = "By repo", none = "Ungrouped" }
    @State private var grouping = Grouping.topic
    @State private var order = Sort.relevance
    @State private var ranking = false
    private func sorted(_ hits: [ColumbusHit]) -> [ColumbusHit] {
        guard order != .relevance else { return hits }
        return hits.sorted { a, b in
            if order == .title {
                let comparison = a.title.localizedStandardCompare(b.title)
                if comparison != .orderedSame { return comparison == .orderedAscending }
            } else if a.latest_input_ms != b.latest_input_ms {
                if let left = a.latest_input_ms { return b.latest_input_ms.map { left > $0 } ?? true }
                return false
            }
            return (a.id.owner,a.id.endpoint,a.id.thread) < (b.id.owner,b.id.endpoint,b.id.thread)
        }
    }
    private struct SectionRows: Identifiable {
        let id: Int
        let label: String?
        let rows: [ColumbusHit]
    }
    private var sections: [SectionRows] {
        guard grouping != .none, let groups = page?.display?.groups else {
            return [SectionRows(id: 0, label: nil, rows: sorted(hits))]
        }
        let entries = grouping == .topic ? groups.topic : (grouping == .host ? groups.host : groups.repo)
        return entries.enumerated().map { index, group in
            SectionRows(id: index, label: group.label,
                        rows: sorted(group.members.compactMap { hits.indices.contains($0) ? hits[$0] : nil }))
        }
    }
    @State private var filingTarget: String?
    @State private var showingSaved = false
    @State private var savedRevision: ColumbusTreeSource?
    @State private var savedError: String?
    @State private var query = ""
    @State private var submitted = ""
    @State private var hits: [ColumbusHit] = []
    @State private var checked: Set<ColumbusHit.Source> = []
    @State private var failures: [ColumbusHit.Source: String] = [:]
    @State private var status: String?
    @State private var busy = false
    @State private var answered = false

    private struct Page {
        let result: ColumbusResponse.Result
        let query: String
        var checked: Set<ColumbusHit.Source>
        var grouping: Grouping
        var order: Sort
    }
    @State private var page: ColumbusResponse.Result?
    @State private var backStack: [Page] = []
    @State private var forwardStack: [Page] = []
    @State private var generation = UUID()
    @State private var editorGeneration = UUID()
    @State private var condition = ""
    @State private var showingHistory = false

    var body: some View {
        VStack(alignment: .leading, spacing: 8) {
            ViewThatFits(in: .horizontal) {
                HStack { destinations.fixedSize(); Spacer(minLength: 6); explorerButton.fixedSize() }
                VStack(alignment: .leading, spacing: 4) { destinations; explorerButton }
            }
            Divider()
            if showingSaved, let search {
                ColumbusSavedResults(search: search, selected: savedRevision, open: openSaved)
                if let savedError { Text(savedError).foregroundStyle(.secondary) }
            } else {
                if let search {
                    HStack {
                        Text("Unscanned sessions may be missing from search.").foregroundStyle(.secondary)
                        Spacer()
                        Button("Scan history…") { showingHistory = true }
                    }.sheet(isPresented: $showingHistory) { HistorySelection(search: search) }
                }
                searchContents
            }
        }.padding(10).font(.system(size: 14 * scale))
        .onChange(of: showingSaved) { saved in
            savedError = nil
            if !saved, savedRevision != nil {
                savedRevision = nil
                do { try setExplorerVisible(false, nil) } catch { status = error.localizedDescription }
            }
        }
        .onChange(of: active) { visible in if !visible { editorGeneration = UUID() } }
        .task(id: Projection(active: active, visible: explorerVisible, viewID: page?.view_id, revision: savedRevision, host: hostRevision, query: submitted, sources: answered ? hits.map(\.source) : nil)) {
            guard active, explorerVisible || canPrepareReview, let explorer else { return }
            do { try await explorer(submitted, answered ? hits.map(\.source) : nil, page?.view_id, savedRevision, page?.display?.result_page_version == 1) }
            catch {
                guard explorerVisible && !Task.isCancelled else { return }
                if savedRevision != nil { savedError = error.localizedDescription }
                else { status = error.localizedDescription }
            }
        }
    }

    private var destinations: some View {
        HStack(spacing: 12) {
            destination("Search", saved: false)
            destination("Saved results", saved: true)
        }
    }

    private func destination(_ title: String, saved: Bool) -> some View {
        Button(title) { showingSaved = saved }
            .buttonStyle(.plain)
            .fontWeight(showingSaved == saved ? .semibold : .regular)
            .padding(.vertical, 4)
            .overlay(alignment: .bottom) {
                if showingSaved == saved { Rectangle().fill(Color.accentColor).frame(height: 2) }
            }
            .accessibilityAddTraits(showingSaved == saved ? .isSelected : [])
    }

    private var explorerButton: some View {
        Button {
            do { try setExplorerVisible(!explorerVisible, savedRevision == nil ? page?.view_id : nil) }
            catch {
                if showingSaved { savedError = error.localizedDescription }
                else { status = error.localizedDescription }
            }
        } label: {
            Label("Idea Explorer", systemImage: explorerVisible ? "checkmark" : "sidebar.right")
        }.disabled(showingSaved && savedRevision == nil && !explorerVisible).accessibilityValue(explorerVisible ? "Open" : "Closed")
    }

    @ViewBuilder private var searchContents: some View {
            if page != nil || ranking {
                Text(submitted.isEmpty ? query : submitted).fontWeight(.semibold)
            } else {
                Text("Find sessions").fontWeight(.semibold)
                Text("Enter a question, quote, or detail you remember.").foregroundStyle(.secondary)
            }
            if page == nil {
                Divider()
                HStack {
                    ColumbusQueryField(text: $query, focusRequested: active && shortcuts.columbusFocusRequested,
                                       didFocus: { shortcuts.columbusFocusRequested = false }, submit: ask)
                    Button("Search ↵", action: ask).disabled(busy || ranking || query.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty)
                }
            }
            queryControls
            if let page {
                if let display = page.display, display.parent_count != nil {
                    Text(display.conditions.joined(separator: " › ")).fontWeight(.medium)
                }
                if let reviewed = page.reviewed, let total = page.total {
                    HStack {
                        Text("\(reviewed) of \(total) reviewed · \(max(0, total - reviewed)) remaining")
                        Spacer()
                        if page.display?.can_continue ?? (page.narrowed != true && reviewed < total),
                           let id = page.search_id {
                            Button("Review more") { run(.init(continuing: id, reviewed: reviewed), title: submitted, continuing: true) }
                                .disabled(ranking)
                        }
                    }
                }
                HStack {
                        Text("\(hits.count) recommended \(hits.count == 1 ? "session" : "sessions")").fontWeight(.semibold)
                        Spacer()
                        Menu("View") { groupPicker; Divider(); sortPicker }.fixedSize().disabled(hits.isEmpty)
                }
            }
            if let status = actions?.previewStatus ?? status {
                Text(status).font(.system(size: 13 * scale)).lineLimit(4).textSelection(.enabled)
            }
            resultList
            if page != nil && !hits.isEmpty { selectionActions }
    }

    private var resultList: some View {
            ScrollView {
                LazyVStack(alignment: .leading, spacing: 2) {
                    ForEach(sections) { section in
                        if let label = section.label {
                            HStack { Text(label); Spacer(); Text(String(section.rows.count)) }
                                .font(.system(size: 13 * scale, weight: .semibold))
                                .padding(5).background(.quaternary)
                        }
                        ForEach(section.rows) { hit in
                        HStack(alignment: .top) {
                            Toggle("Include " + hit.title, isOn: Binding(get: { checked.contains(hit.id) }, set: {
                                if $0 { checked.insert(hit.id) } else { checked.remove(hit.id) }
                            })).toggleStyle(.checkbox).labelsHidden()
                            VStack(alignment: .leading, spacing: 3) {
                                Text(verbatim: hit.title)
                                    .font(.system(size: 15 * scale, weight: .semibold)).lineLimit(2)
                                if let line = hit.paraphrase {
                                    Text(verbatim: line).font(.system(size: 13 * scale)).lineLimit(2)
                                }
                                Text(verbatim: [hit.repo_name, hit.host].compactMap { $0 }.joined(separator: " · "))
                                    .font(.system(size: 12 * scale)).foregroundStyle(.secondary).lineLimit(1)
                                if let failure = failures[hit.id] { Text(failure).font(.system(size: 13 * scale)).foregroundStyle(.red) }
                            }.frame(maxWidth: .infinity, alignment: .leading).contentShape(Rectangle())
                            .gesture(TapGesture(count: 2).onEnded { open([hit], batch: false) }
                                .exclusively(before: TapGesture().onEnded { actions?.preview(hit) }))
                            .accessibilityAction(named: "Preview") { actions?.preview(hit) }
                            .accessibilityAction(named: "Open Session") { open([hit], batch: false) }
                            .contextMenu {
                                if actions?.previewed == hit.id { Button("Close preview") { actions?.preview(nil) } }
                            }
                        }.padding(6).background(actions?.previewed == hit.id ? Color.accentColor.opacity(0.17) : Color.clear)
                        }
                    }
                    if let page, hits.isEmpty {
                        Text((page.reviewed ?? 0) < (page.total ?? 0) ? "No recommendations yet." :
                            (page.display?.parent_count == nil ? "No matching sessions" : "No sessions match these conditions."))

                    }
                }
            }
    }

    private var selectionActions: some View {
        ViewThatFits(in: .horizontal) {
            HStack { selectCount; Spacer(); selectionButtons }
            VStack(alignment: .leading) { selectCount; HStack { selectionButtons } }
        }
    }

    private var selectCount: some View {
        Toggle("\(checked.count) selected", isOn: Binding(get: { !hits.isEmpty && checked.count == hits.count }, set: {
            checked = $0 ? Set(hits.map(\.id)) : []
        })).toggleStyle(.checkbox).disabled(hits.isEmpty).help("Select all sessions")
    }

    @ViewBuilder private var selectionButtons: some View {
        Button("Save…", action: editSelection).disabled(checked.isEmpty || busy || ranking)
        let tabs = (checked.count + 8) / 9
        Button(tabs > 1 ? "Open in \(tabs) new tabs" : "Open in new tab") {
            open(selectedRows, batch: true)
        }.disabled(checked.isEmpty || busy || ranking)
    }

    private var groupPicker: some View {
        Picker("Group by", selection: $grouping) {
            ForEach(Grouping.allCases, id: \.self) { Text($0.rawValue).tag($0) }
        }.pickerStyle(.inline)
    }
    private enum NarrowChoice: Hashable {
        case filter(Int, String)
        case suggestion(String)

        var label: String {
            switch self {
            case .filter(_, let label), .suggestion(let label): return label
            }
        }
    }

    @ViewBuilder private var queryControls: some View {
        if let page, let id = page.view_id, let total = page.total, total > 0 {
            TextField("Refine \(total) \(total == 1 ? "candidate" : "candidates")…", text: $condition).onSubmit {
                let text = condition.trimmingCharacters(in: .whitespacesAndNewlines)
                if !text.isEmpty { run(.init(view: id, condition: text), title: submitted) }
            }.disabled(ranking)
        }
        HStack {
            Button("‹") { navigate(back: true) }.disabled(backStack.isEmpty || ranking).help("Back")
            Button("›") { navigate(back: false) }.disabled(forwardStack.isEmpty || ranking).help("Forward")
            if let page, let id = page.view_id {
                let filters = page.filters ?? []
                let extra = (page.display?.suggestions ?? []).map(NarrowChoice.suggestion)
                if !extra.isEmpty || !filters.isEmpty {
                    Menu("Filters…") {
                        if !extra.isEmpty {
                            Section("Suggested searches") {
                                ForEach(extra, id: \.self) { choice in narrowButton(choice, view: id) }
                            }
                        }
                        ForEach(["topic", "confirmed_topic", "repo", "host"], id: \.self) { field in
                            let matches = filters.indices.filter { filters[$0].field == field }
                            if !matches.isEmpty {
                                Section(["topic": "Suggested topics", "confirmed_topic": "Saved topics", "repo": "Repositories", "host": "Hosts"][field] ?? field) {
                                    ForEach(matches, id: \.self) { index in
                                        let filter = filters[index]
                                        let name = filter.label ?? filter.path.joined(separator: " › ")
                                        let qualifier = field == "topic" && (page.reviewed ?? 0) < (page.total ?? 0) ? " reviewed" : ""
                                        narrowButton(.filter(index, "\(name) · \(filter.count)\(qualifier)"), view: id)
                                    }
                                }
                            }
                        }
                    }.fixedSize().disabled(ranking)
                }
            }
            Spacer(minLength: 0)
            Button("Clear", action: clear).disabled(page == nil && !ranking && query.isEmpty)
        }
    }
    private func narrowButton(_ choice: NarrowChoice, view: String) -> some View {
        Button(choice.label) {
            switch choice {
            case .filter(let index, _): run(.init(view: view, filter: index), title: submitted)
            case .suggestion(let text): run(.init(view: view, condition: text), title: submitted)
            }
        }
    }
    private var sortPicker: some View {
        Picker("Sort results", selection: Binding(get: { order }, set: { order = $0 })) {
            ForEach(Sort.allCases, id: \.self) { Text($0.rawValue).tag($0) }
        }.pickerStyle(.inline)
    }
    private func apply(_ rows: [ColumbusHit]) {
        let ids = Set(rows.map(\.id))
        if let previewed = actions?.previewed, !ids.contains(previewed) { actions?.preview(nil) }
        hits = rows
        checked = ids
        failures = failures.filter { ids.contains($0.key) }
    }

    private var canPrepareReview: Bool {
        answered && savedRevision == nil && page?.view_id != nil && page?.display?.result_page_version == 1
    }
    private struct Projection: Equatable { let active: Bool, visible: Bool, viewID: String?, revision: ColumbusTreeSource?, host: UInt64, query: String, sources: [ColumbusHit.Source]? }

    private func openSaved(_ revision: ColumbusTreeSource) {
        showEditor(nil)
        savedError = nil
        savedRevision = revision
        do { try setExplorerVisible(true, nil) } catch { savedError = error.localizedDescription }
    }
    private func showDraft(_ result: ColumbusResponse.Result) {
        guard let search, let draft = result.draft, let id = result.view_id else { status = result.code ?? "Could not prepare topic tree"; return }
        showEditor(AnyView(ColumbusTreeEditor(draft: draft, question: result.question ?? submitted, base: result.base, viewID: id, confirmed: { filingTarget = $0 },
            search: search, close: { showEditor(nil) })
            .environment(\.polarStationInterfaceTextScale, scale)))
    }

    private var selectedRows: [ColumbusHit] {
        var seen = Set<ColumbusHit.Source>()
        return sections.flatMap(\.rows).filter { checked.contains($0.id) && seen.insert($0.source).inserted }
    }

    private func editSelection() {
        guard let search, let id = page?.view_id else { return }
        busy = true
        let selected = selectedRows.map(\.source)
        let ticket = editorGeneration
        Task { @MainActor in
            defer { busy = false }
            do {
                let result = try await search(.init(draftFor: id, sources: selected, target: filingTarget))
                guard ticket == editorGeneration, active else { return }
                showDraft(result)
            } catch { status = error.localizedDescription }
        }
    }

    private func open(_ rows: [ColumbusHit], batch: Bool) {
        guard let actions, !busy, !rows.isEmpty else { return }
        busy = true
        Task { @MainActor in
            defer { busy = false }
            do {
                failures = try await actions.open(rows, batch)
                if !failures.isEmpty { checked = Set(failures.keys); status = "Select Open to retry failed Sessions." }
            } catch { status = error.localizedDescription }
        }
    }

    private func ask() {
        let question = query.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !question.isEmpty else { return }
        run(.init(query: question, offset: 0, kind: "prepare_search", target: filingTarget), title: question, submittedAt: ProcessInfo.processInfo.systemUptime)
    }

    private var snapshot: Page? {
        page.map { Page(result: $0, query: submitted, checked: checked, grouping: grouping, order: order) }
    }

    private func navigate(back: Bool) {
        guard let current = snapshot else { return }
        let next = back ? backStack.popLast() : forwardStack.popLast()
        guard let next else { return }
        if back { forwardStack.append(current) } else { backStack.append(current) }
        page = next.result; apply(next.result.hits ?? []); checked = next.checked
        submitted = next.query; query = next.query; order = next.order; grouping = next.grouping; condition = ""; status = nil
    }

    private func clear() {
        generation = UUID(); editorGeneration = UUID(); ranking = false; page = nil; answered = false; grouping = .topic; order = .relevance
        savedRevision = nil; showEditor(nil); actions?.preview(nil); try? setExplorerVisible(false, nil)
        backStack = []; forwardStack = []; apply([]); submitted = ""; query = ""; condition = ""; status = nil
    }

    private func run(_ request: ColumbusRequest, title: String, continuing: Bool = false, submittedAt: TimeInterval? = nil) {
        guard !ranking, !busy, let search else { return }
        let previous = snapshot
        let started = ProcessInfo.processInfo.systemUptime
        let ticket = UUID()
        generation = ticket; ranking = true; status = previous == nil ? "Expanding search terms and updating the index…" : "Reviewing these results…"
        searchTimingLog.info("Columbus submission to feedback state: \((ProcessInfo.processInfo.systemUptime - started) * 1000) ms")
        Task { @MainActor in
            defer { if generation == ticket { ranking = false } }
            do {
                var result = try await search(request)
                if result.kind == "prepared", let id = result.search_id, generation == ticket {
                    status = "Reviewing candidates (\(result.total ?? 0))"
                    result = try await search(.init(continuing: id, reviewed: 0))
                }
                guard generation == ticket else { return }
                guard let rows = result.hits else { status = result.code ?? "Search unavailable"; return }
                let received = ProcessInfo.processInfo.systemUptime
                if let previous { backStack.append(previous) }
                if !showingSaved { savedRevision = nil }
                forwardStack = []; page = result; answered = true
                submitted = title; condition = ""
                apply(rows)
                if let submittedAt {
                    let elapsed = Int((ProcessInfo.processInfo.systemUptime - submittedAt) * 1000)
                    searchTimingLog.info("First Columbus results applied in \(elapsed) ms")
                }
                if (continuing || result.narrowed == true), let previous {
                    checked.subtract(Set((previous.result.hits ?? []).map(\.id)).subtracting(previous.checked))
                }
                status = nil
                searchTimingLog.info("Columbus result to list state: \((ProcessInfo.processInfo.systemUptime - received) * 1000) ms")
            } catch { if generation == ticket { status = error.localizedDescription } }
        }
    }

}

/// The sidebar can be attached after SwiftUI updates. Deliver focus to its
/// actual window once the AppKit field is mounted.
private struct ColumbusQueryField: NSViewRepresentable {
    @Environment(\.polarStationInterfaceTextScale) private var scale
    @Binding var text: String
    let focusRequested: Bool
    let didFocus: () -> Void
    let submit: () -> Void

    final class Field: NSTextField, NSTextFieldDelegate {
        var edit: ((String) -> Void)?
        var submitQuery: (() -> Void)?
        var pendingFocus: (() -> Void)?
        private var scheduled = false

        override func viewDidMoveToWindow() {
            super.viewDidMoveToWindow()
            scheduleFocus()
        }

        func scheduleFocus() {
            guard pendingFocus != nil, window != nil, !scheduled else { return }
            scheduled = true
            DispatchQueue.main.async { [weak self] in
                guard let self else { return }
                scheduled = false
                guard let acknowledge = pendingFocus, let window, window.isKeyWindow,
                      currentEditor() != nil || window.makeFirstResponder(self) else { return }
                pendingFocus = nil
                acknowledge()
            }
        }

        func controlTextDidChange(_ notification: Notification) { edit?(stringValue) }
        func control(_ control: NSControl, textView: NSTextView, doCommandBy command: Selector) -> Bool {
            guard command == #selector(NSResponder.insertNewline(_:)) else { return false }
            submitQuery?()
            return true
        }
    }

    func makeNSView(context: Context) -> Field {
        let field = Field()
        field.placeholderString = "Search Sessions"
        field.setAccessibilityLabel("Search Sessions")
        field.setContentHuggingPriority(.defaultLow, for: .horizontal)
        field.setContentCompressionResistancePriority(.defaultLow, for: .horizontal)
        field.delegate = field
        return field
    }

    func updateNSView(_ field: Field, context: Context) {
        field.font = .systemFont(ofSize: 14 * scale)
        if field.stringValue != text { field.stringValue = text }
        field.edit = { text = $0 }
        field.submitQuery = submit
        field.pendingFocus = focusRequested ? didFocus : nil
        field.scheduleFocus()
    }
}

private struct HistorySelection: View {
    let search: ColumbusSearch
    @Environment(\.dismiss) private var dismiss
    @State private var scopes: [ColumbusHistoryScope] = []
    @State private var gaps: [ColumbusHistoryScope] = []
    @State private var selected = Set<ColumbusHistoryScope>()
    @State private var ticket: UUID?
    @State private var mode = "incremental"
    @State private var progress: UInt64?
    @State private var busy = false
    @State private var paused = false
    @State private var done = false
    @State private var status = "Reading configured sources…"

    var body: some View {
        VStack(alignment: .leading, spacing: 12) {
            Text("Scan session history").font(.headline)
            Text("Select up to 16 sources. Only Codex provides structured inputs. Claude and other harnesses are unavailable.")
                .foregroundStyle(.secondary).fixedSize(horizontal: false, vertical: true)
            List(scopes, id: \.self) { scope in
                Toggle(isOn: Binding(get: { selected.contains(scope) }, set: { value in
                    if value { selected.insert(scope) } else { selected.remove(scope) }
                })) {
                    Text("\(scope.host)   /   \(scope.endpoint)   /   \(scope.harness)")
                    if gaps.contains(scope) { Text("Capture interrupted").foregroundStyle(.orange) }
                }.toggleStyle(.checkbox)
            }.disabled(busy || progress != nil)
            Picker("Mode", selection: $mode) {
                Text("Incremental").tag("incremental")
                Text("Full history").tag("full")
            }.pickerStyle(.segmented).disabled(busy || progress != nil)
            Text(mode == "full" ? "Read stored user inputs, including closed sessions, on selected sources." :
                 "Only sessions with a previous baseline can be updated. Other sessions will be skipped.")
                .foregroundStyle(.secondary).fixedSize(horizontal: false, vertical: true)
            Text(status).textSelection(.enabled).lineLimit(4)
            HStack {
                Button(done ? "Close" : "Cancel") {
                    if let ticket, !done { Task { _ = try? await search(.init(history: "history_cancel", ticket: ticket)) } }
                    dismiss()
                }.disabled(busy)
                Spacer()
                if busy {
                    ProgressView().controlSize(.small)
                    Button(paused ? "Pausing…" : "Pause") { paused = true }.disabled(paused)
                } else if !done {
                    Button(progress == nil ? (mode == "full" ? "Start full scan" : "Start incremental scan") : "Resume") {
                        busy = true
                        paused = false
                    }.disabled(ticket == nil || selected.isEmpty || selected.count > 16)
                }
            }
        }.padding(20).frame(width: 530, height: 420)
        .interactiveDismissDisabled(busy)
        .task {
            do {
                let r = try await search(.init(history: "history_sources"))
                ticket = r.ticket
                scopes = r.scopes ?? []
                gaps = r.gaps ?? []
                status = r.code ?? (scopes.isEmpty ? "No available sources." : "Choose the sources to scan.")
            } catch { status = error.localizedDescription }
        }
        .task(id: busy) {
            guard busy, let ticket else { return }
            defer { busy = false }
            do {
                while !Task.isCancelled && !paused {
                    let request = progress.map { ColumbusRequest(history: "history_next", ticket: ticket, step: $0) }
                        ?? ColumbusRequest(history: "history_start", ticket: ticket, selections: scopes.filter(selected.contains), mode: mode)
                    let r = try await search(request)
                    guard !Task.isCancelled else { return }
                    guard r.ticket == ticket, let step = r.step, r.kind == "history_progress" else {
                        status = r.code ?? "History request failed."
                        return
                    }
                    progress = step
                    done = r.done == true
                    status = "\(done ? "Finished" : "Scanning") · \(r.scanned ?? 0) sessions · \(r.skipped ?? 0) missing a baseline"
                    if done { return }
                }
                if paused { status = "Paused · " + status }
            } catch { status = error.localizedDescription }
        }
    }
}
