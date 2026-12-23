import Foundation
import Combine
import CPolarStationDesktopClient

/// Local C ABI adapter. Draft revision, pending tokens and leave decisions belong to Rust.
@MainActor public final class ConnectionsInteraction: ObservableObject {
    public struct HardwareForm: Decodable {
        public struct Option: Decodable { public let kind, label: String }
        public enum Action: String, Decodable { case create, showPane = "show_pane", recheck, wait }
        public let source: String
        public let sources: [[String]]
        public let authorization: String?
        public let options: [Option]
        public let checking, submitting: Bool
        public let submit_action: Action
        public let submit_label: String
        public let message: String?
    }
    public struct SshAdd: Decodable {
        public enum KeyPage: String, Decodable { case host, choose, create }
        public struct KeyChoice: Decodable {
            public let identity: SSHDeviceKey
            public let name, algorithm, public_key: String
        }
        public struct KeySourceOption: Decodable {
            public let source: String?
            public let label: String
        }
        public let source_groups: [[KeySourceOption]]
        public let selected_source: String?
        public let label, source_label, key_label: String
        public let verified, enabled, failed, offer_key_install, offer_interactive_login, confirm_server_identity: Bool
        public let device_keys_supported, can_edit_key: Bool
        public let key_page: KeyPage
        public let key_back_label: String
        public let hardware_form: HardwareForm?
        public let selected_key: SSHDeviceKey?
        public let waiting_hosts: [String]
        public let can_release_card: Bool?
        public let keys: [KeyChoice]
        public let can_confirm_key, picker_can_recheck: Bool
        public let can_restore_handle, can_save_handle: Bool
        public let picker_status, key_candidate: String?
        public let can_save_name_only: Bool
        public let login_pending: Bool
        public let login_pane: String?
        public let existing_host: String?
        public let saved_server_key: String?
        public let test_enabled: Bool?
        public let test_label, test_status: String?
        public let offer_replacement_install, authorization_pending: Bool?
        public let authorization_status: String?
        public let previous_key, removal_confirmation: PreviousSshKeyV1?
        public let configuration_keys: [SshPublicKey]?
        public let bound_public_key, tested_public_key: String?
        public let bound_key_description: SshPublicKey?
        public let key_hosts: [String]?
        public let using_ssh_configuration: Bool?
    }
    public struct SSHForm: Decodable {
        public struct Row: Decodable, Identifiable {
            public let id: UInt64
            public let host, port: String
            public let lan_only: Bool
            public let jump_host_id: String?
        }
        public struct JumpHostChoice: Decodable, Identifiable {
            public let id, label: String
        }
        public enum Mode: String, Decodable {
            case openSSHAddresses = "open_ssh_addresses"
            case openSSHAlias = "open_ssh_alias"
            case stationSSH = "station_ssh"
        }
        public let mode: Mode
        public var alias_mode: Bool { mode == .openSSHAlias }
        public var managed: Bool { mode == .stationSSH }
        public let auto_connect: Bool
        public let alias, alias_port, username, display_name, selection: String
        public let rows: [Row]
        public let dns: [String]
        public let managed_host_key: String
        public let jump_hosts: [JumpHostChoice]
    }
    public func sshField(_ field: String, row: UInt64 = 0, value: String = "") {
        _ = dispatch(["type":"ssh_field", "field":field, "row":row, "value":value])
    }
    public struct State: Decodable {
        public let ssh_form: SSHForm?
        public let ssh_add: SshAdd?
        public var host_import_plan: HostImportPlanV1?
        public var host_import_decisions: [HostImportDecisionV1]
        public var host_import_can_apply: Bool
        public var editing: Bool
        public var field_problem: [String]?
        public var revision_changed: Bool
        public var dirty: Bool
        public var draft: ConnectionChangeV1?
        public var codex_settings: CodexControlSettingsV1?
        public var codex_draft: CodexEndpointSettingsV1?
        public var pending: Bool
        public var confirm_discard: Bool
        public var message: String?
        public var confirmation: String
        public var save_label: String
        public var discard_label: String
        public var keep_label: String
    }
    public struct Effect: Decodable {
        public let identity: SSHDeviceKey?
        public let request: HostTransferRequestV1?
        public let replace_setup_id: String?
        public let status: ToolSetupStatus?
        public let setup: ToolSetupLaunchV1?
        public let key: SSHHardwareKeyRequest?
        public let phase: String?
        public let setup_id: String?
        public let trust_only: Bool?
        public let source, destination: String?
        public let machine: MachineConnectionV1?
        public let previous: PreviousSshKeyV1?
        public let bundle: HostExportBundleV1?
        public let type: String
        public let token: UInt64?
        public let title, detail, fingerprint, accept_label: String?
        public let expected_revision: String?
        public let confirmation: PolarTmuxJSONValue?
        public let settings: CodexControlSettingsV1?
        public let codex_revision: UInt64?
        private enum CodingKeys: String, CodingKey { case type, token, machine, identity, previous, setup, replace_setup_id, status, key, phase, setup_id, trust_only, source, destination, expected_revision, change, settings, request, bundle, confirmation, title, detail, fingerprint, accept_label }
        public init(from decoder: Decoder) throws {
            let c = try decoder.container(keyedBy: CodingKeys.self)
            title = try c.decodeIfPresent(String.self, forKey: .title)
            detail = try c.decodeIfPresent(String.self, forKey: .detail)
            fingerprint = try c.decodeIfPresent(String.self, forKey: .fingerprint)
            accept_label = try c.decodeIfPresent(String.self, forKey: .accept_label)
            request = try c.decodeIfPresent(HostTransferRequestV1.self, forKey: .request)
            bundle = try c.decodeIfPresent(HostExportBundleV1.self, forKey: .bundle)
            source = try c.decodeIfPresent(String.self, forKey:.source)
            destination = try c.decodeIfPresent(String.self, forKey:.destination)
            setup = try c.decodeIfPresent(ToolSetupLaunchV1.self, forKey: .setup)
            replace_setup_id = try c.decodeIfPresent(String.self, forKey: .replace_setup_id)
            status = try c.decodeIfPresent(ToolSetupStatus.self, forKey: .status)
            key = try c.decodeIfPresent(SSHHardwareKeyRequest.self, forKey: .key)
            phase = try c.decodeIfPresent(String.self, forKey:.phase)
            setup_id = try c.decodeIfPresent(String.self, forKey: .setup_id)
            trust_only = try c.decodeIfPresent(Bool.self, forKey: .trust_only)
            machine = try c.decodeIfPresent(MachineConnectionV1.self, forKey: .machine)
            confirmation = try c.decodeIfPresent(PolarTmuxJSONValue.self, forKey: .confirmation)
            identity = try c.decodeIfPresent(SSHDeviceKey.self, forKey: .identity)
            previous = try c.decodeIfPresent(PreviousSshKeyV1.self, forKey: .previous)
            type = try c.decode(String.self, forKey: .type)
            token = try c.decodeIfPresent(UInt64.self, forKey: .token)
            settings = try c.decodeIfPresent(CodexControlSettingsV1.self, forKey: .settings)
            change = try c.decodeIfPresent(ConnectionChangeV1.self, forKey: .change)
            if type == "save_codex" {
                codex_revision = try c.decode(UInt64.self, forKey: .expected_revision); expected_revision = nil
            } else {
                expected_revision = try c.decodeIfPresent(String.self, forKey: .expected_revision); codex_revision = nil
            }
        }
        public let change: ConnectionChangeV1?
    }
    private struct Output: Decodable { let view: State; let effects: [Effect] }
    // The private owner is only borrowed by this MainActor adapter. Its final
    // release needs no actor hop; no callback can outlive its owning adapter.
    private final class Handle: @unchecked Sendable {
        let pointer = polar_station_connections_new()
        deinit { polar_station_connections_free(pointer) }
    }
    private let owner = Handle()
    @Published public private(set) var state: State?
    public var requestClose: (() -> Void)?
    public var saveCodexDraft: (() -> Void)?
    public init() {}
    public func codexSnapshot(_ settings: CodexControlSettingsV1, owner: String) {
        guard let bytes = try? JSONEncoder().encode(settings), let value = try? JSONSerialization.jsonObject(with: bytes) else { return }
        _ = dispatch(["type":"codex_snapshot", "settings":value, "owner":owner])
    }
    public func removeCodex(machine: String, id: String) -> [Effect] {
        dispatch(["type":"remove_codex", "machine":machine, "id":id])
    }
    public func beginCodex(machine: String, id: String?) {
        _ = dispatch(["type":"edit_codex", "machine":machine, "id":id as Any? ?? NSNull()])
    }
    public func draftCodex(_ endpoint: CodexEndpointSettingsV1) {
        guard let bytes = try? JSONEncoder().encode(endpoint), let value = try? JSONSerialization.jsonObject(with: bytes) else { return }
        _ = dispatch(["type":"draft_codex", "endpoint":value])
    }
    public func exportHosts(_ ids: [String]) -> [Effect] { dispatch(["type":"export_hosts", "target_ids":ids]) }
    public func importHosts(_ bundle: HostExportBundleV1) -> [Effect] { send("import_hosts",value:bundle,key:"bundle") }
    public func compareHostImport(_ source: HostRefV1, target: String) -> [Effect] {
        guard let bytes = try? JSONEncoder().encode(source), let value = try? JSONSerialization.jsonObject(with: bytes) else { return [] }
        return dispatch(["type":"compare_host_import", "source":value, "target_id":target])
    }
    public func chooseHostImport(_ decision: HostImportDecisionV1) -> [Effect] { send("choose_host_import",value:decision,key:"decision") }
    public func transferComplete(_ token: UInt64, result: HostTransferResponseV1?, error: String?) -> [Effect] {
        var value: Any = NSNull()
        if let result, let bytes = try? JSONEncoder().encode(result), let object = try? JSONSerialization.jsonObject(with:bytes) { value=object }
        return dispatch(["type":"transfer_complete","token":token,"result":value,"error":error as Any? ?? NSNull()])
    }
    @discardableResult public func snapshot(_ facts: ConnectionsProjectionV1) -> [Effect] {
        send("snapshot", value: facts, key: "facts")
    }
    @discardableResult public func begin(_ change: ConnectionChangeV1) -> [Effect] { send("edit", value: change, key: "change") }
    public func draft(_ change: ConnectionChangeV1) { _ = send("draft", value: change, key: "change") }
    public func listKeys(_ source:String) -> [Effect] { dispatch(["type":"list_keys","source":source]) }
    public func checkHardwareTypes(_ source: String) -> [Effect] {
        dispatch(["type":"check_hardware_key_types", "source":source])
    }
    public func createHardwareKey(_ key: SSHHardwareKeyRequest) -> [Effect] {
        send("create_device_key", value: key, key: "key")
    }
    public func keyTypesResult(_ token: UInt64, kinds: [String], error: String?) -> [Effect] {
        dispatch(["type":"hardware_key_types_result","token":token,"kinds":kinds,"error":error as Any? ?? NSNull()])
    }
    public func chooseKey(_ key:SSHDeviceKey?) -> [Effect] {
        guard let key else { return action("choose_key") }
        return send("choose_key", value:key, key:"identity")
    }
    public func selectKeyCandidate(_ key: SSHDeviceKey) -> [Effect] {
        send("select_key_candidate", value:key, key:"identity")
    }
    public func sshAuthorizationResult(_ token: UInt64, error: String?) -> [Effect] {
        dispatch(["type":"ssh_authorization_result","token":token,"error":error as Any? ?? NSNull()])
    }
    public func sshConfigurationResult(_ token: UInt64, summary: SshConfigurationSummary?, error: String?) -> [Effect] {
        let value: Any
        if let summary, let data = try? JSONEncoder().encode(summary), let object = try? JSONSerialization.jsonObject(with: data) {
            value = object
        } else { value = NSNull() }
        return dispatch(["type":"ssh_configuration_result","token":token,"summary":value,"error":error as Any? ?? NSNull()])
    }
    public func keysResult(_ token:UInt64, keys:[SSHAgentKey], error:String?) -> [Effect] {
        let encoded = (try? JSONEncoder().encode(keys)).flatMap { try? JSONSerialization.jsonObject(with:$0) }
        return dispatch(["type":"keys_result","token":token,"keys":encoded ?? [],"error":error as Any? ?? NSNull()])
    }
    public func openSshLoginAt(_ index: Int?) -> [Effect] {
        dispatch(["type":"open_ssh_login_at", "index":index as Any? ?? NSNull()])
    }
    public func openSshLogin(_ profile: WorkspaceSSHTargetRouteProfileV1?) -> [Effect] {
        guard let profile else { return action("open_ssh_login") }
        return send("open_ssh_login", value: profile, key: "route_profile")
    }
    public func sshPrepared(_ token: UInt64, setup: ToolSetupLaunchV1?, error: String?) -> [Effect] {
        var input: [String:Any] = ["type":"ssh_login_prepared", "token":token]
        if let setup, let bytes = try? JSONEncoder().encode(setup) {
            input["setup"] = try? JSONSerialization.jsonObject(with: bytes)
        }
        input["error"] = error
        return dispatch(input)
    }
    public func retrySetup(_ token: UInt64) -> [Effect] {
        dispatch(["type":"retry_setup","token":token])
    }
    public func setupStarted(_ token: UInt64, error: String?) -> [Effect] {
        dispatch(["type":"setup_started", "token":token, "error":error as Any? ?? NSNull()])
    }
    public func setupExited(_ token: UInt64, code: UInt32?) -> [Effect] {
        dispatch(["type":"setup_exited", "token":token, "exit_code":code as Any? ?? NSNull()])
    }
    public func discoveredHostKey(_ token: UInt64, _ observation: PolarTmuxJSONValue) -> [Effect] {
        guard let value = try? JSONSerialization.jsonObject(with: JSONEncoder().encode(observation)) else {
            return sshResult(token, error: "Invalid SSH server identity.")
        }
        return dispatch(["type":"ssh_host_key_discovered", "token":token, "observation":value])
    }
    public func decideHostKey(_ token: UInt64, accept: Bool) -> [Effect] {
        dispatch(["type":"decide_ssh_host_key", "token":token, "accept":accept])
    }

    public func sshResult(_ token: UInt64, error: String?, address: String? = nil, code: String? = nil,
                          fingerprint: String? = nil, host: PolarTmuxJSONValue? = nil,
                          previous: PolarTmuxJSONValue? = nil, change: PolarTmuxJSONValue? = nil,
                          applyState: String? = nil) -> [Effect] {
        func object(_ value: PolarTmuxJSONValue) -> Any {
            (try? JSONSerialization.jsonObject(with: JSONEncoder().encode(value))) ?? NSNull()
        }
        return dispatch([
            "type": "ssh_result", "token": token, "error": error as Any? ?? NSNull(),
            "connected_address": address as Any? ?? NSNull(), "code": code as Any? ?? NSNull(),
            "used_key_fingerprint": fingerprint as Any? ?? NSNull(), "host_identity": host.map(object) ?? NSNull(),
            "previous_host_identity": previous.map(object) ?? NSNull(), "key_change": change.map(object) ?? NSNull(),
            "apply_state": applyState as Any? ?? NSNull(),
        ])
    }
    public func complete(_ token: UInt64, error: String?) -> [Effect] {
        dispatch(["type":"complete", "token":token, "error":error as Any? ?? NSNull()])
    }
    public func action(_ type: String) -> [Effect] { dispatch(["type":type]) }
    private func send<T: Encodable>(_ type: String, value: T, key: String) -> [Effect] {
        guard let bytes = try? JSONEncoder().encode(value), let object = try? JSONSerialization.jsonObject(with: bytes) else { return [] }
        return dispatch(["type":type, key:object])
    }
    private func dispatch(_ object: [String:Any]) -> [Effect] {
        guard let handle = owner.pointer, let bytes = try? JSONSerialization.data(withJSONObject: object) else { return [] }
        return bytes.withUnsafeBytes { buffer in
            guard let result = polar_station_connections_dispatch(handle, buffer.bindMemory(to: UInt8.self).baseAddress, bytes.count) else { return [] }
            defer { polar_station_desktop_string_free(result) }
            guard let output = try? JSONDecoder().decode(Output.self, from: Data(String(cString: result).utf8)) else { return [] }
            state = output.view
            return output.effects
        }
    }
}
