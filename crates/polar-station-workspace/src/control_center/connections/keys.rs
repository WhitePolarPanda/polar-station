//! The editor chooses public identities. Only the local Host talks to agents.
use super::{ConnectionChangeV1, ConnectionsEffect, ConnectionsEngine};
use polar_ssh::{HardwareKeyRequest, HardwareKeySource, HardwareKeyType};
use polar_station_protocol::{AgentKey, AgentSource, DeviceKey};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct KeySourceOption {
    source: Option<AgentSource>,
    label: String,
}

pub(in crate::control_center) fn source_label(source: Option<AgentSource>) -> &'static str {
    match source {
        Some(AgentSource::SecureEnclave) => "Secure Enclave",
        Some(AgentSource::StationPrivate) => "Polar SSH · System keys",
        Some(AgentSource::Piv) => "PIV smart card",
        Some(AgentSource::PasswordFido2) => "FIDO2 · Password protection",
        Some(AgentSource::Tpm) => "TPM · this computer",
        Some(AgentSource::Fido2) => "FIDO2 security key",
        None => "Use OpenSSH configuration",
        Some(AgentSource::OpenSsh) => "Agent configured for this host",
        Some(AgentSource::Secretive) => "Secretive agent",
        Some(AgentSource::DefaultAgent) => "Default SSH agent",
    }
}

pub(super) fn accepts_key_source(station_ssh: bool, source: Option<AgentSource>) -> bool {
    if station_ssh {
        source.is_some_and(AgentSource::supports_station_ssh)
    } else {
        !source.is_some_and(AgentSource::requires_station_ssh)
    }
}

fn default_device_source(station_ssh: bool) -> HardwareKeySource {
    if station_ssh {
        HardwareKeySource::StationPrivate
    } else {
        HardwareKeySource::LOCAL[0]
    }
}

pub(super) fn source_groups(station_ssh: bool) -> [Vec<KeySourceOption>; 2] {
    let option = |source| KeySourceOption { source, label: source_label(source).into() };
    let local = HardwareKeySource::LOCAL[0].agent_source();
    let mut groups: [Vec<KeySourceOption>; 2] = [
        [Some(local), Some(AgentSource::Fido2), None].map(option).into(),
        [
            AgentSource::OpenSsh,
            #[cfg(target_os = "macos")]
            AgentSource::Secretive,
            AgentSource::DefaultAgent,
        ].map(|source| option(Some(source))).into(),
    ];
    if station_ssh {
        #[cfg(any(target_os = "linux", target_os = "macos"))]
        groups[0].insert(0, option(Some(AgentSource::StationPrivate)));
        groups[0].insert(1, option(Some(AgentSource::PasswordFido2)));
        groups[0].insert(2, option(Some(AgentSource::Piv)));
    }
    for group in &mut groups {
        group.retain(|option| accepts_key_source(station_ssh, option.source));
    }
    groups
}

#[derive(Debug, Default)]
pub(super) struct KeyPicker {
    pub source: Option<AgentSource>,
    pub listing: KeyListing,
    pub candidate: Option<DeviceKey>,
    pub transfer: Option<(u64, bool)>,
    pub feedback: Option<String>,
}

#[derive(Debug, Default)]
pub(super) enum KeyListing {
    #[default]
    Idle,
    Loading(u64),
    Agent(Vec<AgentKey>),
    OpenSsh(polar_ssh::SshConfigurationSummary),
    Failed(String),
}

impl KeyPicker {
    pub fn can_transfer(&self) -> bool {
        self.source == Some(AgentSource::PasswordFido2)
            && matches!(self.listing, KeyListing::Agent(_)) && self.transfer.is_none()
    }

    pub fn keys(&self) -> &[AgentKey] {
        match &self.listing {
            KeyListing::Agent(keys) => keys,
            _ => &[],
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum KeyPage {
    Host,
    Choose,
    Create,
}

#[derive(Debug, Default)]
pub(super) enum KeyEditor {
    #[default]
    Host,
    Choose(KeyPicker),
    Create(Box<KeyCreation>),
}

impl KeyEditor {
    pub fn page(&self) -> KeyPage {
        match self {
            Self::Host => KeyPage::Host,
            Self::Choose(_) => KeyPage::Choose,
            Self::Create(_) => KeyPage::Create,
        }
    }

    pub fn picker(&self) -> Option<&KeyPicker> {
        match self { Self::Choose(picker) => Some(picker), _ => None }
    }

    fn pending_picker(&mut self) -> Option<&mut KeyPicker> {
        match self {
            Self::Choose(picker) => Some(picker),
            Self::Create(creation) => creation.back.as_mut(),
            Self::Host => None,
        }
    }

    pub fn creation(&self) -> Option<&KeyCreation> {
        match self { Self::Create(creation) => Some(creation), _ => None }
    }

    pub fn creation_mut(&mut self) -> Option<&mut KeyCreation> {
        match self { Self::Create(creation) => Some(creation), _ => None }
    }
}

#[derive(Debug)]
pub(super) struct KeyCreation {
    pub back: Option<KeyPicker>,
    pub form: HardwareKeyForm,
    pub attempt: CreationAttempt,
}

#[derive(Debug, Default)]
pub(super) enum CreationAttempt {
    #[default]
    Editing,
    Shell(HardwareKeyRequest),
    Reading { token: u64, key: HardwareKeyRequest },
    ReadFailed(HardwareKeyRequest),
}

impl KeyCreation {
    pub fn fail(&mut self, reason: String) {
        self.attempt = CreationAttempt::Editing;
        self.form.message = Some(reason);
    }

    pub fn view(&self, pane_available: bool) -> HardwareKeyForm {
        let mut form = self.form.clone();
        form.submitting = !matches!(self.attempt, CreationAttempt::Editing);
        form.submit_action = match self.attempt {
            CreationAttempt::Editing => KeySubmitAction::Create,
            CreationAttempt::Shell(_) if pane_available => KeySubmitAction::ShowPane,
            CreationAttempt::ReadFailed(_) => KeySubmitAction::Recheck,
            CreationAttempt::Shell(_) | CreationAttempt::Reading { .. } => KeySubmitAction::Wait,
        };
        form.submit_label = match form.submit_action {
            KeySubmitAction::Create | KeySubmitAction::Wait => "Create and use key",
            KeySubmitAction::ShowPane => "Show Shell Pane",
            KeySubmitAction::Recheck => "Recheck public key",
        }.into();
        form
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum KeySubmitAction {
    Create,
    ShowPane,
    Recheck,
    Wait,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HardwareKeyOption {
    kind: HardwareKeyType,
    label: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HardwareKeyForm {
    pub source: HardwareKeySource,
    pub sources: Vec<(HardwareKeySource, String)>,
    pub checking: bool,
    #[serde(skip)]
    pending: Option<u64>,
    pub options: Vec<HardwareKeyOption>,
    pub authorization: Option<String>,
    pub message: Option<String>,
    pub submitting: bool,
    pub submit_action: KeySubmitAction,
    pub submit_label: String,
}

impl ConnectionsEngine {
    pub(super) fn open_key_picker(&mut self) -> Vec<ConnectionsEffect> {
        let Some((machine, _)) = self.ssh_machine() else { return vec![] };
        if self.draft.as_ref().is_none_or(|draft| draft.key_editor.page() != KeyPage::Host) {
            return vec![];
        }
        let unselected = self.draft.as_ref().is_some_and(|draft| draft.identity_unselected);
        let source = machine.identity.as_ref().map(|key| key.source);
        if let Some(source) = source.filter(|source| accepts_key_source(self.station_ssh_draft(), Some(*source))) {
            self.list_keys(source)
        } else if unselected || self.station_ssh_draft() {
            self.list_keys(default_device_source(self.station_ssh_draft()).agent_source())
        } else {
            self.inspect_ssh_configuration()
        }
    }

    pub(super) fn inspect_ssh_configuration(&mut self) -> Vec<ConnectionsEffect> {
        self.browse_keys(None)
    }

    pub(super) fn recheck_key_source(&mut self) -> Vec<ConnectionsEffect> {
        let Some(picker) = self.draft.as_ref().and_then(|draft| draft.key_editor.picker()) else { return vec![] };
        self.browse_keys(picker.source)
    }

    pub(super) fn ssh_configuration_result(&mut self, token: u64,
        summary: Option<polar_ssh::SshConfigurationSummary>, error: Option<String>,
    ) {
        let Some(draft) = &mut self.draft else { return };
        let Some(picker) = draft.key_editor.pending_picker() else { return };
        if picker.source.is_none() && matches!(picker.listing, KeyListing::Loading(current) if current == token) {
            picker.listing = match summary {
                Some(result) => KeyListing::OpenSsh(result),
                None => KeyListing::Failed(error.unwrap_or_else(|| "Could not read public keys from OpenSSH.".into())),
            };
        }
    }

    pub(super) fn load_bound_ssh_key(&mut self) -> Vec<ConnectionsEffect> {
        let Some(draft) = &mut self.draft else { return vec![] };
        let ConnectionChangeV1::SaveMachine { machine } = &draft.change else { return vec![] };
        let source = match machine.identity.as_ref() {
            Some(key) => key.source,
            None if draft.identity_unselected && draft.form.as_ref().is_some_and(|f| f.station_ssh())
                && machine.destination.is_empty() && machine.route_profile.is_none() => AgentSource::StationPrivate,
            None => return vec![],
        };
        self.next_token += 1;
        draft.bound_key_lookup = Some(self.next_token);
        vec![ConnectionsEffect::ListKeys {
            token: self.next_token, source,
            destination: if source == AgentSource::OpenSsh { machine.destination.clone() } else { "localhost".into() },
        }]
    }

    pub(super) fn list_keys(&mut self, source: AgentSource) -> Vec<ConnectionsEffect> {
        self.browse_keys(Some(source))
    }

    fn browse_keys(&mut self, source: Option<AgentSource>) -> Vec<ConnectionsEffect> {
        if !accepts_key_source(self.station_ssh_draft(), source) {
            return vec![];
        }
        let Some(draft) = &mut self.draft else { return vec![] };
        let ConnectionChangeV1::SaveMachine { machine } = &draft.change else { return vec![] };
        if self.pending.is_some() || draft.preparation.is_pending() || draft.key_editor.creation().is_some()
            || draft.key_editor.picker().is_some_and(|picker| picker.source == source
                && matches!(picker.listing, KeyListing::Loading(_))) {
            return vec![];
        }
        if draft.identity_unselected { draft.bound_key_lookup = None; }
        let mut picker = KeyPicker { source, ..Default::default() };
        let destination = if matches!(source, None | Some(AgentSource::OpenSsh)) {
            if !polar_station_protocol::is_canonical_ssh_destination(&machine.destination) {
                picker.listing = KeyListing::Failed("Enter an SSH address to see its public keys.".into());
                draft.key_editor = KeyEditor::Choose(picker);
                return vec![];
            }
            machine.destination.clone()
        } else {
            "localhost".into()
        };
        self.next_token += 1;
        picker.listing = KeyListing::Loading(self.next_token);
        draft.key_editor = KeyEditor::Choose(picker);
        vec![match source {
            Some(source) => ConnectionsEffect::ListKeys { token: self.next_token, source, destination },
            None => ConnectionsEffect::InspectSshConfiguration { token: self.next_token, destination },
        }]
    }

    pub(super) fn transfer_handle(&mut self, save: bool) -> Vec<ConnectionsEffect> {
        if self.pending.is_some() || !self.station_ssh_draft() { return vec![]; }
        let Some(draft) = &mut self.draft else { return vec![] };
        let KeyEditor::Choose(picker) = &mut draft.key_editor else { return vec![] };
        if !picker.can_transfer() || draft.preparation.is_pending() { return vec![]; }
        let token = self.next_token + 1;
        let effect = if save {
            let Some(identity) = picker.candidate.clone().filter(|key| picker.keys().iter().any(|k| k.identity == *key)) else { return vec![] };
            ConnectionsEffect::SaveFidoHandle {token, identity}
        } else {
            ConnectionsEffect::RestoreFidoHandle {token}
        };
        self.next_token = token;
        picker.transfer = Some((token,save));
        picker.feedback = Some("Choose a file and enter the key password…".into());
        vec![effect]
    }

    pub(super) fn keys_result(&mut self, token: u64, keys: Vec<AgentKey>, error: Option<String>) {
        let Some(draft) = &mut self.draft else { return };
        let created_result = draft.key_editor.creation_mut().and_then(|creation| {
            let CreationAttempt::Reading { token: current, key } = &creation.attempt else { return None };
            let key = (*current == token).then(|| key.clone())?;
            Some((key, creation))
        });
        if let Some((key, creation)) = created_result {
            let source = key.kind.source().agent_source();
            if error.is_none() && keys.len() == 1 && keys[0].identity.validate() && keys[0].identity.source == source {
                let record = keys.into_iter().next().expect("one created key");
                self.bind_key(Some(record.identity.clone()), Some(record));
                self.message = Some("SSH key created and selected.".into());
            } else {
                creation.attempt = if key.kind.source().agent_source().requires_station_ssh() {
                    CreationAttempt::Editing
                } else {
                    CreationAttempt::ReadFailed(key)
                };
                creation.form.message = error.or_else(|| Some("Cannot identify the newly created SSH key.".into()));
            }
            return;
        }
        if draft.bound_key_lookup == Some(token) {
            draft.bound_key_lookup = None;
            if let ConnectionChangeV1::SaveMachine { machine } = &draft.change {
                if let Some(key) = &machine.identity {
                    draft.bound_key = keys.into_iter().find(|entry| entry.identity.same_key(key));
                } else if draft.identity_unselected && draft.key_editor.page() == KeyPage::Host
                    && draft.form.as_ref().is_some_and(|f| f.station_ssh()) {
                    if let Some(error) = error {
                        self.message = Some(error);
                        return;
                    }
                    let mut eligible = keys.into_iter().filter(|entry| {
                        entry.identity.source == AgentSource::StationPrivate && entry.identity.validate()
                            && entry.public_key.split_ascii_whitespace().next() == Some("ecdsa-sha2-nistp384")
                    });
                    if let (Some(record), None) = (eligible.next(), eligible.next()) {
                        draft.suggested_key = Some(record.identity.clone());
                        self.bind_key(Some(record.identity.clone()), Some(record));
                    }
                }
            }
            return;
        }
        let Some(picker) = draft.key_editor.pending_picker() else { return };
        if let Some((current, save)) = picker.transfer {
            if current != token { return; }
            picker.transfer = None;
            if let Some(error) = error {
                picker.feedback = Some(error);
                return;
            }
            picker.feedback = Some(if save { "Encrypted copy saved." } else { "Handle restored. Select a key to use it." }.into());
            if !save { picker.candidate = None; }
        } else if picker.source.is_none()
            || !matches!(picker.listing, KeyListing::Loading(current) if current == token) {
            return;
        }
        picker.listing = match error {
            Some(error) => KeyListing::Failed(error),
            None => KeyListing::Agent(keys.into_iter()
                .filter(|key| key.identity.validate() && Some(key.identity.source) == picker.source)
                .collect()),
        };
    }

    pub(super) fn select_key_candidate(&mut self, key: &DeviceKey) {
        let Some(draft) = &mut self.draft else { return };
        let KeyEditor::Choose(picker) = &mut draft.key_editor else { return };
        if picker.transfer.is_some() { return; }
        picker.feedback = None;
        picker.candidate = picker.keys().iter()
            .find(|entry| entry.identity.same_key(key)).map(|entry| entry.identity.clone());
    }

    pub(super) fn confirm_key_choice(&mut self) {
        let Some(draft) = &self.draft else { return };
        let Some(picker) = draft.key_editor.picker() else { return };
        if picker.transfer.is_some() { return; }
        if picker.source.is_none() {
            self.bind_key(None, None);
        } else if let Some(mut key) = picker.candidate.clone() {
            if let Some(prior) = self.ssh_machine().and_then(|(machine, _)| machine.identity.as_ref())
                .filter(|prior| !key.source.requires_station_ssh() && prior.same_key(&key)) {
                key.wait_for_unlock = prior.wait_for_unlock;
            }
            self.choose_key(Some(key));
        }
    }

    pub(super) fn choose_key(&mut self, key: Option<DeviceKey>) {
        let Some((machine, _)) = self.ssh_machine() else { return };
        let Some(draft) = &self.draft else { return };
        if draft.key_editor.creation().is_some() { return; }
        let record = key.as_ref().and_then(|selected|
            draft.key_editor.picker()?.keys().iter().find(|entry| entry.identity.same_key(selected))).cloned();
        if key.as_ref().is_some_and(|key| record.is_none()
            && !machine.identity.as_ref().is_some_and(|prior| prior.same_key(key))) {
            return;
        }
        self.bind_key(key, record);
    }

    fn bind_key(&mut self, key: Option<DeviceKey>, record: Option<AgentKey>) {
        if !accepts_key_source(self.station_ssh_draft(), key.as_ref().map(|key| key.source)) {
            return;
        }
        let Some(draft) = &mut self.draft else { return };
        let ConnectionChangeV1::SaveMachine { machine } = &mut draft.change else { return };
        if draft.preparation.is_pending() {
            return;
        }
        let changed = draft.identity_unselected || machine.identity != key;
        if let Some(record) = record {
            draft.bound_key = Some(record);
        } else if changed && !machine.identity.as_ref().zip(key.as_ref()).is_some_and(|(a, b)| a.same_key(b)) {
            draft.bound_key = None;
        }
        draft.identity_unselected = false;
        machine.clear_identity = key.is_none()
            && matches!(&draft.original, ConnectionChangeV1::SaveMachine { machine: prior } if prior.identity.is_some());
        machine.identity = key;
        if changed {
            draft.ssh_check = Default::default();
            draft.authorization = Default::default();
            draft.bound_key_lookup = None;
        }
        draft.key_editor = KeyEditor::Host;
    }

    pub(super) fn open_hardware_key_form(&mut self) -> Vec<ConnectionsEffect> {
        let station_ssh = self.station_ssh_draft();
        let Some(draft) = &mut self.draft else {
            return vec![];
        };
        if !matches!(draft.change, ConnectionChangeV1::SaveMachine { .. }) {
            return vec![];
        }
        if let Some((_, id)) = draft.preparation.focus().filter(|_| draft.key_editor.creation().is_some()) {
            return vec![ConnectionsEffect::FocusSetup {
                setup_id: id.into(),
            }];
        }
        if self.pending.is_some() || draft.preparation.is_pending() || draft.key_editor.creation().is_some() {
            return vec![];
        }
        let back = match std::mem::take(&mut draft.key_editor) {
            KeyEditor::Choose(picker) => Some(picker),
            _ => None,
        };
        if draft.identity_unselected { draft.bound_key_lookup = None; }
        let source = default_device_source(station_ssh);
        let mut form = HardwareKeyForm {
            source,
            sources: HardwareKeySource::LOCAL.iter().copied()
                .filter(|source| {
                    accepts_key_source(station_ssh, Some(source.agent_source()))
                })
                .map(|source| (source, source.label().into())).collect(),
            checking: false,
            pending: None,
            options: Vec::new(),
            authorization: None,
            message: None,
            submitting: false,
            submit_action: KeySubmitAction::Create,
            submit_label: String::new(),
        };
        form.sources.sort_by_key(|(kind, _)| *kind != source);
        draft.key_editor = KeyEditor::Create(Box::new(KeyCreation { back, form, attempt: CreationAttempt::Editing }));
        self.check_hardware_key_types(source)
    }

    pub(super) fn close_hardware_key_form(&mut self) {
        let Some(draft) = self.draft.as_mut() else { return };
        if draft.key_editor.creation().is_none() { return; }
        let KeyEditor::Create(creation) = std::mem::take(&mut draft.key_editor) else { unreachable!() };
        if matches!(creation.attempt, CreationAttempt::Shell(_)) {
            draft.preparation = Default::default();
        }
        draft.key_editor = creation.back.map_or(KeyEditor::Host, KeyEditor::Choose);
    }

    pub(super) fn recheck_created_key(&mut self) -> Vec<ConnectionsEffect> {
        let Some(creation) = self.draft.as_mut().and_then(|draft| draft.key_editor.creation_mut()) else { return vec![] };
        let CreationAttempt::ReadFailed(key) = &creation.attempt else { return vec![] };
        self.next_token += 1;
        vec![creation.read_created(self.next_token, key.clone())]
    }

    pub(super) fn check_hardware_key_types(&mut self, source: HardwareKeySource) -> Vec<ConnectionsEffect> {
        let agent = source.agent_source();
        if !accepts_key_source(self.station_ssh_draft(), Some(agent)) {
            return vec![];
        }
        let Some(creation) = self.draft.as_mut().and_then(|draft| draft.key_editor.creation_mut()) else {
            return vec![];
        };
        let form = &mut creation.form;
        if !matches!(creation.attempt, CreationAttempt::Editing) || (form.checking && form.source == source) {
            return vec![];
        }
        self.next_token += 1;
        form.source = source;
        form.checking = true;
        form.pending = Some(self.next_token);
        form.options.clear();
        form.authorization = None;
        if !source.offered_in_client() {
            form.pending = None;
            form.checking = false;
            form.message = Some("Private TPM keys require the protected Polar Station system installation. Check the installation or choose another source.".into());
            return vec![];
        }
        form.message = Some("Checking available key types…".into());
        vec![ConnectionsEffect::ListHardwareKeyTypes { token: self.next_token, source }]
    }

    pub(super) fn hardware_key_types_result(&mut self, token: u64, kinds: &[HardwareKeyType], error: Option<String>) {
        let Some(form) = self.draft.as_mut().and_then(|draft| draft.key_editor.creation_mut()).map(|creation| &mut creation.form) else {
            return;
        };
        if form.pending != Some(token) {
            return;
        }
        form.pending = None;
        form.checking = false;
        let recommended = match form.source {
            HardwareKeySource::Piv => HardwareKeyType::Piv9aP384,
            HardwareKeySource::SecureEnclave => HardwareKeyType::SecureEnclaveP384,
            HardwareKeySource::StationPrivate => HardwareKeyType::StationPrivateP384,
            _ => HardwareKeyType::EcdsaP384,
        };
        form.options = HardwareKeyType::ALL.into_iter().filter(|kind| error.is_none() && kind.source() == form.source && kinds.contains(kind))
            .map(|kind| HardwareKeyOption {
                kind,
                label: if kind == recommended { format!("{} · Recommended", kind.label()) } else { kind.label().into() },
            }).collect();
        if let Some(index) = form.options.iter().position(|option| option.kind == recommended) {
            form.options[..=index].rotate_right(1);
        }
        form.message = error.or_else(|| form.options.is_empty().then(|| "This device reports no supported SSH key types.".into()));
        if !form.options.is_empty() {
            form.authorization = Some(match form.source {
                HardwareKeySource::Piv => "Unlock once · PIN once, no touch",
                HardwareKeySource::PasswordFido2 | HardwareKeySource::PrivateFido2 | HardwareKeySource::Fido2 => "Touch the security key",
                _ => "Automatic",
            }.into());
        }
        if form.message.is_none() && form.options.iter().any(|option| matches!(
            option.kind, HardwareKeyType::PrivateFidoP384 | HardwareKeyType::PasswordFidoP384
        )) {
            form.message = Some("Server support unverified. Test the connection before relying on FIDO2 P-384.".into());
        }
        if form.message.is_none() && form.source == HardwareKeySource::Piv {
            form.message = Some("Only empty slots are listed. You will need the card’s management key.".into());
        }
        if form.message.is_none() && form.source == HardwareKeySource::Tpm {
            form.message = Some("Choose the strongest key type the destination supports.".into());
        }
    }

    pub(super) fn create_device_key(&mut self, key: HardwareKeyRequest) -> Vec<ConnectionsEffect> {
        let Some(draft) = &mut self.draft else { return vec![] };
        let ConnectionChangeV1::SaveMachine { machine } = &draft.change else { return vec![] };
        let Some(creation) = draft.key_editor.creation_mut() else { return vec![] };
        let form = &mut creation.form;
        if !matches!(creation.attempt, CreationAttempt::Editing) || draft.preparation.is_pending()
            || !form.options.iter().any(|option| option.kind == key.kind) {
            return vec![];
        }
        if !key.valid_name() {
            form.message = Some(HardwareKeyRequest::NAME_GUIDANCE.into());
            return vec![];
        }
        self.next_token += 1;
        if key.kind.source().agent_source().requires_station_ssh() {
            form.message = Some(if form.source == HardwareKeySource::Piv {
                "Confirm the slot and enter the management key in the Polar SSH dialog."
            } else if form.source == HardwareKeySource::PasswordFido2 {
                "Choose a local password, then follow the instructions on your key."
            } else if form.source == HardwareKeySource::PrivateFido2 {
                "Follow the instructions on your security key…"
            } else { "Creating the private key…" }.into());
            creation.attempt = CreationAttempt::Reading { token: self.next_token, key: key.clone() };
            return vec![ConnectionsEffect::CreatePrivateKey { token: self.next_token, key }];
        }
        form.message = Some("Preparing the Shell Pane…".into());
        creation.attempt = CreationAttempt::Shell(key.clone());
        draft
            .preparation
            .start(self.next_token, machine.destination.clone(), "local".into());
        vec![ConnectionsEffect::PrepareHardwareKey {
            token: self.next_token,
            key,
        }]
    }
}

impl KeyCreation {
    pub fn read_created(&mut self, token: u64, key: HardwareKeyRequest) -> ConnectionsEffect {
        self.attempt = CreationAttempt::Reading { token, key: key.clone() };
        self.form.message = Some("Reading the new public key…".into());
        ConnectionsEffect::ReadCreatedHardwareKey { token, key }
    }
}


