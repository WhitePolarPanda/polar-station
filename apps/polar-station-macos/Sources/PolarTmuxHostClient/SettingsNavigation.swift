import Foundation
import CPolarStationDesktopClient

/// Native adapter for the shared Rust directory and destination policy.
@MainActor public final class SettingsNavigation: ObservableObject {
    public struct Route: Codable, Equatable {
        public var page: String
        public var remote: Bool?
        public var section: String?
        public var target: String?
        public var object: String?
        public var resource: String?
        public init(page: String, remote: Bool? = nil, section: String? = nil, target: String? = nil, object: String? = nil, resource: String? = nil) {
            self.page = page; self.remote = remote; self.section = section
            self.target = target; self.object = object; self.resource = resource
        }
    }
    public struct SSHSummary: Decodable {
        public let status: String
        public let details: String?
        public let action: String?
    }
    public struct Entry: Decodable, Identifiable {
        public let ssh: SSHSummary?
        public let title: String
        public let group: String?
        public let subtitle: String
        public let symbol: String
        public let route: Route
        public var id: String { "\(route.page):\(route.target ?? ""):\(route.object ?? ""):\(route.section ?? ""):\(route.remote.map(String.init) ?? "")" }
    }
    public struct ViewState: Decodable {
        public let service_adapters: [String]?
        public let is_directory: Bool
        public let is_local_diagnostics: Bool
        public let empty_message: String?
        public let visible: Bool
        public let route: Route
        public let title: String
        public let can_back: Bool
        public let back_label:String
        public let scopes: [Entry]
        public let entries: [Entry]
    }
    private final class Handle {
        let pointer = polar_station_settings_navigation_new()
        deinit { polar_station_settings_navigation_free(pointer) }
    }
    private let owner = Handle()
    @Published public private(set) var state: ViewState?
    public var onPresent: (@MainActor () -> Void)?
    public var requestEditorClose: (@MainActor () -> Void)?
    public init() { dispatch(["type":"show_layout"]) }
    public static func voiceValues(_ facts: [String:Any]) -> [String:String] {
        guard let bytes = try? JSONSerialization.data(withJSONObject: facts) else { return [:] }
        return bytes.withUnsafeBytes { data in
            guard let result = polar_station_voice_menu_values(data.bindMemory(to: UInt8.self).baseAddress, data.count) else { return [:] }
            defer { polar_station_desktop_string_free(result) }
            return (try? JSONDecoder().decode([String:String].self, from: Data(String(cString: result).utf8))) ?? [:]
        }
    }
    public struct AgentCatalog: Encodable, Equatable {
        let type = "agent_catalog"
        let named_hosts: [NamedHostV1]?
        let machines: [MachineConnectionV1]
        let machine_statuses: [MachineConnectionStatusV1]
        let polar_instances: [PolarConnectionV1]
        let codex_endpoints: [CodexEndpointSettingsV1]
        let codex_endpoint_states: [String:String]
        let host_transfer_supported: Bool
        public init(_ projection: ControlCenterProjectionV1) {
            named_hosts = projection.connections.namedHosts
            machines = projection.connections.machines
            machine_statuses = projection.connections.machineStatuses ?? []
            polar_instances = projection.connections.polarInstances
            host_transfer_supported = projection.connections.hostTransferSupported == true
            codex_endpoints = projection.codexEndpoints
            codex_endpoint_states = projection.codexEndpointStates
        }
    }
    public func observe(_ catalog: AgentCatalog) {
        guard let bytes = try? JSONEncoder().encode(catalog) else { return }
        apply(bytes)
    }
    public func open(_ route: Route) {
        guard let object = try? JSONSerialization.jsonObject(with: JSONEncoder().encode(route)) else { return }
        dispatch(["type":"open", "route":object])
        onPresent?()
    }
    public func navigate(_ route:Route) {
        guard let object = try? JSONSerialization.jsonObject(with:JSONEncoder().encode(route)) else { return }
        dispatch(["type":"navigate","route":object])
    }
    public func back() {
        if let requestEditorClose { requestEditorClose() }
        else { completeBack() }
    }
    public func completeBack() { dispatch(["type":"back"]) }
    public func profileSaved(_ adapter: String) {
        dispatch(["type":"profile_saved", "adapter":adapter])
    }
    public func show() { dispatch(["type":"show"]); onPresent?() }
    public func showLayout() { dispatch(["type":"show_layout"]) }
    private func dispatch(_ input: [String:Any]) {
        guard let bytes = try? JSONSerialization.data(withJSONObject:input) else { return }
        apply(bytes)
    }
    private func apply(_ bytes:Data) {
        bytes.withUnsafeBytes { buffer in
            guard let pointer = polar_station_settings_navigation_dispatch(owner.pointer, buffer.bindMemory(to:UInt8.self).baseAddress, buffer.count) else { return }
            defer { polar_station_desktop_string_free(pointer) }
            if let next = try? JSONDecoder().decode(ViewState.self, from:Data(String(cString:pointer).utf8)) { state = next }
        }
    }
}
