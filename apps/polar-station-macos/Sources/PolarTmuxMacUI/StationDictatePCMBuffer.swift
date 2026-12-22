@preconcurrency import AVFoundation
import Foundation
import Synchronization

/// Serializes tap retirement, converter changes and final input delivery. The Rust
/// writer owns the recording; only the converter's pending frames live here.
final class StationDictatePCMBuffer: @unchecked Sendable {
    enum Event: Sendable, Equatable { case none, limit, failed }
    private let lock = NSLock()
    private let inputConsumed = Atomic(false)
    private let format: AVAudioFormat
    private let capacity: Int
    private let sink: @Sendable (Data) -> Bool
    private var converter: AVAudioConverter?
    private var generation: UInt64 = 0
    private var total = 0
    private var ended: Event?
    private var inputFrames: Int64 = 0
    private var deliveredFrames = 0
    private var firstPacket: (@Sendable () -> Void)?
    private var staleCallbacks = 0

    init(format: AVAudioFormat, capacity: Int, sink: @escaping @Sendable (Data) -> Bool) {
        self.format = format
        self.capacity = capacity
        self.sink = sink
    }

    func beginTap(firstPacket: @escaping @Sendable () -> Void) -> UInt64 {
        lock.withLock {
            generation &+= 1
            self.firstPacket = firstPacket
            return generation
        }
    }

    func append(_ input: AVAudioPCMBuffer, tap: UInt64) -> Event {
        lock.withLock {
            guard tap == generation, ended == nil else {
                staleCallbacks += 1
                return .none
            }
            guard input.frameLength > 0 else { return .none }
            guard input.format.sampleRate > 0, input.format.channelCount > 0 else { return fail() }
            if converter?.inputFormat != input.format {
                let event = drain()
                guard event == .none else { return event }
                guard let next = AVAudioConverter(from: input.format, to: format) else { return fail() }
                next.downmix = true
                converter = next
            }
            guard let converter else { return fail() }
            inputFrames += Int64(input.frameLength)
            let capacity = AVAudioFrameCount(ceil(Double(input.frameLength) * format.sampleRate / input.format.sampleRate) + 32)
            guard let output = AVAudioPCMBuffer(pcmFormat: format, frameCapacity: capacity) else { return fail() }
            inputConsumed.store(false, ordering: .relaxed)
            var failure: NSError?
            let status = converter.convert(to: output, error: &failure) { _, state in
                if self.inputConsumed.exchange(true, ordering: .relaxed) { state.pointee = .noDataNow; return nil }
                state.pointee = .haveData
                return input
            }
            guard status != .error, failure == nil, inputConsumed.load(ordering: .relaxed) else { return fail() }
            return deliver(output, converter: converter)
        }
    }

    // Never forward the resampler's padding or run past the original duration limit.
    private func deliver(_ output: AVAudioPCMBuffer, converter: AVAudioConverter) -> Event {
        let expected = Int((Double(inputFrames) * format.sampleRate / converter.inputFormat.sampleRate).rounded())
        let frames = min(Int(output.frameLength), expected - deliveredFrames, (capacity - total) / 2)
        guard frames > 0 else { return .none }
        guard let samples = output.int16ChannelData?[0], sink(Data(bytes: samples, count: frames * 2)) else {
            return fail()
        }
        total += frames * 2
        deliveredFrames += frames
        firstPacket?()
        firstPacket = nil
        if total == capacity {
            ended = .limit
            return .limit
        }
        return .none
    }

    private func drain() -> Event {
        defer { converter = nil; inputFrames = 0; deliveredFrames = 0 }
        if let ended { return ended }
        guard let converter, inputFrames > 0 else { return .none }
        guard let output = AVAudioPCMBuffer(pcmFormat: format, frameCapacity: 1024) else { return fail() }
        while true {
            output.frameLength = 0
            var failure: NSError?
            let status = converter.convert(to: output, error: &failure) { _, state in
                state.pointee = .endOfStream
                return nil
            }
            guard status != .error, failure == nil else { return fail() }
            let before = deliveredFrames
            let event = deliver(output, converter: converter)
            if event != .none { return event }
            if status == .endOfStream || deliveredFrames == before { return .none }
        }
    }

    private func fail() -> Event {
        ended = .failed
        return .failed
    }

    /// Retire the callback before detaching the tap. An in-flight write completes
    /// under the same lock. Successive taps share the original capacity.
    func retireTap() -> Event {
        lock.withLock {
            generation &+= 1
            firstPacket = nil
            return drain()
        }
    }

    func finish() -> Event {
        lock.withLock {
            generation &+= 1
            firstPacket = nil
            let result = drain()
            ended = result
            return result
        }
    }

    func discard() {
        lock.withLock {
            generation &+= 1
            ended = Event.none
            firstPacket = nil
            converter = nil
        }
    }

    var statistics: (samples: Int, stale: Int) {
        lock.withLock { (total / 2, staleCallbacks) }
    }
}
