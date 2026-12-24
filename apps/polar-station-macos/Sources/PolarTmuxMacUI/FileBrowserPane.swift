import AppKit
import PolarTmuxHostClient
import SwiftUI
import UniformTypeIdentifiers

/// The footer borrows these actions only while this Pane owns the window input.
@MainActor public final class FileHistoryBar: ObservableObject {
    public init() {}
    public var changed: (() -> Void)?
    @Published public var quoteReason = "Choose a recipient first."
    @Published public var canUpload = false
    public var perform: ((Bool, [String], [String]) -> Void)?
    public fileprivate(set) var origin: String?
    public fileprivate(set) var mode = "browse"
    public fileprivate(set) var host = ""
    public var pick: ((String, String, String) -> Void)?
    public fileprivate(set) var taskStatus = ""
    public fileprivate(set) var taskLabel = ""
    public fileprivate(set) var taskAction: (() -> Void)?
}

@MainActor
public struct FileBrowserPane: View {
    @ObservedObject private var bar: FileHistoryBar
    @State private var attached: [Row] = []
    @State private var selectedPaths = Set<String>()
    private let request: (PolarTmuxJSONValue) async throws -> PolarTmuxJSONValue

    @State private var hosts: [Host] = []
    @State private var orders: [SortOption] = []
    @State private var order = ""
    @State private var location = Location(target_id: "", path: "/")
    @State private var pathDraft = "/"
    @State private var selection: String?
    @State private var rows: [Row] = []
    @State private var snapshot: String?
    @State private var trail: PolarTmuxJSONValue?
    @State private var canBack = false
    @State private var canForward = false
    @State private var hasMore = false
    @State private var query = ""
    @State private var hidden = false
    @FocusState private var searchFocused: Bool
    @FocusState private var tableFocused: Bool
    @State private var historyCursor: HistoryCursor?
    @State private var history = false
    @State private var cancelling: String?
    @State private var transfersEnabled = false
    @State private var showTransfers = false
    @State private var transferSelection: String?
    @State private var transfers: [Transfer] = []
    @State private var fetchingTransfers = false
    @State private var refreshAgain = false
    @State private var downloadFolder = ""
    @State private var customDownloadFolder = false
    @State private var loading = false
    @State private var message: String?
    @State private var transferID: String?
    @State private var historyLayout = 1
    @State private var remoteSelection: String?
    @State private var revealName: String?
    @State private var task: Task<Void, Never>?
    @State private var generation = 0
    @State private var uploadReview: UploadReview?
    @State private var uploadFilename = ""

    @ObservedObject private var clipboard = BrowserClipboard.shared
    @State private var filePrompt: FilePrompt?
    @State private var editName = ""
    @FocusState private var nameFocused: Bool
    @State private var selectingAll = false
    @State private var browserJobs: [String:(Location,UUID)] = [:]
    @State private var historyQuery = ""
    @State private var editingPath = false
    @State private var searching = false
    @FocusState private var pathFocused: Bool
    public init(location: StationPaneContentV1.FileBrowserLocation? = nil, bar: FileHistoryBar? = nil, request: @escaping (PolarTmuxJSONValue) async throws -> PolarTmuxJSONValue) {
        _bar = ObservedObject(wrappedValue: bar ?? FileHistoryBar())
        self.request = request
        if let location {
            if self.bar.host.isEmpty { self.bar.host = location.target_id }
            _location = State(initialValue: Location(target_id: location.target_id, path: location.path))
        }
    }

    public var body: some View {
        VStack(alignment: .leading, spacing: 10) {
            navigation
            if showTransfers {
                transferList
                if let message { Text(message).font(.caption).foregroundStyle(.secondary) }
            } else {
                fileList
                if let current = transfers.first {
                    Button {
                        transferSelection = current.id
                        showTransfers = true
                    } label: {
                        Label((current.path as NSString).lastPathComponent + " · " + current.summary,
                              systemImage: current.icon)
                            .lineLimit(1).truncationMode(.middle)
                    }.buttonStyle(.plain).font(.caption).help("Show transfer")
                }
            }
        }
        .padding(6)
        .onKeyPress("l", phases: .down) { press in
            guard !history, !showTransfers, press.modifiers == .command else { return .ignored }
            editPath()
            return .handled
        }
        .sheet(item: $filePrompt, onDismiss: { tableFocused = true }) { item in fileDialog(item) }
        .sheet(item: $uploadReview) { review in
            uploadEditor(review)
                .interactiveDismissDisabled()
        }
        .alert("Cancel this transfer?", isPresented: Binding(
            get: { cancelling != nil }, set: { if !$0 { cancelling = nil } }
        ), presenting: cancelling) { id in
            Button("Keep transfer", role: .cancel) {}
            Button("Cancel transfer", role: .destructive) { cancelTransfer(id) }
        } message: { id in
            let path = transfers.first { $0.id == id }?.path
            Text((path.map { ($0 as NSString).lastPathComponent + " — " } ?? "") + "You will lose the saved progress.")
        }
        .onAppear { updateHistoryBar(); loadHosts() }
        .onChange(of: transferSelection) { _, _ in if showTransfers { updateHistoryBar() } }
        .onChange(of: activeTransfer?.summary) { _, _ in if showTransfers { updateHistoryBar() } }
        .onChange(of: location.target_id) { _, _ in updateHistoryBar() }
        .onChange(of: showTransfers) { _, _ in updateHistoryBar() }
        .onChange(of: attached.map(\.id)) { _, _ in updateHistoryBar() }
        .onReceive(NotificationCenter.default.publisher(for: Self.transfersChanged)) { _ in refreshTransfers() }
        .onDisappear {
            cancelRequest()
            closeDirectory()
        }
        .onChange(of: history) { _, active in
            updateHistoryBar()
            if active { remoteSelection = rows.first(where: { $0.id == selection })?.name }
            rows = []
            selection = nil
            selectedPaths.removeAll()
            refresh()
        }
        .onKeyPress("f", phases: .down) { press in
            guard !showTransfers, press.modifiers == .command, transferID == nil else { return .ignored }
            searching = true
            return .handled
        }

    }


    @ViewBuilder private var fileList: some View {
            Table(visibleRows, selection: tableSelection) {
                TableColumn("Name") { row in
                    HStack(spacing: 5) {
                        if history, row.origin != nil || row.received {
                            Button { toggleAttachment(row) } label: {
                                Image(systemName: attached.contains(where: { $0.id == row.id }) ? "checkmark.square.fill" : "square")
                            }.buttonStyle(.plain).disabled(!canAttach(row))
                                .accessibilityLabel("Attach " + row.name)
                        }
                        VStack(alignment: .leading) {
                            Label(row.name, systemImage: row.icon).lineLimit(1).help(row.upload?.detail ?? row.name)
                                .opacity(!history && clipboard.host == location.target_id && clipboard.cutPaths.contains(row.id) ? 0.48 : 1)
                            if history && historyLayout > 1 {
                                if historyLayout == 2 {
                                    Text(row.source.path).font(.caption).lineLimit(1).truncationMode(.middle).help(row.detail)
                                } else {
                                    Text(row.session ?? "").font(.caption).lineLimit(1).help(row.session ?? "")
                                    HStack {
                                        Text(row.source.path).truncationMode(.middle).help(row.detail)
                                        if let date = row.date { Text(date, style: .time) }
                                    }.font(.caption).lineLimit(1)
                                }
                            }
                        }
                    }
                }
                if history && historyLayout == 1 {
                    TableColumn("Host") { row in Text(row.host).lineLimit(1).help(row.host) }
                    TableColumn("Session") { row in Text(row.title).lineLimit(1).help(row.title) }
                }
                if historyLayout != 3 {
                    TableColumn(history ? (historyLayout == 1 ? "Original path" : "Host · Session") : "Type · Modified") { row in
                        let label = history ? (historyLayout == 1 ? row.source.path : (row.session ?? "")) : row.detail
                        Text(label).lineLimit(1).truncationMode(.middle).help(label + "\n" + row.detail)
                    }
                    TableColumn(history ? "When" : "Size") { row in
                        if let date = row.date {
                            Text(date, format: .dateTime.month().day().hour().minute())
                                .lineLimit(1).help(date.formatted())
                        } else if let size = row.size {
                            Text(ByteCountFormatter.string(fromByteCount: size, countStyle: .file))
                        }
                    }
                    .width(history ? 130 : 75)
                }
            }
            .onGeometryChange(for: Int.self) { $0.size.width < 430 ? 3 : ($0.size.width < 800 ? 2 : 1) } action: { historyLayout = $0 }
            .focused($tableFocused)
            .onKeyPress(phases: .down, action: fileKey)
            .contextMenu(forSelectionType: String.self) { ids in
                if ids.count == 1, (!history || attached.count < 2), let row = rows.first(where: { ids.contains($0.id) }) {
                    Button("Open") { open(row) }.disabled(row.missing)
                    if !row.received { Button(!history && location.target_id == "local" ? "Copy Path" : "Copy Remote Path") { copyPath(row.source.path) } }
                    if let local = row.local { Button("Copy Local Path") { copyPath(local) } }
                    if row.canDownload { Button("Download To…") { chooseDownload(row) } }
                    if row.local != nil && !row.missing {
                        Button("Open With…") { openWith(row) }
                        Button("Show in Finder") { reveal(row) }
                        if !row.received {
                            Button("Show Remote Directory") { showRemote(row) }
                            Button("Upload to Original Folder…") { prepareUpload(downloadID: row.id) }
                            Button("Switch to This Session") {
                                if let key = row.origin, let title = row.session {
                                    bar.pick?(key, title, row.source.target_id)
                                }
                            }.disabled(row.origin == nil)
                        }
                    } else if let upload = row.upload {
                        Button("Show Remote Directory") { showRemote(row) }
                        if upload.canRetryNotification {
                            Button("Check or Retry Notification") { retryNotification(upload) }
                        }
                    }
                }
                if !history && !actions.isEmpty {
                    fileMenu(ids).disabled(!canManage)
                }
            } primaryAction: { ids in
                if ids.count == 1, (!history || attached.count < 2), let row = rows.first(where: { ids.contains($0.id) }) { open(row) }
            }
            .disabled(transferID != nil)
            .overlay {
                if visibleRows.isEmpty && !loading && message == nil {
                    Text(history ? "No transfers" : (location.target_id.isEmpty ? "Choose an SSH host" : "No files to show"))
                        .foregroundStyle(.secondary)
                        .allowsHitTesting(false)
                }
            }
            HStack {
                if loading { ProgressView().controlSize(.small) }
                if let message { Text(message).font(.caption).foregroundStyle(.secondary).lineLimit(3).help(message).textSelection(.enabled) }
                Spacer()
                if let transferID {
                    Button("Cancel Transfer…") { cancelling = transferID }
                } else if history ? historyCursor != nil : hasMore {
                    Button("Load more") { more() }.disabled(loading)
                }
                if transferID == nil { selectionActions.disabled(loading) }
            }
            if history { downloadFolderBar.disabled(loading) }
    }

    private var downloadFolderBar: some View {
        HStack(spacing: 8) {
            Label("Download folder", systemImage: "folder")
                .fixedSize()
            Text(downloadFolder.isEmpty ? "—" : (downloadFolder as NSString).abbreviatingWithTildeInPath)
                .lineLimit(1).truncationMode(.middle)
                .frame(maxWidth: .infinity, alignment: .leading)
                .foregroundStyle(.secondary).help(downloadFolder).textSelection(.enabled)
            Button("Change…") {
                let panel = NSOpenPanel()
                panel.canChooseFiles = false
                panel.canChooseDirectories = true
                panel.canCreateDirectories = true
                panel.allowsMultipleSelection = false
                panel.prompt = "Choose Folder"
                panel.message = "Save future remote files here. Existing downloads stay where they are."
                if !downloadFolder.isEmpty { panel.directoryURL = URL(fileURLWithPath: downloadFolder, isDirectory: true) }
                panel.begin { result in
                    guard result == .OK, let folder = panel.url, history else { return }
                    submit(["kind": .string("set_download_directory"), "path": .string(folder.path)], receive: acceptFolder)
                }
            }.accessibilityLabel("Change download folder")
            Button("Reset") {
                submit(["kind": .string("reset_download_directory")], receive: acceptFolder)
            }.disabled(!customDownloadFolder).help("Restore the default download folder")
        }
    }

    private func acceptFolder(_ reply: Reply) {
        downloadFolder = reply.download_directory ?? ""
        customDownloadFolder = reply.custom_directory == true
    }

    public static let transfersChanged = Notification.Name("PolarStationFileTransfersChanged")

    private struct Transfer: Decodable, Identifiable {
        let id, target_id, path, phase: String
        let upload, pause, resume, check, cancel: Bool
        let dismiss, clear_cut: Bool?
        var icon: String { id.hasPrefix("fm-") ? "doc.on.doc" : upload ? "arrow.up.circle" : "arrow.down.circle" }
        let message: String?
        let bytes: Int64
        let total: Int64?
        var summary: String {
            if dismiss == true { return message ?? "Result" }
            let amount = ByteCountFormatter.string(fromByteCount: bytes, countStyle: .file)
            let size = total.map { " / " + ByteCountFormatter.string(fromByteCount: $0, countStyle: .file) } ?? ""
            return phase.replacingOccurrences(of: "_", with: " ").capitalized + " · " + amount + size
        }
    }

    private var activeTransfer: Transfer? {
        transfers.first(where: { $0.id == transferSelection })
    }

    private var transferList: some View {
        List(transfers, selection: $transferSelection) { item in
            HStack(spacing: 8) {
                Image(systemName: item.icon)
                VStack(alignment: .leading, spacing: 3) {
                    Text((item.path as NSString).lastPathComponent).lineLimit(1).truncationMode(.middle).help(item.path)
                    Text(item.target_id + " · " + item.summary).font(.caption).foregroundStyle(.secondary)
                    if let total = item.total, total > 0 {
                        ProgressView(value: Double(min(item.bytes, total)), total: Double(total))
                    }
                    if let note = item.message { Text(note).font(.caption).textSelection(.enabled) }
                }
            }.padding(.vertical, 4)
        }.overlay {
            if transfers.isEmpty { Text("No active transfers").foregroundStyle(.secondary) }
        }
    }

    @ViewBuilder private var transferActions: some View {
        if let item = activeTransfer {
            if item.dismiss == true { Button("Dismiss") { control(item, "cancel_transfer") } }
            if item.pause { Button("Pause") { control(item, "pause_transfer") } }
            if item.resume { Button("Resume") { control(item, "resume_transfer") } }
            if item.check { Button("Check result") { control(item, "check_transfer") } }
            if item.cancel { Button("Cancel…") { cancelling = item.id } }
        }
        Spacer(minLength: 0)
        Button { refreshTransfers() } label: { Image(systemName: "arrow.clockwise") }.help("Refresh transfers")
    }

    private func control(_ item: Transfer, _ intent: String) {
        Task { @MainActor in
            do {
                _ = try await request(.object(["kind": .string(intent), "id": .string(item.id)]))
                message = nil
                refreshTransfers()
            } catch { message = error.localizedDescription }
        }
    }

    private func refreshTransfers() {
        guard transfersEnabled else { return }
        guard !fetchingTransfers else { refreshAgain = true; return }
        fetchingTransfers = true
        Task { @MainActor in
            defer {
                fetchingTransfers = false
                if refreshAgain { refreshAgain = false; refreshTransfers() }
            }
            do {
                let result = try await request(.object(["kind": .string("transfers")]))
                let reply = try JSONDecoder().decode(Reply.self, from: JSONEncoder().encode(result))
                let previous = transfers
                transfers = reply.rows ?? []
                finishBrowserJobs()
                if activeTransfer == nil { transferSelection = transfers.first?.id }
                if history && !showTransfers && !loading && previous.count > transfers.count { refresh() }
            } catch {
                if showTransfers { message = error.localizedDescription }
            }
        }
    }

    private var visibleRows: [Row] {
        guard history, !historyQuery.isEmpty else { return rows }
        return rows.filter { $0.name.localizedCaseInsensitiveContains(historyQuery) || ($0.session ?? "").localizedCaseInsensitiveContains(historyQuery) }
    }

    private func canAttach(_ row: Row) -> Bool {
        !row.missing && row.local != nil
    }

    private func toggleAttachment(_ row: Row) {
        guard canAttach(row), !loading else { return }
        if let i = attached.firstIndex(where: { $0.id == row.id }) { attached.remove(at: i) }
        else { attached.append(row) }
        selection = attached.count == 1 ? attached.first?.id : nil
    }

    private var tableSelection: Binding<Set<String>> {
        Binding(get: {
            history && !attached.isEmpty ? Set(attached.map(\.id)).intersection(visibleRows.map(\.id))
                : history ? Set([selection].compactMap { $0 }) : selectedPaths
        }, set: { ids in
            guard !loading else { return }
            if history {
                let visible = Set(visibleRows.map(\.id))
                attached.removeAll { visible.contains($0.id) && !ids.contains($0.id) }
                for row in visibleRows where ids.contains(row.id) && canAttach(row) && !attached.contains(where: { $0.id == row.id }) {
                    attached.append(row)
                }
            } else { selectedPaths = ids }
            selection = ids.count == 1 ? ids.first : nil
        })
    }

    @ViewBuilder private var selectionActions: some View {
        let files = history ? attached : visibleRows.filter { selectedPaths.contains($0.id) }
        if !files.isEmpty && files.allSatisfy({ $0.kind == "file" || $0.kind == "symlink" }) {
            let ids = history ? files.map(\.id) : []
            let paths = files.map { $0.local ?? $0.source.path }
            if !history && files.allSatisfy(\.canDownload) {
                Button("Download") { download(files[0], to: nil, openAfter: false, remaining: Array(files.dropFirst())) }
            }
            HStack {
                Button("Quote") { bar.perform?(false, paths, ids) }
                    .disabled(!bar.quoteReason.isEmpty)
            }.help(bar.quoteReason.isEmpty ? "Insert paths into the draft" : bar.quoteReason)
            if bar.canUpload {
                Button("Upload & Quote…") { bar.perform?(true, paths, ids) }
            }
        }
    }

    private func updateHistoryBar() {
        bar.mode = showTransfers ? "transfers" : history ? "history" : "browse"
        bar.host = location.target_id
        bar.taskStatus = activeTransfer?.summary ?? "Select a transfer"
        bar.taskLabel = ""
        bar.taskAction = nil
        if showTransfers, let item = activeTransfer {
            let command = item.dismiss == true ? "dismiss" : item.pause ? "pause" : item.resume ? "resume" : item.check ? "check" : item.cancel ? "cancel" : ""
            bar.taskLabel = command.capitalized
            if !command.isEmpty {
                bar.taskAction = {
                    guard activeTransfer?.id == item.id else { return }
                    if command == "dismiss" { control(item, "cancel_transfer") }
                    else if command == "cancel" { cancelling = item.id }
                    else { control(item, command + "_transfer") }
                }
            }
        }
        let first = attached.first?.origin
        bar.origin = history && attached.allSatisfy { $0.origin == first } ? first : nil
        bar.changed?()
    }

    private var navigation: some View {
        ViewThatFits(in: .horizontal) {
            HStack(spacing: 6) {
                viewPicker
                if showTransfers { transferActions }
                else if history { historyActions }
                else { directoryControls.frame(minWidth: actions.isEmpty ? 570 : 638).disabled(transferID != nil) }
                if !showTransfers { searchButton }
            }
            VStack(alignment: .leading, spacing: 4) {
                HStack { viewPicker; Spacer(); if !showTransfers { searchButton } }
                if showTransfers { ScrollView(.horizontal) { HStack { transferActions } } }
                else if history { historyActions }
                else { directoryToolbar.disabled(transferID != nil) }
            }
        }.lineLimit(1).controlSize(.small)
    }

    private var viewPicker: some View {
        HStack(spacing: 6) {
                Picker("View", selection: Binding(get: { showTransfers ? 1 : (history ? 2 : 0) }, set: { view in
                    searching = false
                    showTransfers = view == 1
                    if showTransfers { refreshTransfers() } else { history = view == 2 }
                })) {
                    Label("Browse", systemImage: "folder").tag(0).help("Browse")
                    Label("Transfers", systemImage: "arrow.up.arrow.down").tag(1).help("Transfers").disabled(!transfersEnabled)
                    Label("History", systemImage: "clock").tag(2).help("History")
                }.pickerStyle(.segmented).labelsHidden().labelStyle(.iconOnly).fixedSize().disabled(transferID != nil)
                if !transfers.isEmpty {
                    Text(String(transfers.count)).monospacedDigit().font(.caption).help("Unfinished transfers")
                }
        }
    }

    private var searchButton: some View {
        let title = history ? "Search history" : "Search this directory"
        // SwiftUI can write the same value back while presenting and closing the popover.
        let value = Binding<String>(
            get: { history ? historyQuery : query },
            set: { text in
                if history { historyQuery = text }
                else if query != text { query = text; browse("filter") }
            })
        return Button { searching = true } label: {
            Image(systemName: value.wrappedValue.isEmpty ? "magnifyingglass" : "magnifyingglass.circle.fill")
        }
        .help(title).accessibilityLabel(title)
        .disabled(transferID != nil || (!history && location.target_id.isEmpty))
        .popover(isPresented: $searching) {
            HStack {
                TextField(title, text: value)
                    .focused($searchFocused)
                    .onSubmit {
                        if let first = visibleRows.first { tableSelection.wrappedValue = [first.id] }
                        searching = false
                        tableFocused = true
                    }
                    .onExitCommand { endSearch() }
                Button { endSearch() } label: { Image(systemName: "xmark.circle") }.help("Clear search")
            }.padding(10).frame(width: 260)
                .onAppear { searchFocused = true }
                .onExitCommand { endSearch() }
        }
    }

    private var historyActions: some View {
        HStack(spacing: 5) {
            if attached.count < 2, let row = visibleRows.first(where: { $0.id == selection }) {
                if row.local != nil && !row.missing {
                    Button { reveal(row) } label: { Label("Local folder", systemImage: "folder") }.help("Local folder")
                }
                if !row.received { Button { showRemote(row) } label: { Label("Remote folder", systemImage: "network") }.help("Remote folder") }
                if row.local != nil && !row.received {
                    Button { prepareUpload(downloadID: row.id) } label: {
                        Label("Upload to Original Folder…", systemImage: "square.and.arrow.up")
                    }.help("Upload to Original Folder…")
                } else if let upload = row.upload, upload.canRetryNotification {
                    Button { retryNotification(upload) } label: {
                        Label("Check notification", systemImage: "bell")
                    }.help("Check notification")
                }
            }
            Spacer(minLength: 0)
            Button { refresh() } label: { Label("Refresh history", systemImage: "arrow.clockwise") }.help("Refresh history")
        }.labelStyle(.iconOnly).disabled(loading || transferID != nil)
    }

    private var directoryToolbar: some View {
        VStack(spacing: 4) { directoryNavigation; pathBar; directoryActions }.labelStyle(.iconOnly)
    }
    private var directoryControls: some View {
        HStack(spacing: 4) { directoryNavigation; pathBar.frame(minWidth: 100); directoryActions }.labelStyle(.iconOnly)
    }
    private var directoryNavigation: some View {
            HStack(spacing: 4) {
                Button { browse("back") } label: { Label("Back", systemImage: "chevron.left") }
                    .help("Back").disabled(!canBack || loading)
                Button { browse("forward") } label: { Label("Forward", systemImage: "chevron.right") }
                    .help("Forward").disabled(!canForward || loading)
                Button { parentDirectory() } label: { Label("Parent directory", systemImage: "arrow.up") }
                    .help("Parent directory").disabled(loading || location.path == "/" || location.target_id.isEmpty)
                Picker("Host", selection: Binding(get: { location.target_id }, set: { id in
                    if !id.isEmpty, id != location.target_id { switchHost(id) }
                })) {
                    if location.target_id.isEmpty { Text("Choose host").tag("") }
                    ForEach(hosts) { host in Text(host.name).tag(host.id) }
                }.labelsHidden().frame(maxWidth: 140)
                Spacer(minLength: 0)
            }
    }
    private var directoryActions: some View {
            HStack(spacing: 4) {
                Button { refresh() } label: { Label("Refresh", systemImage: "arrow.clockwise") }
                    .disabled(loading || location.target_id.isEmpty).help("Refresh")
                if actions.contains("new_folder") {
                    Button { prompt("new_folder", "New Folder") } label: { Label("New Folder", systemImage: "folder.badge.plus") }
                        .disabled(!canManage).help("New Folder (⇧⌘N)")
                    Button { prompt("new_file", "New File") } label: { Label("New File", systemImage: "doc.badge.plus") }
                        .disabled(!canManage).help("New File")
                }
                Button { chooseUpload() } label: { Label("Upload…", systemImage: "square.and.arrow.up") }
                    .disabled(loading || snapshot == nil || location.target_id == "local").help("Upload…")
                Button { copyPath(location.path) } label: { Label("Copy directory path", systemImage: "doc.on.doc") }
                    .disabled(snapshot == nil).help("Copy directory path")
                Toggle(isOn: Binding(get: { hidden }, set: { guard hidden != $0 else { return }; hidden = $0; browse("filter") })) {
                    Label("Show hidden files", systemImage: hidden ? "eye.fill" : "eye.slash")
                }.toggleStyle(.button).help("Show hidden files").disabled(snapshot == nil)
                Menu {
                    Picker("Sort by", selection: Binding(get: { order }, set: { guard order != $0 else { return }; order = $0; browse("filter") })) {
                        ForEach(orders) { item in Text(item.label).tag(item.id) }
                    }
                } label: { Label("Sort by", systemImage: "arrow.up.arrow.down") }
                    .menuIndicator(.hidden).fixedSize().help("Sort by").disabled(snapshot == nil)
                Spacer(minLength: 0)
            }
    }

    @ViewBuilder private var pathBar: some View {
        if editingPath {
            TextField("Remote path", text: $pathDraft)
                .focused($pathFocused)
                .onAppear { pathFocused = true }
                .onSubmit { browse("visit", to: Location(target_id: location.target_id, path: pathDraft)) }
                .onExitCommand { editingPath = false; pathDraft = location.path; tableFocused = true }
        } else {
            let parts = (location.path as NSString).pathComponents
            ViewThatFits(in: .horizontal) {
                HStack(spacing: 3) {
                    ForEach(parts.indices, id: \.self) { index in
                        if index != 0 { Image(systemName: "chevron.right").font(.caption2) }
                        Button(parts[index]) {
                            if index == parts.count - 1 { editPath() }
                            else {
                                let ancestor = NSString.path(withComponents: Array(parts.prefix(index + 1)))
                                browse("visit", to: Location(target_id: location.target_id, path: ancestor))
                            }
                        }
                    }
                    Color.clear.frame(minWidth: 12, maxWidth: .infinity).contentShape(Rectangle()).onTapGesture { editPath() }
                }.buttonStyle(.plain)
                Button { editPath() } label: {
                    Text(location.path).truncationMode(.middle).frame(maxWidth: .infinity, alignment: .leading)
                }.buttonStyle(.plain)
            }.frame(height: 22).help(location.path).disabled(location.target_id.isEmpty)
        }
    }

    private func editPath() {
        guard !location.target_id.isEmpty else { return }
        searching = false
        editingPath = true
        pathFocused = true
    }

    private func endSearch() {
        searching = false
        if history { historyQuery = "" }
        else if !query.isEmpty { query = ""; browse("filter") }
        tableFocused = true
    }

    // The pasteboard belongs to the desktop, never to the Thread input.
    @MainActor private final class BrowserClipboard: ObservableObject {
        static let shared = BrowserClipboard()
        @Published var value: PolarTmuxJSONValue?
        var generation = UUID()
        var host = ""
        var cutPaths = Set<String>()
        func update(_ payload: PolarTmuxJSONValue?, host: String = "", paths: Set<String> = []) {
            self.host = host
            cutPaths = paths
            generation = UUID()
            value = payload
        }
    }
    private struct FilePrompt: Identifiable {
        let id = UUID()
        let action: String
        let title: String
        let paths: Set<String>
        var detail = ""
        var directory = false
        var editable: Bool { ["new_folder", "new_file", "rename"].contains(action) }
    }
    private var actions: [String] { hosts.first { $0.id == location.target_id }?.actions ?? [] }
    private var canManage: Bool {
        !history && !showTransfers && !loading && !editingPath && !searching &&
        snapshot != nil && transferID == nil && !actions.isEmpty
    }
    private var canPaste: Bool { clipboard.value != nil && clipboard.host == location.target_id }

    @ViewBuilder private func fileMenu(_ paths: Set<String>) -> some View {
        if paths.isEmpty {
            Button("New Folder…") { prompt("new_folder", "New Folder") }
            Button("New File…") { prompt("new_file", "New File") }
        } else {
            if paths.count == 1 {
                Button("Rename…") { prompt("rename", "Rename", paths) }
                Button("Properties") { manage("properties", paths) }
            }
            Button("Copy") { manage("copy", paths) }
            Button("Cut") { manage("cut", paths) }
            if paths.count > 1 { Button("Copy Paths") { copyPath(paths.sorted().joined(separator: "\n")) } }
            if actions.contains("trash") {
                Button("Move to Trash…") { prompt("trash", "Move to Trash?", paths) }
            }
        }
        Button("Paste") { manage("paste") }.disabled(!canPaste)
            .help(canPaste ? "Paste here" : "Copy or cut on this Host. Use Upload or Download between Hosts.")
        Button("Select All") { selectAllFiles() }
        if paths.isEmpty {
            Button(hidden ? "Hide Hidden Files" : "Show Hidden Files") { hidden.toggle(); browse("filter") }
            Button("Refresh") { refresh() }
        }
    }

    private func selectAllFiles() {
        selectingAll = true
        if hasMore { more() }
        else { tableSelection.wrappedValue = Set(rows.map(\.id)); selectingAll = false }
    }
    private func fileKey(_ press: KeyPress) -> KeyPress.Result {
        guard tableFocused, canManage, filePrompt == nil else { return .ignored }
        let key = String(press.key.character).lowercased()
        if press.modifiers == [.command,.shift], key == "n" { prompt("new_folder", "New Folder") }
        else if press.key.character == Character(UnicodeScalar(NSF2FunctionKey)!), selectedPaths.count == 1 {
            prompt("rename", "Rename", selectedPaths)
        } else if press.modifiers == [.option], press.key == .return, selectedPaths.count == 1 {
            manage("properties",selectedPaths)
        } else if press.modifiers == .command {
            switch key {
            case "a": selectAllFiles()
            case "i" where selectedPaths.count == 1: manage("properties", selectedPaths)
            case "c" where !selectedPaths.isEmpty: manage("copy", selectedPaths)
            case "x" where !selectedPaths.isEmpty: manage("cut", selectedPaths)
            case "v": manage("paste")
            case "\u{7f}", "\u{8}":
                guard actions.contains("trash"), !selectedPaths.isEmpty else { return .ignored }
                prompt("trash", "Move to Trash?", selectedPaths)
            default: return .ignored
            }
        } else { return .ignored }
        return .handled
    }

    private func prompt(_ action: String, _ title: String, _ paths: Set<String> = []) {
        guard canManage else { return }
        editName = action == "rename" ? paths.first.map { ($0 as NSString).lastPathComponent } ?? "" : ""
        filePrompt = FilePrompt(action: action, title: title, paths: paths,
            detail: action == "trash" ? paths.sorted().joined(separator:"\n") : "")
    }
    private func fileDialog(_ p: FilePrompt) -> some View {
        VStack(alignment: .leading, spacing: 12) {
            Text(p.title).font(.headline)
            Text(location.target_id + " · " + location.path).lineLimit(2).truncationMode(.middle).textSelection(.enabled)
            if p.editable { TextField("Name", text: $editName).focused($nameFocused).onAppear { nameFocused = true } }
            if !p.detail.isEmpty {
                ScrollView { Text(p.detail).frame(maxWidth: .infinity, alignment: .leading).textSelection(.enabled) }
                    .frame(maxHeight: 180)
            }
            HStack {
                Spacer()
                Button(p.action == "properties" ? "Close" : "Cancel") { filePrompt = nil }.keyboardShortcut(.cancelAction)
                if p.editable {
                    Button(p.action == "rename" ? "Rename" : "Create") {
                        manage(p.action, p.paths, name: editName)
                    }.keyboardShortcut(.defaultAction).disabled(editName.isEmpty || loading)
                } else if p.action == "paste" {
                    Button("Skip") { manage("paste", conflict: "skip") }
                    Button("Keep Both") { manage("paste", conflict: "keep_both") }
                } else if p.action == "trash" {
                    Button("Move to Trash", role: .destructive) { manage("trash", p.paths) }
                } else if p.directory {
                    Button("Calculate size") { manage("calculate_size", p.paths) }
                }
            }
        }.padding(20).frame(width: 440)
    }
    private func manage(_ action: String, _ paths: Set<String> = [], name: String? = nil, conflict: String = "ask") {
        guard canManage, let snapshot, actions.contains(action) else { return }
        if action == "paste" && !canPaste { message = "Paste requires the same Host. Use Upload or Download."; return }
        let prior = filePrompt
        let tag = clipboard.generation
        var command: [String: PolarTmuxJSONValue] = [
            "kind": .string("manage"), "snapshot": .string(snapshot), "location": location.wire,
            "action": .string(action), "conflict": .string(conflict),
            "names": .array(paths.sorted().map { .string(($0 as NSString).lastPathComponent) })
        ]
        if let name { command["name"] = .string(name) }
        if action == "paste" { command["clipboard"] = clipboard.value }
        filePrompt = nil
        submit(command, failed: { detail in
            if var p = prior, p.editable { p.detail = detail; filePrompt = p }
        }) { reply in
            message = reply.notice
            if let value = reply.clipboard {
                clipboard.update(value, host: location.target_id, paths: action == "cut" ? paths : [])
            } else if let existing = reply.conflict {
                guard tag == clipboard.generation else { return }
                filePrompt = FilePrompt(action:"paste", title:"Name already exists", paths:[],
                    detail:existing + "\nApply this choice to all conflicts in this paste.")
            } else if let job = reply.job_id {
                browserJobs[job] = (location,tag)
                refreshTransfers()
                message = "Started · see Transfers"
            } else if action == "properties" {
                filePrompt = FilePrompt(action: action, title:"Properties", paths:paths, detail:reply.notice ?? "", directory:reply.directory == true)
                message = nil
            } else if action == "trash", location.target_id == "local", let files = reply.trash_paths, Set(files) == paths {
                moveToTrash(files)
            } else if let reveal = reply.reveal {
                revealName = reveal
                refresh()
            }
        }
    }

    private func moveToTrash(_ files: [String]) {
        let current = generation
        loading = true
        task = Task { @MainActor in
            let result = await Task.detached {
                var failures = [String]()
                for file in files {
                    do { try FileManager.default.trashItem(at: URL(fileURLWithPath:file), resultingItemURL:nil) }
                    catch { failures.append(file + " · " + error.localizedDescription) }
                }
                return failures.joined(separator:"\n")
            }.value
            guard generation == current else { return }
            loading = false
            refresh()
            if !result.isEmpty { filePrompt = FilePrompt(action:"error", title:"Move to Trash failed", paths:[], detail:result) }
        }
    }

    private func finishBrowserJobs() {
        for row in transfers where row.dismiss == true {
            guard let (folder,tag) = browserJobs.removeValue(forKey: row.id) else { continue }
            if row.clear_cut == true, tag == clipboard.generation { clipboard.update(nil) }
            if folder.target_id == location.target_id, folder.path == location.path, !history {
                if !loading && !showTransfers { refresh() }
                message = row.message
            }
        }
    }

    private func copyPath(_ path: String) {
        NSPasteboard.general.clearContents()
        NSPasteboard.general.setString(path, forType: .string)
    }

    private func switchHost(_ id: String) {
        cancelRequest()
        filePrompt = nil
        closeDirectory()
        rows = []
        selection = nil
        selectedPaths.removeAll()
        remoteSelection = nil
        revealName = nil
        editingPath = false
        searching = false
        query = ""
        pathDraft = "/"
        canBack = false
        canForward = false
        location = Location(target_id: id, path: "/")
        updateHistoryBar()
        browse("visit")
    }

    private func loadHosts() {
        submit(["kind": .string("hosts")]) { payload in
            transfersEnabled = payload.transfers_enabled == true
            hosts = payload.hosts ?? []
            refreshTransfers()
            orders = payload.orders ?? []
            if !orders.contains(where: { $0.id == order }) { order = orders.first?.id ?? "" }
            if location.target_id.isEmpty, let recent = payload.recent { location = recent }
            if !history, !hosts.contains(where: { $0.id == location.target_id }) {
                message = "Host unavailable · " + location.target_id
                return
            }
            if history || !location.target_id.isEmpty { refresh() }
        }
    }

    private func cancelRequest() {
        generation += 1
        task?.cancel()
        task = nil
        loading = false
    }

    private func closeDirectory() {
        guard let cursor = snapshot else { return }
        snapshot = nil
        hasMore = false
        Task { _ = try? await request(.object(["kind": .string("close_directory"), "cursor": .string(cursor)])) }
    }

    private func refresh() {
        pathDraft = location.path
        message = nil
        cancelRequest()
        historyCursor = nil
        if history {
            closeDirectory()
            submit(["kind": .string("history")]) { accept($0, append: false) }
        } else if !location.target_id.isEmpty {
            browse(snapshot == nil || revealName != nil || trail == nil ? "visit" : "refresh")
            revealName = nil
        }
    }

    private func browse(_ action: String, to destination: Location? = nil) {
        let folder = destination ?? location
        guard !folder.target_id.isEmpty, !history, transferID == nil else { return }
        var command: [String: PolarTmuxJSONValue] = [
            "kind": .string("browse"), "action": .string(action), "location": folder.wire,
            "query": .string(query), "hidden": .bool(hidden)
        ]
        command["trail"] = trail
        if let snapshot { command["snapshot"] = .string(snapshot) }
        if let revealName { command["reveal"] = .string(revealName) }
        if let row = rows.first(where: { $0.id == selection }) {
            command["selection"] = .string(row.name)
        } else if action == "refresh", let remoteSelection {
            command["selection"] = .string(remoteSelection)
        }
        remoteSelection = nil
        if !order.isEmpty { command["order"] = .string(order) }
        if action != "more" { selectingAll = false }
        if action == "more" { command["offset"] = .number(Double(rows.count)) }
        submit(command) { reply in accept(reply, append: action == "more") }
    }

    private func more() {
        if let historyCursor, history {
            submit(["kind": .string("history"), "before": historyCursor.wire]) { accept($0, append: true) }
        } else if hasMore {
            browse("more")
        }
    }

    private func submit(_ value: [String: PolarTmuxJSONValue], transfer: String? = nil, failed: (@MainActor (String) -> Void)? = nil, receive: @escaping @MainActor (Reply) -> Void) {
        cancelRequest()
        let current = generation
        transferID = transfer
        loading = true
        message = transfer == nil ? nil : "Transferring…"
        task = Task { @MainActor in
            do {
                let result = try await request(.object(value))
                let reply = try JSONDecoder().decode(Reply.self, from: JSONEncoder().encode(result))
                guard generation == current else {
                    if let cursor = reply.snapshot, cursor != snapshot {
                        _ = try? await request(.object(["kind": .string("close_directory"), "cursor": .string(cursor)]))
                    }
                    return
                }
                loading = false
                transferID = nil
                receive(reply)
            } catch {
                guard generation == current else { return }
                loading = false
                transferID = nil
                if !editingPath { pathDraft = location.path }
                message = error.localizedDescription
                selectingAll = false
                failed?(error.localizedDescription)
            }
        }
    }

    private func accept(_ reply: Reply, append: Bool) {
        let updates: [Row]
        if history {
            acceptFolder(reply)
            guard let order = reply.order, let downloads = reply.downloads,
                  let uploads = reply.uploads, let received = reply.received,
                  order.count == downloads.count + uploads.count + received.count else {
                message = "Invalid History page. Refresh to try again."
                return
            }
            var files = downloads.makeIterator()
            var receipts = uploads.makeIterator()
            var incoming = received.makeIterator()
            updates = order.compactMap { cursor in
                switch cursor.kind {
                case .received: return incoming.next().map(Row.init)
                case .upload: return receipts.next().map { Row($0, date: cursor.date) }
                case .download: return files.next().map(Row.init)
                }
            }
            guard updates.count == order.count else {
                message = "Invalid History order. Refresh to try again."
                return
            }
            historyCursor = reply.next
        } else if let folder = reply.location {
            updates = (reply.entries ?? []).map { Row($0, folder: folder) }
            if snapshot != reply.snapshot { closeDirectory() }
            location = folder
            editingPath = false
            pathDraft = folder.path
            snapshot = reply.snapshot
            trail = reply.trail
            canBack = reply.can_back == true
            canForward = reply.can_forward == true
            hasMore = reply.more == true
            query = reply.query ?? ""
        } else {
            return
        }
        if history {
            let missing = Set(updates.filter { $0.missing }.map { $0.id })
            if !missing.isEmpty { attached.removeAll { missing.contains($0.id) } }
        }
        if append {
            let seen = Set(rows.map(\.id))
            rows.append(contentsOf: updates.filter { !seen.contains($0.id) })
            if selectingAll && !history { selectAllFiles() }
        } else {
            rows = updates
            if !history { selectedPaths = Set([reply.selected_path].compactMap { $0 }) }
            selection = history ? (attached.count == 1 ? attached.first?.id : nil) : reply.selected_path
            message = reply.notice
        }
    }

    private func parentDirectory() {
        let parent = (location.path as NSString).deletingLastPathComponent
        browse("visit", to: Location(target_id: location.target_id, path: parent.isEmpty ? "/" : parent))
    }

    private func open(_ row: Row) {
        if row.missing { message = "Missing local copy · " + row.source.path; return }
        guard history || (row.source.target_id == location.target_id && snapshot != nil) else { return }
        if let upload = row.upload {
            refreshUpload(upload)
        } else if row.local != nil {
            guard let file = localFile(row) else { return }
            if !NSWorkspace.shared.open(file) {
                message = "Could not open " + file.path
            }
        } else if row.kind == "directory" {
            browse("visit", to: row.source)
        } else if row.source.target_id == "local" && ["file", "symlink"].contains(row.kind) {
            if !NSWorkspace.shared.open(URL(fileURLWithPath: row.source.path)) { message = "Could not open " + row.source.path }
        } else if row.canDownload {
            download(row, to: nil)
        }
    }

    private func chooseDownload(_ row: Row) {
        let epoch = generation
        let panel = NSSavePanel()
        panel.nameFieldStringValue = row.name
        panel.prompt = "Download"
        panel.message = "Choose a new file name. Existing files are kept."
        panel.begin { result in
            guard result == .OK, let url = panel.url, generation == epoch, transferID == nil else { return }
            download(row, to: url)
        }
    }

    private func download(_ row: Row, to destination: URL?, openAfter: Bool = true, remaining: [Row] = []) {
        let id = UUID().uuidString
        var action: [String: PolarTmuxJSONValue] = [
            "kind": .string("download"), "location": row.source.wire, "transfer_id": .string(id)
        ]
        if let destination {
            action["save_to"] = .string(destination.path)
            if transfersEnabled { action["background"] = .bool(true) }
        }
        submit(action, transfer: id) { reply in
            if reply.kind == "download_started" {
                message = nil
                refreshTransfers()
                return
            }
            guard let copy = reply.download else { return }
            message = "Downloaded"
            if openAfter && destination == nil { open(Row(copy)) }
            if let next = remaining.first, next.source.target_id == location.target_id {
                download(next, to: nil, openAfter: false, remaining: Array(remaining.dropFirst()))
            }
        }
    }

    private func cancelTransfer(_ id: String) {
        Task { @MainActor in
            do {
                _ = try await request(.object(["kind": .string("cancel_transfer"), "id": .string(id)]))
                refreshTransfers()
                if transferID == id { message = "Cancelling…" }
            } catch {
                message = error.localizedDescription
            }
        }
    }

    private func localFile(_ row: Row) -> URL? {
        guard !row.missing, let path = row.local else { return nil }
        if row.received, (try? URL(fileURLWithPath: path).resourceValues(forKeys: [.isRegularFileKey]).isRegularFile) != true {
            message = "Missing local copy · " + path
            return nil
        }
        guard FileManager.default.fileExists(atPath: path) else {
            message = "Missing local copy · " + path
            return nil
        }
        return URL(fileURLWithPath: path)
    }

    private func openWith(_ row: Row) {
        guard let file = localFile(row) else { return }
        let panel = NSOpenPanel()
        panel.directoryURL = URL(fileURLWithPath: "/Applications")
        panel.allowedContentTypes = [.applicationBundle]
        panel.prompt = "Open With"
        panel.begin { result in
            guard result == .OK, let app = panel.url else { return }
            NSWorkspace.shared.open([file], withApplicationAt: app, configuration: .init()) { _, error in
                if let error { Task { @MainActor in message = error.localizedDescription } }
            }
        }
    }

    private func reveal(_ row: Row) {
        guard let file = localFile(row) else { return }
        NSWorkspace.shared.activateFileViewerSelecting([file])
    }

    private func showRemote(_ row: Row) {
        guard hosts.contains(where: { $0.id == row.source.target_id }) else {
            message = "The original host is unavailable."
            return
        }
        revealName = (row.source.path as NSString).lastPathComponent
        location = Location(target_id: row.source.target_id, path: (row.source.path as NSString).deletingLastPathComponent)
        history = false
    }

    private func chooseUpload() {
        guard location.target_id != "local", snapshot != nil else { return }
        let epoch = generation
        let destination = location.wire
        let panel = NSOpenPanel()
        panel.canChooseDirectories = false
        panel.allowsMultipleSelection = false
        panel.begin { result in
            guard result == .OK, let url = panel.url, generation == epoch else { return }
            submit(["kind": .string("prepare_local_upload"), "path": .string(url.path), "directory": destination]) {
                if let review = $0.review { presentUpload(review) }
            }
        }
    }

    private func prepareUpload(downloadID: String) {
        submit(["kind": .string("prepare_upload"), "download_id": .string(downloadID)]) {
            if let review = $0.review { presentUpload(review) }
        }
    }

    private func presentUpload(_ review: UploadReview) {
        uploadFilename = review.filename
        uploadReview = review
    }

    private func uploadEditor(_ review: UploadReview) -> some View {
        VStack(alignment: .leading, spacing: 12) {
            Text("Upload a Copy").font(.headline)
            Text("\(review.directory.target_id) · \(review.directory.path)")
                .foregroundStyle(.secondary).textSelection(.enabled)
            if history { Text(uploadFilename).textSelection(.enabled) }
            else { TextField("Remote file name", text: $uploadFilename) }
            HStack {
                Spacer()
                Button("Cancel") {
                    uploadReview = nil
                    submit(["kind": .string("cancel_upload"), "id": .string(review.id)]) { _ in }
                }
                .keyboardShortcut(.cancelAction)
                Button("Upload") { commitUpload(review) }.disabled(uploadFilename.isEmpty)
                    .keyboardShortcut(.defaultAction)
            }
        }
        .padding(18)
        .frame(minWidth: 390)
    }

    private func commitUpload(_ review: UploadReview) {
        uploadReview = nil
        let action: [String: PolarTmuxJSONValue] = [
            "kind": .string("confirm_upload"), "wait": .bool(!transfersEnabled), "id": .string(review.id), "filename": .string(uploadFilename),
        ]
        submit(action, transfer: review.id) { reply in
            if let upload = reply.upload {
                if history && upload.phase != "uploading" { updateUpload(upload) }
                refreshTransfers()
                message = upload.detail
            }
        }
    }

    private func refreshUpload(_ upload: UploadStatus) {
        submit(["kind": .string("upload_status"), "id": .string(upload.id)]) { reply in
            if let result = reply.upload { updateUpload(result) }
        }
    }

    private func retryNotification(_ upload: UploadStatus) {
        var action: [String: PolarTmuxJSONValue] = [
            "kind": .string("retry_upload_notification"), "id": .string(upload.id),
        ]
        if let rejected = upload.rejected_intent { action["rejected_intent"] = .string(rejected) }
        submit(action) { reply in
            if let result = reply.upload { updateUpload(result) }
        }
    }

    private func updateUpload(_ upload: UploadStatus) {
        if let index = rows.firstIndex(where: { $0.upload?.id == upload.id }) {
            rows[index] = Row(upload, date: rows[index].date)
        } else {
            refresh()
        }
        message = upload.detail
    }

    private struct UploadReview: Decodable, Identifiable {
        let id: String
        let directory: Location
        let filename: String
    }

    private struct UploadStatus: Decodable {
        let host_name: String?
        let session_name: String?
        let id: String
        let phase: String
        let notification: String?
        let rejected_intent: String?
        let message: String?
        let destination: Location

        var canRetryNotification: Bool {
            notification == "pending" || notification == "unknown" || rejected_intent != nil
        }
        var detail: String {
            switch phase {
            case "uploading": return "Uploading… See Transfers."
            case "published":
                switch notification {
                case "accepted": return "Uploaded · session notified"
                case "rejected": return "Uploaded · notification rejected"
                case "unknown": return "Uploaded · notification outcome unknown"
                case "pending": return "Uploaded · notification pending"
                default: return message ?? "Uploaded"
                }
            default: return message ?? "Upload outcome unknown"
            }
        }
    }

    private struct Host: Decodable, Identifiable {
        let id: String
        let name: String
        let actions: [String]?
    }
    private struct Location: Decodable {
        var target_id: String
        var path: String

        var wire: PolarTmuxJSONValue { .object(["target_id": .string(target_id), "path": .string(path)]) }
    }
    private struct HistoryCursor: Decodable {
        let created_unix_ms: Double
        let download_id: String
        enum Kind: String, Decodable { case download, upload, received }
        let kind: Kind
        var date: Date { Date(timeIntervalSince1970: created_unix_ms / 1000) }

        var wire: PolarTmuxJSONValue { .object(["created_unix_ms": .number(created_unix_ms), "download_id": .string(download_id), "kind": .string(kind.rawValue)]) }
    }
    private struct SortOption: Decodable, Identifiable {
        let id: String
        let label: String
    }
    private struct Entry: Decodable {
        let modified_unix_seconds: TimeInterval?
        let name: String
        let kind: String
        let size: Int64?
    }
    private struct Received: Decodable {
        let attachment_id, device_name, platform, local_path: String
        let missing: Bool
        let size_bytes: Int64
        let cursor: HistoryCursor
    }
    private struct Download: Decodable {
        let host_name: String?
        let session_name: String?
        let cursor: HistoryCursor
        let source: Location
        let local_path: String
        let size_bytes: Int64
        let codex_session_id: String?
        let codex_origin: String?
    }
    private struct Reply: Decodable {
        let kind: String?
        let rows: [Transfer]?
        let transfers_enabled: Bool?
        let clipboard: PolarTmuxJSONValue?
        let reveal, conflict, job_id: String?
        let trash_paths: [String]?
        let directory: Bool?
        let hosts: [Host]?
        let orders: [SortOption]?
        let selected_path: String?
        let notice: String?
        let recent: Location?
        let entries: [Entry]?
        let snapshot: String?
        let trail: PolarTmuxJSONValue?
        let query: String?
        let can_back: Bool?
        let can_forward: Bool?
        let more: Bool?
        let location: Location?
        let download_directory: String?
        let custom_directory: Bool?
        let downloads: [Download]?
        let received: [Received]?
        let download: Download?
        let order: [HistoryCursor]?
        let next: HistoryCursor?
        let review: UploadReview?
        let upload: UploadStatus?
        let uploads: [UploadStatus]?
    }
    private struct Row: Identifiable {
        let id: String
        let name: String
        let kind: String
        let size: Int64?
        let source: Location
        let local: String?
        let upload: UploadStatus?

        var received = false
        var missing = false
        var origin: String?
        var host = ""
        var title = ""
        var session: String? { host.isEmpty ? nil : host + " · " + title }
        var modified: Date?
        var date: Date?
        var icon: String {
            if received { return "tray.and.arrow.down" }
            if upload != nil { return "arrow.up.doc" }
            if local != nil { return "arrow.down.doc" }
            return kind == "directory" ? "folder" : "doc"
        }
        var canDownload: Bool { source.target_id != "local" && local == nil && (kind == "file" || kind == "symlink") }
        var detail: String {
            let path = "\(source.target_id) · \(source.path)"
            if let upload { return "\(upload.detail) · \(path)" }
            if let modified { return kind.capitalized + " · " + modified.formatted(date: .numeric, time: .shortened) }
            return local == nil ? kind.capitalized : path
        }

        init(_ entry: Entry, folder: Location) {
            let path = folder.path.hasSuffix("/") ? folder.path + entry.name : folder.path + "/" + entry.name
            id = path
            name = entry.name
            kind = entry.kind
            size = entry.size
            modified = entry.modified_unix_seconds.map { Date(timeIntervalSince1970: $0) }
            source = Location(target_id: folder.target_id, path: path)
            local = nil
            upload = nil
        }

        init(_ receipt: Received) {
            received = true
            missing = receipt.missing
            id = receipt.attachment_id
            date = receipt.cursor.date
            name = (receipt.missing ? "Missing · " : "") + (receipt.local_path as NSString).lastPathComponent
            kind = "file"
            host = receipt.device_name
            title = receipt.platform == "ios" ? "Received · iOS" : "Received · Android"
            size = receipt.size_bytes
            source = Location(target_id: "local", path: receipt.local_path)
            local = receipt.local_path
            upload = nil
        }

        init(_ download: Download) {
            date = download.cursor.date
            id = download.cursor.download_id
            origin = download.codex_origin
            host = download.host_name ?? download.source.target_id
            title = download.session_name ?? (download.codex_session_id == nil ? "No session" : "Untitled session")
            name = (download.source.path as NSString).lastPathComponent
            kind = "file"
            size = download.size_bytes
            source = download.source
            local = download.local_path
            upload = nil
        }

        init(_ upload: UploadStatus, date: Date? = nil) {
            self.date = date
            host = upload.host_name ?? upload.destination.target_id
            title = upload.session_name ?? "No session"
            id = "upload/" + upload.id
            name = (upload.destination.path as NSString).lastPathComponent
            kind = "upload"
            size = nil
            source = upload.destination
            local = nil
            self.upload = upload
        }
    }
}
