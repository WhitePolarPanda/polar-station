import AppKit
@preconcurrency import ApplicationServices
import AVFoundation
import PolarTmuxHostClient
import SwiftUI

/// One process-wide observer of macOS permissions and the existing Ghostty event tap.
/// Reading facts, including on app activation, never prompts or starts recording.
@MainActor
public final class GlobalDictationAccess: ObservableObject {
    public static let shared = GlobalDictationAccess(
        microphone: { AVCaptureDevice.authorizationStatus(for: .audio) },
        requestMicrophone: { await AVCaptureDevice.requestAccess(for: .audio) },
        trusted: { AXIsProcessTrusted() },
        requestAccessibility: {
            let key = kAXTrustedCheckOptionPrompt.takeUnretainedValue() as String
            _ = AXIsProcessTrustedWithOptions([key: true] as CFDictionary)
        },
        globeAction: {
            let domain = "com.apple.HIToolbox" as CFString
            _ = CFPreferencesAppSynchronize(domain)
            return (CFPreferencesCopyAppValue("AppleFnUsageType" as CFString, domain) as? NSNumber)?.intValue
        }
    )

    private let microphone: () -> AVAuthorizationStatus
    private let requestMicrophone: @MainActor () async -> Bool
    private let trusted: () -> Bool
    private let requestAccessibility: () -> Void
    private var askedAccessibility = false
    private let globeAction: () -> Int?
    private(set) var binding = "Fn"
    private var shortcut = "unavailable"
    private var globeStatus = ""
    private var standardRow: DiagnosticsInteraction.Row?
    private var globeRow: DiagnosticsInteraction.Row?
    public var recheckShortcut: (() -> Void)?
    @Published public private(set) var facts: [String: String] = [:]
    @Published public private(set) var requesting = false
    public var row: DiagnosticsInteraction.Row? { row(for: binding) }

    init(microphone: @escaping () -> AVAuthorizationStatus,
         requestMicrophone: @escaping @MainActor () async -> Bool,
         trusted: @escaping () -> Bool, requestAccessibility: @escaping () -> Void,
         globeAction: @escaping () -> Int? = { nil }) {
        self.globeAction = globeAction
        self.microphone = microphone
        self.requestMicrophone = requestMicrophone
        self.trusted = trusted
        self.requestAccessibility = requestAccessibility
        refresh()
    }

    // Voice previews an unapplied shortcut. Setup always reflects the active one.
    func row(for selection: String) -> DiagnosticsInteraction.Row? {
        selection == "Fn" ? globeRow : standardRow
    }

    public func refresh(shortcut: String? = nil, binding: String? = nil) {
        if let binding { self.binding = binding }
        let oldShortcut = self.shortcut
        if let shortcut { self.shortcut = shortcut }
        let statuses: [AVAuthorizationStatus: String] = [
            .notDetermined: "not_requested", .authorized: "granted",
            .denied: "denied", .restricted: "restricted",
        ]
        let allowed = trusted()
        // AX does not distinguish a first visit from a denial. After a request
        // or a revocation, offer the Settings link instead of repeating the prompt.
        if allowed { askedAccessibility = true }
        let mic = statuses[microphone()] ?? "unknown"
        let ax = allowed ? "granted" : (askedAccessibility ? "denied" : "not_requested")
        // Only an explicitly assigned system action requires changing Keyboard settings.
        let conflict = mic == "granted" && allowed && (globeAction() ?? 0) > 0
        let fn = conflict ? "fn_setup_required" : self.shortcut
        var common = ["microphone": mic, "external_input_permission": ax, "global_shortcut": self.shortcut]
        var active = common
        if self.binding == "Fn" { active["global_shortcut"] = fn }
        guard active != facts || fn != globeStatus || oldShortcut != self.shortcut else { return }
        globeStatus = fn
        standardRow = DiagnosticsInteraction.globalDictationRow(permissions: common)
        common["global_shortcut"] = fn
        globeRow = conflict ? DiagnosticsInteraction.globalDictationRow(permissions: common) : standardRow
        facts = active
    }

    public func allowMicrophone() async {
        guard !requesting, microphone() == .notDetermined else { refresh(); return }
        requesting = true
        defer { requesting = false; refresh() }
        _ = await requestMicrophone()
    }

    func enable() async {
        guard !requesting else { return }
        requesting = true
        defer { requesting = false; refresh() }
        if microphone() == .notDetermined {
            guard await requestMicrophone() else { return }
        }
        guard microphone() == .authorized else { return }
        if !trusted() {
            guard !askedAccessibility else { return }
            askedAccessibility = true
            requestAccessibility()
        }
        recheckShortcut?()
    }

    public func perform(_ action: DiagnosticsInteraction.Action, for selection: String? = nil) {
        refresh()
        guard !requesting, row(for: selection ?? binding)?.action == action else { return }
        switch action.type {
        case "request_external_input_access":
            Task { await enable() }
        case "open_microphone_settings":
            MicrophonePermissionPresentation.openSettings()
        case "open_external_input_settings":
            if let url = URL(string: "x-apple.systempreferences:com.apple.preference.security?Privacy_Accessibility") {
                NSWorkspace.shared.open(url)
            }
        case "open_dictation_keyboard_settings":
            Self.openKeyboardSettings()
        default: break
        }
    }

    private static func openKeyboardSettings() {
        if let url = URL(string: "x-apple.systempreferences:com.apple.Keyboard-Settings.extension") {
            NSWorkspace.shared.open(url)
        }
    }
}

@MainActor
public struct GlobalDictationRow: View {
    private let row: DiagnosticsInteraction.Row
    private let perform: (DiagnosticsInteraction.Action) -> Void
    @ObservedObject private var access = GlobalDictationAccess.shared

    public init(row: DiagnosticsInteraction.Row, perform: @escaping (DiagnosticsInteraction.Action) -> Void) {
        self.row = row
        self.perform = perform
    }

    public var body: some View {
        VStack(alignment: .leading, spacing: 6) {
            if row.state == "ready" {
                Label {
                    Text(row.title)
                } icon: {
                    Image(systemName: "checkmark.circle.fill").foregroundStyle(.green)
                }
                .accessibilityValue("Enabled")
            } else {
                Text(row.title).font(.headline)
                if let label = row.action_label, let action = row.action {
                    Button(label) { perform(action) }
                        .disabled(access.requesting)
                        .accessibilityIdentifier("global-dictation-action")
                }
                Text(row.detail).font(.callout).foregroundStyle(.secondary)
                    .fixedSize(horizontal: false, vertical: true)
                if let reason = row.explanation {
                    Text(reason).font(.callout).foregroundStyle(.secondary)
                        .fixedSize(horizontal: false, vertical: true)
                }
            }
        }
        .frame(maxWidth: .infinity, alignment: .leading)
    }
}
