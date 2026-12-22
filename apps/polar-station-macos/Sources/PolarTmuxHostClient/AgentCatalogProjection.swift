import Foundation
import CPolarStationDesktopClient

public struct AgentCatalogRow: Decodable {
    public let root: Int
    public let parent: Int?
    public let key: String
    public let group: String
    public let matches: Bool
    public let rank: Int?
}

public struct SessionListEntry: Encodable {
    let title: String
    let identity: String
    let summary: String?
    let kind: String
    let host: String
    let project: String?
    let activity: Int64?
    let pane_order: Int?

    public init(title: String, identity: String, summary: String? = nil, kind: String, host: String,
                project: String? = nil, activity: Int64? = nil, paneOrder: Int? = nil) {
        self.title = title
        self.identity = identity
        self.summary = summary
        self.kind = kind
        self.host = host
        self.project = project
        self.activity = activity
        self.pane_order = paneOrder
    }
}

public func projectSessionList(rows: [SessionListEntry], query: String, kind: String,
                               host: String, project: String, sort: String) -> [Int] {
    struct Input: Encodable {
        let rows: [SessionListEntry]
        let query, kind, host, project, sort: String
    }
    let input = Input(rows: rows, query: query, kind: kind, host: host, project: project, sort: sort)
    guard let data = try? JSONEncoder().encode(input) else { return [] }
    return data.withUnsafeBytes { bytes in
        guard let result = polar_station_session_list_project(bytes.bindMemory(to: UInt8.self).baseAddress, bytes.count) else { return [] }
        defer { polar_station_desktop_string_free(result) }
        return (try? JSONDecoder().decode([Int].self, from: Data(String(cString: result).utf8))) ?? []
    }
}
public func projectAgentCatalog(agents: [AgentSessionCatalogRowV1], groups: [SessionTargetGroupV1], ranks: [Int?], query: String, filter: String) -> [AgentCatalogRow] {
    struct Input: Encodable {
        let agents: [AgentSessionCatalogRowV1]; let groups: [SessionTargetGroupV1]
        let ranks: [Int?]; let query: String; let filter: String
    }
    guard let data = try? JSONEncoder().encode(Input(agents: agents, groups: groups, ranks: ranks, query: query, filter: filter)) else { return [] }
    return data.withUnsafeBytes { bytes in
        guard let result = polar_station_agent_catalog_project(bytes.bindMemory(to: UInt8.self).baseAddress, bytes.count) else { return [] }
        defer { polar_station_desktop_string_free(result) }
        return (try? JSONDecoder().decode([AgentCatalogRow].self, from: Data(String(cString: result).utf8))) ?? []
    }
}
