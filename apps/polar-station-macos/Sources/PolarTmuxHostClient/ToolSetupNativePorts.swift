import Foundation
import CPolarStationDesktopClient

public struct ToolSetupStatus: Decodable, Sendable {
    public let setup_id: String
    public let close: Bool
    public let detail: String
    public let action: String?
}

/// Physical PTY ports only. Shared Rust interactions own attempt tokens and results.
@MainActor public struct ToolSetupNativePorts {
    public typealias Launch = @MainActor (ToolSetupLaunchV1, String?, @escaping @MainActor (String?) -> Void, @escaping @MainActor (UInt32?) -> Void) -> Void
    public typealias Result = @MainActor (ToolSetupStatus, @escaping @MainActor () -> Void) -> Void
    public let result: Result
    public let launch: Launch
    public let focus: @MainActor (String) -> Void
    public typealias OpenDiagnostics = @MainActor (String, String, UUID, @escaping @MainActor () -> Void) -> Void
    public let openDiagnostics: OpenDiagnostics?
    public init(launch:@escaping Launch,result:@escaping Result,focus:@escaping @MainActor (String)->Void, openDiagnostics: OpenDiagnostics? = nil) {
        self.launch=launch;self.result=result;self.focus=focus
        self.openDiagnostics = openDiagnostics
    }
}
public struct ToolSetupCopy:Decodable {
    public let checking, close: String
    public let restored_title:String
    public let restored_detail:String
    public let close_title:String
    public let close_detail:String
    public let keep:String
    public let stop:String
    public static func load()->ToolSetupCopy? {
        guard let raw=polar_station_tool_setup_copy() else {return nil}
        defer {polar_station_desktop_string_free(raw)}
        return try? JSONDecoder().decode(Self.self,from:Data(String(cString:raw).utf8))
    }
}
