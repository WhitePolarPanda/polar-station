use super::*;
use crate::polar_target_config::{PolarRoute, PolarTargetConfig};
use super::transfer::LocalObservation;
use polar_station_protocol::{ConnectionChangeV1, ConnectionsProjectionV1, HostIdentityObservationV1, MachineConnectionV1, PolarConnectionV1};
use sha2::{Digest, Sha256};

pub(super) fn revision(config: &TargetRegistryFile) -> String {
    format!("{:x}", Sha256::digest(serde_json::to_vec(config).expect("target config serializable")))
}

impl TargetRegistry {
    #[cfg(unix)]
    pub(crate) fn jump_hosts_for_setup(&self) -> Arc<[polar_ssh::ManagedJumpHost]> {
        let state = self.state.read().expect("target registry lock poisoned");
        state.targets.values().find(|target| target.id() != LOCAL_TARGET_ID)
            .map(|target| target.jump_hosts.clone()).unwrap_or_else(|| Arc::from([]))
    }

    pub(crate) fn manager_for_ssh_draft(
        &self, manager: &SshConnectionManager, key: Option<&polar_ssh::DeviceKey>, profile: Option<&SshRouteProfile>,
    ) -> Result<SshConnectionManager, SshConnectionError> {
        let manager = manager.for_key(key);
        #[cfg(unix)]
        if let Some(pin) = profile.and_then(SshRouteProfile::managed_host_key) {
            return manager.for_managed_host(pin, &self.jump_hosts_for_setup());
        }
        Ok(manager)
    }
    pub fn connections(&self) -> ConnectionsProjectionV1 {
        let state = self.state.read().expect("target registry lock poisoned");
        let config = TargetRegistryFile { targets: state.configured_targets.clone(), polar_targets: state.polar_targets.clone(), portability: state.portability.clone() };
        ConnectionsProjectionV1 {
            ssh_address_lists: true,
            named_hosts: Some(config.targets.iter().filter_map(|t| match t {
                ConfiguredTarget::Named { id, display_name } => Some(polar_station_protocol::NamedHostV1 { id:id.clone(), display_name:display_name.clone() }),
                ConfiguredTarget::Ssh { .. } => None,
            }).collect()),
            host_transfer_supported: true,
            workspace_transfer_supported: true,
            revision: revision(&config), last_check: None, machine_statuses: Vec::new(),
            previous_ssh_keys: Vec::new(),
            machines: config.targets.iter().filter_map(|t| Some(MachineConnectionV1 {
                auto_connect: (!t.auto_connect()).then_some(false),
                identity: t.runtime_identity(), clear_identity: false, clear_address_list: false,
                id: t.id().into(), display_name: t.display_name().cloned().unwrap_or_else(|| t.id().into()),
                destination: t.destination()?.into(), route_profile: t.route_profile().map(route_profile_to_protocol),
            })).collect(),
            polar_instances: config.polar_targets.iter().map(|t| {
                let (execution_target_id, socket_path, expected_peer_uid) = match &t.route {
                    PolarRoute::LocalUds { socket_path, expected_peer_uid } => (LOCAL_TARGET_ID.into(), socket_path, *expected_peer_uid),
                    PolarRoute::SshUds { execution_target_id, remote_socket_path } => (execution_target_id.clone(), remote_socket_path, None),
                };
                PolarConnectionV1 { id: t.id.clone(), display_name: t.display_name.clone(), expected_node_id: t.expected_node_id.clone(),
                    execution_target_id, socket_path: socket_path.to_string_lossy().into_owned(), expected_peer_uid }
            }).collect(),
        }
    }

    pub(crate) fn saved_ssh_host_identity(&self, id: &str) -> Option<polar_ssh::SshHostIdentity> {
        let state = self.state.read().expect("target registry lock poisoned");
        let config = state.configured_targets.iter().find(|host| host.id() == id)?;
        let address = config.destination()?.to_owned();
        let pin = config.route_profile().and_then(SshRouteProfile::managed_host_key);
        let prior = state.portability.observations.get(id).filter(|record| record.verified).map(|record| &record.observation);
        let server_key = prior.and_then(|observation| observation.server_keys.first());
        Some(polar_ssh::SshHostIdentity {
            address: Some(address),
            server_fingerprint: pin.map(str::to_owned).or_else(|| server_key.map(|key| key.fingerprint.clone())),
            server_algorithm: server_key.map(|key| key.algorithm.clone()),
            account: prior.and_then(|observation| {
                let user = observation.user.as_ref()?;
                Some(polar_ssh::ExecutionIdentity {
                    username: user.name.clone(), uid: user.uid,
                    system: observation.system.as_ref().map(|system| (system.kind.clone(), system.value.clone())),
                    hostname: observation.hostname.clone(), platform: observation.platform.clone().unwrap_or_default(),
                })
            }),
        })
    }

    /// Commit a single form against the exact catalog reviewed by its window.
    /// Session topology revisions deliberately do not invalidate configuration drafts.
    pub fn update_connection(&self, expected: &str, change: ConnectionChangeV1) -> Result<()> {
        self.update_connection_with(expected, change, None, |persist| persist())
    }

    pub(crate) fn update_connection_with(
        &self, expected: &str, change: ConnectionChangeV1,
        observation: Option<HostIdentityObservationV1>,
        save: impl FnOnce(&dyn Fn() -> Result<()>) -> Result<()>,
    ) -> Result<()> {
        let path = self.config_path.as_deref().context("Connections cannot be saved without a target configuration path")?;
        let _guard = self.update_gate.lock().expect("target update lock poisoned");
        let mut state = self.state.write().expect("target registry lock poisoned");
        let mut config = TargetRegistryFile { targets: state.configured_targets.clone(), polar_targets: state.polar_targets.clone(), portability: state.portability.clone() };
        anyhow::ensure!(revision(&config) == expected, "Connections changed in another window. Reload before saving.");
        let mut verified = None;
        match change {
            ConnectionChangeV1::SaveNamedHost { mut host } => {
                if host.id.is_empty() { host.id = format!("machine-{}", polar_identity::generation::new_uuid_v4()); }
                validate_target_id(&host.id)?;
                validate_display_name(&host.display_name)?;
                match config.targets.iter_mut().find(|t| t.id() == host.id) {
                    Some(ConfiguredTarget::Named { display_name, .. }) => *display_name = host.display_name,
                    None => config.targets.push(ConfiguredTarget::Named { id:host.id, display_name:host.display_name }),
                    Some(ConfiguredTarget::Ssh { .. }) => bail!("This host already has SSH configured."),
                }
            }
            ConnectionChangeV1::SaveMachine { mut machine } => {
                if machine.id.is_empty() { machine.id = format!("machine-{}", polar_identity::generation::new_uuid_v4()); }
                validate_target_id(&machine.id)?;
                verified = observation.map(|observation| (machine.id.clone(), observation));
                let previous = config.targets.iter().find(|t| t.id() == machine.id);
                if matches!(previous.and_then(|target|target.route_profile()), Some(SshRouteProfile::Addresses{..})) {
                    anyhow::ensure!(matches!(machine.route_profile.as_ref().map(|profile| &profile.0),Some(SshRouteProfile::Addresses{..})) ||
                        (machine.route_profile.is_none() && machine.clear_address_list), "Edit this address list in an updated Connections editor.");
                }
                anyhow::ensure!(previous.and_then(ConfiguredTarget::identity).is_none() || machine.identity.is_some() || machine.clear_identity, "Update Polar Station to edit this SSH identity.");
                let next = ConfiguredTarget::Ssh {
                    auto_connect: machine.auto_connect.or_else(|| previous.filter(|t| t.destination().is_some()).map(ConfiguredTarget::auto_connect)),
                    identity: machine.identity,
                    id: machine.id.clone(), display_name: Some(machine.display_name), destination: machine.destination,
                    socket_name: previous.and_then(|t| t.socket_name().cloned()),
                    workspace_id: previous.and_then(|t| t.workspace_id().map(str::to_owned)),
                    route_profile: machine.route_profile.as_ref().map(route_profile_from_protocol).transpose()?,
                };
                next.clone().into_client()?;
                if let Some(t) = config.targets.iter_mut().find(|t| t.id() == machine.id) { *t = next; } else { config.targets.push(next); }
            }
            ConnectionChangeV1::SavePolar { mut polar } => {
                if polar.id.is_empty() { polar.id = format!("polar-{}", polar_identity::generation::new_uuid_v4()); }
                let route = if polar.execution_target_id == LOCAL_TARGET_ID {
                    PolarRoute::LocalUds { socket_path: polar.socket_path.into(), expected_peer_uid: polar.expected_peer_uid }
                } else {
                    anyhow::ensure!(polar.expected_peer_uid.is_none(), "Remote UID is determined by the SSH authenticated account");
                    PolarRoute::SshUds { execution_target_id: polar.execution_target_id, remote_socket_path: polar.socket_path.into() }
                };
                let terminal_targets = config.polar_targets.iter().find(|t| t.id == polar.id).map(|t|t.terminal_targets.clone()).unwrap_or_default();
                let next = PolarTargetConfig { terminal_targets, id: polar.id, display_name: polar.display_name, expected_node_id: polar.expected_node_id, route };
                if let Some(t) = config.polar_targets.iter_mut().find(|t| t.id == next.id) { *t = next; } else { config.polar_targets.push(next); }
            }
            ConnectionChangeV1::RemoveMachine { id } => {
                validate_target_id(&id)?;
                anyhow::ensure!(config.targets.iter().any(|t| t.id() == id), "Machine no longer exists");
                config.targets.retain(|t| t.id() != id);
                config.portability.imported_hosts.remove(&id);
            }
            ConnectionChangeV1::RemovePolar { id } => {
                anyhow::ensure!(config.polar_targets.iter().any(|t| t.id == id), "Polar instance no longer exists");
                config.polar_targets.retain(|t| t.id != id);
            }
        }
        self.commit_configuration_with(&mut state, config, path, verified, save)
    }

    /// Shared atomic commit for form edits and an entire reviewed import batch.
    pub(super) fn commit_configuration(&self, state: &mut TargetRegistryState, config: TargetRegistryFile, path: &Path) -> Result<()> {
        self.commit_configuration_with(state, config, path, None, |persist| persist())
    }

    fn commit_configuration_with(
        &self, state: &mut TargetRegistryState, mut config: TargetRegistryFile, path: &Path,
        verified: Option<(String, HostIdentityObservationV1)>,
        save: impl FnOnce(&dyn Fn() -> Result<()>) -> Result<()>,
    ) -> Result<()> {
        config.portability = config.portability.initialized();
        PolarTargetConfig::validate_all(&config.polar_targets)?;
        #[cfg(unix)]
        let jump_hosts = configured_jump_hosts(&config.targets)?;
        for polar in &config.polar_targets {
            if let PolarRoute::SshUds { execution_target_id, .. } = &polar.route {
                anyhow::ensure!(config.targets.iter().any(|t| t.id() == execution_target_id && t.destination().is_some()), "Polar instance '{}' references machine '{}'; edit or remove that instance first", polar.display_name, execution_target_id);
            }
        }
        let mut targets = HashMap::new();
        targets.insert(LOCAL_TARGET_ID.into(), state.targets[LOCAL_TARGET_ID].clone());
        for t in config.targets.iter().filter(|t| t.destination().is_some()) {
            let (client, display_name, kind) = t.clone().into_client()?;
            let previous_config = state.configured_targets.iter().find(|v| v.id() == t.id());
            let unchanged_route = previous_config.is_some_and(|old| old.identity() == t.identity() && old.destination() == t.destination() && old.route_profile() == t.route_profile() && old.socket_name() == t.socket_name());
            let previous_target = state.targets.get(t.id());
            #[cfg(unix)]
            let unchanged_route = unchanged_route && previous_target.is_some_and(|old| old.same_jump_configuration(&jump_hosts));
            let requested = t.auto_connect() || previous_target.is_some_and(RegisteredTarget::ssh_connection_requested);
            let target = if let Some(old) = previous_target.filter(|_| unchanged_route) {
                let mut next = old.clone();
                next.display_name = display_name;
                next.ssh_connection_requested = Arc::new(AtomicBool::new(requested));
                #[cfg(unix)]
                { next.jump_hosts = jump_hosts.clone(); }
                next
            } else {
                RegisteredTarget {
                    attach_slots: AttachSlots::default(),
                    #[cfg(unix)]
                    jump_hosts: jump_hosts.clone(),
                    ssh_connection_requested: Arc::new(AtomicBool::new(requested)), identity:t.runtime_identity(), id: t.id().into(), display_name, kind, client, route_profile: t.route_profile().cloned(),
                    revision: Arc::new(AtomicU64::new(state.targets.get(t.id()).map_or(1, |v| v.revision().saturating_add(1)))),
                    configuration_revision: self.allocate_configuration_revision()?,
                    operation_gate: Arc::new(RwLock::new(())), observed_topology: Arc::new(StdMutex::new(TopologyObservation::default())), control: watch::channel(None).0 }
            };
            targets.insert(t.id().into(), target);
        }
        config.portability.observations.retain(|id, _| {
            id == LOCAL_TARGET_ID || config.targets.iter().find(|t| t.id() == id)
                .zip(state.configured_targets.iter().find(|t| t.id() == id))
                .is_some_and(|(next, previous)| next.identity() == previous.identity() && next.destination() == previous.destination() && next.route_profile() == previous.route_profile())
        });
        anyhow::ensure!(config.portability.aliases.iter().all(|alias| alias.target_id == LOCAL_TARGET_ID || config.targets.iter().any(|t| t.id() == alias.target_id)),
            "Host is referenced by imported Workspaces; reconfigure its connection instead of removing it.");
        if let Some((id, observation)) = verified {
            config.portability.observations.insert(id, LocalObservation {
                observation, verified: true, connection_details_complete: false,
            });
        }
        save(&|| write_private_target_config(path, &config))?;
        state.targets = targets;
        state.configured_targets = config.targets;
        state.polar_targets = config.polar_targets;
        state.portability = config.portability;
        Ok(())
    }
}
