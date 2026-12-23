import SwiftUI
import PolarTmuxHostClient

/// Raw native field buffers only. Rust Settings owns edit leases and persistence.
@MainActor public final class SettingsFormBuffer:ObservableObject {
    public let messagesEdits=SettingsEditInteraction()
    @Published var messages = ImessageSenderSettingsV1()
    @Published public var messagesRecipient = ""
    @Published var allowedSources = ""
    @Published var widthText = ""
    @Published var appearance = AppearanceSettingsV1()
    @Published var summary = SessionSummarySettingsV1()
    @Published var monitoring = MonitoringSettingsV1()
    @Published var interfaceTextScale: Double = 100
    @Published public var tmuxStatusFieldsDraft: Set<String>?
    public init() {}
}

@MainActor public final class VoiceFormBuffer:ObservableObject {
    let edits=SettingsEditInteraction()
    @Published var context = true
    @Published var glossary = ""
    @Published var microphone = ""
    @Published var retentionEnabled=true
    @Published var retentionDays=7
    @Published var testText = ""
    public init() {}
}


/// Original Connector form buffers survive its native Settings host unmounting.
@MainActor public final class ConnectorFormBuffer:ObservableObject {
    @Published var draft = MessageConnectorSettingsV1()
    @Published var baseline = MessageConnectorSettingsV1()
    @Published var sources = CodexControlSettingsV1()
    @Published var localHost = ""
    @Published var loaded = false
    @Published var dirty = false
    @Published var busy = false
    @Published var error:String?
    @Published var streams:[ConnectorStreamV1] = []
    @Published var selectedStream:ConnectorStreamV1?
    @Published var returnHost = ""
    @Published var returnEndpoint = ""
    public init() {}
}

/// A window retains the Add host draft independently of the other connection editors.
@MainActor public final class SettingsConnectionForms {
    private let addHost = ConnectionsFormBuffer()
    private let connections = ConnectionsFormBuffer()
    private var hostID: String?
    private var host = ConnectionsFormBuffer()

    public init() {}

    public func form(addingHost: Bool, hostID: String? = nil) -> ConnectionsFormBuffer {
        guard let hostID else { return addingHost ? addHost : connections }
        if self.hostID != hostID {
            self.hostID = hostID
            host = ConnectionsFormBuffer()
        }
        return host
    }
}

/// Original native Connections controls only. Rust retains the authoritative
/// typed draft, dirty/leave decisions and revision-bound save lifecycle.
@MainActor public final class ConnectionsFormBuffer:ObservableObject {
    public let interaction = ConnectionsInteraction()
    var initialized = false
    var presentedRoute:[String] = []
    @Published var machine = MachineConnectionV1()
    @Published var polar = PolarConnectionV1()
    @Published var editingPolar = false
    @Published var existing = false
    @Published var draftRevision = ""
    @Published var submitting = false
    @Published var message: String?
    @Published private var unlockFailure: (host: String, key: SSHDeviceKey, detail: String)?
    @Published var confirmingRemove = false
    @Published var savedHostID: String?
    @Published var newPolarBaseline: Set<String>?
    @Published var checkedTarget: String?
    @Published var selectedMachine = "local"
    @Published var page = "Connection"
    @Published var search = ""
    @Published var editing = false
    @Published var codexEditing = false
    public init() {}

    private var selectedSSHKey: SSHDeviceKey? {
        guard !editingPolar, page == "Connection" else { return nil }
        return editing ? interaction.state?.ssh_add?.selected_key : machine.identity
    }

    var connectionMessage: String? {
        guard let failure = unlockFailure, failure.host == machine.id,
              failure.key == selectedSSHKey else { return message }
        return failure.detail
    }

    func setSSHKeyAccess(_ key: SSHDeviceKey, lockCard: Bool = false, using readSSH: SessionEditorReader) async -> Bool {
        let host = machine.id
        guard selectedSSHKey == key else { return false }
        // Retry clears only the previous unlock error. Other operations own message.
        unlockFailure = nil
        do {
            let reply = try await readSSH(lockCard ? .lockPivCard(key) : .releaseSshKey(key))
            guard reply == (lockCard ? .sshCardLocked : .sshKeyReleased) else {
                throw PolarTmuxLocalIPCError.unexpectedFrame("SSH key access")
            }
            return machine.id == host && selectedSSHKey == key
        } catch {
            if machine.id == host, selectedSSHKey == key {
                unlockFailure = (host, key, error.localizedDescription)
            }
            return false
        }
    }
}
