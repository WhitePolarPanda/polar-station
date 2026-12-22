import Foundation
import Combine
import CPolarStationDesktopClient

/// Native task delivery only; the shared Rust engine owns tool facts and workflow.
@MainActor public final class DiagnosticsInteraction: ObservableObject {
    public struct Action: Codable, Equatable {
        public let type: String
        public let target_id: String?
        public let destination: String?
        public let connection_id: String?
        public let endpoint_id: String?
        public let section: String?
        public let tmux: Bool?
        public let codex: Bool?
        public let codex_service: Bool?
        public let claude: Bool?
        public let claude_login: Bool?
        public let operation_id: String?
        public let setup_id:String?
    }
    public struct Row: Decodable, Identifiable, Equatable {
        public let id: String
        public let title: String
        public let state: String
        public let detail: String
        public let explanation: String?
        public let action: Action?
        public let action_label: String?
    }
    public struct Host: Decodable, Identifiable, Equatable {
        public let id: String
        public let name: String
        public let rows: [Row]
    }
    public struct DictateCard: Decodable, Equatable {
        public let verified: Bool
        public let status: String
        public let saved_trial_id: String?
        public let hidden_rows: [String]
        public let primary_row: String?
    }
    public struct Projection: Decodable, Equatable {
        public let dictate_card: DictateCard?
        public let local_title: String
        public let remote_title: String
        public let refresh_label: String
        public let empty_remote_label: String
        public let local: [Row]
        public let remote_setup: [Row]
        public let remote: [Host]
        public let remote_settings_hidden_rows: Set<String>?
        public let capability_sections: [String: String]?
    }
    /// Project local permissions for Voice → Shortcut without opening a diagnostics session.
    public static func globalDictationRow(permissions: [String: String]) -> Row? {
        let facts: [String: Any] = ["host": "unknown", "voice": permissions]
        guard let bytes = try? JSONSerialization.data(withJSONObject: facts) else { return nil }
        return bytes.withUnsafeBytes { data in
            guard let value = polar_station_diagnostics_project(
                data.bindMemory(to: UInt8.self).baseAddress, data.count
            ) else { return nil }
            defer { polar_station_desktop_string_free(value) }
            let view = try? JSONDecoder().decode(Projection.self, from: Data(String(cString: value).utf8))
            return view?.local.first { $0.id == "voice_external_input" }
        }
    }

    private struct Effect: Decodable {
        let type: String
        let token: UInt64?
        let request: SessionEditorInteraction.Request?
        let action: Action?
        let replace_setup_id: String?
        let status: ToolSetupStatus?
        let setup:ToolSetupLaunchV1?
        let setup_id:String?
    }
    private struct Output: Decodable {
        let projection: Projection
        let busy: Bool
        let message: String?
        let effects: [Effect]
    }
    private final class Handle: @unchecked Sendable {
        let pointer = polar_station_diagnostics_new()
        deinit { polar_station_diagnostics_free(pointer) }
    }
    private let owner = Handle()
    @Published public private(set) var projection: Projection?
    @Published public private(set) var busy = false
    @Published public private(set) var message: String?
    public var toolSetup:ToolSetupNativePorts?
    public var read: SessionEditorReader?
    public init() {}
    public func facts(generation: UInt64, value: [String: Any]) {
        dispatch(["type":"facts", "generation":generation, "facts":value])
    }
    public func showOperationError(_ error: String?) { message = error }
    public func refresh() { dispatch(["type":"refresh"]) }
    public func dictateTrialSucceeded() { dispatch(["type":"dictate_trial_succeeded"]) }
    public func dictateTrialProgress(_ phase: String, error: String? = nil, retryID: String? = nil) {
        dispatch(["type":"dictate_trial_progress", "phase":phase, "retry_id":retryID as Any? ?? NSNull(), "error":error as Any? ?? NSNull()])
    }
    public func returned() { dispatch(["type":"returned"]) }
    public func perform(_ action: Action, present: @escaping @MainActor (Action) -> Void) {
        guard let value = try? JSONSerialization.jsonObject(with: JSONEncoder().encode(action)) else { return }
        dispatch(["type":"action", "action":value], present: present)
    }
    private func dispatch(_ input: [String: Any], present: (@MainActor (Action) -> Void)? = nil) {
        guard let bytes = try? JSONSerialization.data(withJSONObject: input) else { return }
        let output: Output? = bytes.withUnsafeBytes { buffer in
            guard let result = polar_station_diagnostics_dispatch(owner.pointer, buffer.bindMemory(to: UInt8.self).baseAddress, bytes.count) else { return nil }
            defer { polar_station_desktop_string_free(result) }
            do {return try JSONDecoder().decode(Output.self, from: Data(String(cString:result).utf8))}
            catch {
                if ProcessInfo.processInfo.environment["POLAR_STATION_TRACE_DIR"] != nil {NSLog("Station diagnostics decode failure: %@",String(describing:error))}
                return nil
            }
        }
        guard let output else { return }
        if ProcessInfo.processInfo.environment["POLAR_STATION_TRACE_DIR"] != nil {
            NSLog("Station diagnostics input=%@ token=%@ effects=%@",input["type"] as? String ?? "",String(describing:input["token"]),output.effects.map(\.type).joined(separator:","))
        }
        projection = output.projection; busy = output.busy; message = output.message
        for effect in output.effects {
            if effect.type == "launch_setup",let setup=effect.setup,let token=effect.token {
                guard let toolSetup else {
                    dispatch(["type":"setup_started","token":token,"error":"The native setup Pane is unavailable."]);continue
                }
                toolSetup.launch(setup,effect.replace_setup_id,{[weak self] error in
                    self?.dispatch(["type":"setup_started","token":token,"error":error as Any? ?? NSNull()])
                },{[weak self] code in
                    self?.dispatch(["type":"setup_exited","token":token,"exit_code":code as Any? ?? NSNull()])
                })
            }
            if let status=effect.status, let token=effect.token {
                toolSetup?.result(status) { [weak self] in self?.dispatch(["type":"retry_setup","token":token]) }
            }
            if effect.type == "focus_setup",let id=effect.setup_id {toolSetup?.focus(id)}
            if effect.type == "present", let action = effect.action { present?(action) }
            if effect.type == "read", let token = effect.token, let wire = effect.request?.wire {
                let reader = read
                Task { [weak self] in
                    do {
                        guard let reader else { throw PolarTmuxLocalIPCError.connectionClosed }
                        let result = try await reader(wire)
                        self?.dispatch(["type":"complete", "token":token, "result":result.wireObject])
                    } catch { self?.dispatch(["type":"complete", "token":token, "error":error.localizedDescription]) }
                }
            }
        }
    }
}
