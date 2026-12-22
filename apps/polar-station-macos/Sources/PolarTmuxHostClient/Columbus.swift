import Foundation

public struct ColumbusHit: Decodable, Equatable, Sendable, Identifiable {
    public struct Source: Codable, Equatable, Hashable, Sendable {
        public let owner, endpoint, thread: String
    }
    public struct Evidence: Decodable, Equatable, Sendable {
        public let before, matched, after: String
        public let question: String?
    }
    public let paraphrase, repo_name: String?
    public let evidence: Evidence?
    public let source: Source
    public let title, host, excerpt: String
    public let repo, project, path, input_id: String?
    public let reason: String?
    public let topic: [String]?
    public let confirmed_paths: [String]?
    public let relevance: String?
    public let latest_input_ms: Int64?
    public let keywords: [String]?
    public var id: Source { source }
    public var historyRow: AgentSessionCatalogRowV1 {
        .init(live_terminals: nil, terminals: nil, terminal_aliases: nil, metadata: nil, execution_target_id: host,
              owner_host_id: source.owner, endpoint_id: source.endpoint,
              thread_id: source.thread, display_name: title, status: "history", loaded: false)
    }
}

public struct ColumbusRevision: Codable, Equatable, Hashable, Sendable {
    public let id: String, size_bytes: UInt64
}
public enum ColumbusTreeSource: Equatable, Hashable, Sendable {
    case result(String)
    case active(String)
    case sealed(ColumbusRevision)
}
public struct ColumbusSavedResult: Decodable, Equatable, Identifiable, Sendable {
    public let id, title: String
    public let saved_ms: UInt64
    public let count: Int
}

public struct ColumbusActiveTree: Codable, Equatable, Sendable, Identifiable {
    public let tree, title: String
    public let sequence: UInt64
    public var id: String { tree }
}
public struct ColumbusTreeEntry: Decodable, Equatable, Sendable, Identifiable {
    public let tree, title: String
    public let revision: ColumbusRevision
    public let height: Int
    public var id: String { revision.id }
}
public struct ColumbusTreeDraft: Codable, Equatable, Sendable {
    public struct Topic: Codable, Equatable, Sendable, Identifiable {
        public let id: UUID
        public var parent: UUID?
        public var title, explanation: String
        public init(parent: UUID?) { self.id = UUID(); self.parent = parent; title = "New topic"; explanation = "" }
    }
    public struct Member: Codable, Equatable, Sendable, Identifiable {
        public let source: ColumbusHit.Source, title: String
        public var topic: UUID?
        public var additional_topics: [UUID]?
        public var keywords: [String]?
        public func contains(_ id: UUID) -> Bool { topic == id || additional_topics?.contains(id) == true }
        public mutating func assign(_ id: UUID, enabled: Bool) {
            var ids = [topic].compactMap { $0 } + (additional_topics ?? [])
            if enabled {
                if !ids.contains(id) { ids.append(id) }
            } else { ids.removeAll { $0 == id } }
            topic = ids.first
            additional_topics = Array(ids.dropFirst())
        }
        public var id: ColumbusHit.Source { source }
    }
    public let id: UUID
    public var result_name: String?
    public var title, perspective: String
    public var topics: [Topic], members: [Member]
    public var sequence: UInt64?
    public var targets: [ColumbusActiveTree]?
}
public struct ColumbusHistoryScope: Codable, Sendable, Hashable {
    public let host, endpoint, harness: String
}

public struct ColumbusRequest: Encodable, Sendable, Equatable {
    let protocol_version = 1, api = "columbus_v1"
    public let request_id: String
    public struct Cursor: Codable, Equatable, Sendable {
        let revision: String, provider_cursor: String?, item_index: Int, bytes_read: Int, anchor_item: String?
    }
    struct SavedCursor: Encodable, Equatable, Sendable {
        let saved_ms: UInt64
        let id: String
    }
    struct Search: Encodable, Sendable, Equatable {
        let kind: String
        let query: String?, offset: Int?, limit: Int?, digest: String?
        let sources: [ColumbusHit.Source]?
        var cursor: SavedCursor?
        var id: String?
        var result_page: Bool?
        var view_id: String?
        var search_id: String?
        var filter: Int?
        var source: ColumbusHit.Source?
        var input_id: String?
        var tree: String?
        var target: String?
        var request: String?
        var sequence: UInt64?
        var draft: ColumbusTreeDraft?
        var base: ColumbusRevision?
        var revision: ColumbusRevision?
        var ticket: UUID?
        var selections: [ColumbusHistoryScope]?
        var mode: String?
        var step: UInt64?
        var before: Cursor?
    }
    let command: Search
    public init(query: String, offset: Int, kind: String = "search", sources: [ColumbusHit.Source]? = nil, target: String? = nil) {
        request_id = UUID().uuidString
        command = .init(kind: kind, query: query, offset: kind == "search" ? offset : nil, limit: kind == "search" ? 30 : nil, digest: nil, sources: sources, target: target)
    }
    public init(history: String, ticket: UUID? = nil, selections: [ColumbusHistoryScope]? = nil, mode: String? = nil, step: UInt64? = nil) {
        request_id = UUID().uuidString
        command = .init(kind: history, query: nil, offset: nil, limit: nil, digest: nil, sources: nil,
                        ticket: ticket, selections: selections, mode: mode, step: step)
    }
    public init(continuing id: String, reviewed: Int) {
        request_id = UUID().uuidString
        command = .init(kind: "continue_review", query: nil, offset: reviewed, limit: nil, digest: nil, sources: nil, search_id: id)
    }
    public init(explorerView id: String, resultPage: Bool = false) {
        request_id = UUID().uuidString
        command = .init(kind: resultPage ? "review_result_page" : "review_explorer", query: nil, offset: nil, limit: nil, digest: nil, sources: nil, view_id: id)
    }
    public init(view: String, filter: Int) {
        request_id = UUID().uuidString
        command = .init(kind: "narrow", query: nil, offset: nil, limit: nil, digest: nil, sources: nil, view_id: view, filter: filter)
    }
    public init(view: String, condition: String) {
        request_id = UUID().uuidString
        command = .init(kind: "refine", query: condition, offset: nil, limit: nil, digest: nil, sources: nil, view_id: view)
    }
    public init(draftFor view: String, sources: [ColumbusHit.Source], target: String? = nil) {
        request_id = UUID().uuidString
        command = .init(kind: "tree_draft", query: nil, offset: nil, limit: nil, digest: nil, sources: sources, view_id: view, target: target)
    }
    public init(save draft: ColumbusTreeDraft, view: String, base: ColumbusRevision?, requestID: String) {
        request_id = requestID
        command = .init(kind: "confirm_filing", query: nil, offset: nil, limit: nil, digest: nil, sources: nil,
                        view_id: view, request: requestID, sequence: draft.sequence ?? 0, draft: draft)
    }
    public init(savedTree tree: String? = nil, offset: Int = 0) {
        request_id = UUID().uuidString
        command = .init(kind: tree == nil ? "saved_trees" : "tree_versions", query: nil, offset: tree == nil ? nil : offset,
                        limit: nil, digest: nil, sources: nil, tree: tree)
    }
    public init(importTree revision: ColumbusRevision) {
        request_id = UUID().uuidString
        command = .init(kind: "import_saved_classification", query: nil, offset: nil, limit: nil, digest: nil, sources: nil, revision: revision)
    }
    public init(savedResultsAfter last: ColumbusSavedResult?) {
        request_id = UUID().uuidString
        command = .init(kind: "saved_results", query: nil, offset: nil, limit: nil, digest: nil, sources: nil,
                        cursor: last.map { SavedCursor(saved_ms: $0.saved_ms, id: $0.id) })
    }
    public init(openTree source: ColumbusTreeSource, resultPage: Bool = false) {
        switch source {
        case .result(let id): self.init(savedResult: id, resultPage: resultPage)
        case .sealed(let revision): self.init(savedExplorer: revision)
        case .active(let tree): self.init(activeTree: tree)
        }
    }
    private init(savedResult id: String, resultPage: Bool) {
        request_id = UUID().uuidString
        command = .init(kind: "open_saved_result", query: nil, offset: nil, limit: nil, digest: nil,
                        sources: nil, id: id, result_page: resultPage)
    }
    private init(activeTree tree: String) {
        request_id = UUID().uuidString
        command = .init(kind: "active_explorer", query: nil, offset: nil, limit: nil, digest: nil, sources: nil, tree: tree)
    }
    public init(savedExplorer revision: ColumbusRevision, edit: Bool = false) {
        request_id = UUID().uuidString
        command = .init(kind: edit ? "edit_saved" : "saved_explorer", query: nil, offset: nil, limit: nil, digest: nil, sources: nil, revision: revision)
    }
    public init(open sources: [ColumbusHit.Source]) {
        request_id = UUID().uuidString
        command = .init(kind: "open", query: nil, offset: nil, limit: nil, digest: nil, sources: sources)
    }
    public init(preview hit: ColumbusHit, before: Cursor?) {
        request_id = UUID().uuidString
        command = .init(kind: "preview", query: nil, offset: nil, limit: nil, digest: nil, sources: nil,
                        source: hit.source, input_id: hit.input_id, before: before)
    }
    public init(digest: String, offset: Int) {
        request_id = UUID().uuidString
        command = .init(kind: "explorer_chunk", query: nil, offset: offset, limit: nil, digest: digest, sources: nil)
    }
}

public struct ColumbusResponse: Decodable, Sendable, Equatable {
    public struct Result: Decodable, Sendable, Equatable {
        public struct Opened: Decodable, Sendable, Equatable {
            public let source: ColumbusHit.Source
            public let terminal: SessionRowProjectionV1.Identity?
            public let error: String?
        }
        public struct Filter: Decodable, Equatable, Sendable {
            public let field: String, path: [String], count: Int
            public let label: String?
        }
        public struct Group: Decodable, Equatable, Sendable {
            public let label: String
            public let members: [Int]
        }
        public struct Groups: Decodable, Equatable, Sendable {
            public let topic, host, repo: [Group]
        }
        public struct Display: Decodable, Equatable, Sendable {
            public let groups: Groups
            public let conditions, suggestions: [String]
            public let parent_count: Int?
            public let result_page_version: Int?
            public let can_continue: Bool
        }
        public let results: [ColumbusSavedResult]?
        public let active: [ColumbusActiveTree]?
        public let entries: [ColumbusTreeEntry]?, entry: ColumbusTreeEntry?, more: Bool?
        public let base: ColumbusRevision?, question: String?
        public let draft: ColumbusTreeDraft?
        public let display: Display?
        public let filters: [Filter]?
        public let search_id, view_id: String?
        public let batch, reviewed: Int?
        public let narrowed: Bool?
        public let sessions: [Opened]?
        public let before: ColumbusRequest.Cursor?
        public let kind: String
        public let ticket: UUID?
        public let scopes, gaps: [ColumbusHistoryScope]?
        public let step: UInt64?
        public let done: Bool?
        public let scanned, skipped: Int?
        public let size: Int?
        public let answer, digest, content: String?
        public let offset, next: Int?
        public let total: Int?, hits: [ColumbusHit]?, code: String?
    }
    public let request_id: String
    public let result: Result
}
