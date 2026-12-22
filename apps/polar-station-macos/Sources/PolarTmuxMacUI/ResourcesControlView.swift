import AppKit
import PolarTmuxHostClient
import SwiftUI

let polarStationPortFormat = IntegerFormatStyle<UInt16>.number.grouping(.never)

/// Native list-and-detail editor for the Host-owned global Resource catalog.
/// Draft edits remain local until Apply submits the complete revision-bound
/// candidate. Rust remains the owner of validation, lifecycle, and recovery.
public struct ResourcesControlView: View {
    private let embedded: Bool
    private let initialResourceID: String?
    public let projection: ResourcesControlProjectionV1?
    public let logTail: ResourceLogTailV1?
    public let isLoading: Bool
    public let errorMessage: String?
    public let backendActionsEnabled: Bool
    public let load: @MainActor () -> Void
    public let apply: @MainActor (ResourceCatalogV1) -> Void
    public let restart: @MainActor (String) -> Void
    public let openMirror: @MainActor (String) -> Void
    public let loadLog: @MainActor (String) -> Void
    public let dismiss: @MainActor () -> Void

    @ObservedObject private var resourceEditor: ResourceEditorInteraction
    private var draft: ResourceCatalogV1 {
        get { resourceEditor.state?.catalog ?? .empty }
        nonmutating set { resourceEditor.change(newValue) }
    }
    private var loadedRevision: UInt64? { resourceEditor.state?.loaded == true ? draft.revision : nil }
    private var conflictMessage: String? { resourceEditor.state?.message }
    private var page: String { resourceEditor.state?.page ?? "directory" }
    private var selectedResourceID: String? { resourceEditor.state?.selected }
    private var item: ResourceEditorInteraction.Item? { resourceEditor.state?.detail }
    @State private var initialSelectionApplied = false
    @State private var showingAdvanced = false
    @State private var showingLog = false
    @State private var selectedLogResourceID: String?

    public init(
        resourceEditor: ResourceEditorInteraction,
        initialResourceID: String? = nil,
        embedded: Bool = false,
        projection: ResourcesControlProjectionV1?,
        logTail: ResourceLogTailV1?,
        isLoading: Bool,
        errorMessage: String?,
        backendActionsEnabled: Bool = true,
        load: @escaping @MainActor () -> Void,
        apply: @escaping @MainActor (ResourceCatalogV1) -> Void,
        restart: @escaping @MainActor (String) -> Void,
        openMirror: @escaping @MainActor (String) -> Void,
        loadLog: @escaping @MainActor (String) -> Void,
        dismiss: @escaping @MainActor () -> Void
    ) {
        self.resourceEditor = resourceEditor
        self.embedded = embedded; self.initialResourceID = initialResourceID
        self.projection = projection
        self.logTail = logTail
        self.isLoading = isLoading
        self.errorMessage = errorMessage
        self.backendActionsEnabled = backendActionsEnabled
        self.load = load
        self.apply = apply
        self.restart = restart
        self.openMirror = openMirror
        self.loadLog = loadLog
        self.dismiss = dismiss
    }

    public var body: some View {
        VStack(spacing: 0) {
            if !embedded { header; Divider() }
            if projection == nil, let errorMessage {
                VStack(alignment: .leading, spacing: 8) {
                    Text(errorMessage).textSelection(.enabled)
                    Button("Retry", action: load).disabled(!backendActionsEnabled)
                }.padding(12)
            } else if projection == nil {
                ProgressView(backendActionsEnabled ? "Loading resources…" : "Waiting for Host…")
                    .frame(maxWidth: .infinity, maxHeight: .infinity)
            } else {
                editor
            }
        }
        .background(.regularMaterial)
        .onAppear {
            if projection == nil && !isLoading { load() }
            focusInitialResource()
        }
        .onChange(of: loadedRevision) { _ in focusInitialResource() }
        .onChange(of: initialResourceID) { _ in initialSelectionApplied = false; focusInitialResource() }
        .confirmationDialog(
            resourceEditor.state?.confirmation_title ?? "",
            isPresented: Binding(get:{ resourceEditor.state?.confirmation != nil },set:{ if !$0 { resourceEditor.send(["type":"keep_editing"]) } }),
            titleVisibility: .visible
        ) {
            Button(resourceEditor.state?.discard_label ?? "", role:.destructive) { perform("discard") }
            Button(resourceEditor.state?.keep_label ?? "", role:.cancel) { resourceEditor.send(["type":"keep_editing"]) }
        }
        .sheet(isPresented: $showingLog) { resourceLogSheet }
    }

    private var header: some View {
        HStack(spacing: 12) {
            Image(systemName: "externaldrive.connected.to.line.below")
                .font(.system(size: 24))
                .foregroundStyle(.tint)
            VStack(alignment: .leading, spacing: 2) {
                Text("Resources").font(.title2.bold())
                Text(projection?.aggregateMessage ?? "Global Host resources")
                    .font(.caption)
                    .foregroundStyle(.secondary)
                    .lineLimit(1)
            }
            Spacer()
            Button("Reload", action: requestReload)
                .disabled(isLoading || !backendActionsEnabled)
            Button("Done") { perform("close") }
                .keyboardShortcut(.cancelAction)
                .accessibilityLabel("Close Resources")
        }
        .padding(.horizontal, 16)
        .padding(.vertical, 12)
        .background(.bar)
    }

    private var editor: some View {
        VStack(spacing: 0) {
            if !backendActionsEnabled {
                Text("Host disconnected. Your changes are kept.").font(.callout).padding(8)
            } else if targetIDs.isEmpty && !isLoading {
                Label(
                    "Add a registered SSH execution target before creating Resources.",
                    systemImage: "exclamationmark.triangle"
                )
                .font(.callout)
                .foregroundStyle(.orange)
                .frame(maxWidth: .infinity, alignment: .leading)
                .padding(.horizontal, 16)
                .padding(.vertical, 10)
            }
            ScrollView {
                VStack(alignment: .leading, spacing: 12) {
                    if page != "directory" {
                        Button { perform("back") } label: {
                            Label(page == "edit" ? (item?.name ?? "Resource") : "Resources", systemImage: "chevron.left")
                        }.buttonStyle(.borderless)
                    }
                    switch page {
                    case "add":
                        Text("Add resource").font(.title2.bold())
                        ForEach(ResourceKind.allCases) { kind in
                            Button { add(kind) } label: { Label(kind.addLabel, systemImage: kind.icon) }
                        }
                    case "detail": if let item { detail(item) }
                    case "edit":
                        if let path = resourceEditor.state?.source_path {
                            Text("File to open after Apply").font(.caption)
                            Text(path).textSelection(.enabled)
                        }
                        selectedResourceDetail
                    default: resourceList
                    }
                }.padding(12).frame(maxWidth: .infinity, alignment: .leading)
            }.frame(maxWidth: .infinity, maxHeight: .infinity)
            if isDirty || conflictMessage != nil || errorMessage != nil { Divider(); footer }
        }
    }

    private enum ResourceKind: String, CaseIterable, Identifiable {
        case files = "file_mapping", ports = "port_forward", android = "android_mirror"
        var id: String { rawValue }
        var title: String {
            switch self { case .files: "Files"; case .ports: "Ports"; case .android: "Android" }
        }
        var icon: String {
            switch self { case .files: "folder"; case .ports: "arrow.left.arrow.right"; case .android: "iphone" }
        }
        var addLabel: String {
            switch self { case .files: "Add File Mapping"; case .ports: "Add Port Forward"; case .android: "Add Android Mirror" }
        }
    }

    private var resourceList: some View {
        VStack(alignment:.leading,spacing:12) {
            HStack {
                Text("Resources").font(.title2.bold())
                Spacer()
                Button { perform("choose_type") } label: { Image(systemName:"plus") }
                    .accessibilityLabel("Add resource").help("Add resource")
                    .disabled(targetIDs.isEmpty || !backendActionsEnabled)
            }
            Group {
                Picker("Resource type", selection:Binding(get:{resourceEditor.state?.filter ?? "all"},set:{ kind in
                    resourceEditor.send(["type":"filter", "kind":kind == "all" ? NSNull() as Any : kind as Any])
                })) {
                    Text("All").tag("all")
                    ForEach(ResourceKind.allCases) { Text($0.title).tag($0.rawValue) }
                }.pickerStyle(.segmented).labelsHidden()
            }
            if resourceEditor.state?.groups.isEmpty != false {
                Text(resourceEditor.state?.filter == nil ? "No resources yet" : "No matching resources").font(.headline)
            }
            ForEach(resourceEditor.state?.groups ?? []) { group in
                Text(group.host).font(.caption.weight(.semibold)).foregroundStyle(.secondary)
                ForEach(group.items) { row in
                    Button { resourceEditor.send(["type":"open","id":row.id]) } label: {
                        HStack(alignment:.top) {
                            Image(systemName:ResourceKind(rawValue:row.kind)?.icon ?? "externaldrive")
                            VStack(alignment:.leading,spacing:3) {
                                Text(row.name).fontWeight(.semibold)
                                Text(row.summary).lineLimit(2).foregroundStyle(.secondary)
                                Label(row.status, systemImage: status(row.id).symbol).font(.caption).foregroundStyle(status(row.id).color)
                            }
                            Spacer()
                            Image(systemName:"chevron.right").font(.caption)
                        }.padding(10).frame(maxWidth:.infinity,alignment:.leading)
                            .background(Color(nsColor:.controlBackgroundColor),in:RoundedRectangle(cornerRadius:8))
                    }.buttonStyle(.plain).accessibilityLabel(row.name).accessibilityValue(row.status)
                }
            }
        }
    }

    private func detail(_ item: ResourceEditorInteraction.Item) -> some View {
        VStack(alignment:.leading,spacing:12) {
            HStack {
                Text(item.name).font(.title2.bold())
                Spacer()
                Menu {
                    Button("Restart") { restart(item.id) }.disabled(!backendActionsEnabled || !status(item.id).canRestart)
                    Button("Remove resource…",role:.destructive) { perform("request_remove") }
                } label: { Image(systemName:"ellipsis") }.accessibilityLabel("Resource actions")
            }
            Label(item.status, systemImage: status(item.id).symbol).foregroundStyle(status(item.id).color)
            if let message = entry(item.id)?.status.message, !message.isEmpty && message != item.status {
                Text(message).font(.callout).foregroundStyle(.secondary).textSelection(.enabled)
            }
            VStack(alignment:.leading,spacing:10) {
                ForEach(item.fields, id: \.first) { field in
                    VStack(alignment:.leading,spacing:3) {
                        Text(field.first ?? "").font(.caption).foregroundStyle(.secondary)
                        Text(field.last ?? "").textSelection(.enabled)
                    }
                }
            }.padding(12).frame(maxWidth:.infinity,alignment:.leading)
                .background(Color(nsColor:.controlBackgroundColor),in:RoundedRectangle(cornerRadius:8))
            if item.kind == "file_mapping" {
                Button("Open in Finder") { revealAppliedLocalPath(item.id) }.buttonStyle(.borderedProminent)
                    .disabled(!backendActionsEnabled || entry(item.id)?.canRevealLocalPath != true)
            } else if item.kind == "android_mirror" {
                Button("Open mirror") { openMirror(item.id) }.buttonStyle(.borderedProminent)
                    .disabled(!backendActionsEnabled || !status(item.id).canOpenMirror)
            }
            Button(item.kind == "file_mapping" ? "Edit mapping" : item.kind == "port_forward" ? "Edit port forward" : "Edit Android mirror") { perform("edit") }
            Button("View log") { showLog(item.id) }.disabled(!backendActionsEnabled || entry(item.id)?.canOpenLog != true)
        }
    }

    @ViewBuilder
    private var selectedResourceDetail: some View {
        Group {
                switch item?.kind {
                case "port_forward":
                    if let index = draft.portForwards.firstIndex(where: {
                        $0.id == selectedResourceID
                    }) {
                        portForwardEditor(Binding(get:{draft},set:{draft=$0}).portForwards[index])
                    } else {
                        emptyDetail("Select or add a Port Forward")
                    }
                case "file_mapping":
                    if let index = draft.fileMappings.firstIndex(where: {
                        $0.id == selectedResourceID
                    }) {
                        fileMappingEditor(Binding(get:{draft},set:{draft=$0}).fileMappings[index])
                    } else {
                        emptyDetail("Select or add a File Mapping")
                    }
                case "android_mirror":
                    if let index = draft.androidMirrors.firstIndex(where: {
                        $0.id == selectedResourceID
                    }) {
                        androidEditor(Binding(get:{draft},set:{draft=$0}).androidMirrors[index])
                    } else {
                        emptyDetail("Select or add an Android Mirror")
                    }
                default: EmptyView()
                }
            }.frame(maxWidth:.infinity,alignment:.leading)
    }

    private func portForwardEditor(
        _ forward: Binding<PortForwardSpecV1>
    ) -> some View {
        VStack(alignment: .leading, spacing: 18) {
            resourceHeader(
                name: forward.name,
                enabled: forward.enabled,
                resourceID: forward.wrappedValue.id
            )
            targetPicker(forward.executionTargetID)
            endpointGroup(
                title: "This Mac",
                explanation: "Applications on this computer connect to this bind address and local port range."
            ) {
                LabeledContent("Bind address") {
                    TextField("127.0.0.1", text: forward.bindAddress)
                        .textFieldStyle(.roundedBorder)
                }
                HStack {
                    LabeledContent("From") {
                        TextField("From", value: forward.localPortStart, format: polarStationPortFormat)
                            .textFieldStyle(.roundedBorder)
                    }
                    LabeledContent("To") {
                        TextField("To", value: forward.localPortEnd, format: polarStationPortFormat)
                            .textFieldStyle(.roundedBorder)
                    }
                }
            }
            Image(systemName: "arrow.down")
                .foregroundStyle(.tint)
                .frame(maxWidth: .infinity)
                .accessibilityLabel("Maps each local port by the same offset")
            endpointGroup(
                title: "Remote through target",
                explanation: "The Host reaches this address after connecting to the selected SSH target."
            ) {
                LabeledContent("Remote host") {
                    TextField("192.0.2.10", text: forward.remoteHost)
                        .textFieldStyle(.roundedBorder)
                }
                LabeledContent("Starting port") {
                    TextField("Port", value: forward.remotePortStart, format: polarStationPortFormat)
                        .textFieldStyle(.roundedBorder)
                }
                Text("Remote range: \(remoteRange(forward.wrappedValue))")
                    .font(.callout.monospacedDigit())
                    .foregroundStyle(
                        remoteRangeIsValid(forward.wrappedValue)
                            ? Color.secondary : Color.red
                    )
            }
            DisclosureGroup("Advanced", isExpanded: $showingAdvanced) {
                Toggle(
                    "Allow non-loopback exposure on this Mac",
                    isOn: forward.allowNonLoopback
                )
                .padding(.top, 6)
            }
        }
    }

    private func fileMappingEditor(
        _ mapping: Binding<FileMappingSpecV1>
    ) -> some View {
        VStack(alignment: .leading, spacing: 18) {
            resourceHeader(
                name: mapping.name,
                enabled: mapping.enabled,
                resourceID: mapping.wrappedValue.id
            )
            targetPicker(mapping.executionTargetID)
            endpointGroup(
                title: "Remote on target",
                explanation: "Directory read through the selected SSH execution target."
            ) {
                LabeledContent("Remote path") {
                    TextField("/home/operator", text: mapping.remotePath)
                        .textFieldStyle(.roundedBorder)
                }
                if let problem = resourceEditor.state?.path_problem, problem.first == "remote_path" {
                    Text(problem.last ?? "").font(.caption).foregroundStyle(.red)
                }
            }
            endpointGroup(
                title: "On this computer",
                explanation: "Local mount path exposed to applications on this Mac."
            ) {
                LabeledContent("Local path") {
                    TextField("Local directory", text: mapping.localPath)
                        .textFieldStyle(.roundedBorder)
                }
                if let problem = resourceEditor.state?.path_problem, problem.first == "local_path" {
                    Text(problem.last ?? "").font(.caption).foregroundStyle(.red)
                }
            }
        }
    }

    private func androidEditor(
        _ mirror: Binding<AndroidMirrorSpecV1>
    ) -> some View {
        VStack(alignment: .leading, spacing: 18) {
            resourceHeader(
                name: mirror.name,
                enabled: mirror.enabled,
                resourceID: mirror.wrappedValue.id
            )
            targetPicker(mirror.executionTargetID)
            endpointGroup(
                title: "Local ADB",
                explanation: "ADB clients on this computer connect here."
            ) {
                endpointFields(host: mirror.bindAddress, port: mirror.localADBPort)
            }
            endpointGroup(
                title: "Remote ADB through target",
                explanation: "ADB server reached after connecting to the selected SSH target."
            ) {
                endpointFields(host: mirror.remoteADBHost, port: mirror.remoteADBPort)
            }
            LabeledContent("scrcpy arguments") {
                TextField(
                    "One argument per line",
                    text: Binding(
                        get: { mirror.wrappedValue.scrcpyArguments.joined(separator: "\n") },
                        set: {
                            mirror.wrappedValue.scrcpyArguments = $0
                                .split(whereSeparator: \.isNewline)
                                .map(String.init)
                        }
                    ),
                    axis: .vertical
                )
                .lineLimit(3...6)
                .textFieldStyle(.roundedBorder)
            }
            DisclosureGroup("Advanced", isExpanded: $showingAdvanced) {
                Toggle(
                    "Allow non-loopback local ADB exposure",
                    isOn: mirror.allowNonLoopback
                )
            }
        }
    }

    private func endpointGroup<Content: View>(
        title: String,
        explanation: String,
        @ViewBuilder content: () -> Content
    ) -> some View {
        GroupBox {
            VStack(alignment: .leading, spacing: 10) {
                Text(explanation).font(.caption).foregroundStyle(.secondary)
                content()
            }
            .frame(maxWidth: .infinity, alignment: .leading)
            .padding(4)
        } label: {
            Text(title).font(.headline)
        }
    }

    private func endpointFields(
        host: Binding<String>,
        port: Binding<UInt16>
    ) -> some View {
        HStack {
            TextField("Host", text: host).textFieldStyle(.roundedBorder)
            TextField("Port", value: port, format: polarStationPortFormat)
                .textFieldStyle(.roundedBorder)
                .frame(width: 100)
        }
    }

    private func resourceHeader(
        name: Binding<String>,
        enabled: Binding<Bool>,
        resourceID: String
    ) -> some View {
        VStack(alignment: .leading, spacing: 10) {
            Toggle("Enabled", isOn: enabled)
            TextField("Resource name", text: name)
                .font(.title2.bold())
                .textFieldStyle(.roundedBorder)
        }
    }

    private func targetPicker(_ target: Binding<String>) -> some View {
        LabeledContent("SSH execution target") {
            Picker("SSH execution target", selection: target) {
                ForEach(targetIDs, id: \.self) { Text($0).tag($0) }
            }
            .labelsHidden()
            .frame(maxWidth: .infinity)
        }
    }

    private func emptyDetail(_ message: String) -> some View {
        VStack(spacing: 12) {
            Image(systemName: "externaldrive.badge.questionmark")
                .font(.system(size: 36))
                .foregroundStyle(.secondary)
            Text("No Resource Selected").font(.headline)
            Text(message).foregroundStyle(.secondary)
        }
        .frame(maxWidth: .infinity, minHeight: 300)
    }

    private var footer: some View {
        HStack(spacing: 12) {
            VStack(alignment: .leading, spacing: 2) {
                if let validation = resourceEditor.state?.validation { Text(validation).foregroundStyle(.red) }
                else if let errorMessage {
                    Text(errorMessage).foregroundStyle(.red).textSelection(.enabled)
                } else if let conflictMessage {
                    Text(conflictMessage).foregroundStyle(.orange)
                } else {
                    Text("Unapplied changes")
                }
                Text("Resource catalog")
                    .foregroundStyle(.secondary)
            }
            .font(.caption)
            Spacer()
            Button("Discard…") { requestReload() }
                .disabled(isLoading || !backendActionsEnabled)
            Button(projection?.applyLabel ?? "Apply") { perform("apply") }
                .keyboardShortcut(.defaultAction)
                .buttonStyle(.borderedProminent)
                .disabled(
                    isLoading || !backendActionsEnabled || projection == nil
                        || resourceEditor.state?.can_apply != true
                )
        }
        .padding(.horizontal, 16)
        .padding(.vertical, 12)
        .background(.bar)
    }

    private var targetIDs: [String] { projection?.availableTargetIDs ?? [] }
    private var isDirty: Bool { resourceEditor.state?.dirty ?? false }

    private func entry(_ resourceID: String) -> ResourceEntryProjectionV1? {
        projection?.entries.first { $0.id == resourceID }
    }

    private func status(_ resourceID: String) -> ResourceRuntimeStatusV1 {
        entry(resourceID)?.status ?? .init(
            state: .stopped,
            generation: 0,
            message: "Pending Apply",
            canRestart: false,
            canOpenMirror: false
        )
    }

    private func focusInitialResource() {
        guard !initialSelectionApplied, loadedRevision != nil, let id = initialResourceID, !id.isEmpty else { return }
        initialSelectionApplied = true
        if selectedResourceID != id { resourceEditor.send(["type":"open","id":id]) }
    }
    private func add(_ kind: ResourceKind) {
        guard let target=targetIDs.first else { return }
        resourceEditor.send(["type":"add","kind":kind.rawValue,"execution_target_id":target])
    }

    private func remoteRangeIsValid(_ forward: PortForwardSpecV1) -> Bool {
        guard forward.localPortEnd >= forward.localPortStart else { return false }
        let width = UInt32(forward.localPortEnd - forward.localPortStart)
        return UInt32(forward.remotePortStart) + width <= UInt32(UInt16.max)
    }

    private func remoteRange(_ forward: PortForwardSpecV1) -> String {
        guard remoteRangeIsValid(forward) else { return "Invalid range" }
        let end = UInt32(forward.remotePortStart)
            + UInt32(forward.localPortEnd - forward.localPortStart)
        return forward.localPortStart == forward.localPortEnd
            ? "\(forward.remotePortStart)"
            : "\(forward.remotePortStart)–\(end)"
    }


    private func revealAppliedLocalPath(_ resourceID: String) {
        guard let path = projection?.catalog.fileMappings.first(where: {
            $0.id == resourceID
        })?.localPath else { return }
        let folder = URL(fileURLWithPath: (path as NSString).expandingTildeInPath, isDirectory: true)
        if !NSWorkspace.shared.open(folder) {
            resourceEditor.send(["type":"failed", "message":"Finder could not open " + folder.path])
        }
    }

    private func showLog(_ resourceID: String) {
        selectedLogResourceID = resourceID
        showingLog = true
        loadLog(resourceID)
    }

    private func requestReload() { perform("reload") }
    private func perform(_ type:String) {
        for effect in resourceEditor.send(["type":type]) {
            switch effect.type {
            case "apply": if let catalog=effect.catalog { apply(catalog) }
            case "reload": load()
            case "close": dismiss()
            default: break
            }
        }
    }

    private var resourceLogSheet: some View {
        VStack(alignment: .leading, spacing: 12) {
            HStack {
                Text("Resource Log").font(.title2.bold())
                Spacer()
                Button("Refresh") {
                    if let selectedLogResourceID { loadLog(selectedLogResourceID) }
                }
                Button("Done") { showingLog = false }
            }
            Divider()
            if let tail = logTail, tail.resourceID == selectedLogResourceID {
                ScrollView {
                    LazyVStack(alignment: .leading, spacing: 6) {
                        ForEach(Array(tail.events.enumerated()), id: \.offset) { _, event in
                            Text("\(event.level.rawValue.uppercased())  \(event.message)")
                                .font(.system(.caption, design: .monospaced))
                                .textSelection(.enabled)
                                .frame(maxWidth: .infinity, alignment: .leading)
                        }
                    }
                }
            } else {
                ProgressView("Loading Resource log…")
                    .frame(maxWidth: .infinity, maxHeight: .infinity)
            }
        }
        .padding(20)
        .frame(minWidth: 620, minHeight: 360)
    }
}

private extension ResourceRuntimeStatusV1 {
    var symbol: String {
        switch state {
        case .running: "checkmark.circle.fill"
        case .needsAttention: "exclamationmark.triangle.fill"
        case .waitingForSSH, .starting, .recovering, .stopping: "clock"
        case .disabled, .stopped: "minus.circle"
        }
    }

    var color: Color {
        switch state {
        case .disabled, .stopped, .stopping: .secondary
        case .waitingForSSH: .yellow
        case .starting, .recovering: .orange
        case .running: .green
        case .needsAttention: .red
        }
    }
}
