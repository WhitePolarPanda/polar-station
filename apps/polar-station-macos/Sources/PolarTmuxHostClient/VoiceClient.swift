import Foundation
import Combine
import CPolarStationDesktopClient

/// Local Host transport only; recording and inference live in the Rust service.
public final class VoiceClient: @unchecked Sendable {
    private let handle: OpaquePointer?
    public init() { handle = polar_station_dictate_speech_new() }
    deinit { polar_station_dictate_speech_free(handle) }
    public func request(_ data: Data) async -> Data {
        await Task.detached { [self] in
            data.withUnsafeBytes { bytes in
                guard let reply = polar_station_dictate_service_request(handle,
                    bytes.bindMemory(to: UInt8.self).baseAddress, data.count) else {
                    return Data(#"{"ok":false,"error":"Voice client is unavailable"}"#.utf8)
                }
                defer { polar_station_desktop_string_free(reply) }
                return Data(bytes: reply, count: strlen(reply))
            }
        }.value
    }
}

// Both settings surfaces observe the same Host account snapshot.
@MainActor public final class VoiceAccountObservation: ObservableObject {
    public static let shared = VoiceAccountObservation()
    @Published public private(set) var snapshot: [String: Any] = [:]
    @Published public private(set) var checking = false
    @Published public private(set) var failure: String?
    private var revision = 0
    private let client = VoiceClient()

    public func read(recheck: Bool = false) async {
        guard !checking else { return }
        revision += 1
        let requestRevision = revision
        if recheck { checking = true }
        defer { if recheck { checking = false } }
        let request = recheck ? #"{"op":"voice_refresh"}"# : #"{"op":"voice_status"}"#
        let data = await client.request(Data(request.utf8))
        guard revision == requestRevision else { return }
        let reply = try? JSONSerialization.jsonObject(with: data) as? [String: Any]
        if reply?["ok"] as? Bool == true, let payload = reply?["payload"] as? [String: Any] {
            snapshot = payload
            if recheck { failure = nil }
        } else {
            failure = reply?["error"] as? String ?? "Could not read the account status."
        }
    }
}
