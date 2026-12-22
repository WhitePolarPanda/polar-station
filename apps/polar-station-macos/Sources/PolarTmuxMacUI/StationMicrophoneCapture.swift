@preconcurrency import AVFoundation
import Foundation

/// One operation spans any number of native device changes. The Rust Host
/// starts once, owns the saved audio and decides what to do with that audio.
@MainActor
public final class StationMicrophoneCapture {
    private enum Phase {
        case starting, recording, recovering(since: TimeInterval), finishing
    }

    @MainActor
    private final class Recording {
        let id: String
        let route: AudioDeviceRoute
        let buffer: StationDictatePCMBuffer
        let limit: @MainActor (String) -> Void
        let failed: @MainActor (String, String) -> Void
        var prepare: (@MainActor () -> Bool)?
        var ready: (@MainActor (String) -> Void)?
        var phase = Phase.starting
        var engine: (any MicrophoneEngine)?
        var timer: Task<Void, Never>?
        var attempt = 0
        var lastError = "voice.input_recovery_failed"

        init(id: String, route: AudioDeviceRoute, buffer: StationDictatePCMBuffer,
             limit: @escaping @MainActor (String) -> Void, failed: @escaping @MainActor (String, String) -> Void) {
            self.id = id
            self.route = route
            self.buffer = buffer
            self.limit = limit
            self.failed = failed
        }
    }

    private var active: Recording?
    private static let recoveryWindow: TimeInterval = 2
    private let makeEngine: @MainActor (AudioDeviceRoute) -> any MicrophoneEngine
    private let authorize: @MainActor (@escaping @Sendable (Bool) -> Void) -> Void

    public convenience init() {
        self.init(makeEngine: { AudioEngineSession(route: $0) }, authorize: { permission in
            switch AVCaptureDevice.authorizationStatus(for: .audio) {
            case .authorized: permission(true)
            case .notDetermined: AVCaptureDevice.requestAccess(for: .audio, completionHandler: permission)
            default: permission(false)
            }
        })
    }

    init(makeEngine: @escaping @MainActor (AudioDeviceRoute) -> any MicrophoneEngine,
         authorize: @escaping @MainActor (@escaping @Sendable (Bool) -> Void) -> Void) {
        self.makeEngine = makeEngine
        self.authorize = authorize
    }

    public func start(operation id: String, maximumMS: Int, deviceUID: String? = nil,
                      prepare: @escaping @MainActor () -> Bool = { true },
                      chunk: @escaping @Sendable (Data) -> Bool,
                      ready: @escaping @MainActor (String) -> Void,
                      limit: @escaping @MainActor (String) -> Void,
                      failed: @escaping @MainActor (String, String) -> Void) {
        cancel()
        guard let format = AVAudioFormat(commonFormat: .pcmFormatInt16, sampleRate: 16_000, channels: 1, interleaved: false)
        else { failed(id, "voice.input_capture_failed"); return }
        let buffer = StationDictatePCMBuffer(format: format, capacity: min(600_000, max(1, maximumMS)) * 32, sink: chunk)
        let recording = Recording(id: id, route: AudioDeviceRoute(deviceUID), buffer: buffer, limit: limit, failed: failed)
        recording.prepare = prepare
        recording.ready = ready
        active = recording
        let permission: @Sendable (Bool) -> Void = { [weak self, weak recording] allowed in
            DispatchQueue.main.async {
                guard let self, let recording, self.active === recording else { return }
                guard allowed else {
                    self.fail(recording, MicrophonePermissionPresentation(status: AVCaptureDevice.authorizationStatus(for: .audio)).explanation)
                    return
                }
                self.open(recording)
            }
        }
        authorize(permission)
    }

    private func open(_ recording: Recording) {
        guard active === recording else { return }
        let session = makeEngine(recording.route)
        recording.engine = session
        recording.attempt += 1
        let attempt = recording.attempt
        let started = ProcessInfo.processInfo.systemUptime
        let tap = makeInputTap(buffer: recording.buffer,
            firstPacket: { [weak self, weak recording] in
                guard let self, let recording, self.active === recording,
                      recording.attempt == attempt, recording.engine != nil else { return }
                recording.timer?.cancel()
                recording.timer = nil
                let now = ProcessInfo.processInfo.systemUptime
                if case .recovering(let since) = recording.phase {
                    NSLog("Dictate %@ input recovered in %.0f ms", recording.id, (now - since) * 1000)
                }
                recording.phase = .recording
                recording.lastError = "voice.input_recovery_failed"
                NSLog("Dictate %@ first packet %.0f ms", recording.id, (now - started) * 1000)
            })
        do {
            try session.start(tap: tap, prepare: {
                guard let prepare = recording.prepare else { return true }
                guard prepare() else { return false }
                recording.prepare = nil
                return true
            }) { [weak self, weak recording] in
                guard let self, let recording, self.active === recording, recording.attempt == attempt,
                      let engine = recording.engine, !engine.current else { return }
                NSLog("Dictate %@ route changed at %.3f", recording.id, ProcessInfo.processInfo.systemUptime)
                self.recover(recording, retry: false)
            }
            recording.lastError = recording.ready == nil ? "voice.input_recovery_failed" : "voice.input_capture_failed"
            let deadline: TimeInterval
            if case .recovering(let since) = recording.phase {
                deadline = since + Self.recoveryWindow
            } else {
                deadline = ProcessInfo.processInfo.systemUptime + Self.recoveryWindow
            }
            recording.timer = schedule(recording, until: deadline) { owner, current in
                owner.fail(current, current.lastError)
            }
            let ready = recording.ready
            recording.ready = nil
            ready?(recording.id)
        } catch {
            let missing = (error as? AudioDeviceRoute.Failure) == .missing
            NSLog("Dictate %@ input attempt %d failed: %@", recording.id, attempt, error.localizedDescription)
            if (error as? AudioDeviceRoute.Failure) == .preparation {
                fail(recording, "Voice capture could not start.")
            } else if missing && recording.prepare != nil {
                fail(recording, "voice.input_device_missing")
            } else {
                recording.lastError = missing ? "voice.input_disconnected" :
                    (recording.ready == nil ? "voice.input_recovery_failed" : "voice.input_capture_failed")
                recover(recording, retry: true)
            }
        }
    }

    private func schedule(_ recording: Recording, until deadline: TimeInterval,
                          action: @escaping @MainActor (StationMicrophoneCapture, Recording) -> Void) -> Task<Void, Never> {
        Task { @MainActor [weak self, weak recording] in
            let remaining = max(0, deadline - ProcessInfo.processInfo.systemUptime)
            do { try await Task.sleep(for: .seconds(remaining)) } catch { return }
            guard !Task.isCancelled, let self, let recording, self.active === recording else { return }
            action(self, recording)
        }
    }

    private func recover(_ recording: Recording, retry: Bool) {
        let since: TimeInterval
        if case .recovering(let start) = recording.phase { since = start }
        else { since = ProcessInfo.processInfo.systemUptime }
        if !retry { recording.lastError = "voice.input_recovery_failed" }
        recording.phase = .recovering(since: since)
        recording.timer?.cancel()
        let event = recording.buffer.retireTap()
        recording.engine?.close()
        recording.engine = nil
        if event == .limit { recording.limit(recording.id); return }
        if event == .failed { fail(recording, "voice.input_capture_failed"); return }
        let deadline = since + Self.recoveryWindow
        let now = ProcessInfo.processInfo.systemUptime
        guard now < deadline else { fail(recording, recording.lastError); return }
        if !retry { open(recording); return }
        recording.timer = schedule(recording, until: min(now + 0.2, deadline)) { owner, current in
            if ProcessInfo.processInfo.systemUptime >= deadline { owner.fail(current, current.lastError) }
            else { owner.open(current) }
        }
    }

    nonisolated func makeInputTap(buffer: StationDictatePCMBuffer,
                      firstPacket: @escaping @MainActor @Sendable () -> Void = {}) -> @Sendable (AVAudioPCMBuffer, AVAudioTime) -> Void {
        let token = buffer.beginTap { DispatchQueue.main.async(execute: firstPacket) }
        return { [weak self] chunk, _ in
            let event = buffer.append(chunk, tap: token)
            if event != .none {
                DispatchQueue.main.async { [weak self] in
                    guard let self, let recording = self.active, recording.buffer === buffer else { return }
                    if event == .limit { recording.limit(recording.id) }
                    else { self.fail(recording, "voice.input_capture_failed") }
                }
            }
        }
    }

    private func fail(_ recording: Recording, _ message: String) {
        guard active === recording else { return }
        let delivered = end(recording, discard: false)
        recording.failed(recording.id, delivered ? message : "voice.input_capture_failed")
    }

    @discardableResult
    public func finish(operation id: String) -> Bool {
        guard let recording = active, recording.id == id else { return false }
        return end(recording, discard: false)
    }

    public func cancel() {
        if let recording = active { _ = end(recording, discard: true) }
    }

    private func end(_ recording: Recording, discard: Bool) -> Bool {
        active = nil
        recording.phase = .finishing
        recording.timer?.cancel()
        let success: Bool
        if discard { recording.buffer.discard(); success = true }
        else { success = recording.buffer.finish() != .failed }
        recording.engine?.close()
        recording.engine = nil
        let stats = recording.buffer.statistics
        NSLog("Dictate %@ input end discard=%d ok=%d samples=%ld stale=%ld", recording.id, discard, success, stats.samples, stats.stale)
        return success
    }
}
