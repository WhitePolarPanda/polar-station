import Foundation

public enum ToolSetupDeliveryV1:String,Codable,Sendable {
    case externalTerminal="external_terminal",nativePane="native_pane"
}
public struct ToolSetupLaunchV1:Codable,Equatable,Sendable {
    public let id:String
    public let execution_target_id:String
    public let title:String
    public let command:String
}
public struct CodexRunOptionsV1: Codable, Equatable, Sendable {
    public var profile_name: String?
    public var expected_profile_revision: String?
    public var model_provider: String?
    public var model: String?
    public var reasoning_effort: String?
    public var approval_policy: String?
    public var sandbox: String?
    public var context_window: UInt64?
    public var tui_workspace: Bool?
    public var fork: Bool?
    public init() {}
}
public struct CodexCatalogChoiceV1: Codable, Equatable, Sendable, Identifiable {
    public let id: String
    public let label: String
}
public struct CodexRunCatalogV1: Codable, Equatable, Sendable {
    public let kind: String
    public let default_id: String?
    public let choices: [CodexCatalogChoiceV1]
    public let selection: String?
}
public struct CodexSessionTemplateV1: Codable, Equatable, Sendable {
    public let name: String
    public let execution_target_id: String
    public let endpoint_id: String
    public let yolo: Bool
    public let options: CodexRunOptionsV1
}

public struct SSHHardwareKeyRequest: Codable, Equatable, Sendable {
    public let name, kind: String
    public let require_biometry: Bool
    public init(name: String, kind: String, requireBiometry: Bool) {
        self.name = name
        self.kind = kind
        self.require_biometry = requireBiometry
    }

    public init(from decoder: Decoder) throws {
        let fields = try decoder.container(keyedBy: CodingKeys.self)
        name = try fields.decode(String.self, forKey: .name)
        kind = try fields.decode(String.self, forKey: .kind)
        // Rust omits false on the wire. An explicitly supplied policy must be a Bool.
        require_biometry = fields.contains(.require_biometry)
            ? try fields.decode(Bool.self, forKey: .require_biometry) : false
    }
}

public struct StationRecoverySelection: Codable, Equatable, Sendable {
    public let reference: String
    public let revision: String
}
public enum SessionEditorRequestV1: Encodable, Equatable, Sendable {
    case listRecoverable(String, String?)
    case resumeSelected(String, String, [StationRecoverySelection])
    case readRecoveryReceipt(String, String)
    case inspectTools(target:String)
    case sessionsVisible
    case beginSshStartup
    case listSshAliases
    case listSshSetups
    case noteSshSetup(String,String)
    case listKeys(String, String)
    case saveFidoHandle(SSHDeviceKey)
    case restoreFidoHandle
    case prepareDeviceKey
    case hardwareKeyTypes(String)
    case prepareHardwareKey(SSHHardwareKeyRequest)
    case readCreatedHardwareKey(SSHHardwareKeyRequest)
    case lockPivCard(SSHDeviceKey)
    case releaseSshKey(SSHDeviceKey)
    case installReplacementSshKey(host: String, key: SSHDeviceKey, revision: String)
    case revokePreviousSshKey(host: String, fingerprint: String, revision: String)
    case inspectSshConfiguration(String)
    case discoverSshHostKey(String, WorkspaceSSHTargetRouteProfileV1)
    case probeSshDestination(String, WorkspaceSSHTargetRouteProfileV1? = nil, SSHDeviceKey? = nil, hostID: String? = nil)
    case applySshHost(MachineConnectionV1, revision: String, confirmation: PolarTmuxJSONValue?)
    case prepareSshLogin(String, WorkspaceSSHTargetRouteProfileV1? = nil, SSHDeviceKey? = nil, trustOnly: Bool = false)
    case prepareTools(target:String, tmux:Bool, codex:Bool, codexService:Bool, claude:Bool = false, claudeLogin:Bool = false, delivery:ToolSetupDeliveryV1 = .externalTerminal)
    case readRunProfiles(target: String, endpoint: String, provider: String, cwd: String, thread: String?)
    case readRunCatalog(target: String, endpoint: String, provider: String?)
    case listCodexTemplates
    case saveCodexTemplate(CodexSessionTemplateV1)
    case setCreationYolo(Bool)
    case checkEndpoint(target: String, endpoint: String)
    case ensureLocalCodex(endpoint: String)
    case history(target: String, endpoint: String, cursor: String?, search: String?, archived: Bool, subagents: Bool)
    case upgradeHistory(target: String, endpoint: String, thread: String, revision: String)
    case historyDetail(target: String, endpoint: String, thread: String)
    case launchContext(target: String, sourceSession: String?)
    case browseDirectory(target: String, path: String, endpoint: String?)
    case previewEnd(SessionRowProjectionV1.Identity)
    case previewCodexRestart(SessionRowProjectionV1.Identity)
    case previewEndAgent(target: String, owner: String, endpoint: String, thread: String)
    enum CodingKeys: String, CodingKey {
        case operation_id, selections
        case cwd, model_provider, template, key, expected_revision, fingerprint, host_id, machine, confirmation
        case provider = "source"
        case type, phase, setup_id, trust_only, identity, destination, route_profile, path, cursor, threads, detail, yolo, tmux, codex, codex_service, claude, claude_login, delivery
        case search = "search_term", archived, subagents = "include_subagents"
        case owner = "owner_host_id", thread = "thread_id"
        case target = "execution_target_id", source = "source_session_id"
        case endpoint = "endpoint_id", session = "tmux_session_id"
    }
    public func encode(to encoder: Encoder) throws {
        var c = encoder.container(keyedBy: CodingKeys.self)
        switch self {
        case .inspectSshConfiguration(let destination):
            try c.encode("inspect_ssh_configuration", forKey: .type)
            try c.encode(destination, forKey: .destination)
        case .installReplacementSshKey(let host, let key, let revision):
            try c.encode("install_replacement_ssh_key", forKey: .type)
            try c.encode(host, forKey: .target)
            try c.encode(key, forKey: .identity)
            try c.encode(revision, forKey: .expected_revision)
        case .revokePreviousSshKey(let host, let fingerprint, let revision):
            try c.encode("revoke_previous_ssh_key", forKey: .type)
            try c.encode(host, forKey: .target)
            try c.encode(fingerprint, forKey: .fingerprint)
            try c.encode(revision, forKey: .expected_revision)
        case .prepareSshLogin(let destination, let profile, let key, let trustOnly):
            if trustOnly { try c.encode(true, forKey: .trust_only) }
            try c.encodeIfPresent(key, forKey: .identity)
            try c.encodeIfPresent(profile, forKey: .route_profile)
            try c.encode("prepare_ssh_login", forKey: .type)
            try c.encode(destination, forKey: .destination)
        case .applySshHost(let machine, let revision, let confirmation):
            try c.encode("apply_ssh_host", forKey: .type)
            try c.encode(machine, forKey: .machine)
            try c.encode(revision, forKey: .expected_revision)
            try c.encodeIfPresent(confirmation, forKey: .confirmation)
        case .discoverSshHostKey(let destination, let profile):
            try c.encode("discover_ssh_host_key", forKey: .type)
            try c.encode(destination, forKey: .destination)
            try c.encode(profile, forKey: .route_profile)
        case .probeSshDestination(let destination, let profile, let key, let hostID):
            try c.encodeIfPresent(hostID, forKey: .host_id)
            try c.encodeIfPresent(key, forKey: .identity)
            try c.encodeIfPresent(profile, forKey: .route_profile)
            try c.encode("probe_ssh_destination", forKey: .type)
            try c.encode(destination, forKey: .destination)
        case .saveFidoHandle(let key):
            try c.encode("save_fido_handle", forKey: .type)
            try c.encode(key, forKey: .identity)
        case .restoreFidoHandle:
            try c.encode("restore_fido_handle", forKey: .type)
        case .listKeys(let destination, let source):
            try c.encode("list_ssh_keys", forKey:.type)
            try c.encode(source,forKey:.provider)
            try c.encode(destination,forKey:.destination)
        case .lockPivCard(let key):
            try c.encode("lock_piv_card", forKey: .type)
            try c.encode(key, forKey: .identity)
        case .releaseSshKey(let key):
            try c.encode("release_ssh_key", forKey:.type)
            try c.encode(key, forKey:.identity)
        case .hardwareKeyTypes(let source):
            try c.encode("list_hardware_key_types", forKey: .type)
            try c.encode(source, forKey: .provider)
        case .prepareHardwareKey(let key):
            try c.encode("prepare_hardware_key", forKey: .type)
            try c.encode(key, forKey: .key)
        case .readCreatedHardwareKey(let key):
            try c.encode("read_created_hardware_key", forKey: .type)
            try c.encode(key, forKey: .key)
        case .prepareDeviceKey: try c.encode("prepare_device_key",forKey:.type)
        case .noteSshSetup(let id, let phase):
            try c.encode("note_ssh_setup",forKey:.type)
            try c.encode(id,forKey:.setup_id)
            try c.encode(phase,forKey:.phase)
        case .listSshSetups: try c.encode("list_ssh_setups",forKey:.type)
        case .beginSshStartup: try c.encode("begin_ssh_startup", forKey: .type)
        case .sessionsVisible: try c.encode("sessions_visible", forKey: .type)
        case .listSshAliases: try c.encode("list_ssh_aliases", forKey: .type)
        case let .listRecoverable(target, cursor):
            try c.encode("list_recoverable", forKey: .type)
            try c.encode(target, forKey: .target)
            try c.encodeIfPresent(cursor, forKey: .cursor)
        case let .resumeSelected(target, operation, selections):
            try c.encode("resume_selected", forKey: .type)
            try c.encode(target, forKey: .target)
            try c.encode(operation, forKey: .operation_id)
            try c.encode(selections, forKey: .selections)
        case let .readRecoveryReceipt(target, operation):
            try c.encode("read_recovery_receipt", forKey: .type)
            try c.encode(target, forKey: .target)
            try c.encode(operation, forKey: .operation_id)
        case let .inspectTools(target):
            try c.encode("inspect_tools", forKey:.type); try c.encode(target,forKey:.target)
        case let .prepareTools(target, tmux, codex, service, claude, claudeLogin, delivery):
            try c.encode("prepare_tools", forKey:.type);try c.encode(target,forKey:.target)
            try c.encode(tmux,forKey:.tmux);try c.encode(codex,forKey:.codex);try c.encode(service,forKey:.codex_service)
            if claude { try c.encode(true, forKey:.claude) }
            if claudeLogin { try c.encode(true, forKey:.claude_login) }
            if delivery == .nativePane {try c.encode(delivery,forKey:.delivery)}

        case let .setCreationYolo(yolo):
            try c.encode("set_creation_yolo", forKey: .type); try c.encode(yolo, forKey: .yolo)
        case let .checkEndpoint(target, endpoint):
            try c.encode("check_endpoint", forKey: .type)
            try c.encode(target, forKey: .target)
            try c.encode(endpoint, forKey: .endpoint)
        case let .ensureLocalCodex(endpoint):
            try c.encode("ensure_local_codex", forKey: .type)
            try c.encode(endpoint, forKey: .endpoint)
        case let .readRunProfiles(target, endpoint, provider, cwd, thread):
            try c.encode("read_run_profiles", forKey: .type)
            try c.encode(target, forKey: .target)
            try c.encode(endpoint, forKey: .endpoint)
            try c.encode(provider, forKey: .model_provider)
            try c.encode(cwd, forKey: .cwd)
            try c.encodeIfPresent(thread, forKey: .thread)
        case let .readRunCatalog(target, endpoint, provider):
            try c.encode("read_run_catalog", forKey: .type); try c.encode(target, forKey: .target); try c.encode(endpoint, forKey: .endpoint)
            try c.encodeIfPresent(provider, forKey: .model_provider)
        case .listCodexTemplates:
            try c.encode("list_codex_templates", forKey: .type)
        case .saveCodexTemplate(let template):
            try c.encode("save_codex_template", forKey: .type); try c.encode(template, forKey: .template)
        case let .history(target, endpoint, cursor, search, archived, subagents):
            try c.encode("history", forKey: .type); try c.encode(target, forKey: .target); try c.encode(endpoint, forKey: .endpoint)
            try c.encodeIfPresent(cursor, forKey: .cursor); try c.encodeIfPresent(search, forKey: .search)
            try c.encode(archived, forKey: .archived); try c.encode(subagents, forKey: .subagents)
        case let .upgradeHistory(target, endpoint, thread, revision):
            try c.encode("upgrade_history", forKey: .type)
            try c.encode(target, forKey: .target)
            try c.encode(endpoint, forKey: .endpoint)
            try c.encode(thread, forKey: .thread)
            try c.encode(revision, forKey: .expected_revision)
        case let .historyDetail(target, endpoint, thread):
            try c.encode("history_detail", forKey: .type); try c.encode(target, forKey: .target)
            try c.encode(endpoint, forKey: .endpoint); try c.encode(thread, forKey: .thread)
        case let .launchContext(target, source):
            try c.encode("launch_context", forKey: .type); try c.encode(target, forKey: .target)
            try c.encodeIfPresent(source, forKey: .source)
        case let .browseDirectory(target, path, endpoint):
            try c.encode("browse_directory", forKey: .type); try c.encode(target, forKey: .target)
            try c.encode(path, forKey: .path); try c.encodeIfPresent(endpoint, forKey: .endpoint)
        case let .previewEndAgent(target, owner, endpoint, thread):
            try c.encode("preview_end_agent", forKey: .type); try c.encode(target, forKey: .target)
            try c.encode(owner, forKey: .owner); try c.encode(endpoint, forKey: .endpoint); try c.encode(thread, forKey: .thread)
        case let .previewEnd(identity), let .previewCodexRestart(identity):
            if case .previewCodexRestart = self { try c.encode("preview_codex_restart", forKey: .type) }
            else { try c.encode("preview_end", forKey: .type) }
            try c.encode(identity.executionTargetID, forKey: .target)
            try c.encode(identity.tmuxSessionID, forKey: .session)
        }
    }
}

public struct SessionDirectoryV1: Codable, Equatable, Sendable {
    public let executionTargetID: String
    public let home: String
    public let path: String
    public let parent: String?
    public let directories: [String]
    enum CodingKeys: String, CodingKey {
        case executionTargetID = "execution_target_id", home, path, parent, directories
    }
}
public struct CodexRestartPreviewV1: Codable, Equatable, Sendable {
    public struct Server: Codable, Equatable, Sendable {
        public let confirmation_id: String
        public let managed_version: String
        public let affected_threads: [String]
    public let tui_workspace: Bool?
    }
    public let execution_target_id: String
    public let endpoint_id: String
    public let thread_id: String
    public let confirmation_id: String
    public let title: String
    public let directory: String
    public let installed_cli_version: String?
    public let app_server_version: String?
    public let model_provider: String?
    public let model: String?
    public let tui_workspace: Bool
    public let active: Bool
    public let can_interrupt: Bool
    public let server: Server?
}

public struct SessionEndPreviewV1: Codable, Equatable, Sendable {
    public let session: SessionRowProjectionV1.Identity?
    public let name: String
    public let targetLabel: String
    public let attachedClients: UInt32
    public let confirmation: ConfirmationProjectionV1
    enum CodingKeys: String, CodingKey {
        case session, name, confirmation
        case targetLabel = "target_label", attachedClients = "attached_clients"
    }
}
public struct SessionSetupChecksV1: Codable, Equatable, Sendable {
    public let codex_auth: String?
    public let codex_server_ready: Bool?
    public let claude_auth: String?
    public let ssh_aliases: [String]?
    public let tmux_archive_bytes: Int?
}
public struct SessionTargetToolsV1:Codable,Equatable,Sendable {
    public let execution_target_id:String
    public let tmux:String
    public let codex:String
    public let codex_control_enabled:Bool
    public let claude:String?
    public var setup_checks: SessionSetupChecksV1? = nil
    public var tmux_setup:String? = nil
    public var native_setup:Bool? = nil
    public var default_local_codex_endpoint:String? = nil
}
public struct SshPublicKey: Codable, Equatable, Sendable {
    public let name, algorithm, fingerprint: String
}
public struct SshConfigurationSummary: Codable, Equatable, Sendable {
    public let keys: [SshPublicKey]?
}
public enum SessionEditorResultV1: Decodable, Equatable, Sendable {
    case tools([SessionTargetToolsV1])
    case sshAliases([String])
    case sshCardLocked
    case sshKeyReleased
    case sshStartupNoted
    case sshAuthorizationChanged
    case sshConfiguration(SshConfigurationSummary)
    case recovery(PolarTmuxJSONValue)
    case sessionsVisibilityNoted
    case sshSetupNoted
    case sshSetups([MachineConnectionV1])
    case sshKeys([SSHAgentKey])
    case hardwareKeyTypes([String])
    case sshDestinationVerified(MachineConnectionV1, String?, String?, PolarTmuxJSONValue?, PolarTmuxJSONValue?, String?)
    case sshHostKeyDiscovered(PolarTmuxJSONValue)
    case sshHostKeyChanged(PolarTmuxJSONValue)
    case history([CodexHistoryThreadV1], String?)
    case historyCommandOpened(SessionRowProjectionV1.Identity)
    case historyDetail(CodexHistoryDetailV1)
    case runProfiles(PolarTmuxJSONValue)
    case runCatalog(CodexRunCatalogV1)
    case codexTemplates([CodexSessionTemplateV1])
    case launchContext(SessionDirectoryV1, String?, Bool, [SessionTargetToolsV1]?, [CodexEndpointSettingsV1]?)
    case toolsLaunched(String)
    case toolsPrepared(ToolSetupLaunchV1)
    case creationYolo(Bool)
    case endpointReady
    case endpointLoginRequired
    case directory(SessionDirectoryV1)
    case endPreview(SessionEndPreviewV1)
    case codexRestartPreview(CodexRestartPreviewV1)
    enum CodingKeys: String, CodingKey { case type, session, summary, aliases, keys, kinds, machines, machine, connected_address, used_key_fingerprint, host_identity, previous_host_identity, apply_state, change, observation, directory, notice, preview, threads, detail, next_cursor, yolo, tools, codex_endpoints, execution_target_id, setup, catalog, templates }
    public init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        switch try c.decode(String.self, forKey: .type) {
        case "ssh_setups": self = try .sshSetups(c.decode([MachineConnectionV1].self,forKey:.machines))
        case "recoverable_page", "recovery_receipt": self = try .recovery(PolarTmuxJSONValue(from: decoder))
        case "sessions_visibility_noted": self = .sessionsVisibilityNoted
        case "ssh_setup_noted": self = .sshSetupNoted
        case "ssh_startup_noted": self = .sshStartupNoted
        case "ssh_card_locked": self = .sshCardLocked
        case "ssh_key_released": self = .sshKeyReleased
        case "ssh_authorization_changed": self = .sshAuthorizationChanged
        case "ssh_configuration": self = try .sshConfiguration(c.decode(SshConfigurationSummary.self, forKey: .summary))
        case "hardware_key_types": self = try .hardwareKeyTypes(c.decode([String].self, forKey: .kinds))
        case "ssh_keys": self = try .sshKeys(c.decode([SSHAgentKey].self,forKey:.keys))
        case "ssh_aliases": self = try .sshAliases(c.decode([String].self, forKey: .aliases))
        case "ssh_destination_verified": self = try .sshDestinationVerified(c.decode(MachineConnectionV1.self, forKey: .machine), c.decodeIfPresent(String.self, forKey: .connected_address), c.decodeIfPresent(String.self, forKey: .used_key_fingerprint), c.decodeIfPresent(PolarTmuxJSONValue.self, forKey: .host_identity), c.decodeIfPresent(PolarTmuxJSONValue.self, forKey: .previous_host_identity), c.decodeIfPresent(String.self, forKey: .apply_state))
        case "ssh_host_key_discovered": self = try .sshHostKeyDiscovered(c.decode(PolarTmuxJSONValue.self, forKey: .observation))
        case "ssh_host_key_changed": self = try .sshHostKeyChanged(c.decode(PolarTmuxJSONValue.self, forKey: .change))
        case "tools": self = try .tools(c.decode([SessionTargetToolsV1].self, forKey:.tools))
        case "history": self = try .history(c.decode([CodexHistoryThreadV1].self, forKey: .threads), c.decodeIfPresent(String.self, forKey: .next_cursor))
        case "run_profiles": self = try .runProfiles(PolarTmuxJSONValue(from: decoder))
        case "run_catalog": self = try .runCatalog(c.decode(CodexRunCatalogV1.self, forKey: .catalog))
        case "codex_templates": self = try .codexTemplates(c.decode([CodexSessionTemplateV1].self, forKey: .templates))
        case "history_command_opened": self = try .historyCommandOpened(c.decode(SessionRowProjectionV1.Identity.self, forKey:.session))
        case "history_detail": self = try .historyDetail(c.decode(CodexHistoryDetailV1.self, forKey: .detail))
        case "launch_context": self = try .launchContext(c.decode(SessionDirectoryV1.self, forKey: .directory), c.decodeIfPresent(String.self, forKey: .notice), c.decodeIfPresent(Bool.self, forKey: .yolo) ?? true, c.decodeIfPresent([SessionTargetToolsV1].self, forKey:.tools), c.decodeIfPresent([CodexEndpointSettingsV1].self,forKey:.codex_endpoints))
        case "tools_prepared": self = try .toolsPrepared(c.decode(ToolSetupLaunchV1.self,forKey:.setup))
        case "tools_launched": self = try .toolsLaunched(c.decode(String.self,forKey:.execution_target_id))
        case "creation_yolo": self = try .creationYolo(c.decode(Bool.self, forKey: .yolo))
        case "endpoint_ready": self = .endpointReady
        case "endpoint_login_required": self = .endpointLoginRequired
        case "directory": self = try .directory(c.decode(SessionDirectoryV1.self, forKey: .directory))
        case "codex_restart_preview": self = try .codexRestartPreview(c.decode(CodexRestartPreviewV1.self, forKey: .preview))
        case "end_preview": self = try .endPreview(c.decode(SessionEndPreviewV1.self, forKey: .preview))
        default: throw DecodingError.dataCorruptedError(forKey: .type, in: c, debugDescription: "Unsupported Session editor result")
        }
    }
}
public typealias SessionEditorReader = @MainActor (SessionEditorRequestV1) async throws -> SessionEditorResultV1
