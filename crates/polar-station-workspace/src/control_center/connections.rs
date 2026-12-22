//! Window-local Connections interaction. No I/O, credentials, or Workspace geometry.
use polar_station_settings::{CodexControlModeV1, CodexControlSettingsV1, CodexEndpointSettingsV1};
use polar_station_protocol::{ConnectionChangeV1, ConnectionsProjectionV1, HostExportBundleV1, HostImportPlanV1, HostImportDecisionV1, HostTransferRequestV1, HostTransferResponseV1};
mod transfer;
mod ssh;
mod keys;
pub(super) use keys::source_label;
mod inline_form;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Page {
    #[default]
    Connection,
    Polar,
    Codex,
}
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Selection {
    pub machine: String,
    pub page: Page,
    pub item: Option<String>,
}
impl Default for Selection {
    fn default() -> Self {
        Self {
            machine: "local".into(),
            page: Page::Connection,
            item: None,
        }
    }
}
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ConnectionsInput {
    RetrySetup { token: u64 },
    SshField { field: inline_form::Field, #[serde(default)] row: u64, #[serde(default)] value: String },
    SaveNameOnly,
    SaveFidoHandle,
    RestoreFidoHandle,
    ListKeys { source: polar_station_protocol::AgentSource },
    KeysResult { token:u64, #[serde(default)] keys:Vec<polar_station_protocol::AgentKey>, error:Option<String> },
    ChooseKey { identity:Option<polar_station_protocol::DeviceKey> },
    OpenKeyPicker,
    RecheckKeySource,
    SelectKeyCandidate { identity: polar_station_protocol::DeviceKey },
    ConfirmKeyChoice,
    InspectSshConfiguration,
    CloseSshConfiguration,
    SshConfigurationResult { token: u64, summary: Option<polar_ssh::SshConfigurationSummary>, error: Option<String> },
    OpenHardwareKeyForm,
    CloseHardwareKeyForm,
    RecheckCreatedHardwareKey,
    CheckHardwareKeyTypes { source: polar_ssh::HardwareKeySource },
    HardwareKeyTypesResult { token: u64, #[serde(default)] kinds: Vec<polar_ssh::HardwareKeyType>, error: Option<String> },
    CreateDeviceKey { key: polar_ssh::HardwareKeyRequest },
    TestSsh,
    ReplaceServerFingerprint,
    SshHostKeyDiscovered { token: u64, observation: polar_ssh::SshServerKeyObservation },
    DecideSshHostKey { token: u64, accept: bool },
    InstallReplacementSshKey,
    ConfirmPreviousSshKeyRemoval,
    CancelPreviousSshKeyRemoval,
    RevokePreviousSshKey,
    SshAuthorizationResult { token: u64, error: Option<String> },
    OpenSshLogin { route_profile: Option<polar_station_protocol::SshRouteProfileV1> },
    SshLoginPrepared { token: u64, setup: Option<polar_station_protocol::ToolSetupLaunchV1>, error: Option<String> },
    SetupStarted { token: u64, error: Option<String> },
    SetupExited { token: u64, exit_code: Option<u32> },
    OpenExisting,
    OpenSshLoginAt { index: Option<usize> },
    SshResult {
        token: u64,
        error: Option<String>,
        #[serde(default)] code: Option<String>,
        connected_address: Option<String>,
        #[serde(default)] used_key_fingerprint: Option<String>,
        #[serde(default)] host_identity: Option<Box<polar_ssh::SshHostIdentity>>,
        #[serde(default)] previous_host_identity: Option<Box<polar_ssh::SshHostIdentity>>,
        #[serde(default)] key_change: Option<polar_ssh::SshServerKeyChange>,
        #[serde(default)] apply_state: Option<polar_station_protocol::SshApplyStateV1>,
    },
    ExportHosts { target_ids: Vec<String> },
    ImportHosts { bundle: HostExportBundleV1 },
    CompareHostImport { source: polar_station_protocol::HostRefV1, target_id: String },
    ChooseHostImport { decision: HostImportDecisionV1 },
    ApplyHostImport,
    CancelHostImport,
    TransferComplete { token: u64, result: Option<HostTransferResponseV1>, error: Option<String> },
    Snapshot {
        facts: ConnectionsProjectionV1,
    },
    Navigate {
        selection: Selection,
    },
    CodexSnapshot {
        settings: CodexControlSettingsV1,
        owner: String,
    },
    EditCodex {
        machine: String,
        id: Option<String>,
    },
    RemoveCodex {
        machine: String,
        id: String,
    },
    DraftCodex {
        endpoint: CodexEndpointSettingsV1,
    },
    Edit {
        change: ConnectionChangeV1,
    },
    Draft {
        change: ConnectionChangeV1,
    },
    Save,
    Cancel,
    Close,
    Discard,
    KeepEditing,
    Complete {
        token: u64,
        error: Option<String>,
    },
}
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ConnectionsEffect {
    SetupResult { token: u64, status: super::tool_preparation::SetupStatus },
    SavedHost { machine: polar_station_protocol::MachineConnectionV1 },
    ReadCreatedHardwareKey { token:u64, key:polar_ssh::HardwareKeyRequest },
    SaveFidoHandle { token:u64, identity:polar_station_protocol::DeviceKey },
    RestoreFidoHandle { token:u64 },
    ListKeys { token:u64, source:polar_station_protocol::AgentSource, destination:String },
    InspectSshConfiguration { token: u64, destination: String },
    ListHardwareKeyTypes { token: u64, source: polar_ssh::HardwareKeySource },
    CreatePrivateKey { token: u64, key: polar_ssh::HardwareKeyRequest },
    PrepareHardwareKey { token: u64, key: polar_ssh::HardwareKeyRequest },
    NoteSshSetup { setup_id: String, phase: polar_station_protocol::SshSetupPhaseV1 },
    PrepareSshLogin { token: u64, machine: polar_station_protocol::MachineConnectionV1, trust_only: bool },
    LaunchSetup {replace_setup_id:Option<String>, token: u64, setup: polar_station_protocol::ToolSetupLaunchV1 },
    FocusSetup { setup_id: String },
    DiscoverSshHostKey { token: u64, machine: polar_station_protocol::MachineConnectionV1 },
    ConfirmSshHostKey { token: u64, title: String, detail: String, fingerprint: String, accept_label: String },
    TestSsh {
        token: u64,
        machine: polar_station_protocol::MachineConnectionV1,
        #[serde(skip_serializing_if = "Option::is_none")]
        expected_revision: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        confirmation: Option<polar_station_protocol::SshHostConfirmationV1>,
    },
    InstallReplacementSshKey { token: u64, machine: polar_station_protocol::MachineConnectionV1, expected_revision: String },
    RevokePreviousSshKey { token: u64, previous: polar_station_protocol::PreviousSshKeyV1, expected_revision: String },
    HostTransfer { token: u64, request: HostTransferRequestV1 },
    WriteHostExport { bundle: HostExportBundleV1 },
    SaveCodex {
        token: u64,
        expected_revision: u64,
        settings: CodexControlSettingsV1,
    },
    Save {
        token: u64,
        expected_revision: String,
        change: ConnectionChangeV1,
    },
    Close,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ConnectionsView {
    pub ssh_form: Option<inline_form::Form>,
    pub ssh_add: Option<ssh::AddView>,
    pub host_import_plan: Option<HostImportPlanV1>,
    pub host_import_decisions: Vec<HostImportDecisionV1>,
    pub host_import_can_apply: bool,
    pub selection: Selection,
    pub editing: bool,
    pub dirty: bool,
    pub revision_changed: bool,
    pub field_problem: Option<(String,String)>,
    pub pending: bool,
    pub confirm_discard: bool,
    pub message: Option<String>,
    pub draft: Option<ConnectionChangeV1>,
    pub facts: ConnectionsProjectionV1,
    pub codex_settings: Option<CodexControlSettingsV1>,
    pub codex_draft: Option<CodexEndpointSettingsV1>,
    pub save_label: String,
    pub discard_label: String,
    pub keep_label: String,
    pub confirmation: String,
}
#[derive(Debug, Clone)]
enum Destination {
    Selection(Selection),
    Close,
    Cancel,
}
#[derive(Debug)]
struct Draft {
    form: Option<inline_form::Form>,
    new_host_id: Option<String>,
    setup_route: Option<polar_station_protocol::SshRouteProfileV1>,
    preparation: super::tool_preparation::ToolPreparation,
    key_editor: keys::KeyEditor,
    identity_unselected: bool,
    bound_key: Option<polar_station_protocol::AgentKey>,
    bound_key_lookup: Option<u64>,
    suggested_key: Option<polar_station_protocol::DeviceKey>,
    ssh_check: ssh::Check,
    authorization: ssh::Authorization,
    setup_trusting: bool,
    retry_key: Option<polar_ssh::HardwareKeyRequest>,
    original: ConnectionChangeV1,
    change: ConnectionChangeV1,
    revision: String,
}
#[derive(Debug, Clone)]
struct CodexDraft {
    baseline: CodexControlSettingsV1,
    original: CodexEndpointSettingsV1,
    endpoint: CodexEndpointSettingsV1,
    existing: bool,
    remove: bool,
    owner: String,
}
impl CodexDraft {
    fn candidate(&self) -> Result<CodexControlSettingsV1, String> {
        let mut candidate = self.baseline.clone();
        let mut endpoint = self.endpoint.clone();
        if self.remove {
            candidate.endpoints.retain(|e| e.id != self.original.id);
            candidate.validate().map_err(|e| e.to_string())?;
            return Ok(candidate);
        }
        if !self.existing && candidate.endpoints.iter().any(|e| e.id == endpoint.id) {
            return Err("An endpoint with this ID already exists. Choose another ID.".into());
        }
        if endpoint.control_mode != CodexControlModeV1::RemoteHost {
            endpoint.owner_host_id = self.owner.clone();
            endpoint.peer_connection_ref = None;
            endpoint.remote_endpoint_id = None;
            endpoint.remote_target_id = None;
        } else {
            let connection = candidate
                .host_connections
                .iter()
                .find(|c| {
                    Some(&c.id) == endpoint.peer_connection_ref.as_ref()
                        && c.execution_credential_ref.is_some()
                })
                .ok_or("Select an authorized Station Host connection.")?;
            endpoint.owner_host_id = connection.host_id.clone();
            endpoint.socket_path.clear();
        }
        if self.existing {
            let saved = candidate
                .endpoints
                .iter_mut()
                .find(|e| e.id == self.original.id)
                .ok_or("This endpoint is no longer available.")?;
            *saved = endpoint;
        } else {
            candidate.endpoints.push(endpoint);
        }
        candidate
            .validate()
            .map_err(|e| format!("Settings were not saved: {e}. Your draft is retained."))?;
        Ok(candidate)
    }
}
#[derive(Debug, Default)]
pub struct ConnectionsEngine {
    // A Pane can outlive the form that launched it.
    setup_panes: std::collections::HashMap<u64, String>,
    transfer_bundle: Option<HostExportBundleV1>,
    transfer_plan: Option<HostImportPlanV1>,
    transfer_decisions: Vec<HostImportDecisionV1>,
    transfer_request: Option<HostTransferRequestV1>,
    facts: ConnectionsProjectionV1,
    // The SSH reply and the updated catalog travel on independent channels.
    saved_host: Option<ssh::SavedHost>,
    codex_settings: Option<CodexControlSettingsV1>,
    codex_owner: String,
    codex_draft: Option<CodexDraft>,
    selection: Selection,
    draft: Option<Draft>,
    next_token: u64,
    pending: Option<u64>,
    destination: Option<Destination>,
    message: Option<String>,
}
impl ConnectionsEngine {
    fn editing(&self) -> bool {
        self.draft.is_some() || self.codex_draft.is_some()
    }
    fn dirty(&self) -> bool {
        if let Some(d) = &self.codex_draft {
            return !d.existing || d.endpoint != d.original;
        }
        self.draft
            .as_ref()
            .is_some_and(|d| {
                // A suggestion populated while the empty form is visible is not an edit.
                match (&d.suggested_key, &d.change, &d.original) {
                    (Some(suggested), ConnectionChangeV1::SaveMachine { machine },
                        ConnectionChangeV1::SaveMachine { machine: original })
                        if machine.identity.as_ref() == Some(suggested) => {
                            let mut edited = machine.clone();
                            edited.identity = None;
                            &edited != original
                        }
                    _ => d.change != d.original,
                }
            })
    }
    fn field_problem(&self) -> Option<(&'static str,&'static str)> {
        match &self.draft.as_ref()?.change {
            ConnectionChangeV1::SaveMachine { machine } => {
                let profile = machine.route_profile.as_ref()?;
                if self.station_ssh_draft() && profile.0.managed_host_key().is_none() {
                    return profile.0.discovery_problem(&machine.destination);
                }
                profile.connection_problem(&machine.destination)
            }
            _ => None,
        }
    }
    pub fn view(&self) -> ConnectionsView {
        ConnectionsView {
            ssh_form: self.draft.as_ref().and_then(|draft| {
                let mut form = draft.form.clone()?;
                let ConnectionChangeV1::SaveMachine { machine } = &draft.change else { return Some(form); };
                form.jump_hosts = self.facts.machines.iter().filter(|other| {
                    other.id != machine.id && other.identity.is_some()
                        && other.route_profile.as_ref().is_some_and(|route| {
                            route.0.managed_host_key().is_some() && !route.0.uses_jump_hosts()
                        })
                }).map(|other| inline_form::JumpHostChoice {
                    id: other.id.clone(), label: other.display_name.clone(),
                }).collect();
                Some(form)
            }),
            ssh_add: self.ssh_add_view(),
            host_import_plan: self.transfer_plan.clone(),
            host_import_decisions: self.transfer_decisions.clone(),
            host_import_can_apply: self.can_apply_import(),
            selection: self.selection.clone(),
            editing: self.editing(),
            dirty: self.dirty(),
            revision_changed: self.draft.as_ref().is_some_and(|d| d.revision != self.facts.revision)
                || self.codex_draft.as_ref().zip(self.codex_settings.as_ref()).is_some_and(|(d, latest)| d.baseline.revision != latest.revision),
            field_problem: self.field_problem().map(|(key,text)| (key.into(),text.into())),
            pending: self.pending.is_some(),
            confirm_discard: self.destination.is_some() && self.pending.is_none(),
            message: self.message.clone(),
            draft: self.draft.as_ref().map(|d| d.change.clone()),
            facts: self.facts.clone(),
            codex_settings: self.codex_settings.clone(),
            codex_draft: self
                .codex_draft
                .as_ref()
                .filter(|d| !d.remove)
                .map(|d| d.endpoint.clone()),
            save_label: if self.pending.is_some() {
                "Saving…"
            } else {
                "Save"
            }
            .into(),
            discard_label: "Discard".into(),
            keep_label: "Keep editing".into(),
            confirmation: "Save changes before leaving this connection?".into(),
        }
    }
    pub fn dispatch(&mut self, input: ConnectionsInput) -> Vec<ConnectionsEffect> {
        if self.ssh_apply_pending() && !matches!(input, ConnectionsInput::Snapshot { .. } | ConnectionsInput::SshResult { .. }) {
            return vec![];
        }

        if matches!(input, ConnectionsInput::Close | ConnectionsInput::Cancel
            | ConnectionsInput::Edit { .. } | ConnectionsInput::Navigate { .. }) {
            self.saved_host = None;
        }
        if let Some(effects) = self.dispatch_transfer(&input) { return effects; }
        // Host refreshes and correlated results remain admissible while saving.
        match input {
            ConnectionsInput::InstallReplacementSshKey => return self.install_replacement_ssh_key(),
            ConnectionsInput::OpenKeyPicker => return self.open_key_picker(),
            ConnectionsInput::RecheckKeySource => return self.recheck_key_source(),
            ConnectionsInput::SelectKeyCandidate { identity } => {
                self.select_key_candidate(&identity);
                return vec![];
            }
            ConnectionsInput::ConfirmKeyChoice => {
                self.confirm_key_choice();
                return vec![];
            }
            ConnectionsInput::InspectSshConfiguration => return self.inspect_ssh_configuration(),
            ConnectionsInput::CloseSshConfiguration => {
                if let Some(draft) = self.draft.as_mut().filter(|draft| draft.key_editor.page() == keys::KeyPage::Choose) {
                    draft.key_editor = keys::KeyEditor::Host;
                }
                return vec![];
            }
            ConnectionsInput::SshConfigurationResult { token, summary, error } => {
                self.ssh_configuration_result(token, summary, error);
                return vec![];
            }
            ConnectionsInput::ConfirmPreviousSshKeyRemoval => {
                if let Some(previous) = self.previous_ssh_key().cloned() {
                    if let Some(draft) = &mut self.draft {
                        draft.authorization.confirmation = Some(previous);
                    }
                }
                return vec![];
            }
            ConnectionsInput::CancelPreviousSshKeyRemoval => {
                if let Some(draft) = &mut self.draft { draft.authorization.confirmation = None; }
                return vec![];
            }
            ConnectionsInput::RevokePreviousSshKey => return self.revoke_previous_ssh_key(),
            ConnectionsInput::SshAuthorizationResult { token, error } => return self.ssh_authorization_result(token, error),
            ConnectionsInput::RetrySetup { token } => {
                let Some(draft)=self.draft.as_mut() else {return vec![]};
                let Some(recheck)=draft.preparation.retry(token) else {return vec![]};
                if recheck {
                    let reading=draft.key_editor.creation().is_some();
                    let effects=if reading {self.recheck_created_key()} else {self.test_ssh(ssh::CheckPurpose::Test)};
                    if let Some(draft)=self.draft.as_mut().filter(|_|!effects.is_empty()) {draft.preparation.recheck();}
                    return effects;
                }
                if let Some(key)=draft.retry_key.clone() {return self.create_device_key(key)}
                let route=draft.setup_route.clone();
                return self.open_ssh_login(route);
            }
            ConnectionsInput::SetupStarted { token, error } => {
                let phase = if error.is_some() { polar_station_protocol::SshSetupPhaseV1::Interrupted } else { polar_station_protocol::SshSetupPhaseV1::Running };
                let setup = if error.is_some() { self.setup_panes.remove(&token) } else { self.setup_panes.get(&token).cloned() };
                let mut effects = self.ssh_preparation(|p, source| p.started(Some(source), token, error));
                if let Some(setup_id) = setup { effects.push(ConnectionsEffect::NoteSshSetup { setup_id, phase }); }
                return effects;
            }
            ConnectionsInput::SetupExited { token, exit_code } => {
                let phase = if exit_code == Some(0) { polar_station_protocol::SshSetupPhaseV1::Exited } else { polar_station_protocol::SshSetupPhaseV1::Interrupted };
                let mut effects = self.ssh_preparation(|p, source| p.exited(Some(source), token, exit_code));
                if let Some(setup_id) = self.setup_panes.remove(&token) { effects.push(ConnectionsEffect::NoteSshSetup { setup_id, phase }); }
                return effects;
            }
            ConnectionsInput::CodexSnapshot { settings, owner } => {
                self.codex_settings = Some(settings);
                self.codex_owner = owner;
                return vec![];
            }
            ConnectionsInput::Snapshot { facts } => {
                self.facts = facts;
                if !self.editing() && self.pending.is_none() {
                    self.normalize_selection();
                }
                return self.present_saved_host();
            }
            input @ ConnectionsInput::SshResult { .. } => {
                use super::tool_preparation::Verification;
                let ConnectionsInput::SshResult {token,error,key_change,..}=&input else {unreachable!()};
                let verdict=if error.is_none() && key_change.is_none() {Verification::Ready} else {Verification::Unknown};
                let status=self.draft.as_mut().filter(|draft| matches!(&draft.ssh_check,ssh::Check::Testing{token:t,..} if t==token))
                    .and_then(|draft|draft.preparation.verify(verdict));
                let mut effects=self.ssh_result(input);
                if let Some((token,status))=status {effects.push(ConnectionsEffect::SetupResult{token,status});}
                return effects;
            }
            ConnectionsInput::Complete { token, error } => {
                if self.pending != Some(token) {
                    return vec![];
                }
                self.pending = None;
                if let Some(error) = error {
                    if self.codex_draft.as_ref().is_some_and(|d| d.remove) {
                        self.codex_draft = None;
                    }
                    self.message = Some(error);
                    self.destination = None;
                    return vec![];
                }
                if let Some(draft) = self.codex_draft.take() {
                    self.selection.machine = draft.endpoint.execution_target_id;
                    self.selection.page = Page::Codex;
                    self.selection.item = Some(draft.endpoint.id);
                }
                if let Some(draft) = self.draft.take() {
                    match draft.change {
                        ConnectionChangeV1::SaveMachine { machine } if !machine.id.is_empty() => {
                            self.selection.machine = machine.id;
                            self.selection.page = Page::Connection;
                            self.selection.item = None;
                        }
                        ConnectionChangeV1::SavePolar { polar } => {
                            self.selection.machine = polar.execution_target_id;
                            self.selection.page = Page::Polar;
                            self.selection.item = (!polar.id.is_empty()).then_some(polar.id);
                        }
                        _ => {}
                    }
                }
                self.message = Some("Saved.".into());
                if let Some(next) = self.destination.take() {
                    return self.apply_destination(next);
                }
                self.normalize_selection();
                return vec![];
            }
            _ if self.pending.is_some() => return vec![],
            _ => {}
        }
        match input {
            ConnectionsInput::OpenSshLoginAt { index } => {
                let route = if let Some(i) = index {
                    let Some(profile) = self.ssh_machine().and_then(|(m,_)|m.route_profile.as_ref()) else {return vec![]};
                    let Some(address) = profile.0.addresses().get(i).cloned() else {return vec![]};
                    Some(polar_station_protocol::SshRouteProfileV1(polar_ssh::SshRouteProfile::Addresses {
                        addresses:vec![address], selection:polar_ssh::RouteSelection::FirstReady,
                        managed_host_key: None,
                        doh_providers:profile.0.providers().to_vec()
                    }))
                } else {None};
                return self.open_ssh_login(route);
            }
            ConnectionsInput::OpenSshLogin { route_profile } => return self.open_ssh_login(route_profile),
            ConnectionsInput::SshLoginPrepared { token, setup, error } => {
                return self.ssh_preparation(|p, source| {
                    if !p.matches(token) { return super::tool_preparation::PreparationOutcome::Ignored; }
                    p.complete(Some(source), setup.map(|setup| polar_station_protocol::SessionEditorResultV1::ToolsPrepared { setup }), error)
                });
            }
            ConnectionsInput::SaveFidoHandle => return self.transfer_handle(true),
            ConnectionsInput::RestoreFidoHandle => return self.transfer_handle(false),
            ConnectionsInput::ListKeys { source } => return self.list_keys(source),
            ConnectionsInput::KeysResult { token, keys, error } => {
                let reading=self.draft.as_ref().and_then(|d|d.key_editor.creation())
                    .is_some_and(|c| matches!(&c.attempt,keys::CreationAttempt::Reading{token:current,..} if *current==token));
                self.keys_result(token,keys,error);
                if let Some(draft)=self.draft.as_mut().filter(|_|reading) {
                    use super::tool_preparation::Verification;
                    let result=if draft.key_editor.creation().is_none(){Verification::Ready}else{Verification::Unknown};
                    if let Some((token,status))=draft.preparation.verify(result) {
                        return vec![ConnectionsEffect::SetupResult{token,status}];
                    }
                }
            },
            ConnectionsInput::ChooseKey { identity } => self.choose_key(identity),
            ConnectionsInput::OpenHardwareKeyForm => return self.open_hardware_key_form(),
            ConnectionsInput::CloseHardwareKeyForm => self.close_hardware_key_form(),
            ConnectionsInput::RecheckCreatedHardwareKey => return self.recheck_created_key(),
            ConnectionsInput::CheckHardwareKeyTypes { source } => return self.check_hardware_key_types(source),
            ConnectionsInput::HardwareKeyTypesResult { token, kinds, error } => self.hardware_key_types_result(token, &kinds, error),
            ConnectionsInput::CreateDeviceKey { key } => return self.create_device_key(key),
            ConnectionsInput::SaveNameOnly => {
                let Some(draft) = &self.draft else { return vec![] };
                let ConnectionChangeV1::SaveMachine { machine } = &draft.change else { return vec![] };
                if !self.can_save_name_only(machine) { return vec![]; }
                self.next_token += 1;
                self.pending = Some(self.next_token);
                return vec![ConnectionsEffect::Save { token: self.next_token, expected_revision: draft.revision.clone(),
                    change: ConnectionChangeV1::SaveNamedHost { host: polar_station_protocol::NamedHostV1 { id: draft.new_host_id.clone().unwrap_or_else(|| machine.id.clone()), display_name: machine.display_name.trim().into() } } }];
            }
            ConnectionsInput::ReplaceServerFingerprint => return self.replace_server_fingerprint(),
            ConnectionsInput::SshHostKeyDiscovered { token, observation } =>
                return self.review_server_key(token, observation),
            ConnectionsInput::DecideSshHostKey { token, accept } => return self.decide_server_key(token, accept),
            ConnectionsInput::TestSsh => return self.test_ssh(ssh::CheckPurpose::Test),
            ConnectionsInput::RemoveCodex { machine, id } => {
                if self.editing() {
                    return vec![];
                }
                self.dispatch(ConnectionsInput::EditCodex {
                    machine,
                    id: Some(id),
                });
                if let Some(draft) = &mut self.codex_draft {
                    draft.remove = true;
                }
                return self.dispatch(ConnectionsInput::Save);
            }
            ConnectionsInput::EditCodex { machine, id } => {
                if self.editing() {
                    return vec![];
                }
                let Some(settings) = &self.codex_settings else {
                    self.message = Some("Load app-server settings before editing.".into());
                    return vec![];
                };
                let endpoint = if let Some(id) = &id {
                    let Some(endpoint) = settings
                        .endpoints
                        .iter()
                        .find(|e| &e.id == id && e.execution_target_id == machine)
                    else {
                        self.message =
                            Some("This endpoint is no longer available on this machine.".into());
                        return vec![];
                    };
                    endpoint.clone()
                } else {
                    CodexEndpointSettingsV1 {
                        id: String::new(),
                        execution_target_id: machine.clone(),
                        control_mode: if machine == "local" {
                            CodexControlModeV1::Local
                        } else {
                            CodexControlModeV1::SshDirect
                        },
                        owner_host_id: self.codex_owner.clone(),
                        socket_path: String::new(),
                        peer_connection_ref: None,
                        remote_endpoint_id: None,
                        remote_target_id: None,
                    }
                };
                self.selection = Selection {
                    machine,
                    page: Page::Codex,
                    item: id.clone(),
                };
                self.codex_draft = Some(CodexDraft {
                    baseline: settings.clone(),
                    original: endpoint.clone(),
                    endpoint,
                    existing: id.is_some(),
                    remove: false,
                    owner: self.codex_owner.clone(),
                });
                self.message = None;
            }
            ConnectionsInput::DraftCodex { endpoint } => {
                if let Some(draft) = &mut self.codex_draft {
                    if endpoint.execution_target_id == draft.original.execution_target_id
                        && (!draft.existing || endpoint.id == draft.original.id)
                    {
                        draft.endpoint = endpoint;
                    }
                }
            }
            ConnectionsInput::Edit { change } => {
                if !self.editing() {
                    let new_host_id = matches!(&change, ConnectionChangeV1::SaveMachine { machine } if machine.id.is_empty())
                        .then(|| format!("machine-{}", polar_identity::generation::new_uuid_v4()));
                    let needs_key = self.facts.named_hosts.as_ref().is_some_and(|hosts| {
                        matches!(&change, ConnectionChangeV1::SaveMachine { machine }
                            if machine.identity.is_none() && (machine.id.is_empty()
                                || (machine.destination.is_empty() && hosts.iter().any(|host| host.id == machine.id))))
                    });
                    self.draft = Some(Draft {
                        form: match &change {ConnectionChangeV1::SaveMachine {machine} => Some(inline_form::Form::new(machine, needs_key)), _=>None},
                        new_host_id, setup_route:None,
                        preparation: Default::default(),
                        key_editor: Default::default(),
                        identity_unselected: needs_key,
                        bound_key: None,
                        bound_key_lookup: None,
                        suggested_key: None,
                        ssh_check: Default::default(),
                        authorization: Default::default(),
                        setup_trusting: false, retry_key: None,
                        original: change.clone(),
                        change,
                        revision: self.facts.revision.clone(),
                    });
                    self.message = None;
                    return self.load_bound_ssh_key();
                }
            }
            ConnectionsInput::SshField {field,row,value} => {
                if matches!(field, inline_form::Field::ManagedHostKey) && self.saved_server_key().is_some() {
                    return vec![];
                }
                let Some(draft)=self.draft.as_mut() else {return vec![]};
                let (Some(form),ConnectionChangeV1::SaveMachine{machine})=(&mut draft.form,&draft.original) else {return vec![]};
                if matches!(field, inline_form::Field::Backend) && draft.identity_unselected {
                    draft.bound_key_lookup = None;
                }
                form.update(field,row,value);
                let machine=form.candidate(machine);
                return self.dispatch(ConnectionsInput::Draft {change:ConnectionChangeV1::SaveMachine{machine}});
            }
            ConnectionsInput::Draft { mut change } => {
                if let Some(draft) = &mut self.draft {
                    // A field edit may not silently change the edited object's identity or kind.
                    if identity(&draft.change) == identity(&change) {
                        if let (ConnectionChangeV1::SaveMachine { machine: before }, ConnectionChangeV1::SaveMachine { machine: after }) = (&draft.change, &mut change) {
                            // Field controls edit address and name. Only ChooseKey changes the credential.
                            after.identity.clone_from(&before.identity);
                            after.clear_identity = before.clear_identity;
                            if before.destination != after.destination || before.route_profile != after.route_profile || before.identity != after.identity {
                                // Local public keys remain valid while the user types the address.
                                if draft.key_editor.creation().is_some() || draft.key_editor.picker().is_some_and(|picker|
                                    matches!(picker.source, None | Some(polar_ssh::AgentSource::OpenSsh))) {
                                    draft.key_editor = keys::KeyEditor::Host;
                                }
                                if after.identity.as_ref().is_some_and(|key| key.source == polar_ssh::AgentSource::OpenSsh) {
                                    draft.bound_key = None;
                                    draft.bound_key_lookup = None;
                                }
                                draft.setup_route = None;
                                draft.preparation = Default::default();
                                draft.ssh_check = Default::default();
                                draft.authorization = Default::default();
                                self.message = None;
                            }
                        }
                        draft.change = change;
                    }
                }
            }
            ConnectionsInput::OpenExisting => {
                if let Some(id) = self.ssh_add_view().and_then(|view| view.existing_host) {
                    self.draft = None;
                    self.destination = None;
                    return self.apply_destination(Destination::Selection(Selection { machine: id, page: Page::Connection, item: None }));
                }
            }
            ConnectionsInput::Navigate { selection } => {
                return self.leave(Destination::Selection(selection))
            }
            ConnectionsInput::Cancel => return self.leave(Destination::Cancel),
            ConnectionsInput::Close => return self.leave(Destination::Close),
            ConnectionsInput::KeepEditing => self.destination = None,
            ConnectionsInput::Discard => {
                if let Some(next) = self.destination.take() {
                    self.draft = None;
                    self.codex_draft = None;
                    return self.apply_destination(next);
                }
            }
            ConnectionsInput::Save => {
                if let Some(add) = self.ssh_add_view() {
                    if !add.enabled { return vec![]; }
                    if self.ssh_requires_login() { return self.apply_ssh(); }
                }
                if let Some((_, problem)) = self.field_problem() {
                    self.message = Some(problem.into());
                    self.destination = None;
                    return vec![];
                }
                if let Some(draft) = &self.codex_draft {
                    let settings = match draft.candidate() {
                        Ok(settings) => settings,
                        Err(error) => {
                            self.message = Some(error);
                            self.destination = None;
                            return vec![];
                        }
                    };
                    self.next_token += 1;
                    self.pending = Some(self.next_token);
                    self.message = None;
                    return vec![ConnectionsEffect::SaveCodex {
                        token: self.next_token,
                        expected_revision: draft.baseline.revision,
                        settings,
                    }];
                }
                if let Some(draft) = &self.draft {
                    if draft.revision.is_empty() {
                        self.message = Some(
                            "Connection settings have not loaded. Your draft is retained.".into(),
                        );
                        return vec![];
                    }
                    self.next_token += 1;
                    self.pending = Some(self.next_token);
                    self.message = None;
                    let mut change = draft.change.clone();
                    if let (Some(id), ConnectionChangeV1::SaveMachine { machine }) = (&draft.new_host_id, &mut change) {
                        machine.id.clone_from(id);
                    }
                    return vec![ConnectionsEffect::Save {
                        token: self.next_token,
                        expected_revision: draft.revision.clone(),
                        change,
                    }];
                }
            }
            ConnectionsInput::ExportHosts { .. } | ConnectionsInput::ImportHosts { .. }
            | ConnectionsInput::CompareHostImport { .. } | ConnectionsInput::ChooseHostImport { .. } | ConnectionsInput::ApplyHostImport
            | ConnectionsInput::CancelHostImport | ConnectionsInput::TransferComplete { .. }
            | ConnectionsInput::RetrySetup { .. } | ConnectionsInput::SetupStarted { .. } | ConnectionsInput::SetupExited { .. }
            | ConnectionsInput::Snapshot { .. }
            | ConnectionsInput::InstallReplacementSshKey
            | ConnectionsInput::OpenKeyPicker | ConnectionsInput::RecheckKeySource
            | ConnectionsInput::SelectKeyCandidate { .. } | ConnectionsInput::ConfirmKeyChoice
            | ConnectionsInput::InspectSshConfiguration | ConnectionsInput::CloseSshConfiguration | ConnectionsInput::SshConfigurationResult { .. }
            | ConnectionsInput::ConfirmPreviousSshKeyRemoval | ConnectionsInput::CancelPreviousSshKeyRemoval
            | ConnectionsInput::RevokePreviousSshKey | ConnectionsInput::SshAuthorizationResult { .. }
            | ConnectionsInput::CodexSnapshot { .. }
            | ConnectionsInput::SshResult { .. }
            | ConnectionsInput::Complete { .. } => unreachable!(),
        }
        vec![]
    }
    fn leave(&mut self, destination: Destination) -> Vec<ConnectionsEffect> {
        if self.editing() {
            if let Some(draft) = &mut self.draft {
                if draft.key_editor.creation().is_some() {
                    draft.preparation = Default::default();
                }
                draft.key_editor = keys::KeyEditor::Host;
                if let ssh::Check::Failed { repair_requested, .. } = &mut draft.ssh_check { *repair_requested = false; }
                if matches!(draft.ssh_check, ssh::Check::Testing { .. }) {
                    draft.ssh_check = ssh::Check::Unchecked;
                    self.message = None;
                }
            }
            if !self.dirty() {
                self.draft = None;
                self.codex_draft = None;
                return self.apply_destination(destination);
            }
            self.destination = Some(destination);
            vec![]
        } else {
            self.draft = None;
            self.apply_destination(destination)
        }
    }
    fn apply_destination(&mut self, destination: Destination) -> Vec<ConnectionsEffect> {
        self.destination = None;
        match destination {
            Destination::Selection(selection) => {
                self.selection = selection;
                self.message = None;
                self.normalize_selection();
                vec![]
            }
            Destination::Cancel => {
                self.message = None;
                self.normalize_selection();
                vec![]
            }
            Destination::Close => vec![ConnectionsEffect::Close],
        }
    }
    fn normalize_selection(&mut self) {
        if self.selection.machine != "local"
            && !self
                .facts
                .machines
                .iter()
                .any(|m| m.id == self.selection.machine)
        {
            self.selection = Selection::default();
        }
        if self.selection.page == Page::Polar
            && self.selection.item.as_ref().is_some_and(|id| {
                !self
                    .facts
                    .polar_instances
                    .iter()
                    .any(|p| &p.id == id && p.execution_target_id == self.selection.machine)
            })
        {
            self.selection.item = None;
        }
    }
}
fn identity(change: &ConnectionChangeV1) -> Value {
    match change {
        ConnectionChangeV1::SaveNamedHost { host } => json!(["named_host",host.id]),
        ConnectionChangeV1::SaveMachine { machine } => json!(["machine", machine.id]),
        ConnectionChangeV1::SavePolar { polar } => {
            json!(["polar", polar.id, polar.execution_target_id])
        }
        ConnectionChangeV1::RemoveMachine { id } => json!(["remove_machine", id]),
        ConnectionChangeV1::RemovePolar { id } => json!(["remove_polar", id]),
    }
}
