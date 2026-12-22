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
        case iconPath = "icon_path"
        case updatedAt = "updated_at"
    }

    public struct Binding {
        let id: String
        let target: String?
        let session: String?
        let thread: String?
        let content: StationPaneContentV1?

        public init(id: String, target: String?, session: String?, thread: String?, content: StationPaneContentV1?) {
            self.id = id
            self.target = target
            self.session = session
            self.thread = thread
            self.content = content
        }
    }

    private struct Candidate: Encodable {
        let target, thread, title: String
        let located: Bool
        let cwd, preview: String?
        let updated_at: Int64?
    }

    private struct Facts: Encodable {
        let id, kind: String
        var target, session, thread, host, name, cwd: String?
        var agents: [Candidate] = []
    }

    public static func project(tab: String, panes: [Binding], sessions: [SessionRowProjectionV1],
                               agents: [AgentSessionCatalogRowV1]) -> [StationPaneChoice] {
        guard !panes.isEmpty else { return [] }
        let facts = panes.map { pane -> Facts in
            if let content = pane.content {
                return Facts(id: pane.id, kind: content.kind.rawValue,
                             host: content.location?.target_id ?? content.targetID, cwd: content.location?.path)
            }
            let row = sessions.first {
                $0.identity.executionTargetID == pane.target && $0.identity.tmuxSessionID == pane.session
            }
            let thread = pane.thread ?? row?.originalAgentID
            var result = Facts(id: pane.id, kind: row?.sessionKind?.rawValue ?? "unknown_terminal",
                               target: pane.target, session: pane.session, thread: thread,
                               host: row?.targetLabel ?? pane.target, name: row?.displayName)
            guard row?.sessionKind == nil || row?.sessionKind == .codexPlane else { return result }
            for agent in agents where agent.execution_target_id == pane.target {
                if let thread, thread != agent.thread_id { continue }
                let located = agent.terminalLocations.contains {
                    $0.executionTargetID == pane.target && $0.tmuxSessionID == pane.session
                }
                guard thread != nil || located else { continue }
                result.agents.append(Candidate(target: agent.execution_target_id, thread: agent.thread_id,
                    title: agent.display_name, located: located, cwd: agent.metadata?.cwd,
                    preview: agent.metadata?.preview, updated_at: agent.metadata?.updated_at))
            }
            return result
        }
        guard let data = try? JSONEncoder().encode(facts) else { return [] }
        return data.withUnsafeBytes { bytes -> [StationPaneChoice] in
            guard let output = polar_station_pane_switcher(bytes.bindMemory(to: UInt8.self).baseAddress, bytes.count) else { return [] }
            defer { polar_station_desktop_string_free(output) }
            guard var rows = try? JSONDecoder().decode([StationPaneChoice].self, from: Data(String(cString: output).utf8)) else { return [] }
            for index in rows.indices { rows[index].tab = tab }
            return rows
        }
    }
}
