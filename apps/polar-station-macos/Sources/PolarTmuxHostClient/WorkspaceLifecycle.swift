import Foundation
import CPolarStationDesktopClient

public struct WorkspaceLifecycleDecision: Decodable {
    public let effect: String
    public let selected: String
    public let error: String?
    public let can_archive: Bool
}

/// Stateless local UI adapter. The caller retains the only native catalog.
public func decideWorkspaceLifecycle(action: String, ids: [String], archived: [String],
    open: [String], selected: String, bound: String?, target: String? = nil, tabCount: Int = 0, tabIndex: Int? = nil
) throws -> WorkspaceLifecycleDecision {
    struct Input: Encodable {
        let action: String; let ids: [String]; let archived: [String]; let open: [String]
        let selected: String; let bound: String?; let target: String?
        let tab_count: Int; let tab_index: Int?
    }
    let data = try JSONEncoder().encode(Input(action: action, ids: ids, archived: archived,
        open: open, selected: selected, bound: bound, target: target, tab_count: tabCount, tab_index: tabIndex))
    return try data.withUnsafeBytes { bytes in
        guard let result = polar_station_workspace_lifecycle(bytes.bindMemory(to: UInt8.self).baseAddress, bytes.count) else {
            throw NSError(domain: "WorkspaceLifecycle", code: 1, userInfo: [NSLocalizedDescriptionKey: "Workspace action failed."])
        }
        defer { polar_station_desktop_string_free(result) }
        let value = try JSONDecoder().decode(WorkspaceLifecycleDecision.self, from: Data(String(cString: result).utf8))
        if let error = value.error { throw NSError(domain: "WorkspaceLifecycle", code: 1, userInfo: [NSLocalizedDescriptionKey: error]) }
        return value
    }
}

public struct PanePlacementMember: Encodable {
    public let id: String
    public let session: SessionRowProjectionV1.Identity?

    public init(id: String, session: SessionRowProjectionV1.Identity?) {
        self.id = id
        self.session = session
    }
}

public struct NativeTabGroupDecision: Decodable {
    public let selected: Int
    public let expanded: Bool
    public let folded: Bool?
    public let insertIndex: Int?

    enum CodingKeys: String, CodingKey {
        case selected, expanded, folded
        case insertIndex = "insert_index"
    }
}

public func decideNativeTabGroup(operation: NativeTabGroupOperation, index: Int?,
                                 folded: [Bool], selected: Int, expanded: Bool,
                                 placement: (neighbor: Int, after: Bool)? = nil) throws -> NativeTabGroupDecision {
    struct Placement: Encodable {
        let neighbor: Int
        let after: Bool
    }
    struct Input: Encodable {
        let action = "tab_group"
        let operation: String
        let index: Int?
        let placement: Placement?
        let folded: [Bool]
        let selected: Int
        let expanded: Bool
    }
    let data = try JSONEncoder().encode(Input(operation: operation.rawValue, index: index,
                                              placement: placement.map { Placement(neighbor: $0.neighbor, after: $0.after) },
                                              folded: folded, selected: selected, expanded: expanded))
    return try data.withUnsafeBytes { bytes in
        guard let result = polar_station_workspace_transfer(bytes.bindMemory(to: UInt8.self).baseAddress, bytes.count) else {
            throw NSError(domain: "WorkspaceTabGroup", code: 1)
        }
        defer { polar_station_desktop_string_free(result) }
        return try JSONDecoder().decode(NativeTabGroupDecision.self, from: Data(String(cString: result).utf8))
    }
}

public struct PanePlacementDecision: Decodable {
    public let additions: [SessionRowProjectionV1.Identity]
    public let existing: [String]
    public let full: Bool
}

public func nativeTabNumbers(folded: [Bool], expanded: Bool, selected: Int? = nil) -> [Int?] {
    struct Input: Encodable {
        let action = "tab_numbers"
        let selected: Int?
        let folded: [Bool]
        let expanded: Bool
    }
    guard let data = try? JSONEncoder().encode(Input(selected: selected, folded: folded, expanded: expanded)) else { return [] }
    return data.withUnsafeBytes { bytes in
        guard let result = polar_station_workspace_transfer(bytes.bindMemory(to: UInt8.self).baseAddress, bytes.count) else { return [] }
        defer { polar_station_desktop_string_free(result) }
        return (try? JSONDecoder().decode([Int?].self, from: Data(String(cString: result).utf8))) ?? []
    }
}

public func planPanePlacement(panes: [PanePlacementMember],
                              sessions: [SessionRowProjectionV1.Identity],
                              reserved: Int = 0, unbound: Int = 0) throws -> PanePlacementDecision {
    struct Input: Encodable {
        let panes: [PanePlacementMember]
        let sessions: [SessionRowProjectionV1.Identity]
        let reserved: Int
        let unbound: Int
    }
    let data = try JSONEncoder().encode(Input(panes: panes, sessions: sessions, reserved: reserved, unbound: unbound))
    return try data.withUnsafeBytes { bytes in
        guard let result = polar_station_plan_pane_placement(bytes.bindMemory(to: UInt8.self).baseAddress, bytes.count) else {
            throw NSError(domain: "PanePlacement", code: 1)
        }
        defer { polar_station_desktop_string_free(result) }
        return try JSONDecoder().decode(PanePlacementDecision.self, from: Data(String(cString: result).utf8))
    }
}

/// Local-only file access from the executor's serial persistence lane.
/// Rust protects the observed version, atomic replacement and read-back.
public final class StationLayoutFile: @unchecked Sendable {
    private let handle = polar_station_layout_new()
    public init() {}
    deinit { polar_station_layout_free(handle) }

    public func read(at url: URL) throws -> Data? {
        var output: UnsafeMutablePointer<CChar>?
        guard polar_station_layout_read(handle, url.path, &output) else {
            throw CocoaError(.fileReadUnknown)
        }
        guard let output else { return nil }
        defer { polar_station_desktop_string_free(output) }
        return Data(bytes: output, count: strlen(output))
    }

    public func edit(_ data: Data, at url: URL) throws -> Data {
        let result = data.withUnsafeBytes { buffer in
            polar_station_layout_edit(handle, url.path, buffer.bindMemory(to: UInt8.self).baseAddress, buffer.count)
        }
        guard let result else { throw CocoaError(.fileWriteUnknown) }
        defer { polar_station_desktop_string_free(result) }
        return Data(bytes: result, count: strlen(result))
    }


}

public struct NativeListTab: Encodable {
    let id: String
    let title: String
    let folded: Bool

    public init(id: String, title: String, folded: Bool) {
        self.id = id
        self.title = title
        self.folded = folded
    }
}

public struct NativeTabListRow: Decodable, Identifiable, Equatable, Sendable {
    public let id: String
    public let title: String
    public let folded: Bool
    public let number: Int?
    public let selected: Bool
    public let canToggle: Bool
    public let up: Int?
    public let down: Int?

    enum CodingKeys: String, CodingKey {
        case id, title, folded, number, selected, up, down
        case canToggle = "can_toggle"
    }
}

public func nativeTabList(tabs: [NativeListTab], expanded: Bool, selected: String, query: String) -> [NativeTabListRow]? {
    struct Input: Encodable {
        let action = "tab_list"
        let tabs: [NativeListTab]
        let expanded: Bool
        let selected: String
        let query: String
    }
    guard let data = try? JSONEncoder().encode(Input(tabs: tabs, expanded: expanded, selected: selected, query: query)) else { return nil }
    return data.withUnsafeBytes { bytes in
        guard let result = polar_station_workspace_transfer(bytes.bindMemory(to: UInt8.self).baseAddress, bytes.count) else { return nil }
        defer { polar_station_desktop_string_free(result) }
        return try? JSONDecoder().decode([NativeTabListRow].self, from: Data(String(cString: result).utf8))
    }
}
