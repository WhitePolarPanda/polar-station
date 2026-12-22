import AppKit
import AVFoundation
import PolarTmuxHostClient
import SwiftUI

public typealias VoicePlatformRequest = @MainActor ([String: Any], @escaping @MainActor ([String: Any]) -> Void) -> Void

@MainActor
public struct VoiceSettingsView: View {
    @ObservedObject private var formBuffer:VoiceFormBuffer
    @State private var client = VoiceClient()
    private let platform: VoicePlatformRequest?
    @ObservedObject private var globalAccess = GlobalDictationAccess.shared
    private let setupSection: String?
    private let closeSetup: (@MainActor () -> Void)?
    private let openSetup: (@MainActor (String) -> Void)?
    private let promptEditor:AnyView?
    @ObservedObject private var navigation: SettingsNavigation
    private let openHistory: (() -> Bool)?
    private var section: String {
        if let setupSection { return setupSection }
        return navigation.state?.route.section ?? "home"
    }
    @ObservedObject private var accountObservation = VoiceAccountObservation.shared
    private var status: [String: Any] { accountObservation.snapshot }
    @State private var configuration: [String: Any] = [:]
    @State private var message = ""
    @State private var devices: [AVCaptureDevice] = []
    @State private var modeSaving = false
    @State private var profiles: [String: Any] = [:]
    @State private var profileName = ""
    @State private var profileURL = ""
    @State private var profileModel = ""
    @State private var profileKey = ""
    @State private var profileAPI = "audio_transcriptions"
    @State private var profileWav = false
    @State private var profileBusy = false
    @State private var profileResult = ""
    @State private var transcriptionMode = "realtime"
    @State private var transcriptionChoices: [[String: String]] = []
    @State private var outputMode="refine"
    @State private var outputChoices:[[String:String]]=[]
    @Binding private var retentionEnabled: Bool
    @Binding private var retentionDays: Int
    @State private var cleanupPreview:[String:Any]=[:]
    @State private var cleanupConfirmation=false
    @Binding private var context: Bool
    @State private var learning:[String:Any]=[:]
    @Binding private var glossary: String
    @Binding private var microphone: String
    @State private var microphoneSaving = false
    @State private var microphoneAuthorization = AVCaptureDevice.authorizationStatus(for: .audio)
    @State private var shortcutChoices: [[String:String]] = []
    @State private var shortcut = GlobalDictationAccess.shared.binding
    @Binding private var testText: String
    @State private var testOriginal = ""
    @State private var testCleaned = ""
    @State private var testDisplay = "Cleaned"
    @State private var level = 0.0
    @State private var audioBytes = 0
    @State private var historyCount=0
    @State private var importIssues:[[String:Any]]=[]
    @State private var importOffset=0
    @State private var nextCleanupMS:Double?
    @State private var testStatus = "Not tested"
    public init(platform: VoicePlatformRequest? = nil, setupSection: String? = nil, closeSetup: (@MainActor () -> Void)? = nil, openSetup: (@MainActor (String) -> Void)? = nil, promptEditor:AnyView?=nil,formBuffer:VoiceFormBuffer?=nil, navigation: SettingsNavigation? = nil, openHistory: (() -> Bool)? = nil) {
        if let navigation { self.navigation = navigation } else {
            let local = SettingsNavigation()
            local.open(.init(page: "voice"))
            self.navigation = local
        }
        self.openHistory = openHistory
        let formBuffer=formBuffer ?? VoiceFormBuffer()
        self.formBuffer=formBuffer
        self._context=Binding(get:{formBuffer.context},set:{formBuffer.edits.edited(.voiceContext);formBuffer.context=$0})
        self._glossary=Binding(get:{formBuffer.glossary},set:{formBuffer.edits.edited(.voiceTerms);formBuffer.glossary=$0})
        self._microphone=Binding(get:{formBuffer.microphone},set:{formBuffer.edits.edited(.voice);formBuffer.microphone=$0})
        self._retentionEnabled=Binding(get:{formBuffer.retentionEnabled},set:{formBuffer.edits.edited(.voiceRetention);formBuffer.retentionEnabled=$0})
        self._retentionDays=Binding(get:{formBuffer.retentionDays},set:{formBuffer.edits.edited(.voiceRetention);formBuffer.retentionDays=$0})
        self._testText=Binding(get:{formBuffer.testText},set:{formBuffer.testText=$0})
        self.platform = platform; self.setupSection = setupSection; self.closeSetup = closeSetup; self.openSetup = openSetup
        self.promptEditor=promptEditor
    }
    public var body: some View {
        VStack(alignment: .leading, spacing: 12) {
            if !message.isEmpty { Text(message).font(.callout).textSelection(.enabled) }
            if formBuffer.edits.canRebase {
                Button(formBuffer.edits.rebaseLabel) {formBuffer.edits.rebase();Task {await reload()}}
            }
            switch section {
            case "account": account
            case "microphone": microphoneControls
            case "shortcut": shortcutControls
            case "output": outputControls
            case "transcription": transcriptionControls
            case "terminology": terminologyControls
            case "learning": learningControls
            case "instructions": promptEditor
            case "retention": recordingControls
            case "service": testControls; diagnostics
            case "external_input": diagnostics
            case "history": Button("Open recording history") { showHistory() }
            default: overview
            }
        }
        .frame(maxWidth: .infinity, alignment: .leading)
        .task(id: section) { message = ""; globalAccess.refresh(); await reload() }
        .onChange(of: globalAccess.facts) { _ in refreshMenuValues() }
        .onDisappear { if setupSection == "service" || setupSection == "microphone" { platformAction(["op":"cancel_test"]) } }
        .onReceive(NotificationCenter.default.publisher(for: NSApplication.didBecomeActiveNotification)) { _ in
            microphoneAuthorization = AVCaptureDevice.authorizationStatus(for: .audio)
            Task { await reload() }
        }
        .alert((cleanupPreview["presentation"] as? [String:Any])?["confirmation"] as? String ?? "",isPresented:$cleanupConfirmation) {
            let ui=cleanupPreview["presentation"] as? [String:Any] ?? [:]
            if ui["can_apply"] as? Bool == true {
                Button(ui["confirm_label"] as? String ?? "",role:.destructive){Task{if let result=await request(["op":"cleanup_apply","confirmation":true,"plan":cleanupPreview["plan"] ?? NSNull()]){message=(result["presentation"] as? [String:Any])?["result"] as? String ?? "";await reload()}}}
                Button(ui["cancel_label"] as? String ?? "",role:.cancel){}
            } else {Button("OK",role:.cancel){}}
        } message: {let ui=cleanupPreview["presentation"] as? [String:Any] ?? [:];Text((ui["summary"] as? String ?? "")+"\n\n"+(ui["detail"] as? String ?? ""))}
    }
    private var overview: some View {
        let entries = navigation.state?.entries ?? []
        let groups = entries.compactMap(\.group).reduce(into: [String]()) { groups, group in
            if groups.last != group { groups.append(group) }
        }
        return VStack(alignment: .leading, spacing: 16) {
            ForEach(groups, id: \.self) { group in
                VStack(alignment: .leading, spacing: 6) {
                    if !group.isEmpty { Text(group).font(.subheadline.weight(.semibold)).foregroundStyle(.secondary) }
                    VStack(spacing: 0) {
                        let rows = entries.filter { $0.group == group }
                        ForEach(rows) { entry in
                            if rows.first?.id != entry.id { Divider().padding(.horizontal, 12) }
                            directoryRow(entry)
                        }
                    }
                    .background(Color(nsColor: .controlBackgroundColor), in: RoundedRectangle(cornerRadius: 9))
                    .overlay(RoundedRectangle(cornerRadius: 9).strokeBorder(Color(nsColor: .separatorColor)).allowsHitTesting(false))
                }
            }
        }
    }
    private func directoryRow(_ entry: SettingsNavigation.Entry) -> some View {
        let value = menuValues[entry.route.section ?? ""] ?? ""
        return Button {
            if entry.route.section == "history" { showHistory() }
            else if entry.route.page == "setup", let openSetup, let section = entry.route.section { openSetup(section) }
            else { navigation.navigate(entry.route) }
        } label: {
            HStack(spacing: 6) {
                Text(entry.title).fontWeight(entry.group == "" ? .semibold : .regular)
                Spacer(minLength: 4)
                Text(value).font(.callout).foregroundStyle(value.hasPrefix("✓") ? Color.green : Color.secondary).lineLimit(2)
                Image(systemName: "chevron.right").font(.caption).foregroundStyle(.tertiary)
            }.padding(.horizontal, 12).frame(minHeight: entry.group == "" ? 48 : 39).contentShape(Rectangle())
        }.buttonStyle(.plain).accessibilityLabel(entry.title).accessibilityValue(value)
    }
    private func showHistory() {
        if openHistory?() != true { message = "Recording history is unavailable in this window." }
    }
    @State private var menuValues: [String:String] = [:]
    private func refreshMenuValues() {
        guard section == "home" else { return }
        let id = configuration["microphone"] as? String
        let device = id.flatMap { selected in selected.isEmpty ? AVCaptureDevice.default(for: .audio) : devices.first { $0.uniqueID == selected } }
        var voice: [String:Any] = globalAccess.facts
        if let id {
            voice["input_device"] = device == nil ? "missing" : "available"
            voice["input_name"] = id.isEmpty && device != nil ? "System default" : device?.localizedName ?? "Unavailable"
        }
        voice["account_signed_in"] = status["signed_in"]
        voice["direct_asr"] = (configuration["profiles"] as? [String: Any])?["asr"] is String
        voice["setup_trial_verified"] = status["setup_trial_verified"]
        voice["service_available"] = accountObservation.failure == nil && !status.isEmpty
        var facts: [String:Any] = ["host": status.isEmpty ? "unknown" : "connected", "voice": voice]
        facts["output"] = configuration["output_mode"]
        facts["transcription"] = configuration["transcription_mode"]
        facts["shortcut"] = configuration["shortcut_mac"]
        facts["retention"] = configuration["retention"]
        if let preferences = learning["preferences"] as? [String:Any] { facts["learning"] = preferences["disabled"] as? Bool != true }
        menuValues = SettingsNavigation.voiceValues(facts)
    }
    private var account: some View {
        VStack(alignment: .leading, spacing: 10) {
            Text(accountObservation.failure ?? status["account"] as? String ?? status["message"] as? String ?? "Checking account…").textSelection(.enabled)
            Text("Uses your existing Codex account and its configured secure credential store. No command-line installation is required.")
            HStack {
                Button("Sign in / Switch account") { Task {
                    if let payload = await request(["op":"voice_login"]), let value = payload["authorization_url"] as? String, let url = URL(string:value) { NSWorkspace.shared.open(url) }
                } }
                Button("Cancel sign-in") { Task { _ = await request(["op":"voice_cancel_login"]) } }
                Button(accountObservation.checking ? "Checking…" : "Recheck") { Task { await accountObservation.read(recheck: true) } }.disabled(accountObservation.checking)
            }
        }
    }
    private var microphoneControls: some View {
        VStack(alignment: .leading, spacing: 10) {
            Text("Microphone permission: " + permissionLabel)
            Text(microphonePermission.explanation).font(.callout).foregroundStyle(.secondary)
            if microphonePermission.action == .requestAccess {
                Button(microphonePermission.actionLabel) {
                    AVCaptureDevice.requestAccess(for: .audio) { _ in Task { @MainActor in
                        microphoneAuthorization = AVCaptureDevice.authorizationStatus(for: .audio)
                        message = microphonePermission.explanation
                    } }
                }
            } else if microphonePermission.action == .openSettings {
                Button(microphonePermission.actionLabel) { MicrophonePermissionPresentation.openSettings() }
            }
            Picker("Input device", selection: $microphone) {
                Text("System default").tag("")
                if !microphone.isEmpty && !devices.contains(where: { $0.uniqueID == microphone }) {
                    Text("Configured input (unavailable)").tag(microphone)
                }
                ForEach(devices, id: \.uniqueID) { device in Text(device.localizedName).tag(device.uniqueID) }
            }
            HStack {
                Button("Test mic") { platformAction(["op":"microphone_test", "device":microphone]) }
                Button("Stop test") { platformAction(["op":"stop_test"]) }
            }
            ProgressView(value:level).accessibilityLabel("Microphone level")
            Text("Up to 10 seconds. Audio stays on this computer.")
                .font(.caption).foregroundStyle(.secondary)
            HStack {
                Button("Cancel", role: .cancel) {
                    formBuffer.edits.discard(.voice)
                    formBuffer.microphone = configuration["microphone"] as? String ?? ""
                    if let closeSetup { closeSetup() } else { navigation.back() }
                }
                Button("Save microphone") {
                    microphoneSaving = true
                    Task {
                        defer { microphoneSaving = false }
                        await saveField("microphone", microphone)
                    }
                }
            }.disabled(microphoneSaving)
        }
    }
    private var shortcutControls: some View {
        VStack(alignment: .leading, spacing: 10) {
            if let row = globalAccess.row(for: shortcut) {
                GlobalDictationRow(row: row) { globalAccess.perform($0, for: shortcut) }
                Divider()
            }
            Text(shortcutChoices.first?["label"] ?? "")
            Picker("Shortcut",selection:$shortcut) { ForEach(["Fn","RightOption","Control+Option+Space","Control+Shift+Space"],id:\.self) { Text($0).tag($0) } }
            Text("Default: Fn / Globe. A new binding is saved only after registration succeeds; conflicts leave the current binding active.")
            HStack {
                Button("Apply shortcut") { platformAction(["op":"set_shortcut", "shortcut":shortcut]) }
                Button("Restore default") { shortcut="Fn";platformAction(["op":"set_shortcut","shortcut":"Fn"]) }
                Button("Cancel change") { shortcut = globalAccess.binding }
            }

        }
    }
    private var outputControls: some View {
        VStack(alignment: .leading, spacing: 8) {
            ForEach(outputChoices.indices, id: \.self) { index in
                let choice = outputChoices[index]
                Button {
                    if let mode = choice["mode"] { Task { await saveOutputMode(mode) } }
                } label: {
                    HStack {
                        VStack(alignment:.leading) {
                            Text(choice["label"] ?? "")
                            Text(choice["description"] ?? "").font(.caption).foregroundStyle(.secondary)
                        }
                        Spacer()
                        if choice["mode"] == outputMode { Image(systemName:"checkmark") }
                    }.contentShape(Rectangle())
                }.buttonStyle(.plain)
                Divider()
            }
            Text("Applies to the next recording. Hold the microphone button to choose an output.").font(.caption)
        }
    }
    private func clearProfile() {
        profileName = ""; profileURL = ""; profileModel = ""; profileKey = ""
        profileResult = ""; profileWav = false
    }
    private func sendProfile(_ values: [String: Any], test: Bool = false) async {
        guard !profileBusy else { return }
        profileBusy = true
        defer { profileBusy = false }
        var payload = values
        payload["op"] = test ? "voice_profile_test" : "voice_profile_update"
        payload["revision"] = configuration["revision"]
        guard let result = await request(payload) else {
            profileResult = message
            await reload()
            return
        }
        if test {
            profileResult = result["message"] as? String ?? ""
        } else {
            profiles = result
            clearProfile()
            await reload()
        }
    }
    private var profileFields: [String: Any] {
        ["adapter":profileAPI,"name":profileName,"model":profileModel,
         "base_url":profileURL,"api_key":profileKey,"format":profileWav ? "wav" : "webm"]
    }
    private func profileChoices(_ title: String, _ kind: String) -> some View {
        let rows = (profiles["choices"] as? [[String: Any]] ?? []).filter { $0["kind"] as? String == kind }
        return VStack(alignment: .leading) {
            Text(title).font(.headline)
            ForEach(rows.indices, id: \.self) { index in
                let row = rows[index]
                let name = row["name"] as? String ?? ""
                Button {
                    Task { await sendProfile(["kind":kind,"name":name]) }
                } label: {
                    HStack {
                        Text(row["label"] as? String ?? name)
                        Spacer()
                        if profiles[kind] as? String == name { Image(systemName:"checkmark") }
                    }.contentShape(Rectangle())
                }.buttonStyle(.plain)
            }
        }.disabled(profileBusy)
    }
    private var profileEditor: some View {
        DisclosureGroup("Add an API profile") {
            Picker("API", selection: $profileAPI) {
                ForEach(profiles["adapters"] as? [[String:String]] ?? [], id: \.self) { item in
                    Text(item["label"] ?? "").tag(item["id"] ?? "")
                }
            }
            TextField("Profile name", text: $profileName)
            TextField("Base URL including /v1", text: $profileURL)
            TextField("Model", text: $profileModel)
            SecureField("API key (optional)", text: $profileKey)
            if profileAPI == "audio_transcriptions" { Toggle("Upload WAV instead of WebM", isOn: $profileWav) }
            HStack {
                Button("Test") { Task { await sendProfile(profileFields, test: true) } }
                Button("Save and use") { Task { await sendProfile(profileFields) } }
                Button("Cancel") { clearProfile() }
            }
            Text(profileResult).font(.caption).textSelection(.enabled)
        }.disabled(profileBusy)
    }
    private var transcriptionControls: some View {
        VStack(alignment: .leading, spacing: 12) {
            profileChoices("Speech recognition", "asr")
            profileChoices("Text refinement and learning", "editing")
            Text(profiles["hint"] as? String ?? "").font(.caption)
            profileEditor
            Divider()
            ForEach(transcriptionChoices.indices, id: \.self) { index in
                let choice = transcriptionChoices[index]
                Button { if let mode = choice["mode"] { Task { await saveTranscriptionMode(mode) } } } label: {
                    HStack {
                        Text(choice["label"] ?? "").multilineTextAlignment(.leading)
                        Spacer()
                        if choice["mode"] == transcriptionMode { Image(systemName: "checkmark") }
                    }.contentShape(Rectangle())
                }.buttonStyle(.plain).disabled(modeSaving || !(profiles["asr"] as? String ?? "").isEmpty)
                Divider()
            }
            Toggle("Use nearby context", isOn: $context)
            Text(transcriptionChoices.first?["reference_hint"] ?? "").font(.caption).foregroundStyle(.secondary)
            Button("Apply") { Task { await saveField("context", context) } }
        }
    }
    private var terminologyControls: some View {
        VStack(alignment: .leading, spacing: 10) {
            Text("Write one preferred spelling per line. Separate other spellings with a vertical bar (|).")
            TextEditor(text: $glossary).frame(minHeight: 100, maxHeight: 180).accessibilityLabel("Terminology")
            Text("Polar Station | polarstation | 波拉站").font(.caption)
            HStack {
                Button("Apply") { Task { await saveField("glossary", glossary) } }
                Button("Discard") { formBuffer.edits.discard(.voiceTerms); formBuffer.glossary = configuration["glossary"] as? String ?? "" }
            }.disabled(glossary == configuration["glossary"] as? String)
        }
    }
    private var learningControls: some View {
        VStack(alignment: .leading, spacing: 10) {
                let preferences=learning["preferences"] as? [String:Any] ?? [:]
                Toggle("Learn corrections after successful Send",isOn:Binding(get:{preferences["disabled"] as? Bool != true},set:{ enabled in Task{await updateLearning(enabled:enabled)}})).disabled(learning.isEmpty)
                Text("Only corrections to PS drafts are learned. Project rules become global after matching evidence in 2 projects.").font(.caption)
                let rules=preferences["rules"] as? [[String:Any]] ?? []
                ScrollView {
                    VStack(alignment:.leading,spacing:8){
                        ForEach(Array(rules.enumerated()),id:\.offset){index,rule in
                            let replacement=rule["replacement"] as? [String:String] ?? [:]
                            HStack{
                                VStack(alignment:.leading){
                                    Text((replacement["from"] ?? "")+" → "+(replacement["to"] ?? ""))
                                    Text((rule["reason"] as? String ?? "")+" · "+((rule["projects"] as? [String] ?? []).joined(separator:", "))).font(.caption).foregroundStyle(.secondary)
                                }
                                Spacer()
                                if rule["retired"] as? Bool == true {Text("Retired").font(.caption)}
                                else {Button("Disable"){Task{await updateLearning(enabled:preferences["disabled"] as? Bool != true,retire:index)}}}
                            }
                        }
                        if rules.isEmpty {Text("No learned rules yet").foregroundStyle(.secondary)}
                    }
                }.frame(maxHeight:160)
                HStack{Button("Refresh learned rules"){Task{if let value=await request(["op":"refine_learning"]){learning=value}}};Button("Clear learned rules"){Task{await updateLearning(enabled:preferences["disabled"] as? Bool != true,clear:true)}}}
        }
    }
    private var testControls: some View {
        VStack(alignment: .leading, spacing: 10) {
            Text(testStatus)
            ProgressView(value:level).accessibilityLabel("Microphone level")
            Picker("Test result",selection:$testDisplay) { Text("Cleaned").tag("Cleaned");Text("Original").tag("Original");Text("Compare").tag("Compare") }
                .onChange(of:testDisplay) { value in testText = value == "Original" ? testOriginal : (testCleaned.isEmpty ? testOriginal : testCleaned) }
            if testDisplay == "Compare" { HStack(alignment:.top) { VStack(alignment:.leading) {Text("Original").font(.caption);Text(testOriginal).textSelection(.enabled)};Divider();VStack(alignment:.leading) {Text("Cleaned").font(.caption);Text(testCleaned).textSelection(.enabled)} } }
            Button("Copy test text") { copy(testText) }
            HStack { Button("Record transcription test") { platformAction(["op":"transcription_test", "device":microphone]) }; Button("Stop and transcribe") { platformAction(["op":"stop_test"]) } }
            TextEditor(text: $testText).frame(minHeight: 140).accessibilityLabel("Voice test text")
            Text("Test text stays here. Test audio is marked Test and remains recoverable in Recordings.")
        }
    }
    private var recordingControls: some View {
        VStack(alignment: .leading, spacing: 10) {
            Toggle("Automatically clean up completed history and audio",isOn:$retentionEnabled)
            HStack {TextField("Keep completed records for days",value:$retentionDays,formatter:NumberFormatter()).frame(maxWidth:180);Button("Apply"){Task{await saveRetention()}}}
            Text("Pending, unresolved, uncertain and pinned records are kept. The retention period starts when a result is inserted, copied or explicitly accepted.").font(.caption)
            Text("\(historyCount) history records").font(.caption)
            if retentionEnabled {
                if let time=nextCleanupMS {Text("Next cleanup: "+Date(timeIntervalSince1970:time/1000).formatted(date:.abbreviated,time:.shortened)).font(.caption)}else{Text("No completed records scheduled for cleanup").font(.caption)}
            }
            Button("Clean up by rules…"){Task{await previewCleanup()}}
            if !importIssues.isEmpty {
                DisclosureGroup("Previous drafts needing review") {
                    ForEach(importIssues.indices,id:\.self){index in
                        let item=importIssues[index]
                        if let ms=item["created_at_ms"] as? NSNumber {Text(Date(timeIntervalSince1970:ms.doubleValue/1000).formatted(date:.abbreviated,time:.shortened)).font(.caption)}else{Text("Earlier draft").font(.caption)}
                        Text(item["text"] as? String ?? "").textSelection(.enabled)
                        Button("Copy preserved text"){copy(item["text"] as? String ?? "")}
                    }
                    HStack{Button("Previous preserved drafts"){importOffset=max(0,importOffset-25);Task{await reload()}}.disabled(importOffset==0);Button("More preserved drafts"){importOffset+=25;Task{await reload()}}.disabled(importIssues.count<25)}
                }
            }
            HStack { Spacer(); Button("Refresh") { Task { await reload() } } }
            Text("Saved audio on this computer: \(ByteCountFormatter.string(fromByteCount:Int64(audioBytes),countStyle:.file))").font(.caption)
        }
    }
    private var diagnostics: some View {
        VStack(alignment:.leading,spacing:10) {
            Text("Audio encoding: built-in Opus / WebM\nMaximum recording: 10 minutes\nLocal save interval: 1 second\nOrdinary Dictate: whole recordings up to 40 seconds\nCleanup deadline: 8 seconds").textSelection(.enabled)
            Button("Recheck Voice") { Task { await reload() } }
            Button("Copy diagnostics") { copy("Polar Station Voice\nEncoder: built-in Opus/WebM\nAccount connected: \(status["signed_in"] as? Bool ?? false)\nMicrophone: \(permissionLabel)\nLimit: 10 minutes\nSave interval: 1 second\nCleanup deadline: 8 seconds") }
            Text("Diagnostics exclude audio, transcript content and credentials.").font(.caption)
        }
    }
    private var permissionLabel: String {
        microphonePermission.label
    }
    private var microphonePermission: MicrophonePermissionPresentation { .init(status: microphoneAuthorization) }
    private func request(_ value:[String:Any]) async -> [String:Any]? {
        guard let input = try? JSONSerialization.data(withJSONObject:value) else { return nil }
        let data = await client.request(input)
        guard let result = try? JSONSerialization.jsonObject(with:data) as? [String:Any] else { message = "Voice returned an invalid response"; return nil }
        guard result["ok"] as? Bool == true else { message = result["error"] as? String ?? "Voice request failed"; return nil }
        return result["payload"] as? [String:Any]
    }
    private func reload() async {
        guard !modeSaving else {return}
        defer { refreshMenuValues() }
        devices = AVCaptureDevice.devices(for: .audio)
        if section == "shortcut", let result = await request(["op":"shortcut_modes"]) { shortcutChoices = result["choices"] as? [[String:String]] ?? [] }
        if section == "transcription", let value = await request(["op":"voice_profiles"]) { profiles = value }
        if section == "transcription", let result = await request(["op":"transcription_modes"]) { transcriptionChoices = result["choices"] as? [[String:String]] ?? [] }
        if section == "account" || section == "home" { await accountObservation.read() }
        if ["home","learning"].contains(section), let result=await request(["op":"refine_learning"]){learning=result}
        if let result = await request(["op":"voice_settings"]), !modeSaving,
           (result["revision"] as? UInt64 ?? 0) >= (configuration["revision"] as? UInt64 ?? 0) {
            configuration=result
            applyEditableSettings(result)
            transcriptionMode=result["transcription_mode"] as? String ?? "realtime"
            outputMode=result["output_mode"] as? String ?? "refine"
            shortcut=result["shortcut_mac"] as? String ?? "Fn"
        }
        if section == "retention", let result=await request(["op":"import_issues","offset":importOffset,"limit":25]){importIssues=result["items"] as? [[String:Any]] ?? []}
        if section == "output", let result=await request(["op":"voice_output_modes"]){outputChoices=result["choices"] as? [[String:String]] ?? []}
        if section == "retention", let result = await request(["op":"usage"]), let usage=result["usage"] as? [String:Any] {audioBytes=usage["audio_bytes"] as? Int ?? 0;historyCount=usage["history_items"] as? Int ?? 0}
        if section == "retention", let result=await request(["op":"cleanup_preview"]){nextCleanupMS=(result["report"] as? [String:Any])?["next_at_ms"] as? Double}
    }
    private func applyEditableSettings(_ result:[String:Any]) {
        formBuffer.edits.observe(result["revision"] as? UInt64 ?? 0)
        if formBuffer.edits.replaces(.voiceTerms) {
            formBuffer.glossary=result["glossary"] as? String ?? ""
        }
        if formBuffer.edits.replaces(.voiceContext) { formBuffer.context=result["context"] as? Bool ?? true }
        if formBuffer.edits.replaces(.voice) {
            formBuffer.microphone=result["microphone"] as? String ?? ""
        }
        if formBuffer.edits.replaces(.voiceRetention) {
            let retention=result["retention"] as? [String:Any] ?? [:]
            formBuffer.retentionEnabled=retention["enabled"] as? Bool ?? true
            formBuffer.retentionDays=retention["days"] as? Int ?? 7
        }
    }
    private func saveSettings(_ proposed:[String:Any],section:SettingsEditInteraction.Section,success:String) async {
        let requestID=UUID().uuidString
        guard let expected=formBuffer.edits.begin(section,request:requestID) else{return}
        var submitted=proposed;submitted["revision"]=expected
        let saved=await request(["op":"voice_settings_update","settings":submitted])
        formBuffer.edits.complete(requestID,accepted:saved != nil,revision:saved?["revision"] as? UInt64)
        if let saved {
            configuration=saved;applyEditableSettings(saved);message=success
            NotificationCenter.default.post(name:Notification.Name("PolarStationVoiceSettingsChanged"),object:nil)
        }
    }
    private func updateLearning(enabled:Bool,retire:Int?=nil,clear:Bool=false) async {
        guard let preferences=learning["preferences"] as? [String:Any],let revision=preferences["revision"] else{return}
        if let result=await request(["op":"refine_learning_update","revision":revision,"enabled":enabled,"retire":retire as Any? ?? NSNull(),"clear":clear]){learning=result}
    }
    private func saveTranscriptionMode(_ mode:String) async {
        guard !modeSaving,mode != transcriptionMode,let revision=configuration["revision"] else {return}
        modeSaving=true;message="Saving transcription mode…";defer {modeSaving=false}
        if let saved=await request(["op":"voice_transcription_mode_update","revision":revision,"mode":mode]) {
            configuration=saved;applyEditableSettings(saved);transcriptionMode=saved["transcription_mode"] as? String ?? transcriptionMode
            message="Transcription mode saved · applies to the next recording"
            NotificationCenter.default.post(name:Notification.Name("PolarStationVoiceSettingsChanged"),object:nil)
        }
    }
    private func saveOutputMode(_ mode:String) async {
        guard configuration["output_mode"] as? String != mode else{return}
        if let saved=await request(["op":"voice_output_mode_update","mode":mode]){configuration=saved;outputMode=saved["output_mode"] as? String ?? outputMode;applyEditableSettings(saved);NotificationCenter.default.post(name:Notification.Name("PolarStationVoiceSettingsChanged"),object:nil)}
    }
    private func saveRetention() async {
        var proposed=configuration
        proposed["retention"]=["enabled":retentionEnabled,"days":retentionDays]
        await saveSettings(proposed,section:.voiceRetention,success:"Retention rule saved")
    }
    private func previewCleanup() async {if let result=await request(["op":"cleanup_preview"]){cleanupPreview=result;cleanupConfirmation=true}}
    private func saveField(_ key: String, _ value: Any) async {
        var proposed = configuration
        proposed[key] = value
        await saveSettings(proposed, section: key == "glossary" ? .voiceTerms : key == "context" ? .voiceContext : .voice, success: "Saved")
    }
    private func copy(_ text:String) { NSPasteboard.general.clearContents();NSPasteboard.general.setString(text,forType:.string) }
    private func platformAction(_ input:[String:Any]) {
        guard let platform else { message = "This action requires the native Polar Station window"; return }
        platform(input) { result in
            if let meter=result["level"] as? Double {level=meter;return}
            if let value=result["original"] as? String {testOriginal=value}
            if let value=result["cleaned"] as? String {testCleaned=value}
            message = result["message"] as? String ?? result["error"] as? String ?? "Done"
            if let text = result["text"] as? String { testText = text }
            if let state = result["test_status"] as? String { testStatus = state }
        }
    }
}
