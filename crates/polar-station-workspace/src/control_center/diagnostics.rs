//! Pure readiness composition. Inputs are observations from existing owners;
//! this module does not perform checks, setup, authentication or I/O.
use polar_station_protocol::{
    ConnectionsProjectionV1, SessionTargetToolsV1,
    SetupAuthenticationV1 as Auth,
};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use super::settings_navigation::HostService;
use crate::dictate::ShortcutStatus;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DiagnosticHostConnection {
    #[default]
    Unknown,
    Connected,
    Offline,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct DiagnosticsFacts {
    pub host: DiagnosticHostConnection,
    pub connections: Option<ConnectionsProjectionV1>,
    #[serde(default)]
    pub tools: Vec<SessionTargetToolsV1>,
    #[serde(default)]
    pub requested: Vec<RequestedCapability>,
    #[serde(default)]
    pub codex_settings: Option<polar_station_settings::CodexControlSettingsV1>,
    #[serde(default)]
    pub inspection_supported: Option<bool>,
    /// None keeps the legacy all-host view. An empty set means no visible diagnostics.
    #[serde(default)]
    pub inspection_targets: Option<BTreeSet<String>>,
    #[serde(default)]
    pub voice: Option<VoiceDiagnosticsFacts>,
}

/// Observed platform permission only; reading this value never requests access.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DiagnosticPermission {
    #[default]
    Unknown,
    NotRequested,
    Granted,
    Denied,
    Restricted,
    NotRequired,
}

/// Existing capture/account/storage owners supply facts, not UI decisions.
/// An absent observation is unknown, never an absent dependency or permission denial.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct VoiceDiagnosticsFacts {
    pub setup_trial_verified: bool,
    pub enabled: bool,
    pub microphone: DiagnosticPermission,
    pub account_error: Option<String>,
    pub account_checking: bool,
    pub input_name: Option<String>,
    pub input_device: Option<polar_station_protocol::SessionToolStateV1>,
    pub account_signed_in: Option<bool>,
    pub direct_asr: bool,
    pub service_available: Option<bool>,
    pub external_input_requested: bool,
    pub external_input_permission: DiagnosticPermission,
    /// Present when the desktop combines global capture with external insertion.
    pub global_shortcut: Option<ShortcutStatus>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum VoiceSetupSection {
    Account,
    Microphone,
    Service,
    ExternalInput,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RequestedCapability {
    pub target_id: String,
    pub capability: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DiagnosticState {
    Ready,
    Missing,
    Unknown,
    Offline,
    NotEnabled,
    Busy,
    NeedsAttention,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum DiagnosticAction {
    ReconnectHost,
    AddMachineConnection,
    EditVoiceSetup {
        section: VoiceSetupSection,
    },
    RequestMicrophoneAccess,
    TryDictate,
    RetryDictateTrial { operation_id: String },
    OpenMicrophoneSettings,
    RequestExternalInputAccess,
    OpenExternalInputSettings,
    OpenDictationKeyboardSettings,
    FocusSetup { setup_id:String },
    PrepareTools {
        target_id: String,
        tmux: bool,
        codex: bool,
        codex_service: bool,
        claude: bool,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        claude_login: bool,
    },
    EditConnection {
        target_id: String,
    },
    EditPolarConnection {
        target_id: String,
        connection_id: String,
    },
    EditCodexEndpoint {
        target_id: String,
        endpoint_id: String,
    },
    ManageServices { target_id: String, section: HostService },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DiagnosticRow {
    pub id: String,
    pub title: String,
    pub state: DiagnosticState,
    pub detail: String,
    pub action: Option<DiagnosticAction>,
    pub action_label: Option<String>,
    /// Secondary line for a long explanation, never squeezed beside the title.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub explanation: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RemoteDiagnostics {
    pub id: String,
    pub name: String,
    pub rows: Vec<DiagnosticRow>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DictateSetupCard {
    #[serde(default)]
    pub verified: bool,
    pub saved_trial_id: Option<String>,
    pub account_checking: bool,
    pub status: String,
    pub hidden_rows: Vec<String>,
    pub primary_row: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DiagnosticsProjection {
    #[serde(default)]
    pub dictate_card: DictateSetupCard,
    pub local_title: String,
    pub remote_title: String,
    pub refresh_label: String,
    pub empty_remote_label: String,
    pub local: Vec<DiagnosticRow>,
    pub remote_setup: Vec<DiagnosticRow>,
    pub remote: Vec<RemoteDiagnostics>,
    #[serde(default)]
    pub remote_settings_hidden_rows: std::collections::BTreeSet<String>,
    #[serde(default)]
    pub capability_sections: BTreeMap<String, String>,
}

impl DictateSetupCard {
    pub(super) fn has_valid_receipt(&self, facts: &DiagnosticsFacts) -> bool {
        self.status == "Ready to try" && facts.voice.as_ref().is_some_and(|voice| voice.setup_trial_verified)
    }
}

pub fn project_diagnostics(facts: &DiagnosticsFacts) -> DiagnosticsProjection {
    use polar_station_protocol::ControlConnectionStatusV1 as Connection;
    let online = facts.host == DiagnosticHostConnection::Connected;
    let (host_state, host_detail, host_action) = match facts.host {
        DiagnosticHostConnection::Connected => (DiagnosticState::Ready, "Connected", None),
        DiagnosticHostConnection::Offline => (
            DiagnosticState::Offline,
            "Station Host is unreachable on this computer.",
            Some(DiagnosticAction::ReconnectHost),
        ),
        DiagnosticHostConnection::Unknown => (
            DiagnosticState::Unknown,
            "Station Host connection has not been checked.",
            Some(DiagnosticAction::ReconnectHost),
        ),
    };
    let mut local = vec![DiagnosticRow {
        id: "station_host".into(),
        title: "Station Host".into(),
        state: host_state,
        detail: host_detail.into(),
        action: host_action,
        action_label: None,
        explanation: online.then(|| "Running on this computer".into()),
    }];
    local.extend(tool_rows(facts, "local", "This computer", online));
    local.extend(voice_rows(facts, online));
    let mut remote_setup = vec![DiagnosticRow {
        id: "add_machine".into(),
        title: "Remote connections".into(),
        state: DiagnosticState::NotEnabled,
        detail: "Add a machine using the existing SSH connection settings.".into(),
        action: online.then_some(DiagnosticAction::AddMachineConnection),
        action_label: None, explanation: None,
    }];
    let mut remote = Vec::new();
    if let Some(connections) = &facts.connections {
        for machine in &connections.machines {
            let status = connections
                .machine_statuses
                .iter()
                .find(|s| s.id == machine.id)
                .map(|s| s.connection.status);
            let reachable = online && status == Some(Connection::Connected);
            let state = if !online {
                DiagnosticState::Unknown
            } else {
                match status {
                    Some(Connection::Connected) => DiagnosticState::Ready,
                    Some(Connection::Connecting | Connection::Recovering) => DiagnosticState::Busy,
                    Some(Connection::Offline) => DiagnosticState::Offline,
                    Some(Connection::Partial | Connection::Inactive) | None => {
                        DiagnosticState::Unknown
                    }
                }
            };
            let detail = if !online {
                "Station Host is unreachable; remote status is unknown.".to_owned()
            } else {
                connections
                    .machine_statuses
                    .iter()
                    .find(|s| s.id == machine.id)
                    .map(|s| s.connection.accessibility_label.clone())
                    .unwrap_or_else(|| "Connection has not been checked.".into())
            };
            let mut rows = vec![DiagnosticRow {
                id: "connection".into(),
                title: "SSH connection".into(),
                state,
                detail,
                action: Some(DiagnosticAction::EditConnection {
                    target_id: machine.id.clone(),
                }),
                action_label: None, explanation: None,
            }];
            rows.extend(tool_rows(facts, &machine.id, &machine.display_name, reachable));
            remote.push(RemoteDiagnostics {
                id: machine.id.clone(),
                name: machine.display_name.clone(),
                rows,
            });
        }
        for polar in connections.polar_instances.iter().filter(|_| facts.inspection_targets.is_none()) {
            let row = DiagnosticRow {
                id: format!("polar:{}", polar.id),
                title: format!("Polar connection: {}", polar.display_name),
                state: DiagnosticState::Unknown,
                detail: "Connection has not been verified.".into(),
                action: Some(DiagnosticAction::EditPolarConnection {
                    target_id: polar.execution_target_id.clone(),
                    connection_id: polar.id.clone(),
                }),
                action_label: None, explanation: None,
            };
            if polar.execution_target_id == "local" {
                local.push(row)
            } else {
                let host = remote
                    .iter_mut()
                    .find(|r| r.id == polar.execution_target_id);
                if let Some(host) = host {
                    host.rows.push(row)
                } else {
                    remote.push(RemoteDiagnostics {
                        id: polar.execution_target_id.clone(),
                        name: polar.execution_target_id.clone(),
                        rows: vec![row],
                    });
                }
            }
        }
    }
    if let Some(settings) = facts.codex_settings.as_ref().filter(|_| facts.inspection_targets.is_none()) {
        use polar_station_settings::CodexControlModeV1 as Mode;
        for endpoint in &settings.endpoints {
            let (id, name, detail) = match endpoint.control_mode {
                Mode::Local => (
                    "local".to_owned(),
                    "This computer".to_owned(),
                    "Local Codex App Server status is not verified.",
                ),
                Mode::SshDirect => (
                    endpoint.execution_target_id.clone(),
                    endpoint.execution_target_id.clone(),
                    "SSH Codex App Server status is not verified.",
                ),
                Mode::RemoteHost => (
                    format!("station:{}", endpoint.owner_host_id),
                    endpoint.owner_host_id.clone(),
                    "Remote Station Host Codex endpoint status is not verified.",
                ),
            };
            let row = DiagnosticRow {
                id: format!("codex_endpoint:{}", endpoint.id),
                title: format!("Codex endpoint: {}", endpoint.id),
                state: if settings.enabled {
                    DiagnosticState::Unknown
                } else {
                    DiagnosticState::NotEnabled
                },
                detail: detail.into(),
                action: Some(DiagnosticAction::EditCodexEndpoint {
                    target_id: endpoint.execution_target_id.clone(),
                    endpoint_id: endpoint.id.clone(),
                }),
                action_label: None, explanation: None,
            };
            if id == "local" {
                local.push(row)
            } else if let Some(host) = remote.iter_mut().find(|host| host.id == id) {
                host.rows.push(row)
            } else {
                remote.push(RemoteDiagnostics {
                    id,
                    name,
                    rows: vec![row],
                });
            }
        }
    }
    for row in local
        .iter_mut()
        .chain(remote_setup.iter_mut())
        .chain(remote.iter_mut().flat_map(|host| host.rows.iter_mut()))
    {
        if row.action_label.is_some() { continue; }
        row.action_label = row.action.as_ref().map(|action| {
            match action {
                DiagnosticAction::ReconnectHost => "Retry connection",
                DiagnosticAction::AddMachineConnection => "Add remote host",
                DiagnosticAction::EditVoiceSetup {
                    section: VoiceSetupSection::Account,
                } => "Account settings",
                DiagnosticAction::EditVoiceSetup {
                    section: VoiceSetupSection::Microphone,
                } => "Input device settings",
                DiagnosticAction::EditVoiceSetup {
                    section: VoiceSetupSection::Service,
                } => "Voice service settings",
                DiagnosticAction::EditVoiceSetup {
                    section: VoiceSetupSection::ExternalInput,
                } => "External input settings",
                DiagnosticAction::TryDictate => "Try Dictate",
                DiagnosticAction::RetryDictateTrial { .. } => "Retry transcription",
                DiagnosticAction::RequestMicrophoneAccess => "Request microphone access",
                DiagnosticAction::OpenMicrophoneSettings => "Open microphone settings",
                DiagnosticAction::RequestExternalInputAccess => "Allow external input",
                DiagnosticAction::OpenExternalInputSettings => "Open external input permissions",
                DiagnosticAction::OpenDictationKeyboardSettings => "Open Keyboard Settings…",
                DiagnosticAction::FocusSetup { .. } => "Show setup Pane",
                DiagnosticAction::PrepareTools { tmux: true, .. } => "Setup",
                DiagnosticAction::PrepareTools { codex: true, .. } => "Install Codex",
                DiagnosticAction::PrepareTools { claude: true, .. } => "Install Claude",
                DiagnosticAction::PrepareTools { .. } => "Set up tools",
                DiagnosticAction::EditConnection { .. }
                | DiagnosticAction::EditPolarConnection { .. } => "Connection settings",
                DiagnosticAction::EditCodexEndpoint { .. } => "Codex settings",
                DiagnosticAction::ManageServices { section, .. } => section.label(),
            }
            .into()
        });
    }
    let mut capability_sections = BTreeMap::new();
    for rows in std::iter::once(&mut local).chain(remote.iter_mut().map(|host| &mut host.rows)) {
        project_capability_sections(rows, &mut capability_sections, facts.voice.as_ref().is_some_and(|v| v.global_shortcut.is_some()));
    }
    let mut card = DictateSetupCard { status: "Ready to try".into(), ..Default::default() };
    for row in &mut local {
        let blocked = matches!(row.state, DiagnosticState::NeedsAttention | DiagnosticState::NotEnabled | DiagnosticState::Missing | DiagnosticState::Offline);
        let status = match row.id.as_str() {
            "voice_microphone" => "Microphone access needed",
            "voice_input_device" => "Microphone unavailable",
            "voice_account" => "Account needed",
            "voice_service" => "Voice service unavailable",
            _ => continue,
        };
        if blocked && card.primary_row.is_none() {
            card.status = status.into();
            card.primary_row = Some(row.id.clone());
        }
        match row.id.as_str() {
            "voice_microphone" | "voice_service" if row.state == DiagnosticState::Ready => card.hidden_rows.push(row.id.clone()),
            "voice_input_device" => {
                row.title = "Microphone".into();
                if let Some(name) = facts.voice.as_ref().and_then(|facts| facts.input_name.as_ref()) { row.detail.clone_from(name); }
                row.action_label = Some(if blocked { "Change input" } else { "Change" }.into());
            }
            "voice_account" => {
                row.title = "Account".into();
                if row.state == DiagnosticState::Ready { row.detail = "Account connected".into(); }
                if let Some(voice) = &facts.voice {
                    card.account_checking = voice.account_checking;
                    if let Some(error) = &voice.account_error { row.detail.push('\n'); row.detail.push_str(error); }
                }
                row.action_label = (row.state != DiagnosticState::Ready).then(|| "Account settings".into());
            }
            _ => {}
        }
    }
    if card.primary_row.is_none() && local.iter().any(|row|
        matches!(row.id.as_str(), "voice_microphone" | "voice_input_device" | "voice_account" | "voice_service")
        && row.state == DiagnosticState::Unknown)
    { card.status = "Not tested".into(); }
    if !online && card.primary_row.is_none() {
        card.status = "Station Host unavailable".into();
    } else if let Some(trial) = local.iter_mut().find(|row| row.id == "voice_trial") {
        if card.primary_row.is_some() {
            trial.action = None;
            trial.action_label = None;
            card.hidden_rows.push(trial.id.clone());
        } else {
            card.primary_row = Some(trial.id.clone());
            trial.detail.clear();
        }
    }
    let remote_settings_hidden_rows = remote.iter().flat_map(|host| &host.rows)
        .filter(|row| matches!(row.action, Some(DiagnosticAction::EditConnection { .. }
            | DiagnosticAction::EditCodexEndpoint { .. } | DiagnosticAction::EditPolarConnection { .. })))
        .map(|row| row.id.clone())
        .collect();
    DiagnosticsProjection {
        dictate_card: card,
        local_title: "Local Diagnostics".into(),
        remote_title: "Remote Hosts".into(),
        refresh_label: "Refresh".into(),
        empty_remote_label: "No remote hosts configured.".into(),
        local,
        remote_setup,
        remote,
        remote_settings_hidden_rows,
        capability_sections,
    }
}

/// A service list is scoped to the inspected machine, including this computer.
/// The standalone legacy directory still exposes individual endpoint editors.
fn append_service_links(rows: &mut Vec<DiagnosticRow>, facts: &DiagnosticsFacts, target: &str) {
    let instances = facts.connections.iter().flat_map(|c| &c.polar_instances)
        .filter(|instance| instance.execution_target_id == target).count();
    for (section, id, detail) in [
        (HostService::Codex, "manage_endpoints", String::new()),
        (HostService::Polar, "manage_instances", match instances {
            0 => String::new(), 1 => "1 instance".into(), n => format!("{n} instances"),
        })
    ] {
        rows.push(DiagnosticRow { id:id.into(), title:String::new(), state:DiagnosticState::Unknown, detail,
            action:Some(DiagnosticAction::ManageServices {target_id:target.into(), section}), action_label:None, explanation:None });
    }
}

fn project_capability_sections(
    rows: &mut [DiagnosticRow],
    sections: &mut BTreeMap<String, String>,
    global_dictation: bool,
) {
    const CODEX: u8 = 4;
    const CLAUDE: u8 = 5;
    const DICTATE: u8 = 8;
    let order = |id: &str| match id {
        "station_host" => 0,
        "connection" => 1,
        "tmux" => 3,
        "codex" | "codex_auth" | "codex_server" | "manage_endpoints" => CODEX,
        "manage_instances" => 7,
        "claude" | "claude_auth" => CLAUDE,
        "voice_external_input" if !global_dictation => 7,
        id if id.starts_with("voice_") => DICTATE,
        _ => 7,
    };
    rows.sort_by_key(|row| order(&row.id));
    for row in rows {
        let section = match order(&row.id) {
            CODEX => "Codex",
            CLAUDE => "Claude Code",
            DICTATE => "Dictate",
            7 if row.id == "manage_instances" => "Polar",
            3 => "Terminal",
            _ => continue,
        };
        sections.entry(row.id.clone()).or_insert_with(|| section.into());
        match row.id.as_str() {
            "codex" | "claude" => row.title = "CLI".into(),
            "codex_auth" | "claude_auth" => row.title = "Account".into(),
            "codex_server" => row.title = "App Server".into(),
            "voice_trial" => row.title = "Recording test".into(),
            _ => {}
        }
    }
}

fn voice_rows(facts: &DiagnosticsFacts, host_online: bool) -> Vec<DiagnosticRow> {
    use polar_station_protocol::SessionToolStateV1 as Tool;
    let empty = VoiceDiagnosticsFacts::default();
    let voice = facts.voice.as_ref().unwrap_or(&empty);
    let required = voice.enabled
        || facts
            .requested
            .iter()
            .any(|r| r.target_id == "local" && r.capability == "dictate");
    let mut microphone = permission_row(
        "voice_microphone",
        "Microphone permission",
        voice.microphone,
        required,
        false,
    );
    if voice.global_shortcut.is_some() && microphone.action == Some(DiagnosticAction::RequestMicrophoneAccess) {
        microphone.action_label = Some("Allow Microphone".into());
    }
    let mut rows = vec![microphone];
    if let Some(shortcut) = voice.global_shortcut {
        rows.push(global_dictation_row(voice, shortcut));
    }
    let (state, detail) = match voice.input_device {
        Some(Tool::Available) => (DiagnosticState::Ready, "The selected microphone is available."),
        Some(Tool::Missing) => (missing_state(required), "The selected audio input is unavailable. Select a connected microphone or the system default."),
        Some(Tool::Unavailable) => (DiagnosticState::Unknown, "Audio input devices could not be inspected."),
        None => (DiagnosticState::Unknown, "Audio input devices have not been checked."),
    };
    rows.push(DiagnosticRow {
        id: "voice_input_device".into(),
        title: "Audio input".into(),
        state,
        detail: detail.into(),
        action: Some(DiagnosticAction::EditVoiceSetup {
            section: VoiceSetupSection::Microphone,
        }),
        action_label: None, explanation: None,
    });
    for (id,title,observation,section,ready,missing) in [
        ("voice_account","Dictate account",voice.account_signed_in,VoiceSetupSection::Account,
         "An account is connected. Transcription has not been tested.",
         "Connect an account to transcribe recordings. No Codex command-line installation is required."),
        ("voice_service","Voice service",voice.service_available,VoiceSetupSection::Service,
         "The local Voice service is available.",
         "The local Voice service is unavailable. Check its setup before recording."),
    ] {
        if id == "voice_account" && voice.direct_asr && host_online {
            rows.push(DiagnosticRow {
                id:id.into(), title:"Transcription API".into(), state:DiagnosticState::Ready,
                detail:"Direct API selected. Run a recording to test transcription. Account editing still requires sign-in.".into(),
                action:None, action_label:None, explanation:None,
            });
            continue;
        }
        let (state,detail) = match observation.filter(|_|host_online) {
            Some(true)=>(DiagnosticState::Ready,ready),
            Some(false)=>(missing_state(required),missing),
            None=>(DiagnosticState::Unknown,if host_online {"Not checked on this computer."}else{"Station Host is unreachable; current service status is unknown."}),
        };
        rows.push(DiagnosticRow {id:id.into(),title:title.into(),state,detail:detail.into(),action:Some(DiagnosticAction::EditVoiceSetup {section}),action_label:None, explanation:None});
    }
    if host_online {
        rows.push(DiagnosticRow {
            id: "voice_trial".into(), title: "Dictate".into(), state: DiagnosticState::Unknown,
            detail: "Not tested. Say a short sentence to check recording and transcription.".into(),
            action: Some(DiagnosticAction::TryDictate), action_label: None, explanation: None,
        });
    }
    if voice.external_input_requested && voice.global_shortcut.is_none() {
        rows.push(permission_row(
            "voice_external_input",
            "External input permission",
            voice.external_input_permission,
            true,
            true,
        ));
    }
    rows
}

/// Optional: this row never participates in the local recording prerequisites.
fn global_dictation_row(voice: &VoiceDiagnosticsFacts, shortcut: ShortcutStatus) -> DiagnosticRow {
    use DiagnosticAction as Action;
    use DiagnosticPermission as Permission;
    const HELP: &str = "Use a shortcut to start dictation in another app and insert the transcript into the active text field.";
    let mut row = DiagnosticRow {
        id: "voice_external_input".into(),
        title: "Global dictation · Optional".into(),
        state: DiagnosticState::NotEnabled,
        detail: HELP.into(),
        action: None,
        action_label: None,
        explanation: None,
    };
    let (action, label) = match (voice.microphone, voice.external_input_permission, shortcut) {
        (Permission::Restricted, _, _) | (_, Permission::Restricted, _) => {
            row.explanation = Some("Access is restricted by macOS.".into());
            return row;
        }
        (Permission::Denied, _, _) => (Action::OpenMicrophoneSettings, "Open microphone settings"),
        (Permission::Granted, Permission::Denied, _) => {
            (Action::OpenExternalInputSettings, "Open Accessibility Settings…")
        }
        (Permission::Granted, Permission::Granted, ShortcutStatus::Ready) => {
            row.state = DiagnosticState::Ready;
            row.detail.clear();
            return row;
        }
        (Permission::Granted, Permission::Granted, ShortcutStatus::FnSetupRequired) => {
            row.explanation = Some(shortcut.label().into());
            (Action::OpenDictationKeyboardSettings, "Open Keyboard Settings…")
        }
        (Permission::Granted, Permission::Granted, _) => {
            row.explanation = Some(shortcut.label().into());
            (Action::RequestExternalInputAccess, "Retry shortcut")
        }
        _ => (Action::RequestExternalInputAccess, "Enable Global Dictation…"),
    };
    row.action = Some(action);
    row.action_label = Some(label.into());
    row
}

fn missing_state(required: bool) -> DiagnosticState {
    if required {
        DiagnosticState::NeedsAttention
    } else {
        DiagnosticState::NotEnabled
    }
}

fn permission_row(
    id: &str,
    title: &str,
    permission: DiagnosticPermission,
    required: bool,
    external: bool,
) -> DiagnosticRow {
    let request = if external {
        DiagnosticAction::RequestExternalInputAccess
    } else {
        DiagnosticAction::RequestMicrophoneAccess
    };
    let settings = if external {
        DiagnosticAction::OpenExternalInputSettings
    } else {
        DiagnosticAction::OpenMicrophoneSettings
    };
    let (state, detail, action) = match permission {
        DiagnosticPermission::Granted => (DiagnosticState::Ready, "Permission is granted.", None),
        DiagnosticPermission::NotRequired => (
            DiagnosticState::Ready,
            "This platform does not require this permission.",
            None,
        ),
        DiagnosticPermission::NotRequested => (
            missing_state(required),
            if external {
                "Allow inserting into other applications. Polar Station internal input remains available."
            } else {
                "Microphone access has not been requested. Grant access before recording."
            },
            Some(request),
        ),
        DiagnosticPermission::Denied => (
            missing_state(required),
            if external {
                "External input permission is off. Enable it in system settings; Polar Station internal input remains available."
            } else {
                "Microphone permission is off. Allow Polar Station in the system microphone settings."
            },
            Some(settings),
        ),
        DiagnosticPermission::Restricted => (
            missing_state(required),
            if external {
                "System restrictions prevent external input; Polar Station internal input remains available."
            } else {
                "System restrictions prevent microphone access. The application cannot change this restriction."
            },
            None,
        ),
        DiagnosticPermission::Unknown => (
            DiagnosticState::Unknown,
            "Permission has not been checked.",
            None,
        ),
    };
    DiagnosticRow {
        id: id.into(),
        title: title.into(),
        state,
        detail: detail.into(),
        action,
        action_label: None, explanation: None,
    }
}

fn tool_rows(facts: &DiagnosticsFacts, target: &str, name: &str, reachable: bool) -> Vec<DiagnosticRow> {
    use polar_station_protocol::SessionToolStateV1 as Tool;
    let tools = if reachable {
        facts.tools.iter().find(|t| t.execution_target_id == target)
    } else {
        None
    };
    let mut rows = Vec::new();
    for (id, title, state, optional) in [
        ("tmux", "tmux", tools.map(|t| t.tmux), false),
        ("codex", "Codex", tools.map(|t| t.codex), true),
        ("claude", "Claude Code", tools.and_then(|t| t.claude), true),
    ] {
        // A configured endpoint or an enabled controller is not an install request.
        let required = !optional || facts.requested.iter()
            .any(|r| r.target_id == target && r.capability == id);
        let (state, detail, action) = match state {
            Some(Tool::Available) if id == "tmux" => {
                use polar_station_protocol::TmuxSetupV1;
                let setup = || tools.filter(|t| t.native_setup).map(|_| DiagnosticAction::PrepareTools {
                    target_id: target.into(), tmux: true, codex: false, codex_service: false,
                    claude: false, claude_login: false,
                });
                match tools.and_then(|t| t.tmux_setup) {
                    Some(TmuxSetupV1::NeedsSetup) => (DiagnosticState::NeedsAttention, "Needs setup", setup()),
                    Some(TmuxSetupV1::PendingSwitch) => (DiagnosticState::Ready, "Pending switch", setup()),
                    _ => (DiagnosticState::Ready, "Ready", None),
                }
            }
            Some(Tool::Available) => (DiagnosticState::Ready, "Installed", None),
            Some(Tool::Missing) => (
                if !required {
                    DiagnosticState::NotEnabled
                } else {
                    DiagnosticState::Missing
                },
                if id == "tmux" {
                    "Missing"
                } else if tools.is_some_and(|tool|tool.native_setup) && !required {
                    "Optional"
                } else {
                    "Not installed"
                },
                tools.filter(|tool|tool.native_setup).map(|_|DiagnosticAction::PrepareTools {
                    target_id: target.into(),
                    tmux: id == "tmux",
                    codex: id == "codex",
                    codex_service: false,
                    claude: id == "claude",
                    claude_login: false,
                }),
            ),
            Some(Tool::Unavailable) => (
                DiagnosticState::Unknown,
                "Could not check this executable on the selected machine.",
                None,
            ),
            None if reachable
                && (facts.inspection_supported == Some(false)
                    || (id == "claude" && tools.is_some())) =>
            {
                (
                    DiagnosticState::Unknown,
                    "This Host does not advertise this check; update the Host.",
                    None,
                )
            }
            None => (
                DiagnosticState::Unknown,
                "Not checked",
                None,
            ),
        };
        rows.push(DiagnosticRow {
            id: id.into(),
            title: title.into(),
            state,
            detail: detail.into(),
            action,
            action_label: None, explanation: None,
        });
    }
    if let Some(tools) = tools.filter(|_| reachable) {
        let checks = tools.setup_checks.as_ref();
        let codex_auth = checks.and_then(|checks| checks.codex_auth);
        let codex_server = checks.and_then(|checks| checks.codex_server_ready);
        let claude_auth = checks.and_then(|checks| checks.claude_auth);
        let repair_codex = (tools.native_setup && tools.codex_control_enabled && tools.codex == Tool::Available)
            .then(|| DiagnosticAction::PrepareTools {
                target_id: target.into(), tmux: false, codex: true, codex_service: true,
                claude: false, claude_login: false,
            });
        // Signing in also prepares the daemon. Offer that request only once in Codex.
        let (sign_in, start_server) = if codex_auth == Some(Auth::SignInRequired) {
            (repair_codex, None)
        } else if codex_server == Some(false) {
            (None, repair_codex)
        } else {
            (None, None)
        };
        rows.push(authentication_row("codex_auth", "Codex account", codex_auth, sign_in));
        let (state, detail) = match codex_server {
            Some(true) => (DiagnosticState::Ready, "Connected"),
            Some(false) => (DiagnosticState::NeedsAttention, "Could not connect to the default App Server."),
            None => (DiagnosticState::Unknown, "Not checked"),
        };
        rows.push(DiagnosticRow {
            id: "codex_server".into(), title: "Codex App Server".into(), state, detail: detail.into(),
            action_label: start_server.as_ref().map(|_| "Set up App Server".into()),
            action: start_server, explanation: None,
        });
        let claude_login = (tools.native_setup && claude_auth == Some(Auth::SignInRequired))
            .then(|| DiagnosticAction::PrepareTools {
                target_id: target.into(), tmux: false, codex: false, codex_service: false,
                claude: true, claude_login: true,
            });
        rows.push(authentication_row("claude_auth", "Claude authentication", claude_auth, claude_login));
        if tools.codex == Tool::Missing {
            rows.retain(|row| !matches!(row.id.as_str(), "codex_auth" | "codex_server"));
        }
        if tools.claude == Some(Tool::Missing) {
            rows.retain(|row| row.id != "claude_auth");
        }
    } else {
        for id in ["codex_auth", "codex_server", "claude_auth"] {
            rows.push(DiagnosticRow {
                id: id.into(), title: String::new(), state: DiagnosticState::Unknown,
                detail: "Not checked".into(), explanation: None, action: None, action_label: None,
            });
        }
    }
    for row in &mut rows {
        if row.state == DiagnosticState::Unknown && row.detail != "Not checked" {
            row.explanation = Some(std::mem::replace(&mut row.detail, "Not checked".into()));
        } else if row.id == "codex_server" && row.state == DiagnosticState::NeedsAttention {
            let reason = std::mem::replace(&mut row.detail, "Unavailable".into());
            row.explanation.get_or_insert(reason);
        } else if matches!(row.state, DiagnosticState::Missing | DiagnosticState::NotEnabled) {
            if tools.is_some_and(|tool| !tool.native_setup) {
                row.explanation = Some("Update this Station Host to install in an interactive Shell Pane.".into());
            } else if row.id == "tmux" && tools.is_some_and(|t|t.tmux_setup.is_none()) {
                let size = tools.and_then(|tool| tool.setup_checks.as_ref())
                    .and_then(|checks| checks.tmux_archive_bytes)
                    .map(|bytes| format!(" · {:.1} MiB", bytes as f64 / 1_048_576.0))
                    .unwrap_or_default();
                let machine = if target == "local" { "this computer" } else { name };
                row.explanation = Some(format!("Required for Shell on {machine}{size}."));
            }
        }
    }
    if facts.inspection_targets.is_some() {
        append_service_links(&mut rows, facts, target);
    }
    rows
}

fn authentication_row(
    id: &str,
    title: &str,
    observation: Option<Auth>,
    action: Option<DiagnosticAction>,
) -> DiagnosticRow {
    let (state, detail) = match observation {
        Some(Auth::Ready) => (DiagnosticState::Ready, "Signed in"),
        Some(Auth::SignInRequired) => (DiagnosticState::NeedsAttention, "Sign in required"),
        Some(Auth::Unsupported) => (DiagnosticState::Unknown, "This CLI does not support the account check."),
        Some(Auth::CheckFailed) => (DiagnosticState::Unknown, "Could not check account status on this machine."),
        None => (DiagnosticState::Unknown, "Not checked"),
    };
    let action_label = action.as_ref().map(|_| {
        if id == "claude_auth" { "Sign in to Claude" } else { "Sign in to Codex" }.into()
    });
    DiagnosticRow {
        id: id.into(), title: title.into(), state, detail: detail.into(), action, action_label, explanation: None,
    }
}




