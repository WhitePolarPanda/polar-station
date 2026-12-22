import CPolarStationDesktopClient
import Combine
import Foundation

@MainActor
public final class StationDesktopPairing: ObservableObject {
    public struct Presentation: Decodable, Sendable {
        public enum Phase: String, Decodable, Sendable { case loading, qr, approval, activating, paired, failed }
        public let phase: Phase
        public let message: String
        public let side: Int?
        public let cells: String?
    }

    @Published public private(set) var presentation = Presentation(
        phase: .loading, message: "Preparing a pairing QR…", side: nil, cells: nil
    )
    private static weak var current: StationDesktopPairing?
    private static var nextToken: UInt64 = 0
    private var token: UInt64 = 0

    public init() {}

    public func open() {}

    public func approve() { polar_station_desktop_pairing_action(token, 1) }
    public func reject() { polar_station_desktop_pairing_action(token, 2) }

    private nonisolated static let receive: @convention(c) (UInt64, UnsafePointer<CChar>?) -> Void = { token, json in
        guard let json else { return }
        let data = Data(String(cString: json).utf8)
        guard let update = try? JSONDecoder().decode(Presentation.self, from: data) else { return }
        Task { @MainActor in
            guard let target = StationDesktopPairing.current, target.token == token else { return }
            target.presentation = update
        }
    }

    public func close() {
        if token != 0 { polar_station_desktop_pairing_action(token, 3) }
        token = 0
        if Self.current === self { Self.current = nil }
        presentation = Presentation(phase: .loading, message: "Preparing a pairing QR…", side: nil, cells: nil)
    }
}
