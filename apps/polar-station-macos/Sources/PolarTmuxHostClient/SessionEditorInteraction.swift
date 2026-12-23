import Foundation
import Combine
import CPolarStationDesktopClient

/// Only JSON/C ABI delivery and native task bindings. All editor decisions live in Rust.
@MainActor public final class SessionEditorInteraction: ObservableObject {
    public struct DirectoryBrowser: Decodable {
        public let listing: SessionDirectoryV1?
        public let loading: Bool
        public let error: String?
    }
    public struct Candidate: Codable, Equatable, Identifiable {
        public let identity: SessionRowProjectionV1.Identity
        public let display_name: String
        public let kind: SessionRowProjectionV1.SessionKind
        public var id: SessionRowProjectionV1.Identity { identity }

        public init(_ row: SessionRowProjectionV1) {
            identity = row.identity
            display_name = row.displayName
            kind = row.sessionKind ?? .terminal
        }
    }
    public struct RunCatalog: Decodable {
        public let profiles: [String]?
        public let profiles_loading: Bool?
        public let profile_status: String?
        public let saved_profile: String?
        public let efforts: [String]?
        public let providers: [CodexCatalogChoiceV1]
        public let default_provider_id: String?
        public let original_provider_id: String?
        public let original_model: String?
        public let original_reasoning_effort: String?
        public let model_placeholder: String?
        public let models: [CodexCatalogChoiceV1]
        public let loading: Bool
        public let error: String?
        public let reset_label: String?
    }
    public struct Draft: Codable, Equatable {
        public var bind_only = false
        public var target = ""
        public var endpoint = ""
        public var session_type = "shell"
        public var mode = "new"
        public var name = ""
        public var directory = ""
        public var command = ""
        public var auto_restart = false
        public var yolo = true
        public var codex_options: CodexRunOptionsV1?
        public var open_local_cli = false
        public var original_id = ""
        public var search = ""
        public var archived = false
        public var subagents = false
        public var rename: SessionRowProjectionV1.Identity?
        public init() {}
    }
    public struct HistoryUpgrade: Decodable {
        public let title: String
        public let message: String
        public let action: String?
        public let check_only: Bool
        public let accessibility: String
        public let state: String
    }
    public struct State: Decodable {
        public let can_fork: Bool
        public let tmux_notice:String?
        public let prepare_label:String?
        public let can_prepare:Bool
        public let diagnostics_section: String?
        public let endpoints:[CodexEndpointSettingsV1]
        public let end_preview: SessionEndPreviewV1?
        public let end_loading: Bool
        public let end_completed: Bool
        public let restart_preview: CodexRestartPreviewV1?
        public let restart_loading: Bool
        public let restart_completed: Bool
        public let restart_interrupt: Bool
        public let restart_app_server: Bool
        public let restart_waiting: Bool?
        public let draft: Draft
        public let can_start_local_server:Bool
        public let server_starting:Bool
        public let server_start_label:String
        public let can_check_endpoint: Bool
        public let endpoint_checking: Bool
        public struct Recovery: Decodable {
            public struct Item: Decodable {
                public let harness: String
                public let title: String
                public let original: String
                public let directory: String?
                public let verified_ms: UInt64
                public let state: String
                public let selectable: Bool
            }
            public let items: [Item]
            public let selected: [Int]
            public let next_cursor: String?
            public let operation_id: String?
            public let message: String?
            public let busy: Bool
            public let ready: [SessionRowProjectionV1.Identity]
        }
        public let recovery: Recovery?
        public let history: [CodexHistoryThreadV1]
        public let history_upgrade: HistoryUpgrade?
        public let legacy_label: String?
        public let history_terminals: [String: [SessionRowProjectionV1.Identity]]
        public let selected: [String]
        public let manual: Bool
        public let detail: CodexHistoryDetailV1?
        public let history_loading: Bool
        public let detail_loading: Bool
        public let directory_loading: Bool
        public let directory_browser: DirectoryBrowser?
        public let known_sessions: [Candidate]
        public let known_selection: SessionRowProjectionV1.Identity?
        public let history_error: String?
        public let detail_error: String?
        public let message: String?
        public let can_more: Bool
        public let can_submit: Bool
        public let pending: Bool
        public let submit_label: String
        public let local_cli_supported: Bool
        public let codex_catalog: RunCatalog
        public let codex_templates: [String]
        public let codex_template_feedback: String?
    }
    private struct Effect: Decodable {
        let type: String
        let token: UInt64
        let request: Request?
        let replace_setup_id: String?
        let status: ToolSetupStatus?
        let setup:ToolSetupLaunchV1?
        let setup_id:String?
        let operation: ControlCenterIntentOperationV1?
        let endpoint_id: String?
        let thread_id: String?
        let owner_host_id: String?
        let title: String?
        let sessions: [SessionRowProjectionV1.Identity]?
        let identity: SessionRowProjectionV1.Identity?
    }
    // This is only a decode adapter for the existing typed Host contract.
    struct Request: Decodable {
        let type: String
        let execution_target_id: String?
        let endpoint_id: String?
        let thread_id: String?
        let expected_revision: String?
        let source_session_id: String?
        let path: String?
        let owner_host_id: String?
        let tmux_session_id: String?
        let operation_id: String?
        let selections: [StationRecoverySelection]?
        let cursor: String?
        let search_term: String?
        let archived: Bool?
        let include_subagents: Bool?
        let yolo: Bool?
        let cwd: String?
        let model_provider: String?
        let template: CodexSessionTemplateV1?
        let tmux:Bool?
        let codex:Bool?
        let codex_service:Bool?
        let destination:String?
        let claude:Bool?
        let claude_login:Bool?
        let delivery:ToolSetupDeliveryV1?
        var wire: SessionEditorRequestV1? {
            switch type {
            case "prepare_ssh_login": destination.map { .prepareSshLogin($0) }
            case "probe_ssh_destination": destination.map { .probeSshDestination($0) }
            case "list_recoverable": .listRecoverable(execution_target_id ?? "", cursor)
            case "resume_selected": .resumeSelected(execution_target_id ?? "", operation_id ?? "", selections ?? [])
            case "read_recovery_receipt": .readRecoveryReceipt(execution_target_id ?? "", operation_id ?? "")
            case "inspect_tools": .inspectTools(target:execution_target_id ?? "")
            case "prepare_tools": .prepareTools(target:execution_target_id ?? "",tmux:tmux ?? false,codex:codex ?? false,codexService:codex_service ?? false,claude:claude ?? false,claudeLogin:claude_login ?? false,delivery:delivery ?? .externalTerminal)
            case "set_creation_yolo": yolo.map { .setCreationYolo($0) }
            case "check_endpoint": .checkEndpoint(target: execution_target_id ?? "", endpoint: endpoint_id ?? "")
            case "ensure_local_codex": endpoint_id.map { .ensureLocalCodex(endpoint: $0) }
            case "read_run_profiles": .readRunProfiles(target: execution_target_id ?? "", endpoint: endpoint_id ?? "",
                provider: model_provider ?? "", cwd: cwd ?? "", thread: thread_id)
            case "read_run_catalog": .readRunCatalog(target: execution_target_id ?? "", endpoint: endpoint_id ?? "", provider: model_provider)
            case "list_codex_templates": .listCodexTemplates
            case "save_codex_template": template.map { .saveCodexTemplate($0) }
            case "history": .history(target: execution_target_id ?? "", endpoint: endpoint_id ?? "", cursor: cursor,
                search: search_term, archived: archived ?? false, subagents: include_subagents ?? false)
            case "upgrade_history": .upgradeHistory(target: execution_target_id ?? "", endpoint: endpoint_id ?? "",
                thread: thread_id ?? "", revision: expected_revision ?? "")
            case "history_detail": .historyDetail(target: execution_target_id ?? "", endpoint: endpoint_id ?? "", thread: thread_id ?? "")
            case "launch_context": .launchContext(target: execution_target_id ?? "", sourceSession: source_session_id)
            case "browse_directory": path.map { .browseDirectory(target: execution_target_id ?? "", path: $0, endpoint: endpoint_id) }
            case "preview_codex_restart": .previewCodexRestart(.init(executionTargetID: execution_target_id ?? "", tmuxSessionID: tmux_session_id ?? ""))
            case "preview_end": .previewEnd(.init(executionTargetID: execution_target_id ?? "", tmuxSessionID: tmux_session_id ?? ""))
            case "preview_end_agent": .previewEndAgent(target: execution_target_id ?? "", owner: owner_host_id ?? "", endpoint: endpoint_id ?? "", thread: thread_id ?? "")
            default: nil
            }
        }
    }
    private struct Output: Decodable { let view: State; let effects: [Effect] }
    private final class Handle: @unchecked Sendable {
        let pointer = polar_station_session_editor_new()
        deinit { polar_station_session_editor_free(pointer) }
    }
    private let owner = Handle()
    private var reads: [UInt64: Task<Void, Never>] = [:]
    private var reader: SessionEditorReader?
    public var pick: (@MainActor (String, String, String, String) -> Void)?
    public var attach: (@MainActor ([SessionRowProjectionV1.Identity], @escaping @MainActor (String?) -> Void) -> Void)?
    public var submit: (@MainActor (ControlCenterIntentOperationV1, @escaping @MainActor (String?, [String]) -> Void) -> Void)?
    @Published public private(set) var state: State?
    public init() {}
    public func open(_ draft: Draft, endpoints: [CodexEndpointSettingsV1], source: SessionRowProjectionV1.Identity?, read: SessionEditorReader?) {
        reader = read
        dispatch(["type":"open", "draft":object(draft), "endpoints":object(endpoints), "source":source.map(object) ?? NSNull()])
    }
    public func openEnd(_ request: SessionEditorRequestV1, read: SessionEditorReader?) {
        reader = read
        dispatch(["type":"open_end", "request":object(request)])
    }
    public func openRestart(_ identity: SessionRowProjectionV1.Identity, read: SessionEditorReader?) {
        reader = read
        dispatch(["type": "open_restart", "request": object(SessionEditorRequestV1.previewCodexRestart(identity))])
    }
    public func interruptOnRestart(_ interrupt: Bool) {
        dispatch(["type": "restart_interrupt", "interrupt": interrupt])
    }
    public func includeAppServerInRestart(_ restart: Bool) {
        dispatch(["type": "restart_app_server", "restart": restart])
    }
    public var toolSetup:ToolSetupNativePorts?
    public func endpoints(_ endpoints: [CodexEndpointSettingsV1]) { dispatch(["type":"endpoints", "endpoints":object(endpoints)]) }
    public func edit(_ change: (inout Draft) -> Void) {
        guard var draft = state?.draft else { return }; change(&draft)
        dispatch(["type":"edit", "draft":object(draft)])
    }
    public func select(_ id: String, checked: Bool? = nil) {
        dispatch(["type":"select", "id":id, "checked":checked as Any? ?? NSNull()])
    }
    public func applyCodexTemplate(_ name: String) { dispatch(["type":"apply_codex_template","name":name]) }
    public func saveCodexTemplate(_ name: String) { dispatch(["type":"save_codex_template","name":name]) }
    public func activate(_ id:String) { dispatch(["type":"activate","id":id]) }
    public func manual(_ id: String) { dispatch(["type":"manual", "id":id]) }
    public func browseDirectory(_ path: String) { dispatch(["type":"browse_directory", "path":path]) }
    public func chooseDirectory(_ path: String) { dispatch(["type":"choose_directory", "path":path]) }
    public func knownSessions(_ sessions: [Candidate]) {
        dispatch(["type":"known_sessions", "sessions":object(sessions)])
    }
    public func conversationRows(_ rows: [AgentSessionCatalogRowV1]) {
        dispatch(["type": "conversation_rows", "rows": rows.map { row in
            ["execution_target_id": row.execution_target_id, "owner_host_id": row.owner_host_id,
             "endpoint_id": row.endpoint_id, "thread_id": row.thread_id, "display_name": row.display_name,
             "terminals": object(row.terminalLocations)] as [String: Any]
        }])
    }
    public func chooseKnownSession(_ identity: SessionRowProjectionV1.Identity) {
        dispatch(["type":"choose_known_session", "identity":object(identity)])
    }
    public func selectRecovery(_ index: Int) { dispatch(["type":"choose_recovery", "index":index]) }
    public func action(_ type: String) { dispatch(["type":type]) }
    private func object<T: Encodable>(_ value: T) -> Any {
        (try? JSONSerialization.jsonObject(with: JSONEncoder().encode(value))) ?? NSNull()
    }
    private func complete(_ token: UInt64, result: SessionEditorResultV1?, error: String?) {
        reads.removeValue(forKey: token)
        let value = result?.wireObject ?? NSNull()
        dispatch(["type":"complete", "token":token, "result":value, "error":error as Any? ?? NSNull()])
    }
    private func dispatch(_ input: [String: Any]) {
        guard let handle = owner.pointer, let bytes = try? JSONSerialization.data(withJSONObject: input) else { return }
        let output: Output? = bytes.withUnsafeBytes { buffer in
            guard let result = polar_station_session_editor_dispatch(handle, buffer.bindMemory(to: UInt8.self).baseAddress, bytes.count) else { return nil }
            defer { polar_station_desktop_string_free(result) }
            guard var object = try? JSONSerialization.jsonObject(with: Data(String(cString: result).utf8)) as? [String: Any] else { return nil }
            if let effects = object["effects"] as? [[String: Any]] {
                object["effects"] = effects.map { effect in
                    var effect = effect
                    if var operation = effect["operation"] as? [String: Any] {
                        operation["type"] = operation.removeValue(forKey: "intent")
                        if ["rename_session", "kill_session"].contains(operation["type"] as? String ?? "") {
                            operation["identity"] = ["execution_target_id":operation.removeValue(forKey: "execution_target_id") ?? NSNull(),
                                "tmux_session_id":operation.removeValue(forKey: "tmux_session_id") ?? NSNull()]
                        }
                        effect["operation"] = operation
                    }
                    return effect
                }
            }
            guard let data = try? JSONSerialization.data(withJSONObject: object) else { return nil }
            return try? JSONDecoder().decode(Output.self, from: data)
        }
        guard let output else { return }
        state = output.view
        for effect in output.effects {
            switch effect.type {
            case "launch_setup":
                guard let setup=effect.setup else {continue}
                guard let toolSetup else {
                    dispatch(["type":"setup_started","token":effect.token,"error":"The native setup Pane is unavailable."]);continue
                }
                toolSetup.launch(setup,effect.replace_setup_id,{[weak self] error in
                    self?.dispatch(["type":"setup_started","token":effect.token,"error":error as Any? ?? NSNull()])
                },{[weak self] code in
                    self?.dispatch(["type":"setup_exited","token":effect.token,"exit_code":code as Any? ?? NSNull()])
                })
            case "setup_result":
                if let status=effect.status {
                    toolSetup?.result(status) { [weak self] in self?.dispatch(["type":"retry_setup","token":effect.token]) }
                }
            case "focus_setup":if let id=effect.setup_id {toolSetup?.focus(id)}
            case "cancel": reads.removeValue(forKey: effect.token)?.cancel()
            case "read", "save_preference", "recover", "upgrade_history":
                guard let request = effect.request else { continue }
                let read = reader
                let retainedOwner = effect.type == "read" ? nil : self
                reads[effect.token] = Task { [weak self] in
                    do {
                        guard let read else { throw PolarTmuxLocalIPCError.connectionClosed }
                        guard let wire = request.wire else { throw PolarTmuxLocalIPCError.unexpectedFrame("Unknown editor read") }
                        let result = try await read(wire)
                        (retainedOwner ?? self)?.complete(effect.token, result: result, error: nil)
                    } catch { (retainedOwner ?? self)?.complete(effect.token, result: nil, error: error.localizedDescription) }
                }
            case "picked":
                guard let owner = effect.owner_host_id, let endpoint = effect.endpoint_id, let thread = effect.thread_id, let pick else { continue }
                pick(owner, endpoint, thread, effect.title ?? thread)
                dispatch(["type":"submitted", "token":effect.token, "error":NSNull(), "completed":[String]()])
            case "submit":
                guard let operation = effect.operation, let submit else {
                    dispatch(["type":"submitted", "token":effect.token, "error":"The Session service is unavailable.", "completed":[String]()]); continue
                }
                submit(operation) { [weak self] error, completed in
                    self?.dispatch(["type":"submitted", "token":effect.token, "error":error as Any? ?? NSNull(), "completed":completed])
                }
            case "attach", "place_recovered":
                let sessions = effect.sessions ?? effect.identity.map { [$0] } ?? []
                guard !sessions.isEmpty, let attach else {
                    dispatch(["type":"submitted", "token":effect.token, "error":"The original Tab is unavailable.", "completed":[String]()]); continue
                }
                attach(sessions) { [weak self] error in
                    self?.dispatch(["type":"submitted", "token":effect.token, "error":error as Any? ?? NSNull(), "completed":[String]()])
                }
            default: break
            }
        }
    }
}

// Shared native codec for the existing Rust Session editor result contract.
extension SessionEditorResultV1 {
    var wireObject: Any {
        func object<T: Encodable>(_ item: T) -> Any { (try? JSONSerialization.jsonObject(with: JSONEncoder().encode(item))) ?? NSNull() }
        var value: Any = NSNull()
        switch self {
        case .sshSetups(let machines): value = ["type":"ssh_setups","machines":object(machines)]
        case .recovery(let result): value = object(result)
        case .sessionsVisibilityNoted: value = ["type":"sessions_visibility_noted"]
        case .sshSetupNoted: value = ["type":"ssh_setup_noted"]
        case .sshStartupNoted: value = ["type":"ssh_startup_noted"]
        case .sshCardLocked: value = ["type":"ssh_card_locked"]
        case .sshKeyReleased: value = ["type":"ssh_key_released"]
        case .sshAuthorizationChanged: value = ["type":"ssh_authorization_changed"]
        case .sshConfiguration(let summary): value = ["type":"ssh_configuration","summary":object(summary)]
        case .hardwareKeyTypes(let kinds): value = ["type":"hardware_key_types", "kinds":kinds]
        case .sshKeys(let keys): value = ["type":"ssh_keys", "keys":object(keys)]
        case .sshAliases(let aliases): value = ["type":"ssh_aliases", "aliases":aliases]
        case .sshDestinationVerified(let machine, let address, let fingerprint, let host, let previous, let applyState):
            value = ["type":"ssh_destination_verified", "machine":object(machine), "connected_address":address as Any? ?? NSNull(), "used_key_fingerprint":fingerprint as Any? ?? NSNull(), "host_identity":host.map(object) ?? NSNull(), "previous_host_identity":previous.map(object) ?? NSNull(), "apply_state":applyState as Any? ?? NSNull()]
        case .sshHostKeyDiscovered(let observation): value = ["type":"ssh_host_key_discovered", "observation":object(observation)]
        case .sshHostKeyChanged(let change): value = ["type":"ssh_host_key_changed", "change":object(change)]
        case .tools(let tools): value = ["type":"tools", "tools":object(tools)]
        case .history(let rows, let next): value = ["type":"history", "threads":object(rows), "next_cursor":next as Any? ?? NSNull()]
        case .runProfiles(let result): value = object(result)
        case .runCatalog(let catalog): value = ["type":"run_catalog", "catalog":object(catalog)]
        case .codexTemplates(let templates): value = ["type":"codex_templates", "templates":object(templates)]
        case .historyCommandOpened(let session): value = ["type":"history_command_opened","session":object(session)]
        case .historyDetail(let detail): value = ["type":"history_detail", "detail":object(detail)]
        case .launchContext(let directory, let notice, let yolo,let tools,let endpoints): value = ["type":"launch_context", "directory":object(directory), "notice":notice as Any? ?? NSNull(), "yolo":yolo,"tools":tools.map(object) ?? NSNull(),"codex_endpoints":endpoints.map(object) ?? NSNull()]
        case .toolsPrepared(let setup):value=["type":"tools_prepared","setup":object(setup)]
        case .toolsLaunched(let target):value=["type":"tools_launched","execution_target_id":target]
        case .creationYolo(let yolo): value = ["type":"creation_yolo", "yolo":yolo]
        case .endpointReady: value = ["type":"endpoint_ready"]
        case .endpointLoginRequired: value = ["type":"endpoint_login_required"]
        case .directory(let directory): value = ["type":"directory", "directory":object(directory)]
        case .codexRestartPreview(let preview): value = ["type":"codex_restart_preview", "preview":object(preview)]
        case .endPreview(let preview): value = ["type":"end_preview", "preview":object(preview)]
        }
        return value
    }
}
