use super::{ConnectionChangeV1, ConnectionsEffect, ConnectionsEngine};
use polar_station_protocol::{DeviceKey, MachineConnectionV1, PreviousSshKeyV1, SshApplyStateV1, SshHostConfirmationV1};
use serde::{Deserialize, Serialize};
use super::keys::{CreationAttempt, KeyListing, KeyPage};

#[derive(Debug, Clone, Default)]
pub(super) enum Check {
    #[default]
    Unchecked,
    Discovering { token: u64, purpose: CheckPurpose },
    Confirming { token: u64, purpose: CheckPurpose, fingerprint: String },
    Testing {
        token: u64,
        purpose: CheckPurpose,
    },
    Failed {
        detail: String,
        key_rejected: bool,
        authentication_rejected: bool,
        interactive_login: bool,
        unknown_host_key: bool,
        repair_requested: bool,
    },
    Verified(String, Option<String>),
    Review { host: Box<polar_ssh::SshHostIdentity>, detail: String },
    ChangedKey(polar_ssh::SshServerKeyChange),
}

impl Check {
    fn failure(detail: String) -> Self {
        Self::Failed { detail, key_rejected: false, authentication_rejected: false,
            interactive_login: false, unknown_host_key: false, repair_requested: false }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum CheckPurpose {
    Test,
    Apply,
    AfterTrust,
    Replace,
}

#[derive(Debug, Default)]
pub(super) struct Authorization {
    pub confirmation: Option<PreviousSshKeyV1>,
    pending: Option<AuthorizationRequest>,
    status: Option<String>,
}

#[derive(Debug)]
enum AuthorizationRequest {
    Install(u64),
    Remove(u64, PreviousSshKeyV1),
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct KeyChoice {
    pub identity: DeviceKey,
    pub name: String,
    pub algorithm: String,
    pub public_key: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AddView {
    pub label: String,
    pub device_keys_supported: bool,
    pub selected_key: Option<polar_station_protocol::DeviceKey>,
    pub source_label: String,
    pub selected_source: Option<polar_ssh::AgentSource>,
    pub source_groups: [Vec<super::keys::KeySourceOption>; 2],
    pub key_label: String,
    pub keys: Vec<KeyChoice>,
    pub key_page: KeyPage,
    pub can_edit_key: bool,
    pub key_back_label: String,
    pub picker_status: Option<String>,
    pub picker_can_recheck: bool,
    pub can_restore_handle: bool,
    pub can_save_handle: bool,
    pub can_confirm_key: bool,
    pub key_candidate: Option<String>,
    pub hardware_form: Option<super::keys::HardwareKeyForm>,
    pub waiting_hosts: Vec<String>,
    pub can_release_card: bool,
    pub enabled: bool,
    pub verified: bool,
    pub failed: bool,
    pub offer_key_install: bool,
    pub offer_interactive_login: bool,
    pub confirm_server_identity: bool,
    pub can_save_name_only: bool,
    pub login_pending: bool,
    pub login_pane: Option<String>,
    pub existing_host: Option<String>,
    pub saved_server_key: Option<String>,
    pub test_enabled: bool,
    pub test_label: String,
    pub test_status: Option<String>,
    pub tested_public_key: Option<String>,
    pub offer_replacement_install: bool,
    pub previous_key: Option<PreviousSshKeyV1>,
    pub removal_confirmation: Option<PreviousSshKeyV1>,
    pub authorization_pending: bool,
    pub authorization_status: Option<String>,
    pub configuration_keys: Vec<polar_ssh::SshPublicKey>,
    pub using_ssh_configuration: bool,
    pub bound_public_key: Option<String>,
    pub bound_key_description: Option<polar_ssh::SshPublicKey>,
    pub key_hosts: Vec<String>,
}

#[derive(Debug)]
pub(super) struct SavedHost {
    id: String,
    before: String,
}

impl ConnectionsEngine {
    pub(super) fn present_saved_host(&mut self) -> Vec<ConnectionsEffect> {
        let Some(saved) = &self.saved_host else { return vec![] };
        if saved.before == self.facts.revision { return vec![]; }
        let Some(machine) = self.facts.machines.iter().find(|machine| machine.id == saved.id) else {
            return vec![];
        };
        self.saved_host = None;
        self.selection.machine.clone_from(&machine.id);
        vec![ConnectionsEffect::SavedHost { machine: machine.clone() }]
    }

    pub(super) fn station_ssh_draft(&self) -> bool {
        if let Some(form) = self.draft.as_ref().and_then(|draft| draft.form.as_ref()) {
            return form.station_ssh();
        }
        self.ssh_machine().is_some_and(|(machine, _)| machine.route_profile.as_ref()
            .is_some_and(|profile| profile.0.managed_host_key().is_some()))
    }

    fn requires_sign_in_key(&self, machine: &MachineConnectionV1) -> bool {
        self.draft.as_ref().is_some_and(|draft| draft.identity_unselected)
            || !super::keys::accepts_key_source(self.station_ssh_draft(), machine.identity.as_ref().map(|key| key.source))
    }

    pub(super) fn can_save_name_only(&self, machine: &MachineConnectionV1) -> bool {
        self.pending.is_none()
            && self.draft.as_ref().is_some_and(|draft| draft.key_editor.page() == KeyPage::Host)
            && !self.facts.revision.is_empty()
            && machine.destination.trim().is_empty()
            && machine.route_profile.is_none()
            && self.draft.as_ref().and_then(|d| d.form.as_ref()).is_none_or(|f| f.username.trim().is_empty() && (!f.alias_mode() || f.alias_port.trim().is_empty()))
            && !machine.display_name.trim().is_empty()
            && self.facts.named_hosts.as_ref().is_some_and(|hosts| {
                machine.id.is_empty()
                    || hosts.iter().any(|h| {
                        h.id == machine.id && h.display_name != machine.display_name.trim()
                    })
            })
    }

    pub(super) fn ssh_machine(&self) -> Option<(&MachineConnectionV1, &Check)> {
        let draft = self.draft.as_ref()?;
        match &draft.change {
            ConnectionChangeV1::SaveMachine { machine } => Some((machine, &draft.ssh_check)),
            _ => None,
        }
    }

    pub(super) fn ssh_add_view(&self) -> Option<AddView> {
        let (machine, check) = self.ssh_machine()?;
        let verified = matches!(check, Check::Verified(..));
        let existing = self.facts.machines.iter().find(|saved| {
            saved.id != machine.id
                && saved.destination == machine.destination
                && saved.route_profile == machine.route_profile
                && saved.identity == machine.identity
        });
        let valid = polar_station_protocol::is_canonical_ssh_destination(&machine.destination)
            && self.field_problem().is_none();
        let draft = self.draft.as_ref()?;
        let preparation = &draft.preparation;
        let label = match check {
            Check::Review { .. } => "Confirm save",
            _ if machine.id.is_empty() => "Connect",
            _ if self.facts.named_hosts.iter().flatten().any(|h| h.id == machine.id) => "Add SSH",
            _ => "Apply",
        };
        let needs_key = self.requires_sign_in_key(machine);
        // The draft retains the previous credential in case the user switches back.
        let selected_key = machine.identity.as_ref().filter(|_| !needs_key);
        let authorization_pending = draft.authorization.pending.is_some();
        let key_page = draft.key_editor.page();
        let busy = matches!(check, Check::Testing { .. } | Check::Discovering { .. } | Check::Confirming { .. });
        let test_enabled = key_page == KeyPage::Host && valid && !needs_key && !preparation.is_pending() && !authorization_pending
            && self.pending.is_none() && !busy;
        let test_status = match check {
            Check::Discovering { .. } => Some("Reading server fingerprint…".into()),
            Check::Confirming { .. } => Some("Waiting for fingerprint confirmation…".into()),
            Check::Testing { .. } => Some(format!("Testing SSH · {}", machine.destination)),
            Check::Failed { detail, .. } => Some(detail.clone()),
            Check::Verified(detail, _) | Check::Review { detail, .. } => Some(detail.clone()),
            Check::ChangedKey(change) => Some(format!(
                "Server fingerprint changed · {}\nPreviously trusted: {}\nServer now presents: {}",
                change.address, change.expected, change.presented
            )),
            Check::Unchecked if !valid => Some("Enter a valid SSH address to test.".into()),
            Check::Unchecked if needs_key => Some("Choose a sign-in key to test.".into()),
            Check::Unchecked => None,
        };
        let picker = draft.key_editor.picker();
        let creation = draft.key_editor.creation();
        let selected_source = picker.map_or_else(|| {
            selected_key.map(|key| key.source).or_else(|| {
                self.station_ssh_draft().then_some(polar_ssh::AgentSource::StationPrivate)
            })
        }, |picker| picker.source);
        let picker_status = match picker.map(|picker| &picker.listing) {
            Some(KeyListing::Loading(_)) => Some("Reading public keys…".into()),
            Some(KeyListing::Failed(message)) => Some(message.clone()),
            Some(KeyListing::Agent(keys)) if keys.is_empty() => Some(if selected_source == Some(polar_ssh::AgentSource::Fido2) {
                "No FIDO2 public keys found."
            } else { "No public keys found in this source." }.into()),
            Some(KeyListing::OpenSsh(summary)) if summary.keys.is_empty() => Some("No public keys identified. OpenSSH can still choose how to sign in.".into()),
            _ => None,
        };
        let configuration_keys = match picker.map(|picker| &picker.listing) {
            Some(KeyListing::OpenSsh(summary)) => summary.keys.clone(),
            _ => Vec::new(),
        };
        let bound = draft.bound_key.as_ref().filter(|entry| selected_key
            .is_some_and(|key| entry.identity.same_key(key)));
        let bound_key_description = bound.map(polar_ssh::SshPublicKey::from_agent);
        Some(AddView {
            label: label.into(),
            device_keys_supported: self.facts.named_hosts.is_some(),
            selected_key: selected_key.cloned(),
            source_label: super::keys::source_label(selected_source).into(),
            selected_source,
            source_groups: super::keys::source_groups(self.station_ssh_draft()),
            key_label: selected_key.map_or_else(|| {
                if needs_key { "Select a key" } else { "Use OpenSSH configuration" }.into()
            }, |key| {
                bound_key_description.as_ref().map(|entry| &entry.name)
                    .filter(|name| !name.is_empty()).unwrap_or(&key.fingerprint).clone()
            }),
            keys: picker.into_iter().flat_map(|picker| picker.keys()).map(|key| {
                let description = polar_ssh::SshPublicKey::from_agent(key);
                KeyChoice {
                    identity: key.identity.clone(), name: description.name, algorithm: description.algorithm,
                    public_key: key.public_key.clone(),
                }
            }).collect(),
            key_page,
            can_edit_key: !preparation.is_pending() && self.pending.is_none(),
            key_back_label: (if creation.is_some_and(|creation| creation.back.is_some()) { "Choose key" } else { "Back to host" }).into(),
            picker_status: picker.and_then(|p| p.feedback.clone()).or(picker_status),
            can_restore_handle: picker.is_some_and(|p| p.can_transfer()),
            can_save_handle: picker.is_some_and(|p| p.can_transfer() && p.candidate.is_some()),
            picker_can_recheck: picker.is_some_and(|picker| match &picker.listing {
                KeyListing::Failed(_) => true,
                KeyListing::Agent(keys) => keys.is_empty(),
                _ => false,
            }),
            can_confirm_key: picker.is_some_and(|picker| picker.transfer.is_none() && (picker.source.is_none() || picker.candidate.is_some())),
            key_candidate: picker.and_then(|picker| picker.candidate.as_ref()).map(|key| key.fingerprint.clone()),
            can_release_card: selected_key.is_some_and(|key| key.source == polar_ssh::AgentSource::Piv
                && self.facts.machines.iter().any(|m| m.identity.as_ref() == Some(key)
                    && self.facts.machine_statuses.iter().any(|s| s.id == m.id && s.piv_unlocked))),
            waiting_hosts: self
                .facts
                .machines
                .iter()
                .filter(|m| {
                    m.identity.is_some()
                        && m.identity.as_ref() == selected_key
                        && self
                            .facts
                            .machine_statuses
                            .iter()
                            .any(|s| s.id == m.id && s.waiting_for_key)
                })
                .map(|m| m.display_name.clone())
                .collect(),
            hardware_form: creation.map(|creation| creation.view(preparation.focus().is_some())),
            can_save_name_only: key_page == KeyPage::Host && self.can_save_name_only(machine),
            login_pending: preparation.is_pending(),
            login_pane: preparation.focus().map(|(_, id)| id.to_owned()),
            enabled: key_page == KeyPage::Host && !needs_key && !preparation.is_pending()
                && !authorization_pending
                && self.pending.is_none()
                && existing.is_none()
                && valid
                && (machine.id.is_empty() || self.dirty() || matches!(check, Check::Review { .. }))
                && !self.can_install_replacement_ssh_key()
                && !busy && !matches!(check, Check::ChangedKey(_)),
            verified,
            confirm_server_identity: matches!(check, Check::Failed { unknown_host_key: true, .. }),
            offer_interactive_login: matches!(check, Check::Failed { interactive_login: true, .. }),
            offer_key_install: selected_key.is_some() && matches!(check, Check::Failed { authentication_rejected: true, .. }),
            failed: matches!(check, Check::Failed { .. } | Check::ChangedKey(_)),
            existing_host: existing.map(|host| host.id.clone()),
            saved_server_key: self.saved_server_key().map(str::to_owned),
            test_enabled,
            test_label: match check {
                Check::Failed { .. } => "Retry test",
                Check::Discovering { .. } | Check::Testing { .. } => "Testing…",
                _ => "Test connection",
            }.into(),
            test_status,
            tested_public_key: match check {
                Check::Verified(_, Some(fingerprint)) => Some(format!("Authenticated with {fingerprint}")),
                Check::Verified(_, None) => Some("Public key not identified.".into()),
                _ => None,
            },
            offer_replacement_install: test_enabled && self.can_install_replacement_ssh_key(),
            previous_key: self.previous_ssh_key().cloned(),
            removal_confirmation: draft.authorization.confirmation.clone(),
            authorization_pending,
            authorization_status: draft.authorization.status.clone(),
            configuration_keys,
            using_ssh_configuration: !needs_key && machine.identity.is_none(),
            bound_public_key: bound.map(|entry| entry.public_key.clone()),
            bound_key_description,
            key_hosts: selected_key.map_or_else(Vec::new, |key| self.facts.machines.iter()
                .filter(|machine| machine.identity.as_ref().is_some_and(|use_key| use_key.same_key(key)))
                .map(|machine| machine.display_name.clone()).collect()),
        })
    }

    fn can_install_replacement_ssh_key(&self) -> bool {
        let Some((machine, Check::Failed { key_rejected: true, .. })) = self.ssh_machine() else { return false };
        let Some(draft) = self.draft.as_ref() else { return false };
        matches!(&draft.original, ConnectionChangeV1::SaveMachine { machine: old }
            if !old.id.is_empty() && old.destination == machine.destination && old.route_profile == machine.route_profile
                && old.identity.as_ref().zip(machine.identity.as_ref())
                    .is_some_and(|(old, new)| old.fingerprint != new.fingerprint))
    }

    pub(super) fn previous_ssh_key(&self) -> Option<&PreviousSshKeyV1> {
        let (machine, _) = self.ssh_machine()?;
        let draft = self.draft.as_ref()?;
        if draft.authorization.pending.is_some() || self.pending.is_some() || self.dirty()
            || draft.revision != self.facts.revision { return None; }
        self.facts.previous_ssh_keys.iter().find(|key| key.host_id == machine.id && key.destination == machine.destination)
    }

    pub(super) fn install_replacement_ssh_key(&mut self) -> Vec<ConnectionsEffect> {
        if !self.can_install_replacement_ssh_key()
            || !self.ssh_add_view().is_some_and(|view| view.test_enabled) { return vec![]; }
        let Some(draft) = self.draft.as_mut() else { return vec![] };
        let ConnectionChangeV1::SaveMachine { machine } = &draft.change else { return vec![] };
        self.next_token += 1;
        draft.authorization.pending = Some(AuthorizationRequest::Install(self.next_token));
        draft.authorization.status = Some("Installing with the saved SSH key…".into());
        vec![ConnectionsEffect::InstallReplacementSshKey {
            token: self.next_token, machine: machine.clone(), expected_revision: draft.revision.clone(),
        }]
    }

    pub(super) fn revoke_previous_ssh_key(&mut self) -> Vec<ConnectionsEffect> {
        let Some(current) = self.previous_ssh_key().cloned() else { return vec![] };
        let Some(draft) = self.draft.as_mut() else { return vec![] };
        if draft.authorization.confirmation.take().as_ref() != Some(&current) { return vec![]; }
        self.next_token += 1;
        draft.authorization.pending = Some(AuthorizationRequest::Remove(self.next_token, current.clone()));
        draft.authorization.status = Some("Removing the old public key…".into());
        vec![ConnectionsEffect::RevokePreviousSshKey {
            token: self.next_token, previous: current, expected_revision: draft.revision.clone(),
        }]
    }

    pub(super) fn ssh_authorization_result(&mut self, token: u64, error: Option<String>) -> Vec<ConnectionsEffect> {
        let Some(draft) = self.draft.as_mut() else { return vec![] };
        if !matches!(&draft.authorization.pending,
            Some(AuthorizationRequest::Install(current) | AuthorizationRequest::Remove(current, _)) if *current == token
        ) { return vec![]; }
        let operation = draft.authorization.pending.take();
        if let Some(error) = error {
            draft.authorization.status = Some(error);
            return vec![];
        }
        if let Some(AuthorizationRequest::Remove(_, previous)) = operation {
            self.facts.previous_ssh_keys.retain(|key| key != &previous);
            draft.authorization.status = Some("Old public key removed from this account.".into());
            return vec![];
        }
        draft.authorization.status = Some("New public key installed.".into());
        self.test_ssh(CheckPurpose::Test)
    }

    pub(super) fn open_ssh_login(
        &mut self,
        profile: Option<polar_station_protocol::SshRouteProfileV1>,
    ) -> Vec<ConnectionsEffect> {
        let Some(draft) = &mut self.draft else {
            return vec![];
        };
        let ConnectionChangeV1::SaveMachine { machine } = &draft.change else {
            return vec![];
        };
        if let Some((_, id)) = draft.preparation.focus() {
            return vec![ConnectionsEffect::FocusSetup {
                setup_id: id.into(),
            }];
        }
        if draft.preparation.is_pending() || draft.authorization.pending.is_some()
            || !matches!(draft.ssh_check, Check::Failed { authentication_rejected: true, .. } | Check::Failed { interactive_login: true, .. }) {
            return vec![];
        }
        self.next_token += 1;
        let token = self.next_token;
        draft
            .preparation
            .start(token, machine.destination.clone(), "local".into());
        let mut selected = machine.clone();
        let trust_only = matches!(draft.ssh_check, Check::Failed { unknown_host_key: true, .. });
        draft.retry_key = None;
        draft.setup_trusting = trust_only;
        if !matches!(draft.ssh_check, Check::Failed { authentication_rejected: true, .. }) {
            selected.identity = None;
        }
        selected.route_profile = profile.or(selected.route_profile);
        draft.setup_route.clone_from(&selected.route_profile);
        self.message = Some(if trust_only { "Confirm the SSH server fingerprint in the Shell Pane." }
            else { "Opening SSH login in this workspace…" }.into());
        vec![ConnectionsEffect::PrepareSshLogin {
            token,
            machine: selected,
            trust_only,
        }]
    }

    pub(super) fn ssh_preparation(
        &mut self,
        apply: impl FnOnce(
            &mut super::super::tool_preparation::ToolPreparation,
            &str,
        ) -> super::super::tool_preparation::PreparationOutcome,
    ) -> Vec<ConnectionsEffect> {
        use super::super::tool_preparation::PreparationOutcome;
        let Some(draft) = &mut self.draft else {
            return vec![];
        };
        let ConnectionChangeV1::SaveMachine { machine } = &draft.change else {
            return vec![];
        };
        match apply(&mut draft.preparation, &machine.destination) {
            PreparationOutcome::Launch { token, setup, replace_setup_id } => {
                if draft.key_editor.creation().is_none() && !draft.setup_trusting && machine.identity.is_some() {
                    self.setup_panes.insert(token, setup.id.clone());
                }
                return vec![ConnectionsEffect::LaunchSetup { token, setup, replace_setup_id }]
            }
            PreparationOutcome::Running => {
                if let Some(creation) = draft.key_editor.creation_mut() {
                    creation.form.message = Some("Finish creating the key in the Shell Pane.".into());
                } else {
                    self.message = Some("Complete SSH login in the Shell Pane.".into());
                }
            }
            PreparationOutcome::Recheck { message } => {
                if let Some(creation) = draft.key_editor.creation_mut() {
                    let CreationAttempt::Shell(key) = &creation.attempt else { return vec![] };
                    if let Some(message) = message {
                        draft.retry_key=Some(key.clone());
                        creation.fail(message);
                        if let Some((token,status))=draft.preparation.verify(super::super::tool_preparation::Verification::Missing("SSH key creation failed.")) {
                            return vec![ConnectionsEffect::SetupResult{token,status}];
                        }
                    } else {
                        self.next_token += 1;
                        return vec![creation.read_created(self.next_token, key.clone())];
                    }
                    return vec![];
                }
                let trusted = std::mem::take(&mut draft.setup_trusting);
                let purpose = if trusted && matches!(draft.ssh_check, Check::Failed { repair_requested: true, .. }) {
                    CheckPurpose::AfterTrust
                } else {
                    CheckPurpose::Test
                };
                let route = draft.setup_route.take();
                let effects = self.test_ssh_route(purpose, route, None);
                if !trusted && message.is_some() {
                    self.message = message;
                }
                return effects;
            }
            PreparationOutcome::Failed(reason) => {
                if let Some(creation) = draft.key_editor.creation_mut() {
                    creation.fail(reason);
                } else {
                    self.message = Some(reason);
                }
            }
            PreparationOutcome::Ignored | PreparationOutcome::Stale => {}
        }
        vec![]
    }

    pub(super) fn ssh_apply_pending(&self) -> bool {
        self.ssh_machine().is_some_and(|(_, check)| matches!(check, Check::Testing { purpose, .. } if *purpose != CheckPurpose::Test))
    }

    pub(super) fn ssh_requires_login(&self) -> bool {
        let Some((machine, check)) = self.ssh_machine() else { return false };
        if matches!(check, Check::ChangedKey(_) | Check::Review { .. }) { return true; }
        machine.id.is_empty() || !matches!(
            self.draft.as_ref().map(|draft| &draft.original),
            Some(ConnectionChangeV1::SaveMachine { machine: original })
                if original.destination == machine.destination && original.route_profile == machine.route_profile && original.identity == machine.identity
        )
    }

    pub(super) fn saved_server_key(&self) -> Option<&str> {
        let draft = self.draft.as_ref()?;
        let ConnectionChangeV1::SaveMachine { machine } = &draft.original else { return None };
        if machine.id.is_empty() { return None; }
        machine.route_profile.as_ref()?.0.managed_host_key()
    }

    pub(super) fn replace_server_fingerprint(&mut self) -> Vec<ConnectionsEffect> {
        if !self.station_ssh_draft() || self.saved_server_key().is_none()
            || !self.ssh_add_view().is_some_and(|v| v.test_enabled) { return vec![]; }
        self.test_ssh(CheckPurpose::Replace)
    }

    pub(super) fn review_server_key(&mut self, token: u64, observation: polar_ssh::SshServerKeyObservation) -> Vec<ConnectionsEffect> {
        let Some((machine, Check::Discovering { token: expected, purpose })) = self.ssh_machine() else { return vec![] };
        if *expected != token || !DeviceKey::valid_fingerprint(&observation.fingerprint) { return vec![]; }
        let purpose = *purpose;
        let replacing = purpose == CheckPurpose::Replace;
        let mut detail = format!("{}\n{} · {}\n\n", machine.destination, observation.address, observation.algorithm);
        if let Some(old) = self.saved_server_key() {
            if old == observation.fingerprint {
                self.draft.as_mut().unwrap().ssh_check = Check::failure("The server still presents the saved fingerprint. No change is needed.".into());
                return vec![];
            }
            if !replacing { return vec![]; }
            detail.push_str(&format!("Previously trusted\n{old}\n\n"));
        }
        detail.push_str("Server fingerprint\n");
        self.draft.as_mut().unwrap().ssh_check = Check::Confirming {
            token, purpose, fingerprint: observation.fingerprint.clone(),
        };
        vec![ConnectionsEffect::ConfirmSshHostKey {
            token, detail, fingerprint: observation.fingerprint,
            title: if replacing { "Replace server fingerprint?" } else { "Trust this SSH server?" }.into(),
            accept_label: if replacing { "Replace and Connect" } else { "Trust and Connect" }.into(),
        }]
    }

    pub(super) fn decide_server_key(&mut self, token: u64, accept: bool) -> Vec<ConnectionsEffect> {
        let Some(draft) = self.draft.as_mut() else { return vec![] };
        let Check::Confirming { token: expected, purpose, fingerprint } = &draft.ssh_check else { return vec![] };
        if *expected != token { return vec![]; }
        let (purpose, fingerprint) = (*purpose, fingerprint.clone());
        draft.ssh_check = Check::Unchecked;
        if !accept {
            self.destination = None;
            return vec![];
        }
        if purpose == CheckPurpose::Replace {
            return self.test_ssh_route(CheckPurpose::Apply, None, Some(SshHostConfirmationV1::ServerKey { fingerprint }));
        }
        self.dispatch(super::ConnectionsInput::SshField {
            field: super::inline_form::Field::ManagedHostKey, row: 0, value: fingerprint,
        });
        self.test_ssh(purpose)
    }

    pub(super) fn apply_ssh(&mut self) -> Vec<ConnectionsEffect> {
        let confirmation = self.ssh_machine().and_then(|(_, check)| match check {
            Check::Review { host, .. } => Some(SshHostConfirmationV1::Identity { host: host.clone() }),
            _ => None,
        });
        self.test_ssh_route(CheckPurpose::Apply, None, confirmation)
    }

    pub(super) fn test_ssh(&mut self, purpose: CheckPurpose) -> Vec<ConnectionsEffect> {
        self.test_ssh_route(purpose, None, None)
    }

    fn test_ssh_route(&mut self, purpose: CheckPurpose, route: Option<polar_station_protocol::SshRouteProfileV1>,
        confirmation: Option<SshHostConfirmationV1>) -> Vec<ConnectionsEffect> {
        if self.field_problem().is_some()
            || self.draft.as_ref().is_none_or(|d| {
                d.key_editor.page() != KeyPage::Host || d.preparation.is_pending() || d.authorization.pending.is_some()
                    || matches!(d.ssh_check, Check::Testing { .. } | Check::Discovering { .. } | Check::Confirming { .. })
            })
        {
            return vec![];
        }
        let Some((machine, _)) = self.ssh_machine() else {
            return vec![];
        };
        if self.requires_sign_in_key(machine)
            || !polar_station_protocol::is_canonical_ssh_destination(&machine.destination) {
            return vec![];
        }
        let mut machine = machine.clone();
        if route.is_some() { machine.route_profile = route; }
        if self.station_ssh_draft() {
            let Some(polar_station_protocol::SshRouteProfileV1(polar_ssh::SshRouteProfile::Addresses { managed_host_key, .. }))
                = machine.route_profile.as_mut() else { return vec![] };
            if purpose == CheckPurpose::Replace || managed_host_key.is_none() {
                *managed_host_key = None;
                self.next_token += 1;
                let token = self.next_token;
                self.draft.as_mut().unwrap().ssh_check = Check::Discovering { token, purpose };
                return vec![ConnectionsEffect::DiscoverSshHostKey { token, machine }];
            }
            // A replacement and a subsequent account review both target the exact
            // presented key. Keep the saved/draft pin untouched until commit.
            match &confirmation {
                Some(SshHostConfirmationV1::ServerKey { fingerprint }) =>
                    *managed_host_key = Some(fingerprint.clone()),
                Some(SshHostConfirmationV1::Identity { host }) if host.server_fingerprint.is_some() =>
                    managed_host_key.clone_from(&host.server_fingerprint),
                _ => {}
            }
        }
        self.next_token += 1;
        let token = self.next_token;
        let draft = self.draft.as_mut().expect("current SSH draft");
        let expected_revision = (purpose != CheckPurpose::Test).then(|| draft.revision.clone());
        if expected_revision.as_deref() == Some("") { return vec![]; }
        if expected_revision.is_some() {
            if let Some(id) = &draft.new_host_id { machine.id.clone_from(id); }
            if machine.display_name.trim().is_empty() { machine.display_name.clone_from(&machine.destination); }
            self.pending = Some(token);
        }
        draft.ssh_check = Check::Testing { token, purpose };
        vec![ConnectionsEffect::TestSsh { token, machine, expected_revision, confirmation }]
    }

    pub(super) fn ssh_result(&mut self, input: super::ConnectionsInput) -> Vec<ConnectionsEffect> {
        let super::ConnectionsInput::SshResult {
            token, error, code, connected_address, used_key_fingerprint,
            host_identity, previous_host_identity, key_change, apply_state,
        } = input else { unreachable!() };
        let Some(draft) = self.draft.as_mut() else {
            return vec![];
        };
        if matches!(draft.ssh_check, Check::Discovering { token: current, .. } if current == token) {
            self.destination = None;
            draft.ssh_check = Check::failure(error.unwrap_or_else(|| "Could not verify the server fingerprint.".into()));
            return vec![];
        }
        let Check::Testing { token: current, purpose } = draft.ssh_check
        else {
            return vec![];
        };
        if current != token {
            return vec![];
        }
        let ConnectionChangeV1::SaveMachine { machine } = &mut draft.change else {
            return vec![];
        };
        if apply_state == Some(SshApplyStateV1::Saved) && self.pending == Some(token) {
            if let Some(id) = &draft.new_host_id { machine.id.clone_from(id); }
            draft.ssh_check = Check::Unchecked;
            let saved = SavedHost { id: machine.id.clone(), before: draft.revision.clone() };
            let leaving = self.destination.is_some();
            let effects = self.dispatch(super::ConnectionsInput::Complete { token, error: None });
            if leaving { return effects; }
            self.saved_host = Some(saved);
            return self.present_saved_host();
        }
        if self.pending == Some(token) {
            self.pending = None;
            if error.is_some() { self.destination = None; }
        }
        if let Some(change) = key_change.filter(|_| machine.route_profile.as_ref().is_some_and(|profile| profile.0.managed_host_key().is_some())) {
            draft.ssh_check = Check::ChangedKey(change);
            return vec![];
        }
        if let Some(error) = error {
            let detail = format!("{} · {error}", machine.destination);
            use polar_ssh::SetupProbeFailure;
            let code = code.as_deref();
            let authentication_rejected = code == Some(SetupProbeFailure::SelectedKeyRejected.code());
            let unknown_host_key = code == Some(SetupProbeFailure::UnknownHostKey.code());
            let interactive_login = unknown_host_key
                || (machine.identity.is_none() && matches!(code, None | Some("ssh_unavailable" | "ssh_authentication_rejected")));
            let one_route = machine.route_profile.as_ref().is_none_or(|profile| profile.0.addresses().len() == 1);
            let key_rejected = authentication_rejected || code == Some(SetupProbeFailure::PasswordEnrollmentUnavailable.code());
            let repair_requested = matches!(purpose, CheckPurpose::Apply | CheckPurpose::AfterTrust);
            draft.ssh_check = Check::Failed { detail, key_rejected, repair_requested, authentication_rejected, interactive_login, unknown_host_key };
            if one_route && (repair_requested && authentication_rejected && !self.can_install_replacement_ssh_key()
                || purpose == CheckPurpose::Apply && unknown_host_key) {
                return self.open_ssh_login(None);
            }
        } else {
            let address = connected_address.as_deref().unwrap_or(&machine.destination);
            let mut detail = format!("SSH verified · {address}");
            if let Some(host) = &host_identity {
                let fingerprint = host.server_fingerprint.as_deref().unwrap_or("Unavailable");
                detail.push_str(&format!("\nServer fingerprint: {fingerprint}"));
                if let Some(previous) = previous_host_identity.as_ref().and_then(|old| old.server_fingerprint.as_ref()) {
                    if previous != fingerprint { detail.push_str(&format!("\nPreviously trusted: {previous}")); }
                }
                if let Some(account) = &host.account {
                    let hostname = account.hostname.as_deref().unwrap_or(address);
                    detail.push_str(&format!("\nSigned in as {} on {hostname} ({}, UID {})",
                        account.username, account.platform, account.uid));
                    if let Some(prior) = previous_host_identity.as_ref().and_then(|host| host.account.as_ref()) {
                        if prior.username != account.username || prior.uid != account.uid {
                            detail.push_str(&format!("\nPrevious account: {} (UID {})", prior.username, prior.uid));
                        }
                        if prior.system.as_ref().zip(account.system.as_ref()).is_some_and(|(before, after)| before != after) {
                            detail.push_str("\nThe system identity differs from the previous login.");
                        }
                    }
                }
            }
            if host_identity.as_ref().is_some_and(|host| host.account.is_none()) {
                if let Some(prior) = previous_host_identity.as_ref().and_then(|host| host.account.as_ref()) {
                    detail.push_str(&format!("\nCould not verify the previous account {} (UID {}).", prior.username, prior.uid));
                }
            }
            if machine.display_name.trim().is_empty() {
                machine.display_name.clone_from(&machine.destination);
            }
            draft.ssh_check = match (apply_state, host_identity) {
                (Some(SshApplyStateV1::Review), Some(host)) => Check::Review { host, detail },
                _ => Check::Verified(detail, used_key_fingerprint.filter(|fp| DeviceKey::valid_fingerprint(fp))),
            };
        }
        vec![]
    }
}



