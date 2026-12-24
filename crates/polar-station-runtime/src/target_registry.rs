mod commands;
pub use commands::{ClientPolicy, DispatchOutcome, protocol_failure};
mod connections;
mod transfer;
pub(crate) mod recovery_files;
use std::{
    collections::{BTreeMap, BTreeSet, HashMap},
    fs::{self, File, OpenOptions},
    io::{Read, Write},
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, AtomicU64, Ordering},
        Arc, Mutex as StdMutex, OnceLock, RwLock as StdRwLock,
    },
};

use anyhow::{bail, Context, Result};
use polar_tmux_core::{TmuxClient, TmuxControlConnection, TmuxError, TmuxErrorKind, TmuxTarget};
use polar_station_protocol::ProtocolError;
use polar_station_protocol::{
    is_canonical_ssh_destination, is_canonical_tmux_socket_name, ExecutionTarget,
    ExecutionTargetDescriptor, ExecutionTargetKind, SshRouteProfileV1, SshTransportGenerationV1,
    TmuxTopologySnapshot,
};
use serde::{Deserialize, Serialize};
use tokio::sync::{watch, RwLock};

use crate::ssh_connection_manager::{
    SshConnectionError, SshConnectionLease, SshConnectionManager, SshRouteProfile,
};

#[cfg(unix)]
use std::os::unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt};

pub fn protocol_error(error: TmuxError) -> ProtocolError {
    let (code, message, retryable) = match error.kind() {
        TmuxErrorKind::InvalidInput => (
            "tmux_invalid_input",
            "the tmux operation contains invalid input",
            false,
        ),
        TmuxErrorKind::ExecutableMissing => (
            "tmux_executable_missing",
            "the configured tmux executable is unavailable",
            false,
        ),
        TmuxErrorKind::NoServer => ("tmux_no_server", "the tmux server is not running", true),
        TmuxErrorKind::TargetNotFound => (
            "tmux_target_not_found",
            "the requested tmux target was not found",
            false,
        ),
        TmuxErrorKind::UnsupportedTarget => (
            "tmux_unsupported_target",
            "the tmux operation is not available for this target",
            false,
        ),
        TmuxErrorKind::TargetUnavailable => (
            "tmux_target_unavailable",
            "the configured tmux target is unavailable",
            true,
        ),
        TmuxErrorKind::SshMasterUnavailable => (
            "ssh_master_unavailable",
            "the shared SSH master is unavailable; retry the operation",
            true,
        ),
        TmuxErrorKind::CommandFailed => ("tmux_command_failed", "the tmux operation failed", false),
        TmuxErrorKind::SessionAlreadyExists => (
            "tmux_session_already_exists",
            "a tmux session with this name already exists",
            false,
        ),
        TmuxErrorKind::ParseFailed => (
            "tmux_parse_failed",
            "the tmux response could not be parsed",
            false,
        ),
        TmuxErrorKind::Timeout => ("tmux_timeout", "the tmux operation timed out", true),
    };
    ProtocolError::new(code, message, retryable)
}

pub fn ssh_protocol_error(error: SshConnectionError) -> ProtocolError {
    ProtocolError::new(
        error.code().as_str(),
        error.sanitized_message(),
        error.code().retryable(),
    )
}

pub const LOCAL_TARGET_ID: &str = "local";

#[derive(Debug, Default)]
enum TopologyObservation {
    #[default]
    Uninitialized,
    Known(TmuxTopologySnapshot),
    UnknownAfterMutation,
}

#[derive(Debug, Clone)]
struct AttachSlots {
    total: Arc<tokio::sync::Semaphore>,
    passive: Arc<tokio::sync::Semaphore>,
}

impl Default for AttachSlots {
    fn default() -> Self {
        Self {
            total: Arc::new(tokio::sync::Semaphore::new(4)),
            passive: Arc::new(tokio::sync::Semaphore::new(3)),
        }
    }
}

#[derive(Debug, Clone)]
pub struct RegisteredTarget {
    ssh_connection_requested: Arc<AtomicBool>,
    identity: Option<polar_ssh::DeviceKey>,
    id: String,
    display_name: String,
    kind: ExecutionTargetKind,
    client: TmuxClient,
    route_profile: Option<SshRouteProfile>,
    #[cfg(unix)]
    jump_hosts: Arc<[polar_ssh::ManagedJumpHost]>,
    revision: Arc<AtomicU64>,
    configuration_revision: u64,
    operation_gate: Arc<RwLock<()>>,
    attach_slots: AttachSlots,
    observed_topology: Arc<StdMutex<TopologyObservation>>,
    control: watch::Sender<Option<TargetControlConnection>>,
}

type TargetControlConnection = (Option<SshTransportGenerationV1>, TmuxControlConnection);

pub struct ManagedAttachClient {
    pub(crate) client: TmuxClient,
    pub transport_generation: Option<SshTransportGenerationV1>,
    pub ssh_lease: Option<SshConnectionLease>,
}

impl RegisteredTarget {
    fn ssh_manager(&self, manager: &SshConnectionManager) -> Result<SshConnectionManager, SshConnectionError> {
        let manager = manager.for_key(self.identity.as_ref());
        #[cfg(unix)]
        if let Some(fingerprint) = self.route_profile.as_ref().and_then(SshRouteProfile::managed_host_key) {
            return manager.for_managed_host(fingerprint, &self.jump_hosts);
        }
        Ok(manager)
    }

    #[cfg(unix)]
    fn same_jump_configuration(&self, new: &[polar_ssh::ManagedJumpHost]) -> bool {
        self.route_profile.as_ref().is_none_or(|routes| {
            routes.addresses().iter().filter_map(|route| route.jump_host_id.as_ref()).all(|id| {
                self.jump_hosts.iter().find(|host| &host.id == id) == new.iter().find(|host| &host.id == id)
            })
        })
    }
    pub fn id(&self) -> &str {
        &self.id
    }

    pub fn request_ssh_connection(&self) {
        self.ssh_connection_requested.store(true, Ordering::Release);
    }

    pub fn ssh_connection_requested(&self) -> bool {
        self.ssh_connection_requested.load(Ordering::Acquire)
    }

    pub fn ssh_destination(&self) -> Option<&str> {
        match self.client.target() {
            TmuxTarget::Ssh { destination } => Some(destination),
            TmuxTarget::Local | TmuxTarget::Wsl { .. } => None,
        }
    }

    

    pub(crate) async fn managed_client(
        &self,
        ssh_connections: &SshConnectionManager,
    ) -> Result<TmuxClient, SshConnectionError> {
        match self.client.target() {
            TmuxTarget::Ssh { destination } => {
                self.ensure_supervisor(ssh_connections, destination)?;
                let lease = self
                    .current_or_acquire_lease(ssh_connections, destination)
                    .await?;
                let transport_generation = ssh_connections.transport_generation_for_lease(&lease);
                Ok(self.command_client(
                    self.client_for_lease(ssh_connections, lease)?,
                    Some(&transport_generation),
                ))
            }
            TmuxTarget::Local | TmuxTarget::Wsl { .. } => {
                Ok(self.command_client(self.client.clone(), None))
            }
        }
    }

    pub(crate) fn client_for_lease(
        &self,
        ssh: &SshConnectionManager,
        lease: SshConnectionLease,
    ) -> Result<TmuxClient, SshConnectionError> {
        crate::ssh_connection_manager::tmux_client_for_lease(self.client.clone(), ssh.clone(), lease)
    }

    pub fn install_control_connection(
        &self,
        transport: Option<SshTransportGenerationV1>,
        connection: TmuxControlConnection,
    ) {
        self.control.send_replace(Some((transport, connection)));
    }

    fn command_client(
        &self,
        client: TmuxClient,
        transport: Option<&SshTransportGenerationV1>,
    ) -> TmuxClient {
        let control = self.control.borrow();
        match &*control {
            Some((generation, connection))
                if generation.as_ref() == transport && !connection.is_closed() =>
            {
                client.with_control_connection(connection.clone())
            }
            _ => client,
        }
    }

    /// Background terminal size activation must share the target control channel,
    /// not compete with discovery for another SSH session. The caller bounds and
    /// cancels this wait; no connection or observation is started here.
    pub(crate) async fn wait_for_control_client(
        &self,
        transport: Option<&SshTransportGenerationV1>,
    ) -> Result<TmuxClient> {
        let mut control = self.control.subscribe();
        loop {
            {
                let slot = control.borrow_and_update();
                match &*slot {
                    Some((generation, connection))
                        if generation.as_ref() == transport && !connection.is_closed() =>
                    {
                        return Ok(self
                            .client
                            .clone()
                            .with_control_connection(connection.clone()));
                    }
                    _ => {}
                }
            }
            control
                .changed()
                .await
                .context("target control slot closed")?;
        }
    }

    pub fn ensure_resource_supervisor(
        &self,
        ssh: &SshConnectionManager,
    ) -> Result<(), SshConnectionError> {
        if let TmuxTarget::Ssh { destination } = self.client.target() {
            self.ensure_supervisor(ssh, destination)?;
        }
        Ok(())
    }

    /// A background transfer may follow a live connection, never start one.
    pub(crate) async fn connected_file_lease(&self,manager:&SshConnectionManager)->Option<SshConnectionLease> {
        let TmuxTarget::Ssh{destination}=self.client.target() else {return None;};
        self.ssh_manager(manager).ok()?.lease_if_connected(&self.id,destination,self.route_profile.as_ref()).await.ok()
    }

    pub(crate) fn pending_piv_key(&self, ssh: &SshConnectionManager) -> Option<polar_ssh::DeviceKey> {
        let key = self.identity.as_ref()?;
        let destination = self.ssh_destination()?;
        let server = self.route_profile.as_ref().and_then(SshRouteProfile::managed_host_key);
        (key.source == polar_ssh::AgentSource::Piv
            && ssh.waiting_for_host(key, &self.id, destination, server))
            .then(|| key.clone())
    }

    /// Saved-host Connect / Reconnect only. Resource reads retain the normal retry schedule.
    pub(crate) async fn manual_ssh_lease(
        &self,
        ssh: &SshConnectionManager,
    ) -> Result<Option<SshConnectionLease>, SshConnectionError> {
        let Some(destination) = self.ssh_destination() else { return Ok(None) };
        if !self.ssh_connection_requested() {
            return Err(SshConnectionError::manual_connection_required());
        }
        self.ssh_manager(ssh)?
            .connect_now(&self.id, destination, self.route_profile.as_ref())
            .await
            .map(Some)
    }

    pub async fn resource_ssh_lease(
        &self,
        ssh_connections: &SshConnectionManager,
    ) -> Result<Option<SshConnectionLease>, SshConnectionError> {
        match self.client.target() {
            TmuxTarget::Ssh { destination } => {
                self.ensure_supervisor(ssh_connections, destination)?;
                let lease = self
                    .current_or_acquire_lease(ssh_connections, destination)
                    .await?;
                Ok(Some(lease))
            }
            TmuxTarget::Local | TmuxTarget::Wsl { .. } => {
                Ok(None)
            }
        }
    }

    pub(crate) async fn managed_client_for_attach(
        &self,
        ssh_connections: &SshConnectionManager,
    ) -> Result<ManagedAttachClient, SshConnectionError> {
        let ssh_connections = &self.ssh_manager(ssh_connections)?;
        match self.client.target() {
            TmuxTarget::Ssh { destination } => {
                self.ensure_supervisor(ssh_connections, destination)?;
                ssh_connections.record_consumer_recovery_stage("pane_supervisor_ready");
                let lease = match ssh_connections
                    .lease_if_connected(&self.id, destination, self.route_profile.as_ref())
                    .await
                {
                    Ok(lease) => lease,
                    Err(_) => {
                        self.wait_for_connected_after(ssh_connections, destination, None)
                            .await?;
                        ssh_connections
                            .lease_if_connected(&self.id, destination, self.route_profile.as_ref())
                            .await?
                    }
                };
                let transport_generation =
                    Some(ssh_connections.transport_generation_for_lease(&lease));
                Ok(ManagedAttachClient {
                    client: self.client_for_lease(ssh_connections, lease.clone())?,
                    transport_generation,
                    ssh_lease: Some(lease),
                })
            }
            TmuxTarget::Local | TmuxTarget::Wsl { .. } => {
                Ok(ManagedAttachClient {
                    client: self.client.clone(),
                    transport_generation: None,
                    ssh_lease: None,
                })
            }
        }
    }

    async fn current_or_acquire_lease(
        &self,
        ssh_connections: &SshConnectionManager,
        destination: &str,
    ) -> Result<SshConnectionLease, SshConnectionError> {
        let ssh_connections = &self.ssh_manager(ssh_connections)?;
        if let Ok(lease) = ssh_connections
            .lease_if_connected(&self.id, destination, self.route_profile.as_ref())
            .await
        {
            return Ok(lease);
        }
        match &self.route_profile {
            Some(profile) => {
                ssh_connections
                    .acquire_routed(&self.id, destination, profile)
                    .await
            }
            None => ssh_connections.acquire(&self.id, destination).await,
        }
    }

    pub async fn wait_for_connected_after(
        &self,
        ssh_connections: &SshConnectionManager,
        destination: &str,
        after: Option<SshTransportGenerationV1>,
    ) -> Result<SshTransportGenerationV1, SshConnectionError> {
        if !self.ssh_connection_requested() {
            return Err(SshConnectionError::manual_connection_required());
        }
        let ssh_connections = &self.ssh_manager(ssh_connections)?;
        match &self.route_profile {
            Some(profile) => {
                ssh_connections
                    .wait_for_connected_after_routed(&self.id, destination, profile, after)
                    .await
            }
            None => {
                ssh_connections
                    .wait_for_connected_after(&self.id, destination, after)
                    .await
            }
        }
    }

    fn ensure_supervisor(
        &self,
        ssh_connections: &SshConnectionManager,
        destination: &str,
    ) -> Result<(), SshConnectionError> {
        if !self.ssh_connection_requested() {
            return Err(SshConnectionError::manual_connection_required());
        }
        let ssh_connections = &self.ssh_manager(ssh_connections)?;
        match &self.route_profile {
            Some(profile) => {
                ssh_connections.ensure_supervisor_routed(&self.id, destination, profile.clone())
            }
            None => ssh_connections.ensure_supervisor(&self.id, destination),
        }
    }

    /// Configuration identity only; SSH execution requires a verified lease.
    pub fn configured_target(&self) -> &TmuxTarget { self.client.target() }

    pub(crate) fn configured_client(&self) -> &TmuxClient {
        &self.client
    }

    pub fn descriptor(&self) -> ExecutionTargetDescriptor {
        ExecutionTargetDescriptor {
            id: ExecutionTarget::new(self.id.clone()).expect("registered target IDs are validated"),
            display_name: self.display_name.clone(),
            kind: self.kind,
        }
    }

    pub fn revision(&self) -> u64 {
        self.revision.load(Ordering::Acquire)
    }

    /// Stable while only tmux topology changes; replaced with target configuration.
    pub fn configuration_revision(&self) -> u64 {
        self.configuration_revision
    }

    pub fn advance_revision(&self) -> u64 {
        self.revision.fetch_add(1, Ordering::AcqRel) + 1
    }

    // Reserve one of four setup slots for the selected terminal. Never hold a
    // slot for the lifetime of a PTY or while waiting for the SSH supervisor.
    pub(crate) async fn attach_slot(
        &self,
        selected: bool,
    ) -> (tokio::sync::OwnedSemaphorePermit, Option<tokio::sync::OwnedSemaphorePermit>) {
        let passive = if selected {
            None
        } else {
            Some(self.attach_slots.passive.clone().acquire_owned().await.expect("passive slots open"))
        };
        let slot = self.attach_slots.total.clone().acquire_owned().await.expect("attach slots open");
        (slot, passive)
    }

    pub fn operation_gate(&self) -> Arc<RwLock<()>> {
        Arc::clone(&self.operation_gate)
    }

    /// Record a privacy-preserving topology observation and advance the
    /// revision exactly when an already-initialized observation changed.
    pub fn record_topology_observation(&self, topology: TmuxTopologySnapshot) -> u64 {
        let mut observed = self
            .observed_topology
            .lock()
            .expect("target topology observation lock poisoned");
        match &*observed {
            TopologyObservation::Uninitialized => {
                *observed = TopologyObservation::Known(topology);
                self.revision()
            }
            TopologyObservation::Known(previous) if previous == &topology => self.revision(),
            TopologyObservation::Known(_) | TopologyObservation::UnknownAfterMutation => {
                *observed = TopologyObservation::Known(topology);
                self.advance_revision()
            }
        }
    }

    /// Advance for a successful Host mutation whose state is not represented
    /// by the topology projection, while aligning the next observation when
    /// one is available.
    pub fn record_mutation(&self, topology: Option<TmuxTopologySnapshot>) -> u64 {
        *self
            .observed_topology
            .lock()
            .expect("target topology observation lock poisoned") = match topology {
            Some(topology) => TopologyObservation::Known(topology),
            None => TopologyObservation::UnknownAfterMutation,
        };
        self.advance_revision()
    }

    /// Replace an unknown post-mutation observation without publishing
    /// another revision. The caller must still hold the target operation
    /// write guard for the mutation that already advanced the revision.
    pub fn align_published_mutation_topology(&self, topology: TmuxTopologySnapshot) {
        *self
            .observed_topology
            .lock()
            .expect("target topology observation lock poisoned") =
            TopologyObservation::Known(topology);
    }
}

/// One owner per Host. Services clone the same target state, operation gates and SSH manager.
#[derive(Clone)]
pub struct StationExecutionResources {
    ssh_root: Arc<PathBuf>,
    ssh: Arc<OnceLock<SshConnectionManager>>,
    state: Arc<StdRwLock<TargetRegistryState>>,
    config_path: Option<Arc<PathBuf>>,
    update_gate: Arc<StdMutex<()>>,
    next_configuration_revision: Arc<AtomicU64>,
}

// Internal service signatures retain the registry name during migration.
// The Host cannot detach the registry or inject a second set of targets.
pub(crate) use StationExecutionResources as TargetRegistry;

impl std::fmt::Debug for StationExecutionResources {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("StationExecutionResources")
            .field("config_path", &self.config_path)
            .field("ssh_initialized", &self.ssh.get().is_some())
            .finish_non_exhaustive()
    }
}

#[derive(Debug)]
struct TargetRegistryState {
    portability: transfer::HostPortability,
    polar_targets: Vec<crate::polar_target_config::PolarTargetConfig>,
    targets: HashMap<String, RegisteredTarget>,
    configured_targets: Vec<ConfiguredTarget>,
}

/// Only transport changes invalidate a connection. Session activity advances
/// the public target revision independently of this configuration revision.
pub(crate) struct SshRegistration {
    pub revision: u64,
    pub via_jump: bool,
    pub requested: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkspaceSshTarget {
    pub auto_connect: bool,
    pub identity: Option<polar_ssh::DeviceKey>,
    pub target_id: String,
    pub revision: u64,
    pub destination: String,
    pub route_profile: Option<SshRouteProfile>,
    #[cfg(unix)]
    jump_hosts: Arc<[polar_ssh::ManagedJumpHost]>,
}

impl WorkspaceSshTarget {
    pub fn route_profile_projection(&self) -> Option<SshRouteProfileV1> {
        self.route_profile.as_ref().map(route_profile_to_protocol)
    }

    pub fn ensure_supervisor(
        &self,
        ssh_connections: &SshConnectionManager,
    ) -> Result<(), SshConnectionError> {
        let ssh_connections = ssh_connections.for_key(self.identity.as_ref());
        #[cfg(unix)]
        let ssh_connections = if let Some(fingerprint) = self.route_profile.as_ref().and_then(SshRouteProfile::managed_host_key) {
            ssh_connections.for_managed_host(fingerprint, &self.jump_hosts)?
        } else {
            ssh_connections
        };
        match &self.route_profile {
            Some(profile) => ssh_connections.ensure_supervisor_routed(
                &self.target_id,
                &self.destination,
                profile.clone(),
            ),
            None => ssh_connections.ensure_supervisor(&self.target_id, &self.destination),
        }
    }
}

/// The control center, desktop Session API and mobile catalogs use the same registered targets. Filter before
/// resolving duplicate names so invisible targets cannot affect a visible row.
pub fn session_targets(
    mut targets: Vec<ExecutionTargetDescriptor>,
    computer: &str,
    allowed: Option<&BTreeSet<ExecutionTarget>>,
) -> Vec<ExecutionTargetDescriptor> {
    if let Some(allowed) = allowed {
        targets.retain(|target| allowed.contains(&target.id));
    }
    let mut counts = BTreeMap::new();
    for target in &mut targets {
        let label = if target.id.is_local() { computer } else { &target.display_name };
        let label = label.trim();
        target.display_name = if label.is_empty() { target.id.to_string() } else { label.to_owned() };
        *counts.entry(target.display_name.to_lowercase()).or_insert(0usize) += 1;
    }
    for target in &mut targets {
        if !target.id.is_local() && counts[&target.display_name.to_lowercase()] > 1 {
            target.display_name.push_str(" · ");
            target.display_name.push_str(target.id.as_str());
        }
    }
    targets
}

impl TargetRegistry {
    fn allocate_configuration_revision(&self) -> Result<u64> {
        self.next_configuration_revision
            .try_update(Ordering::AcqRel, Ordering::Acquire, |value| value.checked_add(1))
            .map_err(|_| anyhow::anyhow!("target configuration generation exhausted"))
    }

    /// Embedded Polar uses the same local defaults as a direct invocation of tmux.
    pub fn system(path: Option<&Path>) -> Result<Self> {
        Self::load(TmuxClient::local(), path)
    }

    pub fn with_local_tmux(
        executable: String,
        timeout: std::time::Duration,
        socket_name: Option<String>,
        path: Option<&Path>,
    ) -> Result<Self> {
        let mut local = TmuxClient::local()
            .with_tmux_executable(executable)
            .with_command_timeout(timeout);
        if let Some(name) = socket_name {
            if !is_canonical_tmux_socket_name(&name) {
                bail!("Host mode tmux socket names must match [A-Za-z0-9][A-Za-z0-9._-]{{0,95}}");
            }
            local = local.with_socket_name(name);
        }
        Self::load(local, path)
    }

    pub fn ssh_runtime_root(&self) -> &Path {
        self.ssh_root.as_path()
    }

    /// Start the platform network monitor only after the Host owns this namespace.
    pub fn ssh(&self) -> &SshConnectionManager {
        self.ssh.get_or_init(|| SshConnectionManager::system(self.ssh_root.as_ref().clone()))
    }

    

    pub(crate) fn local(client: TmuxClient) -> Self {
        let local = RegisteredTarget {
            #[cfg(unix)]
            jump_hosts: Arc::from([]),
            ssh_connection_requested: Arc::new(AtomicBool::new(true)),
            identity: None,
            id: LOCAL_TARGET_ID.to_string(),
            display_name: "This computer".to_string(),
            kind: ExecutionTargetKind::Local,
            client,
            route_profile: None,
            revision: Arc::new(AtomicU64::new(1)),
            configuration_revision: 1,
            operation_gate: Arc::new(RwLock::new(())),
            attach_slots: AttachSlots::default(),
            observed_topology: Arc::new(StdMutex::new(TopologyObservation::default())),
            control: watch::channel(None).0,
        };
        Self {
            ssh_root: Arc::new(crate::ssh_connection_manager::platform_ssh_runtime_root()),
            ssh: Arc::new(OnceLock::new()),
            state: Arc::new(StdRwLock::new(TargetRegistryState {
                targets: HashMap::from([(LOCAL_TARGET_ID.to_string(), local)]),
                configured_targets: Vec::new(),
                portability: transfer::HostPortability::default(),
                polar_targets: Vec::new(),
            })),
            config_path: None,
            update_gate: Arc::new(StdMutex::new(())),
            next_configuration_revision: Arc::new(AtomicU64::new(2)),
        }
    }

    pub(crate) fn load(local_client: TmuxClient, path: Option<&Path>) -> Result<Self> {
        let local = Self::local(local_client);
        let mut targets = local
            .state
            .read()
            .expect("target registry lock poisoned")
            .targets
            .clone();
        let Some(path) = path else {
            return Ok(local);
        };
        let config = if path.exists() {
            let bytes = read_validated_target_config(path)?;
            serde_json::from_slice(&bytes)
                .with_context(|| format!("failed to decode target registry {}", path.display()))?
        } else {
            TargetRegistryFile::default()
        };

        crate::polar_target_config::PolarTargetConfig::validate_all(&config.polar_targets)?;
        for route in &config.polar_targets {
            if let crate::polar_target_config::PolarRoute::SshUds {execution_target_id, ..} = &route.route {
                anyhow::ensure!(config.targets.iter().any(|t| t.id() == execution_target_id && t.destination().is_some()),
                    "Polar route references an unconfigured SSH execution target");
            }
        }
        #[cfg(unix)]
        let jump_hosts = configured_jump_hosts(&config.targets)?;
        let mut seen = std::collections::HashSet::new();
        for configured in &config.targets {
            let id = configured.id().to_string();
            validate_target_id(&id)?;
            if !seen.insert(id.clone()) {
                bail!("duplicate Polar Tmux execution target ID {id:?}");
            }
            if let ConfiguredTarget::Named { display_name, .. } = configured { validate_display_name(display_name)?; continue; }
            let route_profile = configured.route_profile().cloned();
            let (client, display_name, kind) = configured.clone().into_client()?;
            targets.insert(
                id.clone(),
                RegisteredTarget {
                    #[cfg(unix)]
                    jump_hosts: jump_hosts.clone(),
                    ssh_connection_requested: Arc::new(AtomicBool::new(configured.auto_connect())),
                    identity: configured.runtime_identity(),
                    id,
                    display_name,
                    kind,
                    client,
                    route_profile,
                    revision: Arc::new(AtomicU64::new(1)),
                    configuration_revision: 1,
                    operation_gate: Arc::new(RwLock::new(())),
                    attach_slots: AttachSlots::default(),
                    observed_topology: Arc::new(StdMutex::new(TopologyObservation::default())),
                    control: watch::channel(None).0,
                },
            );
        }

        Ok(Self {
            state: Arc::new(StdRwLock::new(TargetRegistryState {
                targets,
                configured_targets: config.targets,
                polar_targets: config.polar_targets,
                portability: config.portability,
            })),
            config_path: Some(Arc::new(path.to_path_buf())),
            ..local
        })
    }

    pub fn polar_targets(&self) -> Vec<crate::polar_target_config::PolarTargetConfig> {
        self.state.read().expect("target registry lock poisoned").polar_targets.clone()
    }

    pub fn get(&self, id: &str) -> Option<RegisteredTarget> {
        self.state
            .read()
            .expect("target registry lock poisoned")
            .targets
            .get(id)
            .cloned()
    }

    

    

    pub fn descriptors(&self) -> Vec<ExecutionTargetDescriptor> {
        let state = self.state.read().expect("target registry lock poisoned");
        let mut descriptors = state
            .targets
            .values()
            .map(RegisteredTarget::descriptor)
            .collect::<Vec<_>>();
        descriptors.sort_by(|left, right| left.id.cmp(&right.id));
        descriptors
    }

    pub fn has_remote_target(&self) -> bool {
        self.state
            .read()
            .expect("target registry lock poisoned")
            .targets
            .values()
            .any(|target| target.kind == ExecutionTargetKind::Ssh)
    }

    pub(crate) fn ssh_registrations(&self) -> HashMap<String, SshRegistration> {
        let state = self.state.read().expect("target registry lock poisoned");
        state.targets.values().filter(|target| target.ssh_destination().is_some())
            .map(|target| (target.id.clone(), SshRegistration {
                revision: target.configuration_revision(),
                via_jump: target.route_profile.as_ref().is_some_and(SshRouteProfile::uses_jump_hosts),
                requested: target.ssh_connection_requested(),
            }))
            .collect()
    }

    pub(crate) fn requested_hosts_for_key(&self, key: &polar_ssh::DeviceKey) -> Vec<WorkspaceSshTarget> {
        self.ssh_targets().into_iter().filter(|host| {
            host.identity.as_ref() == Some(key)
                && self.get(&host.target_id).is_some_and(|target| target.ssh_connection_requested())
        }).collect()
    }

    pub fn ssh_targets(&self) -> Vec<WorkspaceSshTarget> {
        let state = self.state.read().expect("target registry lock poisoned");
        state
            .configured_targets
            .iter()
            .filter_map(|target| Some(WorkspaceSshTarget {
                #[cfg(unix)]
                jump_hosts: state.targets.get(target.id())?.jump_hosts.clone(),
                auto_connect: target.auto_connect(),
                identity: target.runtime_identity(),
                target_id: target.id().to_owned(),
                revision: state
                    .targets
                    .get(target.id())
                    .map(RegisteredTarget::revision)
                    .unwrap_or_default(),
                destination: target.destination()?.to_owned(),
                route_profile: target.route_profile().cloned(),
            }))
            .collect()
    }

    pub fn configure_ssh_target(
        &self,
        target_id: &str,
        expected_revision: u64,
        destination: &str,
        route_profile: Option<&SshRouteProfileV1>,
    ) -> Result<WorkspaceSshTarget> {
        if !is_canonical_ssh_destination(destination) {
            bail!("SSH execution target destination is invalid");
        }
        let route_profile = route_profile.map(route_profile_from_protocol).transpose()?;
        if let Some((_, problem)) = route_profile.as_ref().and_then(|profile| profile.connection_problem(destination)) {
            bail!("{problem}");
        }
        validate_target_id(target_id)?;
        let path = self
            .config_path
            .as_deref()
            .context("target registry is not configured for persistence")?;
        let _update_guard = self
            .update_gate
            .lock()
            .expect("target registry update lock poisoned");
        let (mut next_config, next_revision) = {
            let state = self.state.read().expect("target registry lock poisoned");
            let current = state.targets.get(target_id);
            let current_revision = current.map_or(0, RegisteredTarget::revision);
            if current_revision != expected_revision {
                bail!("SSH target revision is stale");
            }
            let mut configured_targets = state.configured_targets.clone();
            let index = configured_targets
                .iter()
                .position(|target| target.id() == target_id);
            if let Some(SshRouteProfile::Addresses{..}) = index.and_then(|i|configured_targets[i].route_profile()) {
                anyhow::ensure!(index.and_then(|i|configured_targets[i].route_profile()) == route_profile.as_ref(),
                    "Manage this address list in Settings > Agents and connections.");
            }
            if index.and_then(|i| configured_targets[i].identity()).is_some() { bail!("Manage this device key in Settings > Agents and connections."); }
            let replacement = ConfiguredTarget::Ssh {
                auto_connect: index.map(|i| configured_targets[i].auto_connect()),
                identity: None,
                id: target_id.to_owned(),
                display_name: index
                    .and_then(|index| configured_targets[index].display_name().cloned())
                    .or_else(|| Some(target_id.to_owned())),
                destination: destination.to_owned(),
                socket_name: index
                    .and_then(|index| configured_targets[index].socket_name().cloned()),
                workspace_id: index
                    .and_then(|index| configured_targets[index].workspace_id().map(str::to_owned)),
                route_profile: route_profile.clone(),
            };
            if let Some(index) = index {
                configured_targets[index] = replacement;
            } else {
                configured_targets.push(replacement);
            }
            (
                TargetRegistryFile {
                    portability: state.portability.initialized(),
                    polar_targets: state.polar_targets.clone(),
                    targets: configured_targets,
                },
                current_revision.saturating_add(1).max(1),
            )
        };

        next_config.portability.observations.remove(target_id);
        #[cfg(unix)]
        let jump_hosts = configured_jump_hosts(&next_config.targets)?;
        write_private_target_config(path, &next_config)?;
        let current_state = self.state.read().expect("target registry lock poisoned");
        let mut replacement_targets = HashMap::new();
        for configured in next_config.targets.iter().filter(|t| t.destination().is_some()) {
            let id = configured.id().to_owned();
            let unchanged = current_state
                .configured_targets
                .iter()
                .find(|current| current.id() == id)
                .is_some_and(|current| current == configured);
            if unchanged {
                if let Some(target) = current_state.targets.get(&id) {
                    #[cfg(unix)]
                    let unchanged = target.same_jump_configuration(&jump_hosts);
                    if unchanged {
                    let mut target = target.clone();
                    #[cfg(unix)]
                    { target.jump_hosts = jump_hosts.clone(); }
                    replacement_targets.insert(id, target);
                    continue;
                    }
                }
            }
            let route_profile = configured.route_profile().cloned();
            let (client, display_name, kind) = configured.clone().into_client()?;
            let revision = if id == target_id {
                next_revision
            } else {
                current_state
                    .targets
                    .get(&id)
                    .map(RegisteredTarget::revision)
                    .unwrap_or(1)
            };
            replacement_targets.insert(
                id.clone(),
                RegisteredTarget {
                    #[cfg(unix)]
                    jump_hosts: jump_hosts.clone(),
                    ssh_connection_requested: Arc::new(AtomicBool::new(configured.auto_connect()
                        || current_state.targets.get(&id).is_some_and(RegisteredTarget::ssh_connection_requested))),
                    identity: configured.runtime_identity(),
                    id,
                    display_name,
                    kind,
                    client,
                    route_profile,
                    revision: Arc::new(AtomicU64::new(revision)),
                    configuration_revision: self.allocate_configuration_revision()?,
                    operation_gate: Arc::new(RwLock::new(())),
                    attach_slots: AttachSlots::default(),
                    observed_topology: Arc::new(StdMutex::new(TopologyObservation::default())),
                    control: watch::channel(None).0,
                },
            );
        }
        let local = current_state
            .targets
            .get(LOCAL_TARGET_ID)
            .cloned()
            .expect("target registry always contains local");
        drop(current_state);
        replacement_targets.insert(LOCAL_TARGET_ID.to_owned(), local);
        {
            let mut state = self.state.write().expect("target registry lock poisoned");
            state.targets = replacement_targets;
            state.configured_targets = next_config.targets;
            state.portability = next_config.portability;
        }
        Ok(WorkspaceSshTarget {
            #[cfg(unix)]
            jump_hosts,
            auto_connect: self.get(target_id).is_some_and(|target| target.ssh_connection_requested()),
            identity: None,
            target_id: target_id.to_owned(),
            revision: next_revision,
            destination: destination.to_owned(),
            route_profile,
        })
    }
}

pub(crate) fn route_profile_from_protocol(profile: &SshRouteProfileV1) -> Result<SshRouteProfile> {
    profile
        .validate()
        .map_err(|_| anyhow::anyhow!("SSH execution target route profile is invalid"))?;
    Ok(profile.0.clone())
}

fn route_profile_to_protocol(profile: &SshRouteProfile) -> SshRouteProfileV1 {
    SshRouteProfileV1(profile.clone())
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct TargetRegistryFile {
    #[serde(default)]
    portability: transfer::HostPortability,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    polar_targets: Vec<crate::polar_target_config::PolarTargetConfig>,
    #[serde(default)]
    targets: Vec<ConfiguredTarget>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
enum ConfiguredTarget {
    Named { id: String, display_name: String },
    Ssh {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        auto_connect: Option<bool>,
        #[serde(default, skip_serializing_if="Option::is_none")]
        identity: Option<polar_ssh::DeviceKey>,
        id: String,
        #[serde(default)]
        display_name: Option<String>,
        destination: String,
        #[serde(default)]
        socket_name: Option<String>,
        #[serde(default)]
        workspace_id: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        route_profile: Option<SshRouteProfile>,
    },
}

#[cfg(unix)]
fn configured_jump_hosts(targets: &[ConfiguredTarget]) -> Result<Arc<[polar_ssh::ManagedJumpHost]>> {
    let mut direct = Vec::new();
    for target in targets {
        let Some(routes) = target.route_profile() else { continue; };
        let Some(host_fingerprint) = routes.managed_host_key() else {
            continue;
        };
        let destination = target.destination().context("Polar SSH requires a host address.")?;
        let identity = target.runtime_identity().context("Choose a user key for Polar SSH.")?;
        anyhow::ensure!(identity.source != polar_ssh::AgentSource::OpenSsh,
            "Choose a sign-in key supported by Polar SSH instead of using OpenSSH configuration.");
        if !routes.uses_jump_hosts() {
            direct.push(polar_ssh::ManagedJumpHost {
                id: target.id().into(), destination: destination.into(), identity,
                host_fingerprint: host_fingerprint.into(), routes: routes.clone(),
            });
        }
    }
    for target in targets {
        if let Some(routes) = target.route_profile() {
            for id in routes.addresses().into_iter().filter_map(|route| route.jump_host_id) {
                anyhow::ensure!(id != target.id() && direct.iter().any(|host| host.id == id),
                    "Jump host {id} must have a saved direct Polar SSH connection.");
            }
        }
    }
    Ok(direct.into())
}

impl ConfiguredTarget {
    fn auto_connect(&self) -> bool {
        match self {
            Self::Ssh { auto_connect, identity, .. } => auto_connect
                .unwrap_or_else(|| !identity.as_ref().is_some_and(|key| key.wait_for_unlock && !key.source.requires_station_ssh())),
            Self::Named { .. } => false,
        }
    }

    fn runtime_identity(&self) -> Option<polar_ssh::DeviceKey> {
        self.identity().cloned().map(|mut key| {
            // Legacy agent keys used this bit for manual startup. For Station
            // keys it describes immutable key protection, even on a manual host.
            if !key.source.requires_station_ssh() {
                key.wait_for_unlock = false;
            }
            key
        })
    }

    fn identity(&self) -> Option<&polar_ssh::DeviceKey> {
        match self { Self::Ssh { identity, .. } => identity.as_ref(), Self::Named { .. } => None }
    }

    fn id(&self) -> &str {
        match self {
            Self::Named { id, .. } | Self::Ssh { id, .. } => id,
        }
    }

    fn destination(&self) -> Option<&str> {
        match self {
            Self::Ssh { destination, .. } => Some(destination),
            Self::Named { .. } => None,
        }
    }

    fn display_name(&self) -> Option<&String> {
        match self {
            Self::Ssh { display_name, .. } => display_name.as_ref(),
            Self::Named { display_name, .. } => Some(display_name),
        }
    }

    fn workspace_id(&self) -> Option<&str> {
        match self {
            Self::Named { .. } => None,
            Self::Ssh { workspace_id, .. } => workspace_id.as_deref(),
        }
    }

    fn socket_name(&self) -> Option<&String> {
        match self {
            Self::Named { .. } => None,
            Self::Ssh { socket_name, .. } => socket_name.as_ref(),
        }
    }

    fn route_profile(&self) -> Option<&SshRouteProfile> {
        match self {
            Self::Named { .. } => None,
            Self::Ssh { route_profile, .. } => route_profile.as_ref(),
        }
    }

    fn into_client(self) -> Result<(TmuxClient, String, ExecutionTargetKind)> {
        match self {
            Self::Named { .. } => bail!("Configure SSH before connecting to this host"),
            Self::Ssh {
                id,
                display_name,
                destination,
                socket_name,
                workspace_id: _,
                identity,
                route_profile,
                auto_connect: _,
            } => {
                anyhow::ensure!(identity.as_ref().is_none_or(|key|key.validate()), "Invalid SSH key fingerprint");
                if identity.as_ref().is_some_and(|key| key.source.requires_station_ssh()) {
                    anyhow::ensure!(route_profile.as_ref().and_then(SshRouteProfile::managed_host_key).is_some(),
                        "Polar SSH private keys require Polar SSH and a verified server key");
                }
                if !is_canonical_ssh_destination(&destination) {
                    bail!("SSH execution target destination is invalid");
                }
                if let Some((_, problem)) = route_profile.as_ref().and_then(|profile| profile.connection_problem(&destination)) {
                    bail!("{problem}");
                }
                let client = TmuxClient::new(TmuxTarget::ssh(destination));
                let display_name = display_name.unwrap_or_else(|| id.clone());
                validate_display_name(&display_name)?;
                let client = match socket_name {
                    Some(socket_name) => {
                        validate_socket_name(&socket_name)?;
                        client.with_socket_name(socket_name)
                    }
                    None => client,
                };
                Ok((client, display_name, ExecutionTargetKind::Ssh))
            }
        }
    }
}

fn validate_target_id(id: &str) -> Result<()> {
    if id == LOCAL_TARGET_ID {
        bail!("{LOCAL_TARGET_ID:?} is reserved for the local execution target");
    }
    if id.is_empty()
        || id.len() > 64
        || !id
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
    {
        bail!("execution target ID must contain 1-64 ASCII letters, digits, - or _");
    }
    Ok(())
}

fn validate_socket_name(name: &str) -> Result<()> {
    if !is_canonical_tmux_socket_name(name) {
        bail!("tmux socket name must match [A-Za-z0-9][A-Za-z0-9._-]{{0,95}}");
    }
    Ok(())
}

fn validate_display_name(name: &str) -> Result<()> {
    if name.is_empty()
        || name.len() > 128
        || name != name.trim()
        || name.chars().any(char::is_control)
    {
        bail!("execution target display name is invalid");
    }
    Ok(())
}

fn write_private_target_config(path: &Path, config: &TargetRegistryFile) -> Result<()> {
    let parent = path
        .parent()
        .context("target registry path has no parent directory")?;
    let parent_existed = parent.exists();
    fs::create_dir_all(parent).with_context(|| {
        format!(
            "failed to create target registry directory {}",
            parent.display()
        )
    })?;
    #[cfg(unix)]
    if !parent_existed {
        fs::set_permissions(parent, fs::Permissions::from_mode(0o700)).with_context(|| {
            format!(
                "failed to protect target registry directory {}",
                parent.display()
            )
        })?;
    }
    if let Ok(metadata) = fs::symlink_metadata(path) {
        if !metadata.file_type().is_file() {
            bail!("target registry must be a regular file, not a symlink or special file");
        }
    }

    let file_name = path
        .file_name()
        .and_then(|name| name.to_str())
        .context("target registry file name is invalid")?;
    let temporary_path = parent.join(format!(".{file_name}.{}.tmp", std::process::id()));
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    options
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC);
    let result = (|| -> Result<()> {
        let mut file = options.open(&temporary_path).with_context(|| {
            format!(
                "failed to create private target registry {}",
                temporary_path.display()
            )
        })?;
        let bytes =
            serde_json::to_vec_pretty(config).context("failed to encode target registry")?;
        file.write_all(&bytes)
            .context("failed to write target registry")?;
        file.write_all(b"\n")
            .context("failed to finish target registry")?;
        file.sync_all().context("failed to sync target registry")?;
        fs::rename(&temporary_path, path)
            .with_context(|| format!("failed to replace target registry {}", path.display()))?;
        #[cfg(unix)]
        fs::set_permissions(path, fs::Permissions::from_mode(0o600))
            .context("failed to protect target registry")?;
        Ok(())
    })();
    if result.is_err() {
        let _ = fs::remove_file(&temporary_path);
    }
    result
}

fn read_validated_target_config(path: &Path) -> Result<Vec<u8>> {
    let mut file = open_validated_target_config(path)?;
    let mut bytes = Vec::new();
    file.read_to_end(&mut bytes)
        .with_context(|| format!("failed to read target registry {}", path.display()))?;
    Ok(bytes)
}

fn open_validated_target_config(path: &Path) -> Result<File> {
    let mut options = OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    options.custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC);

    let file = match options.open(path) {
        Ok(file) => file,
        Err(error) => {
            #[cfg(unix)]
            if error.raw_os_error() == Some(libc::ELOOP) {
                bail!("target registry must be a regular file, not a symlink or special file");
            }
            return Err(error)
                .with_context(|| format!("failed to open target registry {}", path.display()));
        }
    };
    let metadata = file
        .metadata()
        .with_context(|| format!("failed to inspect target registry {}", path.display()))?;
    if !metadata.file_type().is_file() {
        bail!("target registry must be a regular file, not a symlink or special file");
    }
    #[cfg(unix)]
    {
        // SAFETY: geteuid has no arguments and is thread-safe on supported
        // Unix platforms.
        let effective_uid = unsafe { libc::geteuid() };
        if metadata.uid() != effective_uid {
            bail!("target registry must be owned by the Host user");
        }
        if metadata.permissions().mode() & 0o022 != 0 {
            bail!("target registry must not be writable by group or other users");
        }
    }
    Ok(file)
}


