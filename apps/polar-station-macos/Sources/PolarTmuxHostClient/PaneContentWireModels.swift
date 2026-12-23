import CPolarStationDesktopClient
import Foundation

public enum PolarTmuxPaneContentAPI:
    String,
    Codable,
    Equatable,
    Sendable
{
    case paneContentV1 = "pane_content_v1"
}

public struct PolarTmuxPaneContentBinding:
    Codable,
    Equatable,
    Sendable
{
    public let executionTarget: String
    public let tmuxSessionID: String
    public let source: TerminalSourceV1?

    public init(
        executionTarget: String,
        tmuxSessionID: String,
        source: TerminalSourceV1? = nil
    ) {
        self.executionTarget = executionTarget
        self.tmuxSessionID = tmuxSessionID
        self.source = source
    }

    enum CodingKeys: String, CodingKey {
        case executionTarget = "execution_target"
        case tmuxSessionID = "tmux_session_id"
        case source
    }
}

public enum PolarTmuxPaneContentCommand:
    Codable,
    Equatable,
    Sendable
{
    case recover(String)
    case observeRecovery, unobserveRecovery, probeRecovery, dismissRecovery
    case focus(focused: Bool, sequence: UInt64)
    case terminalControl(nativeInstanceID: String, focused: Bool, sequence: UInt64, cause: PolarStationTerminalControlCause)
    case probeTerminalControl
    case bind(PolarTmuxPaneContentBinding)
    case detach
    case retire
    case reconnect(PolarTmuxPaneContentBinding)

    private enum Operation: String, Codable {
        case unobserveRecovery = "unobserve_recovery"
        case observeRecovery = "observe_recovery"
        case recover
        case probeRecovery = "probe_recovery"
        case dismissRecovery = "dismiss_recovery"
        case focus
        case terminalControl = "terminal_control"
        case probeTerminalControl = "probe_terminal_control"
        case bind
        case detach
        case retire
        case reconnect
    }

    private enum CodingKeys: String, CodingKey {
        case operation
        case binding
        case action, focused, sequence, cause
        case nativeInstanceID = "native_instance_id"
    }

    public init(from decoder: Decoder) throws {
        let container = try decoder.container(
            keyedBy: CodingKeys.self
        )
        switch try container.decode(
            Operation.self,
            forKey: .operation
        ) {
        case .unobserveRecovery: self = .unobserveRecovery
        case .observeRecovery: self = .observeRecovery
        case .recover: self = .recover(try container.decode(String.self, forKey: .action))
        case .probeRecovery: self = .probeRecovery
        case .dismissRecovery: self = .dismissRecovery
        case .probeTerminalControl: self = .probeTerminalControl
        case .terminalControl:
            self = .terminalControl(nativeInstanceID: try container.decode(String.self, forKey: .nativeInstanceID), focused: try container.decode(Bool.self, forKey: .focused), sequence: try container.decode(UInt64.self, forKey: .sequence), cause: try container.decode(PolarStationTerminalControlCause.self, forKey: .cause))
        case .focus: self = .focus(focused: try container.decode(Bool.self, forKey: .focused), sequence: try container.decode(UInt64.self, forKey: .sequence))
        case .bind:
            self = .bind(try container.decode(
                PolarTmuxPaneContentBinding.self,
                forKey: .binding
            ))
        case .detach:
            self = .detach
        case .retire:
            self = .retire
        case .reconnect:
            self = .reconnect(try container.decode(
                PolarTmuxPaneContentBinding.self,
                forKey: .binding
            ))
        }
    }

    public func encode(to encoder: Encoder) throws {
        var container = encoder.container(
            keyedBy: CodingKeys.self
        )
        switch self {
        case .unobserveRecovery: try container.encode(Operation.unobserveRecovery, forKey: .operation)
        case .observeRecovery: try container.encode(Operation.observeRecovery, forKey: .operation)
        case .recover(let action):
            try container.encode(Operation.recover, forKey: .operation)
            try container.encode(action, forKey: .action)
        case .probeRecovery: try container.encode(Operation.probeRecovery, forKey: .operation)
        case .dismissRecovery: try container.encode(Operation.dismissRecovery, forKey: .operation)
        case .probeTerminalControl: try container.encode(Operation.probeTerminalControl, forKey: .operation)
        case .terminalControl(let nativeInstanceID, let focused, let sequence, let cause):
            try container.encode(Operation.terminalControl, forKey: .operation)
            try container.encode(nativeInstanceID, forKey: .nativeInstanceID)
            try container.encode(focused, forKey: .focused)
            try container.encode(sequence, forKey: .sequence)
            try container.encode(cause, forKey: .cause)
        case .focus(let focused, let sequence):
            try container.encode(Operation.focus, forKey: .operation)
            try container.encode(focused, forKey: .focused)
            try container.encode(sequence, forKey: .sequence)
        case .bind(let binding):
            try container.encode(
                Operation.bind,
                forKey: .operation
            )
            try container.encode(binding, forKey: .binding)
        case .detach:
            try container.encode(
                Operation.detach,
                forKey: .operation
            )
        case .retire:
            try container.encode(
                Operation.retire,
                forKey: .operation
            )
        case .reconnect(let binding):
            try container.encode(
                Operation.reconnect,
                forKey: .operation
            )
            try container.encode(binding, forKey: .binding)
        }
    }
}

public struct PolarTmuxPaneContentRequest:
    Codable,
    Equatable,
    Sendable
{
    public let protocolVersion: UInt32
    public let api: PolarTmuxPaneContentAPI
    public let requestID: String
    public let channelID: String
    public let channelGeneration: UInt64
    public let contentRevision: UInt64
    public let command: PolarTmuxPaneContentCommand

    public init(
        requestID: String,
        channelID: String,
        channelGeneration: UInt64,
        contentRevision: UInt64,
        command: PolarTmuxPaneContentCommand
    ) {
        protocolVersion = polarTmuxProtocolVersion
        api = .paneContentV1
        self.requestID = requestID
        self.channelID = channelID
        self.channelGeneration = channelGeneration
        self.contentRevision = contentRevision
        self.command = command
    }

    public static func bind(
        requestID: String,
        channelID: String,
        channelGeneration: UInt64,
        contentRevision: UInt64,
        executionTarget: String,
        tmuxSessionID: String,
        source: TerminalSourceV1? = nil
    ) -> Self {
        .init(
            requestID: requestID,
            channelID: channelID,
            channelGeneration: channelGeneration,
            contentRevision: contentRevision,
            command: .bind(.init(
                executionTarget: executionTarget,
                tmuxSessionID: tmuxSessionID,
                source: source
            ))
        )
    }

    public static func detach(
        requestID: String,
        channelID: String,
        channelGeneration: UInt64,
        contentRevision: UInt64
    ) -> Self {
        .init(
            requestID: requestID,
            channelID: channelID,
            channelGeneration: channelGeneration,
            contentRevision: contentRevision,
            command: .detach
        )
    }

    public static func retire(
        requestID: String,
        channelID: String,
        channelGeneration: UInt64,
        contentRevision: UInt64
    ) -> Self {
        .init(
            requestID: requestID,
            channelID: channelID,
            channelGeneration: channelGeneration,
            contentRevision: contentRevision,
            command: .retire
        )
    }

    public static func reconnect(
        requestID: String,
        channelID: String,
        channelGeneration: UInt64,
        contentRevision: UInt64,
        executionTarget: String,
        tmuxSessionID: String,
        source: TerminalSourceV1? = nil
    ) -> Self {
        .init(
            requestID: requestID,
            channelID: channelID,
            channelGeneration: channelGeneration,
            contentRevision: contentRevision,
            command: .reconnect(.init(
                executionTarget: executionTarget,
                tmuxSessionID: tmuxSessionID,
                source: source
            ))
        )
    }

    enum CodingKeys: String, CodingKey {
        case protocolVersion = "protocol_version"
        case api
        case requestID = "request_id"
        case channelID = "channel_id"
        case channelGeneration = "channel_generation"
        case contentRevision = "content_revision"
        case command
    }
}

public enum PolarTmuxPaneContentResult:
    Codable,
    Equatable,
    Sendable
{
    case recovery(PolarStationTerminalRecoveryView)
    case terminalControl(PolarStationTerminalControlStatus)
    case accepted(PolarTmuxPaneContentBinding)
    case ready(PolarTmuxPaneContentBinding)
    case detached
    case rejected(PolarTmuxProtocolError)

    public var bindingAccepted: Bool {
        switch self { case .accepted, .ready: return true; default: return false }
    }

    private enum Status: String, Codable {
        case recovery
        case terminalControl = "terminal_control"
        case accepted
        case ready
        case detached
        case rejected
    }

    private enum CodingKeys: String, CodingKey {
        case status
        case view
        case state
        case binding
        case focused, sequence
        case error
    }

    public init(from decoder: Decoder) throws {
        let container = try decoder.container(
            keyedBy: CodingKeys.self
        )
        switch try container.decode(Status.self, forKey: .status) {
        case .terminalControl: self = .terminalControl(try container.decode(PolarStationTerminalControlStatus.self, forKey: .state))
        case .recovery: self = .recovery(try container.decode(PolarStationTerminalRecoveryView.self, forKey: .view))
        case .accepted:
            self = .accepted(try container.decode(PolarTmuxPaneContentBinding.self, forKey: .binding))
        case .ready:
            self = .ready(try container.decode(
                PolarTmuxPaneContentBinding.self,
                forKey: .binding
            ))
        case .detached:
            self = .detached
        case .rejected:
            self = .rejected(try container.decode(
                PolarTmuxProtocolError.self,
                forKey: .error
            ))
        }
    }

    public func encode(to encoder: Encoder) throws {
        var container = encoder.container(
            keyedBy: CodingKeys.self
        )
        switch self {
        case .terminalControl(let state):
            try container.encode(Status.terminalControl, forKey: .status)
            try container.encode(state, forKey: .state)
        case .recovery(let view):
            try container.encode(Status.recovery, forKey: .status)
            try container.encode(view, forKey: .view)
        case .accepted(let binding):
            try container.encode(Status.accepted, forKey: .status)
            try container.encode(binding, forKey: .binding)
        case .ready(let binding):
            try container.encode(Status.ready, forKey: .status)
            try container.encode(binding, forKey: .binding)
        case .detached:
            try container.encode(Status.detached, forKey: .status)
        case .rejected(let error):
            try container.encode(Status.rejected, forKey: .status)
            try container.encode(error, forKey: .error)
        }
    }
}

public struct PolarTmuxPaneContentResponse:
    Codable,
    Equatable,
    Sendable
{
    public let protocolVersion: UInt32
    public let api: PolarTmuxPaneContentAPI
    public let requestID: String
    public let channelID: String
    public let channelGeneration: UInt64
    public let contentRevision: UInt64
    public let result: PolarTmuxPaneContentResult

    public init(
        requestID: String,
        channelID: String,
        channelGeneration: UInt64,
        contentRevision: UInt64,
        result: PolarTmuxPaneContentResult
    ) {
        protocolVersion = polarTmuxProtocolVersion
        api = .paneContentV1
        self.requestID = requestID
        self.channelID = channelID
        self.channelGeneration = channelGeneration
        self.contentRevision = contentRevision
        self.result = result
    }

    enum CodingKeys: String, CodingKey {
        case protocolVersion = "protocol_version"
        case api
        case requestID = "request_id"
        case channelID = "channel_id"
        case channelGeneration = "channel_generation"
        case contentRevision = "content_revision"
        case result
    }
}

public enum PolarTmuxPaneContentError:
    Error,
    Equatable,
    LocalizedError,
    Sendable
{
    case invalidRequest
    case responseIdentityMismatch

    public var errorDescription: String? {
        switch self {
        case .invalidRequest:
            "Polar Station rejected an invalid Pane content request"
        case .responseIdentityMismatch:
            "Polar Station ignored a Pane content response for another Surface"
        }
    }
}

public struct PolarStationTerminalRecoveryView: Codable, Equatable, Sendable {
    public static func unavailable() -> Self? {
        guard let json = polar_station_terminal_status_unavailable_json() else { return nil }
        defer { polar_station_desktop_string_free(json) }
        return try? JSONDecoder().decode(Self.self, from: Data(String(cString: json).utf8))
    }
    public let visible: Bool
    public let phase: String
    public let message: String
    public let detail: String
    public let action: String?
    public let retryEnabled: Bool
    public let inputWarning: Bool
    public let lastProbeUnixMs: UInt64?
    public let retryLabel: String
    public let detailsLabel: String
    public let dismissLabel: String
    public let inputWarningMessage: String
    public let probeTimeLabel: String
    enum CodingKeys: String, CodingKey {
        case action, visible, phase, message, detail
        case retryEnabled = "retry_enabled"
        case inputWarning = "input_warning"
        case lastProbeUnixMs = "last_probe_unix_ms"
        case retryLabel = "retry_label"
        case detailsLabel = "details_label"
        case dismissLabel = "dismiss_label"
        case inputWarningMessage = "input_warning_message"
        case probeTimeLabel = "probe_time_label"
    }
}

public extension Notification.Name {
    static let polarStationTerminalRecovery = Notification.Name("PolarStationTerminalRecovery")
}


public enum PolarStationTerminalControlCause: String, Codable, Equatable, Sendable {
    case selection, viewport, recovery, blur
}

public enum PolarStationTerminalControlPhase: String, Codable, Equatable, Sendable {
    case deferred, requested, applied, observed, superseded, failed
}

/// Host facts; Observed refers to tmux geometry, never program TTY or paint.
public struct PolarStationTerminalControlStatus: Codable, Equatable, Sendable {
    public let sequence: UInt64
    public let bindingGeneration: UInt64
    public let viewportRevision: UInt64
    public let phase: PolarStationTerminalControlPhase
    public let geometry: PolarStationTerminalGeometry?
    enum CodingKeys: String, CodingKey {
        case sequence, phase, geometry
        case bindingGeneration = "binding_generation"
        case viewportRevision = "viewport_revision"
    }
}
public struct PolarStationTerminalGeometry: Codable, Equatable, Sendable {
    public let windowID: String
    public let windowColumns: UInt16
    public let windowRows: UInt16
    public let clientColumns: UInt16
    public let clientRows: UInt16
    public let statusLines: UInt16
    public let windowPolicy: String
    enum CodingKeys: String, CodingKey {
        case windowID = "window_id"
        case windowColumns = "window_columns"
        case windowRows = "window_rows"
        case clientColumns = "client_columns"
        case clientRows = "client_rows"
        case statusLines = "status_lines"
        case windowPolicy = "window_policy"
    }
}


/// Read-only switcher row. Order is supplied by the native Tab, never by Focus geometry.
public struct StationPaneChoice: Decodable, Equatable, Sendable {
    public let hidden, canToggle: Bool
    public let replacement: String?
    public let up, down: Int?
    public let visibilityLabel: String
    public struct Destination: Equatable, Sendable {
        public let id, title: String
        public init(id: String, title: String) { self.id = id; self.title = title }
    }
    public enum Action: Equatable, Sendable {
        case select, visibility, reorder(Int), move(String)
    }
    public var destinations: [Destination] = []
    public var action: Action = .select
    public let id: String
    public let kind: String
    public let label: String
    public let title: String
    public let number: Int
    public let file: Bool
    public let iconPath: String
    public let host: String?
    public let project: String?
    public let cwd: String?
    public let preview: String?
    public let updatedAt: Int64?
    public private(set) var tab = ""

    enum CodingKeys: String, CodingKey {
        case id, kind, label, title, number, file, host, project, cwd, preview
        case hidden, replacement, up, down
        case canToggle = "can_toggle"
        case visibilityLabel = "visibility_label"
        case iconPath = "icon_path"
        case updatedAt = "updated_at"
    }

    public struct Binding: Equatable {
        let id: String
        let target: String?
        let session: String?
        let thread: String?
        // Equality must match the fields Rust indexes. A new setupID in
        // the same slot emits no row delta and must not evict the old row.
        let kind: String?
        let host: String?
        let cwd: String?
        let hidden: Bool
        public init(id: String, target: String?, session: String?, thread: String?, content: StationPaneContentV1?, hidden: Bool = false) {
            self.id = id
            self.target = content == nil ? target : nil
            self.session = content == nil ? session : nil
            self.thread = content == nil ? thread : nil
            kind = content?.kind.rawValue
            host = content?.location?.target_id ?? content?.targetID
            cwd = content?.location?.path
            self.hidden = hidden
        }
    }

    public private(set) var sessionName: String?
    public private(set) var remote = false
    public private(set) var canRestart = false
    public private(set) var status: SessionRowProjectionV1.TransportStatus?

    fileprivate init(_ row: StationPaneRow) {
        tab = row.tab.value
        id = row.id.value
        title = row.title.value
        label = row.label.value
        number = Int(row.number)
        kind = row.kind.value
        iconPath = row.icon_path.value
        file = row.file
        hidden = row.hidden
        canToggle = row.can_toggle
        replacement = row.replacement.optional
        up = row.up == .max ? nil : Int(row.up)
        down = row.down == .max ? nil : Int(row.down)
        visibilityLabel = row.visibility_label.value
        host = row.host.optional
        project = row.project.optional
        cwd = row.cwd.optional
        preview = row.preview.optional
        updatedAt = row.updated_at > 0 ? row.updated_at : nil
        sessionName = row.session_name.optional
        remote = row.remote
        canRestart = row.can_restart
        switch row.transport {
        case 1: status = .online
        case 2: status = .offline
        case 3: status = .recovering
        default: status = nil
        }
    }

    public static func project(tab: String, panes: [Binding], source: StationWorkspaceSource? = nil,
                               view: StationWorkspaceRows = .init()) -> [StationPaneChoice] {
        let indexed = view.read([(tab, panes)], source: source)[tab]
        return panes.compactMap { indexed?[$0.id] }
    }
}

private extension StationRowText {
    var optional: String? {
        guard let data else { return nil }
        return String(decoding: UnsafeBufferPointer(start: data, count: len), as: UTF8.self)
    }
    var value: String { optional ?? "" }
}

/// This lease keeps only the Rust index alive. It does not keep the socket or its
/// native callback alive after a backend change.
public final class StationWorkspaceSource: @unchecked Sendable, Equatable {
    fileprivate let pointer: OpaquePointer
    init(_ client: OpaquePointer) { pointer = polar_station_workspace_source(client) }
    deinit { polar_station_workspace_source_free(pointer) }
    public static func ==(a: StationWorkspaceSource, b: StationWorkspaceSource) -> Bool { a === b }
}

/// Owned by one map or switcher. A hidden map drops its subscription and rows.
public final class StationWorkspaceRows {
    private var source: StationWorkspaceSource?
    private var view: OpaquePointer?
    private var sequence: UInt64 = 0
    private var generation: UInt64 = 0
    private var bindings = [String: [StationPaneChoice.Binding]]()
    private var rows = [String: [String: StationPaneChoice]]()
    public private(set) var changed = Set<String>()

    public init() {}
    deinit { polar_station_workspace_view_free(view) }
    public func close() {
        polar_station_workspace_view_free(view)
        view = nil
        source = nil
        bindings = [:]
        rows = [:]
        sequence = 0
        generation = 0
        changed = []
    }

    public func read(_ tabs: [(String, [StationPaneChoice.Binding])], source: StationWorkspaceSource?)
        -> [String: [String: StationPaneChoice]]
    {
        if self.source !== source { close() }
        if view == nil {
            self.source = source
            view = polar_station_workspace_view_new(source?.pointer)
        }
        let replace = sequence == 0 || tabs.count != bindings.count || tabs.contains { bindings[$0.0] != $0.1 }
        var bytes = [UInt8]()
        var records = [StationRowBinding]()
        func span(_ value: String?) -> StationRowSpan {
            guard let value else { return StationRowSpan() }
            let offset = bytes.count
            bytes.append(contentsOf: value.utf8)
            return StationRowSpan(offset: UInt32(offset), length: UInt32(bytes.count - offset))
        }
        if replace {
            for (tab, panes) in tabs {
                let group = span(tab)
                for pane in panes {
                    records.append(StationRowBinding(tab: group, id: span(pane.id),
                        target: span(pane.target), session: span(pane.session), thread: span(pane.thread),
                        kind: span(pane.kind), host: span(pane.host), cwd: span(pane.cwd), hidden: pane.hidden))
                }
            }
        }
        var delta = StationRowChanges()
        let batch = records.withUnsafeBufferPointer { input in
            bytes.withUnsafeBufferPointer { text in
                polar_station_workspace_read(view, sequence, replace, input.baseAddress, input.count,
                    text.baseAddress, text.count, &delta)
            }
        }
        guard let batch else { close(); return [:] }
        defer { polar_station_workspace_batch_free(batch) }
        guard (generation == 0 || generation == delta.generation),
              delta.reset || (delta.start == sequence && delta.end >= sequence) else { close(); return [:] }
        changed.removeAll(keepingCapacity: true)
        if delta.reset { rows = [:] }
        if replace {
            let next = Dictionary(uniqueKeysWithValues: tabs)
            for (tab, before) in bindings where next[tab] != before {
                rows[tab] = nil
                changed.insert(tab)
            }
            bindings = next
        }
        for raw in UnsafeBufferPointer(start: delta.rows, count: delta.count) {
            let row = StationPaneChoice(raw)
            changed.insert(row.tab)
            rows[row.tab, default: [:]][row.id] = row
        }
        sequence = delta.end
        generation = delta.generation
        return rows
    }
}
