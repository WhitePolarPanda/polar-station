@preconcurrency import AVFoundation
import AudioToolbox
import CoreAudio
import Foundation

/// Resolve the selected device again on every attempt. Core Audio numeric
/// device IDs may change when a Bluetooth microphone disappears and returns.
struct AudioDeviceRoute {
    let uid: String?

    init(_ uid: String?) {
        self.uid = uid?.isEmpty == false ? uid : nil
    }

    enum Failure: Error { case missing, unavailable, preparation }
    static var defaultInput: AudioObjectPropertyAddress {
        AudioObjectPropertyAddress(mSelector: kAudioHardwarePropertyDefaultInputDevice,
                                   mScope: kAudioObjectPropertyScopeGlobal, mElement: kAudioObjectPropertyElementMain)
    }

    private static func value(_ object: AudioObjectID, _ selector: AudioObjectPropertySelector) -> UInt32? {
        var address = AudioObjectPropertyAddress(mSelector: selector, mScope: kAudioObjectPropertyScopeGlobal,
                                                 mElement: kAudioObjectPropertyElementMain)
        var value: UInt32 = 0
        var size = UInt32(MemoryLayout<UInt32>.size)
        guard AudioObjectGetPropertyData(object, &address, 0, nil, &size, &value) == noErr else { return nil }
        return value
    }

    private func selectedID() -> AudioDeviceID? {
        let system = AudioObjectID(kAudioObjectSystemObject)
        guard let uid else { return Self.value(system, kAudioHardwarePropertyDefaultInputDevice) }
        var address = AudioObjectPropertyAddress(mSelector: kAudioHardwarePropertyTranslateUIDToDevice,
                                                 mScope: kAudioObjectPropertyScopeGlobal, mElement: kAudioObjectPropertyElementMain)
        var result = AudioDeviceID(kAudioObjectUnknown)
        var size = UInt32(MemoryLayout<AudioDeviceID>.size)
        let name = uid as CFString
        let status = withExtendedLifetime(name) {
            var qualifier = Unmanaged.passUnretained(name)
            return AudioObjectGetPropertyData(system, &address, UInt32(MemoryLayout.size(ofValue: qualifier)),
                                              &qualifier, &size, &result)
        }
        return status == noErr ? result : nil
    }

    // AVAudioEngine may pair the default microphone and speakers in a
    // private aggregate. Its ID can change while the microphone stays put.
    func matches(selected: AudioDeviceID, actual: AudioDeviceID,
                 active: @autoclosure () -> [AudioDeviceID]) -> Bool {
        guard selected != kAudioObjectUnknown, actual != kAudioObjectUnknown else { return false }
        return actual == selected || (uid == nil && active().contains(selected))
    }

    private static func activeDevices(_ aggregate: AudioDeviceID) -> [AudioDeviceID] {
        var address = AudioObjectPropertyAddress(mSelector: kAudioAggregateDevicePropertyActiveSubDeviceList,
                                                 mScope: kAudioObjectPropertyScopeGlobal,
                                                 mElement: kAudioObjectPropertyElementMain)
        var size: UInt32 = 0
        let stride = UInt32(MemoryLayout<AudioDeviceID>.stride)
        guard AudioObjectGetPropertyDataSize(aggregate, &address, 0, nil, &size) == noErr,
              size > 0, size.isMultiple(of: stride) else { return [] }
        var devices = [AudioDeviceID](repeating: kAudioObjectUnknown, count: Int(size / stride))
        let status = devices.withUnsafeMutableBytes { bytes in
            AudioObjectGetPropertyData(aggregate, &address, 0, nil, &size, bytes.baseAddress!)
        }
        guard status == noErr, size.isMultiple(of: stride) else { return [] }
        return Array(devices.prefix(Int(size / stride)))
    }

    func check(_ input: AVAudioInputNode, configure: Bool) throws -> AudioDeviceID {
        guard let device = selectedID(), device != kAudioObjectUnknown,
              Self.value(device, kAudioDevicePropertyDeviceIsAlive) == 1 else { throw Failure.missing }
        guard let unit = input.audioUnit else { throw Failure.unavailable }
        var size = UInt32(MemoryLayout<AudioDeviceID>.size)
        if configure, uid != nil {
            var selected = device
            guard AudioUnitSetProperty(unit, kAudioOutputUnitProperty_CurrentDevice, kAudioUnitScope_Global,
                                       0, &selected, size) == noErr else { throw Failure.unavailable }
        }
        var actual = AudioDeviceID(kAudioObjectUnknown)
        guard AudioUnitGetProperty(unit, kAudioOutputUnitProperty_CurrentDevice, kAudioUnitScope_Global,
                                   0, &actual, &size) == noErr,
              matches(selected: device, actual: actual, active: Self.activeDevices(actual)) else {
            throw Failure.unavailable
        }
        let hardware = input.inputFormat(forBus: 0)
        let output = input.outputFormat(forBus: 0)
        guard hardware.sampleRate > 0, hardware.channelCount > 0,
              output.sampleRate > 0, output.channelCount > 0 else { throw Failure.unavailable }
        return device
    }
}

@MainActor
protocol MicrophoneEngine: AnyObject {
    var current: Bool { get }
    func start(tap: @escaping AVAudioNodeTapBlock, prepare: @MainActor () -> Bool,
               changed: @escaping @MainActor @Sendable () -> Void) throws
    func close()
}

/// A single native engine and its observers. No recording or provider state.
@MainActor
final class AudioEngineSession: MicrophoneEngine {
    private let engine = AVAudioEngine()
    private let route: AudioDeviceRoute
    private var observer: NSObjectProtocol?
    private var defaultListener: AudioObjectPropertyListenerBlock?
    private var installed = false
    private var openedDevice = AudioDeviceID(kAudioObjectUnknown)
    private var openedFormat: AVAudioFormat?

    init(route: AudioDeviceRoute) { self.route = route }

    // AVFoundation can post synchronously from its internal queue. The observer
    // must return without waiting for MainActor or tearing down an engine.
    nonisolated static func observe(_ object: AnyObject, changed: @escaping @MainActor @Sendable () -> Void) -> NSObjectProtocol {
        NotificationCenter.default.addObserver(forName: .AVAudioEngineConfigurationChange,
                                                object: object, queue: nil) { _ in
            DispatchQueue.main.async(execute: changed)
        }
    }

    func start(tap: @escaping AVAudioNodeTapBlock, prepare: @MainActor () -> Bool, changed: @escaping @MainActor @Sendable () -> Void) throws {
        let input = engine.inputNode
        openedDevice = try route.check(input, configure: true)
        guard prepare() else { throw AudioDeviceRoute.Failure.preparation }
        openedFormat = input.outputFormat(forBus: 0)
        observer = Self.observe(engine, changed: changed)
        if route.uid == nil {
            var property = AudioDeviceRoute.defaultInput
            let listener: AudioObjectPropertyListenerBlock = { _, _ in DispatchQueue.main.async(execute: changed) }
            guard AudioObjectAddPropertyListenerBlock(AudioObjectID(kAudioObjectSystemObject), &property, .main, listener) == noErr else {
                throw AudioDeviceRoute.Failure.unavailable
            }
            defaultListener = listener
        }
        input.installTap(onBus: 0, bufferSize: 1024, format: nil, block: tap)
        installed = true
        try engine.start()
        guard try route.check(input, configure: false) == openedDevice else { throw AudioDeviceRoute.Failure.unavailable }
        let format = input.outputFormat(forBus: 0)
        NSLog("Dictate input device %u rate %.0f channels %u", openedDevice, format.sampleRate, format.channelCount)
    }

    var current: Bool {
        engine.isRunning && (try? route.check(engine.inputNode, configure: false)) == openedDevice
            && engine.inputNode.outputFormat(forBus: 0) == openedFormat
    }

    func close() {
        if let observer { NotificationCenter.default.removeObserver(observer) }
        observer = nil
        if let defaultListener {
            var property = AudioDeviceRoute.defaultInput
            AudioObjectRemovePropertyListenerBlock(AudioObjectID(kAudioObjectSystemObject), &property, .main, defaultListener)
        }
        defaultListener = nil
        if installed { engine.inputNode.removeTap(onBus: 0); installed = false }
        engine.stop()
    }
}
